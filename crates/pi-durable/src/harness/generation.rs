use std::rc::Rc;

use pi_ai::jssemantics::{js_number_to_string, js_value_to_string};
use pi_ai::types::{AssistantMessage, Message, StopReason, ToolCall};
use pi_chord::context::Context;
use pi_chord::delta::{Draft, Seg};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::errors::{JsError, ThrownValue};
use crate::harness::agent::{add_tools, section_extension};
use crate::harness::compaction::{
    create_compaction, estimate_context, is_retryable_assistant_error, js_opt_truthy, js_value_to_number,
    retry_delay_ms, select_cut, CompactionInput, CompactionPolicy, CompactionRetryPolicy, CompactionSettings,
    ConversationStreamOptions, JsOpt, ModelRef,
};
use crate::harness::inbox::{apply_boundary, prepare_boundary, withdraw_queued_inputs, Boundary, BoundaryAt};
use crate::harness::live::{end_run, live_doc};
use crate::harness::partial_changes::{PartialChanges, PartialEvent};
use crate::harness::prompt::{plan_system_entries, replay_sections, render_sections, ContextViewInput, PromptSection};
use crate::harness::submissions::{create_generation, start_run};
use crate::harness::usage::record_usage;
use crate::session::transaction::{TaskCreationOptions, TaskDefinitionRef, Transaction};
use crate::types::{
    ConversationId, EntryDraft, EntryDraftHead, EntryId, JoinPolicy, SubmissionSettlement, TaskId, TaskOptions,
    TaskOwnership,
};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

fn js_tool_call_name_display(call: &ToolCall) -> String {
    match &call.name {
        Some(value) => pi_ai::jssemantics::js_value_to_string(value),
        None => "undefined".to_string(),
    }
}

fn tool_slot(call: &ToolCall, mut slot: Value) -> Value {
    if let (Some(name), Value::Object(map)) = (&call.name, &mut slot) {
        map.insert("name".to_string(), name.clone());
    }
    slot
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

/// `DEFAULT_POLL_AFTER_MS` (generation.ts:119).
pub const DEFAULT_POLL_AFTER_MS: f64 = 5000.0;

fn de_number_null_nan<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(f64::NAN),
        other => f64::deserialize(other).map_err(serde::de::Error::custom),
    }
}

fn nan_default() -> f64 {
    f64::NAN
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum GenerationCheckpoint {
    Prepare {
        #[serde(deserialize_with = "de_number_null_nan")]
        attempt: f64,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        compacted: JsOpt<f64>,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        overflow: JsOpt<String>,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        threshold: JsOpt<bool>,
    },
    Request {
        #[serde(deserialize_with = "de_number_null_nan")]
        attempt: f64,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        compacted: JsOpt<f64>,
        model: ModelRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking_level: Option<String>,
        stream_options: ConversationStreamOptions,
        cutoff: EntryId,
    },
    Retry {
        #[serde(deserialize_with = "de_number_null_nan")]
        attempt: f64,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        compacted: JsOpt<f64>,
        #[serde(default = "nan_default", deserialize_with = "de_number_null_nan")]
        until: f64,
    },
    Poll {
        #[serde(deserialize_with = "de_number_null_nan")]
        attempt: f64,
        #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
        compacted: JsOpt<f64>,
        model: ModelRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking_level: Option<String>,
        cutoff: EntryId,
        handle: Value,
        #[serde(default = "nan_default", deserialize_with = "de_number_null_nan")]
        poll_at: f64,
    },
    Tools { assistant: EntryId, tools: Vec<TaskId>, pending: Vec<String> },
}

impl GenerationCheckpoint {
    pub fn phase_name(&self) -> &'static str {
        match self {
            GenerationCheckpoint::Prepare { .. } => "prepare",
            GenerationCheckpoint::Request { .. } => "request",
            GenerationCheckpoint::Retry { .. } => "retry",
            GenerationCheckpoint::Poll { .. } => "poll",
            GenerationCheckpoint::Tools { .. } => "tools",
        }
    }
}

/// `GenerationResult` (generation.ts:101) — `{ entryId }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationResult {
    pub entry_id: EntryId,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum GenerationNext {
    Running { checkpoint: GenerationCheckpoint },
    Waiting { checkpoint: GenerationCheckpoint, on: Vec<TaskId>, policy: JoinPolicy },
    Sleeping { checkpoint: GenerationCheckpoint, until: f64 },
    Terminal { outcome: crate::types::TaskOutcome },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunningGeneration {
    pub task_id: TaskId,
    pub conversation_id: ConversationId,
    pub checkpoint: GenerationCheckpoint,
    pub owner: Option<TaskId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationToolSlot {
    pub call_id: String,
    pub name: String,
    pub status: String,
    pub task_id: Option<TaskId>,
    pub entry: Option<EntryId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationRequest {
    pub attempt: f64,
    pub compacted: JsOpt<f64>,
    pub model: ModelRef,
    pub thinking_level: Option<String>,
    pub cutoff: EntryId,
    pub messages: Option<Vec<Message>>,
    pub poll_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionSpec {
    pub key: String,
    pub tag: Option<bool>,
    pub body: SectionBody,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SectionBody {
    Text(String),
    Throw { name: String, message: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationAgent {
    pub model: Option<ModelRef>,
    pub thinking_level: String,
    pub sections: Vec<SectionSpec>,
    pub tools: Vec<DriverTool>,
    pub extensions: Vec<crate::harness::agent::SectionExtensionInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriverTool {
    pub name: String,
    pub execution_mode: Option<String>,
}

impl DriverTool {
    pub fn to_tool(&self) -> pi_ai::types::Tool {
        pi_ai::types::Tool {
            name: self.name.clone(),
            description: String::new(),
            parameters: json!({}),
            constrained_sampling: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationModelCaps {
    pub raw: Value,
}

impl GenerationModelCaps {
    pub fn context_window(&self) -> JsOpt<Value> {
        match self.raw.get("contextWindow") {
            Some(Value::Null) => JsOpt::Null,
            Some(value) => JsOpt::Val(value.clone()),
            None => JsOpt::Absent,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenerationSettings {
    pub stream: ConversationStreamOptions,
    pub retry: CompactionRetryPolicy,
    pub compaction: CompactionSettings,
    pub tool_execution: Option<String>,
    pub after_failed_run: Option<String>,
    pub queue_modes: crate::harness::inbox::QueueModes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub struct OutcomeWire {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReportFrom {
    Extension { extension: Option<String> },
    Host { callback: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamFixture {
    pub events: Vec<StreamEventWire>,
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamEventWire {
    pub event_type: String,
    pub content_index: Option<f64>,
    pub delta: Option<String>,
    pub partial: Option<Value>,
}

pub trait GenerationRuntime {
    fn conversation_id(&self) -> ConversationId;
    fn task_id(&self) -> TaskId;
    fn now(&self) -> f64;
    fn settings(&self) -> &GenerationSettings;
    fn chord_context(&self) -> Context;
    /// `await runtime.agent(context)`.
    fn agent(&mut self) -> Result<GenerationAgent, ThrownValue>;
    /// `runtime.models.getModel(provider, modelId)`.
    fn get_model(&mut self, model: &ModelRef) -> Option<GenerationModelCaps>;
    /// `await runtime.context(conversationId, context, { at })`.
    fn context(&mut self, at: Option<EntryId>) -> Result<crate::harness::compaction::ContextView, ThrownValue>;
    fn env(&mut self) -> Result<Value, ThrownValue>;
    /// `runtime.signal.aborted`.
    fn signal_aborted(&self) -> bool;
    /// `runtime.signal.throwIfAborted()`.
    fn throw_if_aborted(&self) -> Result<(), ThrownValue>;
    /// `runtime.report(error, from)`.
    fn report(&mut self, error: &ThrownValue, from: Option<&ReportFrom>);
    fn outcomes(&mut self, ids: &[Value]) -> Result<Vec<OutcomeWire>, ThrownValue>;
    fn each_before_request(&mut self, messages: &[Message]) -> Result<Vec<Option<Vec<Message>>>, ThrownValue>;
    /// `runtime.hooks.each("afterResponse", …)`.
    fn each_after_response(&mut self, message: &AssistantMessage) -> Result<(), ThrownValue>;
    fn each_on_yield(&mut self, message: &AssistantMessage) -> Result<Vec<Option<Value>>, ThrownValue>;
    /// `runtime.hooks.each("afterTools", …)`.
    fn each_after_tools(&mut self, assistant: EntryId, results: &[Value]) -> Result<(), ThrownValue>;
    fn commit(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningGeneration) -> Result<Option<GenerationNext>, ThrownValue>,
    ) -> Result<(), ThrownValue>;
    fn commit_progress(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningGeneration) -> Result<Option<GenerationNext>, ThrownValue>,
    ) -> Result<(), ThrownValue>;
    /// `await runtime.sleepUntil(until, checkpoint, context)`.
    fn sleep_until(&mut self, until: f64, checkpoint: &GenerationCheckpoint) -> Result<(), ThrownValue>;
    fn stream_simple(
        &mut self,
        model: &ModelRef,
        messages: &[Message],
        options: &ConversationStreamOptions,
    ) -> Result<StreamFixture, ThrownValue>;
    fn fetch_deferred(&mut self, model: &ModelRef, handle: &Value) -> Result<(AssistantMessage, Value), ThrownValue>;
    fn cancel_deferred(&mut self, model: &ModelRef, handle: &Value) -> Result<(), ThrownValue>;
    /// `await ensureProviderSessionId(runtime, context)`.
    fn ensure_provider_session_id(&mut self) -> Result<String, ThrownValue>;
    fn snapshot_live(&mut self) -> Result<Option<Value>, ThrownValue>;
    fn entry_record(&mut self, id: EntryId, kind: &str) -> Result<Option<crate::types::EntryRecord>, ThrownValue>;
}

fn js_plus_number(a: f64, b: &Value) -> Value {
    match b {
        Value::String(text) => Value::String(format!("{}{}", js_number_to_string(a), text)),
        Value::Number(number) => Value::from(a + number.as_f64().unwrap_or(f64::NAN)),
        Value::Null => Value::from(a),
        Value::Bool(flag) => Value::from(a + if *flag { 1.0 } else { 0.0 }),
        Value::Object(_) | Value::Array(_) => Value::from(f64::NAN),
    }
}

fn js_max_wire(a: &Value, b: &Value) -> f64 {
    let x = js_value_to_number(a);
    let y = js_value_to_number(b);
    if x.is_nan() || y.is_nan() {
        f64::NAN
    } else if x > y {
        x
    } else {
        y
    }
}

fn poll_after_ms(handle: &Value) -> Value {
    match handle.get("pollAfterMs") {
        Some(Value::Null) | None => json!(DEFAULT_POLL_AFTER_MS),
        Some(value) => value.clone(),
    }
}

pub fn prepare_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let agent = rt.agent()?;
    let settings = rt.settings().clone();
    let model = agent.model.clone();
    let resolved = match &model {
        Some(reference) => rt.get_model(reference),
        None => None,
    };
    if model.is_none() || resolved.is_none() {
        return fail_no_model(rt, model.as_ref());
    }
    let reference = model.as_ref().expect("checked Some above");
    let caps = resolved.as_ref().expect("checked Some above");
    let GenerationCheckpoint::Prepare { attempt, compacted, overflow, threshold } = &task.checkpoint else {
        return Err(plain_error("Generation task is not in the prepare phase"));
    };
    let attempt = *attempt;
    let compacted = compacted.clone();
    let overflow_text: Option<String> = match overflow {
        JsOpt::Absent => None,
        JsOpt::Null => Some("null".to_string()),
        JsOpt::Val(text) => Some(text.clone()),
    };
    if let Some(overflow) = overflow_text {
        if !compacted.is_absent() {
            let outcomes = rt.outcomes(&[compacted_wire(&compacted)])?;
            let outcome = outcomes.first();
            let completed = outcome.map(|outcome| outcome.status == "completed").unwrap_or(false);
            let entry_present = outcome
                .and_then(|outcome| outcome.result.as_ref())
                .and_then(|result| result.get("entryId"))
                .is_some();
            if !completed || !entry_present {
                return fail_model_error(rt, &overflow);
            }
        }
    }
    if !compacted.is_absent() && *threshold == JsOpt::Val(true) {
        let outcomes = rt.outcomes(&[compacted_wire(&compacted)])?;
        if let Some(outcome) = outcomes.first() {
            if outcome.status != "completed" {
                return fail_model_error(rt, &compaction_failure(outcome));
            }
        }
    }
    let view = rt.context(None)?;
    let shown = replay_sections(&view.messages);
    let env = match rt.env() {
        Ok(env) => Some(env),
        Err(error) => {
            if rt.signal_aborted() {
                return Err(error);
            }
            rt.report(&error, Some(&ReportFrom::Host { callback: "env".to_string() }));
            None
        }
    };
    let _ = env;
    let context = rt.chord_context();
    let sections = build_prompt_sections(&agent.sections);
    let mut desired_reports: Vec<(ThrownValue, String)> = Vec::new();
    let desired = {
        let mut report = |error: &ThrownValue, section: &PromptSection| {
            desired_reports
                .push((error.clone(), section_extension(&agent.extensions, &section.key).unwrap_or_default()));
        };
        render_sections(&sections, &shown, &mut report, &context)?
    };
    for (error, extension) in desired_reports {
        rt.report(&error, Some(&ReportFrom::Extension { extension: non_empty(extension) }));
    }
    let view_input = ContextViewInput { head: view.head.as_ref(), entries: &view.entries, messages: &view.messages };
    let tools: Vec<pi_ai::types::Tool> = agent.tools.iter().map(|tool| tool.to_tool()).collect();
    let entries = plan_system_entries(&view_input, &desired, &tools, rt.now());
    let threshold = if compacted.is_absent() {
        threshold_compaction(
            &view,
            &entries,
            &caps.context_window(),
            &compaction_policy_of(&settings.compaction, reference),
        )?
    } else {
        None
    };
    if threshold == Some("blocking") {
        let task_id = rt.task_id();
        let conversation_id = rt.conversation_id();
        rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
            let child = create_compaction(
                tx,
                conversation_id,
                &CompactionInput { reason: "threshold".to_string(), instructions: None },
                Some(task_id),
            )?;
            Ok(Some(GenerationNext::Waiting {
                checkpoint: GenerationCheckpoint::Prepare {
                    attempt,
                    compacted: JsOpt::Val(child),
                    overflow: JsOpt::Absent,
                    threshold: JsOpt::Val(true),
                },
                on: vec![child],
                policy: JoinPolicy::AllSettled,
            }))
        })?;
        return Ok(());
    }
    let conversation_id = rt.conversation_id();
    let stream_options = settings.stream.clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let mut cutoff = tx
            .scan_entries(&crate::types::EntryQuery { conversation_id, min_entry_id: None, max_entry_id: None, order: None }, 1.0, None)?
            .items
            .first()
            .map(|entry| entry.id);
        for entry in &entries {
            cutoff = Some(tx.append_entry(conversation_id, entry.clone())?.id);
        }
        let Some(cutoff) = cutoff else {
            return Err(plain_error(format!(
                "Conversation {} has no entries to send",
                js_number_to_string(conversation_id)
            )));
        };
        if threshold == Some("background") {
            let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
            // `live.compactions === undefined` — null ≠ undefined.
            let compactions = live.read_value(&[seg("compactions")]).map_err(thrown)?;
            if matches!(compactions, None) {
                create_compaction(
                    tx,
                    conversation_id,
                    &CompactionInput { reason: "threshold".to_string(), instructions: None },
                    None,
                )?;
            }
        }
        let request = GenerationRequest {
            attempt,
            compacted: compacted.clone(),
            model: reference.clone(),
            thinking_level: Some(agent.thinking_level.clone()),
            cutoff,
            messages: None,
            poll_at: None,
        };
        Ok(Some(GenerationNext::Running {
            checkpoint: request_checkpoint(&request, &stream_options),
        }))
    })
}

pub fn request_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let GenerationCheckpoint::Request { attempt, compacted, model: reference, thinking_level, stream_options, cutoff } =
        &task.checkpoint
    else {
        return Err(plain_error("Generation task is not in the request phase"));
    };
    let attempt = *attempt;
    let compacted = compacted.clone();
    let reference = reference.clone();
    let thinking_level = thinking_level.clone();
    let stream_options = stream_options.clone();
    let cutoff = *cutoff;
    let conversation_id = rt.conversation_id();
    rt.commit(&mut |_tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(_tx, conversation_id)?;
        convert_partial(_tx, &live, conversation_id)?;
        live.set(&[seg("generation")], json!({"attempt": attempt})).map_err(thrown)?;
        Ok(None)
    })?;
    let Some(caps) = rt.get_model(&reference) else {
        return fail_no_model(rt, Some(&reference));
    };
    let _ = caps;
    let view = rt.context(Some(cutoff))?;
    let mut messages = view.messages.clone();
    for replaced in rt.each_before_request(&messages)? {
        if let Some(replaced) = replaced {
            messages = replaced;
        }
    }
    let mut options: ConversationStreamOptions = stream_options.clone();
    options.insert("signal".to_string(), Value::Bool(true));
    options.insert("telemetry".to_string(), Value::Bool(true));
    options.insert("sessionId".to_string(), json!(rt.ensure_provider_session_id()?));
    if thinking_level.as_deref() != Some("off") {
        if let Some(level) = &thinking_level {
            options.insert("reasoning".to_string(), json!(level));
        }
    }
    let (message, usage_raw) = stream_response(rt, &reference, &messages, &options, attempt)?;
    let request = GenerationRequest {
        attempt,
        compacted,
        model: reference,
        thinking_level,
        cutoff,
        messages: Some(view.messages.clone()),
        poll_at: None,
    };
    classify(rt, &request, &message, &usage_raw)
}

pub fn retry_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let GenerationCheckpoint::Retry { attempt, compacted, until } = &task.checkpoint else {
        return Err(plain_error("Generation task is not in the retry phase"));
    };
    let attempt = *attempt;
    let compacted = compacted.clone();
    let until = *until;
    if until > rt.now() {
        return rt.sleep_until(until, &task.checkpoint);
    }
    let conversation_id = rt.conversation_id();
    rt.commit(&mut move |_tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(_tx, conversation_id)?;
        live.set(&[seg("generation")], json!({"attempt": attempt + 1.0})).map_err(thrown)?;
        Ok(Some(GenerationNext::Running {
            checkpoint: GenerationCheckpoint::Prepare {
                attempt: attempt + 1.0,
                compacted,
                overflow: JsOpt::Absent,
                threshold: JsOpt::Absent,
            },
        }))
    })
}

pub fn poll_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let GenerationCheckpoint::Poll { attempt, compacted, model: reference, thinking_level, cutoff, handle, poll_at } =
        &task.checkpoint
    else {
        return Err(plain_error("Generation task is not in the poll phase"));
    };
    let attempt = *attempt;
    let compacted = compacted.clone();
    let reference = reference.clone();
    let thinking_level = thinking_level.clone();
    let cutoff = *cutoff;
    let handle = handle.clone();
    let poll_at = *poll_at;
    if poll_at > rt.now() {
        return rt.sleep_until(poll_at, &task.checkpoint);
    }
    let Some(_caps) = rt.get_model(&reference) else {
        return fail_no_model(rt, Some(&reference));
    };
    let (message, usage_raw) = rt.fetch_deferred(&reference, &handle)?;
    let request = GenerationRequest {
        attempt,
        compacted,
        model: reference,
        thinking_level,
        cutoff,
        messages: None,
        poll_at: Some(poll_at),
    };
    classify(rt, &request, &message, &usage_raw)
}

pub fn tools_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let GenerationCheckpoint::Tools { assistant, tools, pending } = &task.checkpoint else {
        return Err(plain_error("Generation task is not in the tools phase"));
    };
    let assistant = *assistant;
    let tools = tools.clone();
    let (next, rest) = match pending.split_first() {
        Some((next, rest)) => (next.clone(), rest.to_vec()),
        None => return finish_tool_round(rt, assistant, &tools),
    };
    let conversation_id = rt.conversation_id();
    let runtime_task_id = rt.task_id();
    let rest_for_checkpoint = rest.clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(tx, conversation_id)?;
        let task_id = create_tool_task(tx, conversation_id, runtime_task_id, assistant, &next)?;
        let tools_value = live.read_value(&[seg("tools")]).map_err(thrown)?;
        if let Some(Value::Array(slots)) = tools_value {
            let slot_index = slots.iter().position(|slot| {
                slot.get("callId").and_then(Value::as_str) == Some(next.as_str()) && slot.get("taskId").is_none()
            });
            if let Some(slot_index) = slot_index {
                live.set(&[seg("tools"), Seg::Index(slot_index as f64), seg("taskId")], json!(task_id))
                    .map_err(thrown)?;
            }
        }
        let mut next_tools = tools.clone();
        next_tools.push(task_id);
        Ok(Some(GenerationNext::Waiting {
            checkpoint: GenerationCheckpoint::Tools { assistant, tools: next_tools, pending: rest_for_checkpoint.clone() },
            on: vec![task_id],
            policy: JoinPolicy::AllSettled,
        }))
    })
}

pub fn abort_phase(rt: &mut dyn GenerationRuntime, task: &RunningGeneration) -> Result<(), ThrownValue> {
    let checkpoint = &task.checkpoint;
    if let GenerationCheckpoint::Poll { model: reference, handle, .. } = checkpoint {
        if let Some(_caps) = rt.get_model(reference) {
            if let Err(error) = rt.cancel_deferred(reference, handle) {
                rt.report(&error, Some(&ReportFrom::Host { callback: "models".to_string() }));
            }
        }
    }
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let unstarted = match checkpoint {
        GenerationCheckpoint::Tools { assistant, pending, .. } => {
            read_calls(rt, *assistant, pending)?
        }
        _ => Vec::new(),
    };
    let now = rt.now();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(tx, conversation_id)?;
        convert_partial(tx, &live, conversation_id)?;
        for call in &unstarted {
            // `Tool ${call.name} was aborted` (generation.ts:312) — ToString JS.
            let result = harness_error("aborted", &format!("Tool {} was aborted", js_tool_call_name_display(call)));
            append_tool_result(tx, conversation_id, call, &result, now)?;
        }
        end_run(tx, &live, task_id, SubmissionSettlement::Unanswered {
            reason: "aborted".to_string(),
            detail: None,
        })?;
        Ok(Some(GenerationNext::Terminal {
            outcome: crate::types::TaskOutcome::Aborted { reason: Default::default(), result: Default::default() },
        }))
    })
}

/// `readCalls(runtime, assistant, callIds, context)` (generation.ts:322-331).
fn read_calls(
    rt: &mut dyn GenerationRuntime,
    assistant: EntryId,
    call_ids: &[String],
) -> Result<Vec<ToolCall>, ThrownValue> {
    let message = rt
        .entry_record(assistant, "pi.assistant")?
        .and_then(|record| record.model)
        .and_then(|model| model.into_iter().next());
    let calls: Vec<ToolCall> = match &message {
        Some(Message::Assistant(assistant)) if assistant.role.as_deref() == Some("assistant") => assistant
            .content
            .iter()
            .filter_map(|block| block.as_tool_call().cloned())
            .collect(),
        _ => Vec::new(),
    };
    let mut picked: Vec<ToolCall> = Vec::new();
    for id in call_ids {
        if let Some(call) = calls.iter().find(|call| &call.id == id) {
            picked.push(call.clone());
        }
    }
    Ok(picked)
}

fn create_tool_task(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    runtime_task_id: TaskId,
    assistant: EntryId,
    call_id: &str,
) -> Result<TaskId, ThrownValue> {
    tx.create_task(
        &tool_task_ref(),
        json!({"kind": "model", "assistant": assistant, "callId": call_id}),
        TaskCreationOptions {
            options: TaskOptions {
                trace: None,
                links: None,
                ownership: TaskOwnership::Task { task_id: runtime_task_id },
                conversation_id: None,
                background: None,
                abandon_on_restart: None,
            },
            submission_ids: None,
        },
    )
    .map_err(|error| {
        let _ = conversation_id;
        error
    })
}

pub fn threshold_compaction(
    view: &crate::harness::compaction::ContextView,
    planned: &[EntryDraft],
    context_window: &JsOpt<Value>,
    policy: &CompactionPolicy,
) -> Result<Option<&'static str>, ThrownValue> {
    if !js_opt_truthy(&policy.enabled) {
        return Ok(None);
    }
    let window = context_window.to_js_number();
    if !(window > 0.0) {
        return Ok(None);
    }
    let extra: Vec<Message> = planned.iter().flat_map(|entry| entry.model.iter().flatten().cloned()).collect();
    let tokens = estimate_context(view, &extra)?;
    let blocking = window - policy.reserve_tokens.to_js_number();
    let background = blocking - policy.background_tokens.to_js_number();
    let over = if tokens > blocking {
        Some("blocking")
    } else if policy.background_tokens.to_js_number() > 0.0 && tokens > background {
        Some("background")
    } else {
        None
    };
    if over.is_none() || select_cut(view, policy.keep_recent_tokens.to_js_number())?.is_none() {
        return Ok(None);
    }
    Ok(over)
}

pub fn compaction_failure(outcome: &OutcomeWire) -> String {
    match outcome.status.as_str() {
        "failed" | "faulted" => format!(
            "Compaction failed: {}",
            outcome
                .error
                .as_ref()
                .and_then(|error| error.get("message"))
                .map(js_value_to_string)
                .unwrap_or_else(|| "undefined".to_string())
        ),
        "orphaned" => format!(
            "Compaction failed: {}",
            outcome.reason.as_deref().map(str::to_string).unwrap_or_else(|| "undefined".to_string())
        ),
        _ => "Compaction was aborted".to_string(),
    }
}

fn fail_model_error(rt: &mut dyn GenerationRuntime, text: &str) -> Result<(), ThrownValue> {
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let now = rt.now();
    let text = text.to_string();
    let settings = rt.settings().clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let failure = prepare_failure(tx, &settings.after_failed_run, &settings.queue_modes, conversation_id)?;
        let live = rt_live_doc(tx, conversation_id)?;
        end_failed_run(
            tx,
            &live,
            task_id,
            conversation_id,
            &failure,
            SubmissionSettlement::Unanswered { reason: "model_error".to_string(), detail: Some(json!(text)) },
            now,
        )?;
        Ok(Some(GenerationNext::Terminal {
            outcome: crate::types::TaskOutcome::Failed {
                error: crate::types::TaskOutcomeError {
                    message: text.clone(),
                    detail: Some(Some(json!({"reason": "model_error"}))),
                },
                result: Default::default(),
            },
        }))
    })
}

/// `failNoModel(runtime, ref, context)` (generation.ts:393-402).
pub fn fail_no_model(rt: &mut dyn GenerationRuntime, reference: Option<&ModelRef>) -> Result<(), ThrownValue> {
    let message = match reference {
        None => "No model is configured".to_string(),
        Some(reference) => format!("Model {}/{} is not available", reference.provider, reference.model_id),
    };
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let now = rt.now();
    let settings = rt.settings().clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let failure = prepare_failure(tx, &settings.after_failed_run, &settings.queue_modes, conversation_id)?;
        let live = rt_live_doc(tx, conversation_id)?;
        end_failed_run(
            tx,
            &live,
            task_id,
            conversation_id,
            &failure,
            SubmissionSettlement::Unanswered { reason: "no_model".to_string(), detail: None },
            now,
        )?;
        Ok(Some(GenerationNext::Terminal {
            outcome: crate::types::TaskOutcome::Failed {
                error: crate::types::TaskOutcomeError {
                    message: message.clone(),
                    detail: Some(Some(json!({"reason": "no_model"}))),
                },
                result: Default::default(),
            },
        }))
    })
}

#[derive(Clone)]
struct Failure {
    withdraw: bool,
    boundary: Option<Boundary>,
}

/// `prepareFailure(tx, runtime)` (generation.ts:407-412).
fn prepare_failure(
    tx: &mut Transaction,
    after_failed_run: &Option<String>,
    modes: &crate::harness::inbox::QueueModes,
    conversation_id: ConversationId,
) -> Result<Failure, ThrownValue> {
    let policy = after_failed_run.clone();
    if policy.as_deref() != Some("continue") {
        return Ok(Failure { withdraw: policy.as_deref() == Some("withdraw"), boundary: None });
    }
    Ok(Failure {
        withdraw: false,
        boundary: Some(prepare_boundary(tx, conversation_id, *modes)?),
    })
}

fn end_failed_run(
    tx: &mut Transaction,
    live: &Rc<Draft>,
    task_id: TaskId,
    conversation_id: ConversationId,
    failure: &Failure,
    settlement: SubmissionSettlement,
    now: f64,
) -> Result<(), ThrownValue> {
    end_run(tx, live, task_id, settlement)?;
    if failure.withdraw {
        withdraw_queued_inputs(tx, conversation_id, Some("run_failed"))?;
    }
    let Some(boundary) = &failure.boundary else { return Ok(()) };
    let mut boundary = boundary.clone();
    let result = apply_boundary(tx, &mut boundary, BoundaryAt::Final, now)?;
    if !result.users.is_empty() {
        start_run(tx, conversation_id, live, &result.users)?;
    }
    Ok(())
}

pub fn convert_partial(
    tx: &mut Transaction,
    live: &Rc<Draft>,
    conversation_id: ConversationId,
) -> Result<(), ThrownValue> {
    let generation = live.read_value(&[seg("generation")]).map_err(thrown)?;
    let partial = match generation {
        Some(Value::Object(map)) => map.get("message").cloned(),
        _ => None,
    };
    let Some(partial) = partial else { return Ok(()) };
    let Value::Object(mut message) = partial else { return Ok(()) };
    message.insert("stopReason".to_string(), json!("aborted"));
    append_assistant_value(tx, conversation_id, &Value::Object(message))?;
    Ok(())
}

fn stream_response(
    rt: &mut dyn GenerationRuntime,
    reference: &ModelRef,
    messages: &[Message],
    options: &ConversationStreamOptions,
    attempt: f64,
) -> Result<(AssistantMessage, Value), ThrownValue> {
    let fixture = rt.stream_simple(reference, messages, options)?;
    let mut changes = PartialChanges::new();
    let conversation_id = rt.conversation_id();
    let mut flushed = false;
    for event in &fixture.events {
        if event.event_type == "done" || event.event_type == "error" {
            continue;
        }
        let Some(partial) = &event.partial else { continue };
        let content_empty = partial
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::is_empty)
            .unwrap_or(false);
        if content_empty {
            continue;
        }
        if let Some(observed) = wire_partial_event(event) {
            changes.observe(observed);
        }
        if !flushed {
            flushed = true;
            flush_partial(rt, &mut changes, partial.clone(), attempt, conversation_id)?;
        }
    }
    let usage_raw = fixture.result.get("usage").cloned().unwrap_or(Value::Null);
    let message: AssistantMessage =
        serde_json::from_value(fixture.result).map_err(|_| plain_error(invalid_driver_stream()))?;
    Ok((message, usage_raw))
}

fn invalid_driver_stream() -> String {
    "invalid input for harness.ops".to_string()
}

fn flush_partial(
    rt: &mut dyn GenerationRuntime,
    changes: &mut PartialChanges,
    partial: Value,
    attempt: f64,
    conversation_id: ConversationId,
) -> Result<(), ThrownValue> {
    let mut message = partial.clone();
    let taken = changes.take(&mut message);
    let result = rt.commit_progress(&mut |tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(tx, conversation_id)?;
        let generation = live.read_value(&[seg("generation")]).map_err(thrown)?;
        if !matches!(generation, Some(Value::Object(_))) {
            live.set(&[seg("generation")], json!({"attempt": attempt})).map_err(thrown)?;
        }
        // changes.commit(live.generation, message, taken) — sub-draft
        // `pi.live.generation` (prefix `["generation"]`).
        changes.commit_at(&live, &[seg("generation")], &mut message, &taken)?;
        Ok(None)
    });
    if let Err(error) = result {
        changes.restore(&taken);
        if !rt.signal_aborted() {
            rt.report(&error, None);
        }
    }
    Ok(())
}

fn wire_partial_event(event: &StreamEventWire) -> Option<PartialEvent> {
    let index = event.content_index?;
    let delta = || event.delta.clone().unwrap_or_default();
    match event.event_type.as_str() {
        "text_delta" => Some(PartialEvent::TextDelta { content_index: index, delta: delta() }),
        "thinking_delta" => Some(PartialEvent::ThinkingDelta { content_index: index, delta: delta() }),
        "toolcall_start" => Some(PartialEvent::ToolcallStart { content_index: index }),
        "toolcall_delta" => Some(PartialEvent::ToolcallDelta { content_index: index, delta: delta() }),
        "text_end" => Some(PartialEvent::TextEnd { content_index: index }),
        "thinking_end" => Some(PartialEvent::ThinkingEnd { content_index: index }),
        "toolcall_end" => Some(PartialEvent::ToolcallEnd { content_index: index }),
        _ => None,
    }
}

fn classify(
    rt: &mut dyn GenerationRuntime,
    request: &GenerationRequest,
    message: &AssistantMessage,
    usage_raw: &Value,
) -> Result<(), ThrownValue> {
    rt.throw_if_aborted()?;
    let conversation_id = rt.conversation_id();
    let mut message = message.clone();
    if let Some(level) = &request.thinking_level {
        message.thinking_level = pi_ai::types::ModelThinkingLevel::from_name(level);
    }
    if message.stop_reason == StopReason::Deferred {
        if let Some(deferred) = &message.deferred {
            let handle = serde_json::to_value(deferred).map_err(|_| plain_error("deferred is not serializable"))?;
            // `Math.max(now + (handle.pollAfterMs ?? 5000),
            // request.pollAt === undefined ? -Infinity : request.pollAt + 1)`
            let with_default = poll_after_ms(&handle);
            let sum = js_plus_number(rt.now(), &with_default);
            let other = match request.poll_at {
                None => Value::from(f64::NEG_INFINITY),
                Some(poll_at) => js_plus_number(poll_at, &json!(1.0)),
            };
            let poll_at = js_max_wire(&sum, &other);
            let poll_at_wire = json!(poll_at);
            let compacted = request.compacted.clone();
            let reference = request.model.clone();
            let thinking_level = request.thinking_level.clone();
            let cutoff = request.cutoff;
            let attempt = request.attempt;
            rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
                let live = rt_live_doc(tx, conversation_id)?;
                live.set(
                    &[seg("generation")],
                    json!({"attempt": attempt, "deferred": {"pollAt": poll_at}}),
                )
                .map_err(thrown)?;
                Ok(Some(GenerationNext::Sleeping {
                    checkpoint: GenerationCheckpoint::Poll {
                        attempt,
                        compacted,
                        model: reference.clone(),
                        thinking_level: thinking_level.clone(),
                        cutoff,
                        handle: handle.clone(),
                        poll_at: poll_at_wire.as_f64().unwrap_or(f64::NAN),
                    },
                    until: poll_at_wire.as_f64().unwrap_or(f64::NAN),
                }))
            })?;
            return Ok(());
        }
    }
    rt.each_after_response(&message)?;
    let calls: Vec<ToolCall> = message
        .content
        .iter()
        .filter_map(|block| block.as_tool_call().cloned())
        .collect();
    if message.stop_reason == StopReason::ToolUse && !calls.is_empty() {
        return start_tool_round(rt, request, &message, &calls, usage_raw);
    }
    if message.stop_reason == StopReason::Stop
        || message.stop_reason == StopReason::Length
        || message.stop_reason == StopReason::ToolUse
    {
        return answer(rt, request, &message, usage_raw);
    }
    let settings = rt.settings().clone();
    let overflow = message.stop_reason == StopReason::Error && is_context_overflow(&message, None);
    let compaction = compaction_policy_of(&settings.compaction, &request.model);
    if overflow && request.compacted.is_absent() && js_opt_truthy(&compaction.enabled) {
        let view = rt.context(Some(request.cutoff))?;
        if select_cut(&view, compaction.keep_recent_tokens.to_js_number())?.is_some() {
            let text = message.error_message.clone().unwrap_or_else(|| "Context overflow".to_string());
            let attempt = request.attempt;
            let task_id = rt.task_id();
            let overflow_text = text;
            let usage_for_commit = usage_raw.clone();
            rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
                let live = rt_live_doc(tx, conversation_id)?;
                append_assistant(tx, conversation_id, &message, &usage_for_commit)?;
                live.delete(&[seg("generation")]).map_err(thrown)?;
                let child = create_compaction(
                    tx,
                    conversation_id,
                    &CompactionInput { reason: "overflow".to_string(), instructions: None },
                    Some(task_id),
                )?;
                Ok(Some(GenerationNext::Waiting {
                    checkpoint: GenerationCheckpoint::Prepare {
                        attempt,
                        compacted: JsOpt::Val(child),
                        overflow: JsOpt::Val(overflow_text.clone()),
                        threshold: JsOpt::Absent,
                    },
                    on: vec![child],
                    policy: JoinPolicy::AllSettled,
                }))
            })?;
            return Ok(());
        }
    }
    let policy = settings.retry.clone();
    let retry = message.stop_reason == StopReason::Error
        && !overflow
        && is_retryable_assistant_error(&message)
        && crate::harness::compaction::retry_enabled(&policy)
        && request.attempt <= policy.max_retries.to_js_number();
    let until = if retry { rt.now() + retry_delay_ms(&policy, request.attempt) } else { 0.0 };
    let compacted = request.compacted.clone();
    let attempt = request.attempt;
    let task_id = rt.task_id();
    let now = rt.now();
    let message_for_commit = message.clone();
    let usage_for_commit = usage_raw.clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let failure = if retry {
            None
        } else {
            Some(prepare_failure(tx, &settings.after_failed_run, &settings.queue_modes, conversation_id)?)
        };
        let live = rt_live_doc(tx, conversation_id)?;
        append_assistant(tx, conversation_id, &message_for_commit, &usage_for_commit)?;
        match failure {
            None => {
                let error_text = message_for_commit.error_message.clone().unwrap_or_default();
                live.set(
                    &[seg("generation")],
                    json!({"attempt": attempt, "retry": {"at": until, "error": error_text}}),
                )
                .map_err(thrown)?;
                Ok(Some(GenerationNext::Sleeping {
                    checkpoint: GenerationCheckpoint::Retry { attempt, compacted, until },
                    until,
                }))
            }
            Some(failure) => {
                let text = message_for_commit.error_message.clone().unwrap_or_else(|| {
                    format!("Model response ended with stop reason {}", message_for_commit.stop_reason.as_str())
                });
                end_failed_run(
                    tx,
                    &live,
                    task_id,
                    conversation_id,
                    &failure,
                    SubmissionSettlement::Unanswered { reason: "model_error".to_string(), detail: Some(json!(text)) },
                    now,
                )?;
                Ok(Some(GenerationNext::Terminal {
                    outcome: crate::types::TaskOutcome::Failed {
                        error: crate::types::TaskOutcomeError {
                            message: text,
                            detail: Some(Some(json!({"reason": "model_error"}))),
                        },
                        result: Default::default(),
                    },
                }))
            }
        }
    })
}

fn answer(
    rt: &mut dyn GenerationRuntime,
    _request: &GenerationRequest,
    message: &AssistantMessage,
    usage_raw: &Value,
) -> Result<(), ThrownValue> {
    let mut continuation: Option<Value> = None;
    for decided in rt.each_on_yield(message)? {
        if continuation.is_none() {
            continuation = decided;
        }
    }
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let now = rt.now();
    let settings = rt.settings().clone();
    let message = message.clone();
    let usage_for_commit = usage_raw.clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let boundary = prepare_boundary(tx, conversation_id, settings.queue_modes)?;
        let live = rt_live_doc(tx, conversation_id)?;
        let entry = append_assistant(tx, conversation_id, &message, &usage_for_commit)?;
        let result = GenerationNext::Terminal {
            outcome: crate::types::TaskOutcome::Completed { result: json!({"entryId": entry.id}) },
        };
        let mut boundary = boundary;
        let applied = apply_boundary(tx, &mut boundary, BoundaryAt::Final, now)?;
        if let Some(continuation) = &continuation {
            if applied.users.is_empty() && !applied.reset {
                let user_message = json!({"role": "user", "content": continuation, "timestamp": now});
                let user = serde_json::from_value::<Message>(user_message)
                    .map_err(|_| plain_error("invalid continuation state"))?;
                tx.append_entry(
                    conversation_id,
                    EntryDraft {
                        kind: "pi.user".to_string(),
                        model: Some(vec![user]),
                        data: None,
                        edits: None,
                        head: None,
                    },
                )?;
                let successor = create_generation(tx, conversation_id, None)?;
                hand_over(&live, task_id, successor)?;
                live.delete(&[seg("generation")]).map_err(thrown)?;
                return Ok(Some(result));
            }
        }
        end_run(tx, &live, task_id, SubmissionSettlement::Done { answer: entry.id })?;
        if !applied.users.is_empty() {
            start_run(tx, conversation_id, &live, &applied.users)?;
        }
        Ok(Some(result))
    })
}

fn start_tool_round(
    rt: &mut dyn GenerationRuntime,
    request: &GenerationRequest,
    message: &AssistantMessage,
    calls: &[ToolCall],
    usage_raw: &Value,
) -> Result<(), ThrownValue> {
    let conversation_id = rt.conversation_id();
    let messages = match &request.messages {
        Some(messages) => messages.clone(),
        None => rt.context(Some(request.cutoff))?.messages,
    };
    // offered = Set(getCurrentTools(messages).map(tool => tool.name))
    let current_tools = pi_ai::transcript::get_current_tools(&messages);
    let offered: Vec<String> = current_tools.iter().map(|tool| tool.name.clone()).collect();
    let agent = rt.agent()?;
    let tools = agent.tools.clone();
    let sequential = rt.settings().tool_execution.as_deref() == Some("sequential")
        || calls.iter().any(|call| {
            let call_name = call.name.as_ref().and_then(Value::as_str);
            let offered_hit = call_name.is_some_and(|name| offered.iter().any(|offered_name| offered_name == name));
            offered_hit
                && tools
                    .iter()
                    .find(|tool| Some(tool.name.as_str()) == call_name)
                    .and_then(|tool| tool.execution_mode.as_deref())
                    == Some("sequential")
        });
    let runtime_task_id = rt.task_id();
    let now = rt.now();
    let message = message.clone();
    let usage_for_commit = usage_raw.clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let live = rt_live_doc(tx, conversation_id)?;
        let entry = append_assistant(tx, conversation_id, &message, &usage_for_commit)?;
        let mut slots: Vec<Value> = Vec::new();
        let mut started: Vec<TaskId> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        for call in calls {
            let call_name = call.name.as_ref().and_then(Value::as_str);
            let offered_hit = call_name.is_some_and(|name| offered.iter().any(|offered_name| offered_name == name));
            if !offered_hit {
                // `Tool ${call.name} is not available` — ToString JS.
                let unavailable = harness_error(
                    "tool_unavailable",
                    &format!("Tool {} is not available", js_tool_call_name_display(call)),
                );
                let result = append_tool_result(tx, conversation_id, call, &unavailable, now)?;
                slots.push(tool_slot(call, json!({"callId": call.id, "status": "done", "entry": result.id})));
                continue;
            }
            if sequential && !started.is_empty() {
                pending.push(call.id.clone());
                slots.push(tool_slot(call, json!({"callId": call.id, "status": "pending"})));
                continue;
            }
            let task_id = create_tool_task(tx, conversation_id, runtime_task_id, entry.id, &call.id)?;
            started.push(task_id);
            slots.push(tool_slot(call, json!({"callId": call.id, "taskId": task_id, "status": "pending"})));
        }
        live.delete(&[seg("generation")]).map_err(thrown)?;
        live.set(&[seg("tools")], Value::Array(slots)).map_err(thrown)?;
        Ok(Some(GenerationNext::Waiting {
            checkpoint: GenerationCheckpoint::Tools { assistant: entry.id, tools: started.clone(), pending },
            on: started,
            policy: JoinPolicy::AllSettled,
        }))
    })
}

fn finish_tool_round(
    rt: &mut dyn GenerationRuntime,
    assistant: EntryId,
    tools: &[TaskId],
) -> Result<(), ThrownValue> {
    let mut controls: Vec<(Value, Option<Value>)> = Vec::new();
    let ids: Vec<Value> = tools.iter().map(|id| json!(id)).collect();
    let outcomes = rt.outcomes(&ids)?;
    // tools.forEach((id, index) => { const outcome = outcomes[index]!; ... })
    for (id, outcome) in tools.iter().zip(outcomes.iter()) {
        let control = if outcome.status == "completed" {
            let result = outcome.result.as_ref();
            match result {
                Some(result) if result.get("kind").and_then(Value::as_str) != Some("nested") => {
                    Some(result.get("control").cloned())
                }
                _ => Some(None),
            }
        } else {
            Some(None)
        };
        let control = control.unwrap_or(None);
        match controls.iter_mut().find(|(existing, _)| existing == id) {
            Some(slot) => slot.1 = control,
            None => controls.push((json!(id), control)),
        }
    }
    let slots = rt
        .snapshot_live()?
        .and_then(|snapshot| snapshot.get("tools").cloned())
        .filter(|tools| !tools.is_null())
        .and_then(|tools| tools.as_array().cloned())
        .unwrap_or_default();
    let results: Vec<Value> = slots
        .iter()
        .filter_map(|slot| slot.get("entry").cloned())
        .collect();
    rt.each_after_tools(assistant, &results)?;
    let terminate = !slots.is_empty()
        && slots.iter().all(|slot| {
            // `slot.taskId !== undefined && controls.get(slot.taskId)?.terminate === true`
            match slot.get("taskId") {
                None => false,
                Some(task_id) => match lookup_control(&controls, task_id) {
                    Some(Some(control)) => control.get("terminate") == Some(&Value::Bool(true)),
                    // control undefined/null → `?.` → undefined → false.
                    _ => false,
                },
            }
        });
    let added: Vec<Value> = flatten_added(&controls);
    let handoff = controls.iter().rev().find_map(|(_, control)| match control {
        Some(control) if !control.is_null() => control.get("handoff").cloned(),
        _ => None,
    });
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let now = rt.now();
    let settings = rt.settings().clone();
    rt.commit(&mut move |tx: &mut Transaction, _current: &RunningGeneration| {
        let mut boundary = prepare_boundary(tx, conversation_id, settings.queue_modes)?;
        if !added.is_empty() {
            let names: Vec<String> = added.iter().map(js_value_to_string).collect();
            add_tools(tx, conversation_id, &names)?;
        }
        let live = rt_live_doc(tx, conversation_id)?;
        if let Some(handoff) = &handoff {
            let reset_message = json!({"role": "user", "content": handoff, "timestamp": now});
            let user = serde_json::from_value::<Message>(reset_message)
                .map_err(|_| plain_error("invalid handoff state"))?;
            let entry = tx.append_entry(
                conversation_id,
                EntryDraft {
                    kind: "pi.reset".to_string(),
                    model: Some(vec![user]),
                    data: None,
                    edits: None,
                    head: Some(EntryDraftHead::Self_),
                },
            )?;
            boundary.head = Some(entry.id);
        }
        if terminate {
            let applied = apply_boundary(tx, &mut boundary, BoundaryAt::Final, now)?;
            end_run(tx, &live, task_id, SubmissionSettlement::Done { answer: assistant })?;
            if !applied.users.is_empty() {
                start_run(tx, conversation_id, &live, &applied.users)?;
            }
        } else {
            let applied = apply_boundary(tx, &mut boundary, BoundaryAt::PostTools, now)?;
            if applied.reset {
                end_run(tx, &live, task_id, SubmissionSettlement::Unanswered {
                    reason: "reset".to_string(),
                    detail: None,
                })?;
                if !applied.users.is_empty() {
                    start_run(tx, conversation_id, &live, &applied.users)?;
                }
            } else {
                live.delete(&[seg("tools")]).map_err(thrown)?;
                live.delete(&[seg("nestedTools")]).map_err(thrown)?;
                // `if (live.run?.taskId === runtime.taskId) live.run.inputs.push(...users)`
                let run = live.read_value(&[seg("run")]).map_err(thrown)?;
                let run_matches = run
                    .as_ref()
                    .and_then(|run| run.get("taskId"))
                    .and_then(Value::as_f64)
                    == Some(task_id);
                if run_matches {
                    let users: Vec<Value> = applied.users.iter().map(|id| json!(id)).collect();
                    live.array_push(&[seg("run"), seg("inputs")], users).map_err(thrown)?;
                }
                let successor = create_generation(tx, conversation_id, None)?;
                hand_over(&live, task_id, successor)?;
            }
        }
        Ok(Some(GenerationNext::Terminal {
            outcome: crate::types::TaskOutcome::Completed { result: json!({"entryId": assistant}) },
        }))
    })
}

fn lookup_control<'a>(controls: &'a [(Value, Option<Value>)], id: &Value) -> Option<&'a Option<Value>> {
    controls.iter().find(|(existing, _)| existing == id).map(|(_, control)| control)
}

fn flatten_added(controls: &[(Value, Option<Value>)]) -> Vec<Value> {
    let mut added: Vec<Value> = Vec::new();
    for (_, control) in controls {
        let Some(value) = control.as_ref().and_then(|control| control.get("addTools")) else {
            continue;
        };
        match value {
            Value::Array(items) => added.extend(items.iter().cloned()),
            Value::String(text) => {
                for character in text.chars() {
                    added.push(json!(character.to_string()));
                }
            }
            Value::Null => {}
            other => added.push(other.clone()),
        }
    }
    added
}

fn append_assistant(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    assistant: &AssistantMessage,
    usage_raw: &Value,
) -> Result<crate::types::EntryRecord, ThrownValue> {
    let key = format!("{}/{}", assistant.provider, assistant.model);
    record_usage(tx, conversation_id, "models", &key, usage_raw)?;
    tx.append_entry(conversation_id, EntryDraft {
        kind: "pi.assistant".to_string(),
        model: Some(vec![Message::Assistant(assistant.clone())]),
        data: None,
        edits: None,
        head: None,
    })
}

fn append_assistant_value(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    message: &Value,
) -> Result<(), ThrownValue> {
    let parsed: Message = serde_json::from_value(message.clone())
        .map_err(|_| plain_error("partial message is not an assistant message"))?;
    let Message::Assistant(assistant) = &parsed else {
        return Err(plain_error("partial message is not an assistant message"));
    };
    let usage_raw = message.get("usage").cloned().unwrap_or(Value::Null);
    append_assistant(tx, conversation_id, assistant, &usage_raw)?;
    Ok(())
}

pub fn hand_over(live: &Rc<Draft>, from: TaskId, to: TaskId) -> Result<(), ThrownValue> {
    let run = live.read_value(&[seg("run")]).map_err(thrown)?;
    let matches = run.as_ref().and_then(|run| run.get("taskId")).and_then(Value::as_f64) == Some(from);
    if matches {
        live.set(&[seg("run"), seg("taskId")], json!(to)).map_err(thrown)?;
    }
    Ok(())
}

pub fn tool_task_ref() -> TaskDefinitionRef {
    TaskDefinitionRef {
        name: "pi.tool".to_string(),
        version: 2.0,
        initial: Rc::new(|_input: &Value| Ok(json!({"phase": "call"}))),
        phases: Rc::new(Vec::new()),
    }
}

pub fn harness_error(code: &str, message: &str) -> Value {
    json!({
        "output": [],
        "isError": true,
        "diagnostics": [{"severity": "error", "code": code, "message": message}],
    })
}

pub fn append_tool_result(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    call: &ToolCall,
    result: &Value,
    timestamp: f64,
) -> Result<crate::types::EntryRecord, ThrownValue> {
    let diagnostics: Vec<Value> = result
        .get("diagnostics")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut content: Vec<Value> = result.get("output").and_then(Value::as_array).cloned().unwrap_or_default();
    if !diagnostics.is_empty() {
        content.push(json!({"type": "text", "text": render_diagnostics(&diagnostics)}));
    }
    let details = result.get("details").cloned();
    let usage = result.get("usage").cloned();
    if let Some(usage) = &usage {
        record_usage(tx, conversation_id, "tools", &js_tool_call_name_display(call), usage)?;
    }
    let mut message = Map::new();
    message.insert("role".to_string(), json!("toolResult"));
    message.insert("toolCallId".to_string(), json!(call.id));
    if let Some(name) = &call.name {
        message.insert("toolName".to_string(), name.clone());
    }
    message.insert("content".to_string(), Value::Array(content));
    if let Some(details) = details {
        if !details.is_null() {
            message.insert("details".to_string(), details);
        }
    }
    if let Some(usage) = usage {
        if !usage.is_null() {
            message.insert("usage".to_string(), usage);
        }
    }
    message.insert("isError".to_string(), json!(result.get("isError").and_then(Value::as_bool).unwrap_or(false)));
    message.insert("timestamp".to_string(), json!(timestamp));
    let message: Message = serde_json::from_value(Value::Object(message))
        .map_err(|_| plain_error("invalid tool result payload"))?;
    tx.append_entry(conversation_id, EntryDraft {
        kind: "pi.tool-result".to_string(),
        model: Some(vec![message]),
        data: Some(json!({"diagnostics": diagnostics})),
        edits: None,
        head: None,
    })
}

pub(crate) fn render_diagnostics(diagnostics: &[Value]) -> String {
    let lines: Vec<String> = diagnostics
        .iter()
        .map(|diagnostic| {
            format!(
                "[{}] {}",
                diagnostic.get("severity").map(js_value_to_string).unwrap_or_else(|| "undefined".to_string()),
                diagnostic.get("message").map(js_value_to_string).unwrap_or_else(|| "undefined".to_string())
            )
        })
        .collect();
    format!("<harness>\n{}\n</harness>", lines.join("\n"))
}

enum OverflowTok {
    /// Literal (case-insensitive).
    Lit(&'static str),
    /// `\d+`.
    DigitPlus,
    /// `[\d,]+`.
    DigitCommaPlus,
    /// `[_ ]`.
    UnderscoreSpace,
    AnyStar,
    /// `\s*`.
    SpaceStar,
    Space,
    WordSpacePlus,
    ColonOpt,
    ApostropheOpt,
    SOpt,
    Opt(&'static [&'static [OverflowTok]]),
    Alt(&'static [&'static [OverflowTok]]),
    Caret,
    Dollar,
}

const OVERFLOW_PATTERNS: &[&[OverflowTok]] = &[
    &[OverflowTok::Lit("prompt "), OverflowTok::Opt(&[&[OverflowTok::Lit("is ")]]), OverflowTok::Lit("too long")],
    &[OverflowTok::Lit("prompt exceeds max length")],
    &[OverflowTok::Lit("request_too_large")],
    &[OverflowTok::Lit("input is too long for requested model")],
    &[OverflowTok::Lit("exceeds the context window")],
    &[
        OverflowTok::Lit("exceeds "),
        OverflowTok::Opt(&[&[OverflowTok::Lit("the ")]]),
        OverflowTok::Opt(&[&[OverflowTok::Lit("model"), OverflowTok::ApostropheOpt, OverflowTok::Lit("s ")]]),
        OverflowTok::Lit("maximum context length"),
        OverflowTok::Opt(&[
            &[OverflowTok::Lit(" of "), OverflowTok::DigitCommaPlus, OverflowTok::Lit("token"), OverflowTok::SOpt],
            &[OverflowTok::SpaceStar, OverflowTok::Lit("("), OverflowTok::DigitCommaPlus, OverflowTok::Lit(")")],
        ]),
    ],
    &[OverflowTok::Lit("input token count"), OverflowTok::AnyStar, OverflowTok::Lit("exceeds the maximum")],
    &[OverflowTok::Lit("maximum prompt length is "), OverflowTok::DigitPlus],
    &[OverflowTok::Lit("reduce the length of the messages")],
    &[OverflowTok::Lit("maximum context length is "), OverflowTok::DigitPlus, OverflowTok::Lit(" tokens")],
    &[
        OverflowTok::Lit("exceeds "),
        OverflowTok::Opt(&[&[OverflowTok::Lit("the ")]]),
        OverflowTok::Lit("maximum allowed input length of "),
        OverflowTok::DigitCommaPlus,
        OverflowTok::Lit("token"),
        OverflowTok::ColonOpt,
    ],
    &[
        OverflowTok::Lit("input ("),
        OverflowTok::DigitPlus,
        OverflowTok::Lit(" tokens) is longer than the model"),
        OverflowTok::ColonOpt,
        OverflowTok::Lit("s context length ("),
        OverflowTok::DigitPlus,
        OverflowTok::Lit(" tokens)"),
    ],
    &[OverflowTok::Lit("exceeds the limit of "), OverflowTok::DigitPlus],
    &[OverflowTok::Lit("exceeds the available context size")],
    &[OverflowTok::Lit("greater than the context length")],
    &[OverflowTok::Lit("context window exceeds limit")],
    &[OverflowTok::Lit("exceeded model token limit")],
    &[
        OverflowTok::Lit("too large for model with "),
        OverflowTok::DigitPlus,
        OverflowTok::Lit(" maximum context length"),
    ],
    &[
        OverflowTok::Lit("prompt has "),
        OverflowTok::DigitCommaPlus,
        OverflowTok::Lit("token"),
        OverflowTok::ColonOpt,
        OverflowTok::Lit(", but the configured context size is "),
        OverflowTok::DigitCommaPlus,
        OverflowTok::Lit("token"),
        OverflowTok::ColonOpt,
    ],
    &[OverflowTok::Lit("model_context_window_exceeded")],
    &[
        OverflowTok::Lit("prompt too long; exceeded "),
        OverflowTok::Opt(&[&[OverflowTok::Lit("max ")]]),
        OverflowTok::Lit("context length"),
    ],
    &[OverflowTok::Lit("range of input length should be")],
    &[OverflowTok::Lit("context"), OverflowTok::UnderscoreSpace, OverflowTok::Lit("length"), OverflowTok::UnderscoreSpace, OverflowTok::Lit("exceeded")],
    &[OverflowTok::Lit("too many tokens")],
    &[OverflowTok::Lit("token limit exceeded")],
    &[
        OverflowTok::Caret,
        OverflowTok::Alt(&[
            &[
                OverflowTok::WordSpacePlus,
                OverflowTok::Lit(" API error (413):"),
            ],
            &[OverflowTok::Lit("413"), OverflowTok::Alt(&[&[OverflowTok::Space], &[OverflowTok::Lit(":")], &[OverflowTok::Dollar]])],
        ]),
    ],
];

/// CEREBRAS_BODYLESS_OVERFLOW_PATTERN.
const CEREBRAS_BODYLESS: &[OverflowTok] = &[
    OverflowTok::Caret,
    OverflowTok::Lit("4"),
    OverflowTok::Opt(&[&[OverflowTok::Lit("00")], &[OverflowTok::Lit("13")]]),
    OverflowTok::SpaceStar,
    OverflowTok::Opt(&[&[OverflowTok::Lit("status code"), OverflowTok::SpaceStar]]),
    OverflowTok::SpaceStar,
    OverflowTok::Lit("(no body)"),
];

const NON_OVERFLOW_PATTERNS: &[&[OverflowTok]] = &[
    &[
        OverflowTok::Caret,
        OverflowTok::Alt(&[&[OverflowTok::Lit("Throttling error")], &[OverflowTok::Lit("Service unavailable")]]),
        OverflowTok::Lit(":"),
    ],
    &[OverflowTok::Lit("rate limit")],
    &[OverflowTok::Lit("too many requests")],
];

fn overflow_char_eq(a: char, b: char) -> bool {
    a == b || a.to_ascii_lowercase() == b.to_ascii_lowercase()
}

fn overflow_lit_matches(literal: &str, text: &[char], pos: usize) -> bool {
    let mut index = pos;
    for lit in literal.chars() {
        match text.get(index) {
            Some(actual) if overflow_char_eq(*actual, lit) => index += 1,
            _ => return false,
        }
    }
    true
}

fn overflow_is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn overflow_match(tokens: &[OverflowTok], text: &[char], pos: usize, out: &mut Vec<usize>) {
    let Some((head, rest)) = tokens.split_first() else {
        out.push(pos);
        return;
    };
    match head {
        OverflowTok::Lit(literal) => {
            if overflow_lit_matches(literal, text, pos) {
                overflow_match(rest, text, pos + literal.chars().count(), out);
            }
        }
        OverflowTok::DigitPlus => {
            let mut end = pos;
            while matches!(text.get(end), Some(c) if c.is_ascii_digit()) {
                end += 1;
            }
            if end > pos {
                overflow_match(rest, text, end, out);
            }
        }
        OverflowTok::DigitCommaPlus => {
            let mut end = pos;
            while matches!(text.get(end), Some(c) if c.is_ascii_digit() || *c == ',') {
                end += 1;
            }
            if end > pos {
                overflow_match(rest, text, end, out);
            }
        }
        OverflowTok::UnderscoreSpace => {
            if matches!(text.get(pos), Some(c) if *c == '_' || *c == ' ') {
                overflow_match(rest, text, pos + 1, out);
            }
        }
        OverflowTok::AnyStar => {
            let mut end = pos;
            while matches!(text.get(end), Some(c) if !pi_ai::jssemantics::is_line_terminator(*c)) {
                end += 1;
            }
            loop {
                overflow_match(rest, text, end, out);
                if end == pos {
                    break;
                }
                end -= 1;
            }
        }
        OverflowTok::SpaceStar => {
            let mut end = pos;
            while matches!(text.get(end), Some(c) if pi_ai::jssemantics::is_js_ws(*c)) {
                end += 1;
            }
            loop {
                overflow_match(rest, text, end, out);
                if end == pos {
                    break;
                }
                end -= 1;
            }
        }
        OverflowTok::Space => {
            if matches!(text.get(pos), Some(c) if pi_ai::jssemantics::is_js_ws(*c)) {
                overflow_match(rest, text, pos + 1, out);
            }
        }
        OverflowTok::WordSpacePlus => {
            let mut end = pos;
            while matches!(text.get(end), Some(c) if overflow_is_word(*c) || *c == ' ' || *c == '-') {
                end += 1;
            }
            while end > pos {
                overflow_match(rest, text, end, out);
                end -= 1;
            }
        }
        OverflowTok::ColonOpt => {
            if text.get(pos) == Some(&':') {
                overflow_match(rest, text, pos + 1, out);
            }
            overflow_match(rest, text, pos, out);
        }
        OverflowTok::SOpt => {
            if text.get(pos) == Some(&'s') {
                overflow_match(rest, text, pos + 1, out);
            }
            overflow_match(rest, text, pos, out);
        }
        OverflowTok::ApostropheOpt => {
            if text.get(pos) == Some(&'\'') {
                overflow_match(rest, text, pos + 1, out);
            }
            overflow_match(rest, text, pos, out);
        }
        OverflowTok::Opt(alternatives) => {
            let mut ends = Vec::new();
            for alternative in alternatives.iter() {
                overflow_match(alternative, text, pos, &mut ends);
            }
            for end in ends {
                overflow_match(rest, text, end, out);
            }
            overflow_match(rest, text, pos, out);
        }
        OverflowTok::Alt(alternatives) => {
            for alternative in alternatives.iter() {
                overflow_match(alternative, text, pos, out);
            }
        }
        OverflowTok::Caret => {
            if pos == 0 {
                overflow_match(rest, text, pos, out);
            }
        }
        OverflowTok::Dollar => {
            if pos == text.len() {
                overflow_match(rest, text, pos, out);
            }
        }
    }
}

fn overflow_pattern_matches(tokens: &[OverflowTok], text: &[char]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let mut out = Vec::new();
    for start in 0..=text.len() {
        out.clear();
        overflow_match(tokens, text, start, &mut out);
        if out.iter().any(|end| *end <= text.len()) {
            return true;
        }
    }
    false
}

fn overflow_any(patterns: &[&[OverflowTok]], text: &[char]) -> bool {
    patterns.iter().any(|tokens| overflow_pattern_matches(tokens, text))
}

pub fn is_context_overflow(message: &AssistantMessage, _context_window: Option<f64>) -> bool {
    if message.stop_reason == StopReason::Error {
        let Some(error_message) = message.error_message.as_deref() else { return false };
        if error_message.is_empty() {
            return false;
        }
        let text: Vec<char> = error_message.chars().collect();
        if overflow_any(NON_OVERFLOW_PATTERNS, &text) {
            return false;
        }
        if overflow_any(OVERFLOW_PATTERNS, &text) {
            return true;
        }
        if message.provider == "cerebras" && overflow_pattern_matches(CEREBRAS_BODYLESS, &text) {
            return true;
        }
    }
    false
}

fn request_checkpoint(request: &GenerationRequest, stream_options: &ConversationStreamOptions) -> GenerationCheckpoint {
    GenerationCheckpoint::Request {
        attempt: request.attempt,
        compacted: request.compacted.clone(),
        model: request.model.clone(),
        thinking_level: request.thinking_level.clone(),
        stream_options: stream_options.clone(),
        cutoff: request.cutoff,
    }
}

fn compaction_policy_of(settings: &CompactionSettings, model: &ModelRef) -> CompactionPolicy {
    crate::harness::compaction::compaction_policy(settings, model)
}

fn compacted_wire(compacted: &JsOpt<f64>) -> Value {
    match compacted {
        JsOpt::Val(value) => json!(value),
        JsOpt::Null => Value::Null,
        JsOpt::Absent => Value::Null,
    }
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn build_prompt_sections(specs: &[SectionSpec]) -> Vec<PromptSection> {
    specs
        .iter()
        .map(|spec| {
            let body = spec.body.clone();
            PromptSection {
                key: spec.key.clone(),
                tag: spec.tag,
                render: Rc::new(move |_context: &Context| match &body {
                    SectionBody::Text(text) => Ok(Some(text.clone())),
                    SectionBody::Throw { name, message } => Err(ThrownValue::Error(JsError {
                        name: name.clone(),
                        message: message.clone(),
                    })),
                }),
            }
        })
        .collect()
}

fn rt_live_doc(tx: &mut Transaction, conversation_id: ConversationId) -> Result<Rc<Draft>, ThrownValue> {
    tx.doc(&live_doc(), Some(conversation_id), None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkpoint_round_trip_five_variants() {
        // request
        let request = json!({
            "phase": "request", "attempt": 1.0,
            "model": {"provider": "p", "modelId": "m"},
            "thinkingLevel": "off", "streamOptions": {"maxTokens": 90}, "cutoff": 5.0
        });
        let parsed: GenerationCheckpoint = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), request);
        let with_compacted = json!({
            "phase": "request", "attempt": 2.0, "compacted": 7.0,
            "model": {"provider": "p", "modelId": "m"},
            "thinkingLevel": "off", "streamOptions": {}, "cutoff": 9.0
        });
        let parsed: GenerationCheckpoint = serde_json::from_value(with_compacted.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), with_compacted);
        // retry
        let retry = json!({"phase": "retry", "attempt": 3.0, "until": 1500.0});
        let parsed: GenerationCheckpoint = serde_json::from_value(retry.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), retry);
        let poll = json!({
            "phase": "poll", "attempt": 1.0,
            "model": {"provider": "p", "modelId": "m"}, "cutoff": 4.0,
            "handle": {"provider": "p", "modelId": "m", "api": "a", "id": "tok"},
            "pollAt": 6000.0
        });
        let parsed: GenerationCheckpoint = serde_json::from_value(poll.clone()).unwrap();
        let GenerationCheckpoint::Poll { thinking_level, .. } = &parsed else { panic!("poll") };
        assert!(thinking_level.is_none());
        assert_eq!(serde_json::to_value(&parsed).unwrap(), poll);
        // tools
        let tools = json!({"phase": "tools", "assistant": 5.0, "tools": [8.0], "pending": ["c2"]});
        let parsed: GenerationCheckpoint = serde_json::from_value(tools.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), tools);
        let prepare = json!({"phase": "prepare", "attempt": 1.0, "compacted": 3.0, "threshold": true});
        let parsed: GenerationCheckpoint = serde_json::from_value(prepare.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), prepare);
    }

    #[test]
    fn checkpoint_null_and_absent_number() {
        let checkpoint: GenerationCheckpoint =
            serde_json::from_value(json!({"phase": "retry", "attempt": null, "until": null})).unwrap();
        let GenerationCheckpoint::Retry { attempt, until, .. } = checkpoint else { panic!("retry") };
        assert!(attempt.is_nan());
        assert!(until.is_nan());
        let checkpoint: GenerationCheckpoint =
            serde_json::from_value(json!({"phase": "retry", "attempt": 2.0})).unwrap();
        let GenerationCheckpoint::Retry { until, .. } = checkpoint else { panic!("retry") };
        assert!(until.is_nan());
        // pollAt null → NaN.
        let checkpoint: GenerationCheckpoint = serde_json::from_value(json!({
            "phase": "poll", "attempt": 1.0, "model": {"provider": "p", "modelId": "m"},
            "cutoff": 3.0, "handle": {}, "pollAt": null
        }))
        .unwrap();
        let GenerationCheckpoint::Poll { poll_at, .. } = checkpoint else { panic!("poll") };
        assert!(poll_at.is_nan());
        let written = serde_json::to_value(&GenerationCheckpoint::Retry {
            attempt: f64::NAN,
            compacted: JsOpt::Absent,
            until: f64::NAN,
        })
        .unwrap();
        assert_eq!(written["until"], Value::Null);
        let checkpoint: GenerationCheckpoint = serde_json::from_value(json!({
            "phase": "prepare", "attempt": 1.0, "compacted": null
        }))
        .unwrap();
        let GenerationCheckpoint::Prepare { compacted, .. } = checkpoint else { panic!("prepare") };
        assert_eq!(compacted, JsOpt::Null);
    }

    #[test]
    fn threshold_compaction_matrix() {
        let entry = |id: f64| crate::types::EntryRecord {
            id,
            conversation_id: 1.0,
            kind: "pi.user".to_string(),
            model: None,
            data: None,
            edits: None,
            head: None,
            by_task_id: None,
        };
        let user = || serde_json::from_value::<Message>(json!({
            "role": "user", "content": "abcdefghij", "timestamp": 1.0
        }))
        .unwrap();
        let view = crate::harness::compaction::ContextView {
            head: None,
            entries: vec![entry(1.0), entry(2.0)],
            contributions: vec![vec![user()], vec![user()]],
            messages: vec![user(), user()],
        };
        let planned: Vec<EntryDraft> = Vec::new();
        let policy = |enabled: Value, reserve: Value, keep: Value, background: Value| CompactionPolicy {
            enabled: JsOpt::Val(enabled),
            reserve_tokens: JsOpt::Val(reserve),
            keep_recent_tokens: JsOpt::Val(keep),
            background_tokens: JsOpt::Val(background),
        };
        assert_eq!(
            threshold_compaction(&view, &planned, &JsOpt::Val(json!(1000.0)), &policy(json!(true), json!(995.0), json!(2.0), json!(0.0))).unwrap(),
            Some("blocking")
        );
        assert_eq!(
            threshold_compaction(&view, &planned, &JsOpt::Val(json!(1000.0)), &policy(json!(true), json!(990.0), json!(2.0), json!(95.0))).unwrap(),
            Some("background")
        );
        // Disabled.
        assert_eq!(
            threshold_compaction(&view, &planned, &JsOpt::Val(json!(1000.0)), &policy(json!(false), json!(995.0), json!(2.0), json!(0.0))).unwrap(),
            None
        );
        // contextWindow <= 0 → undefined.
        assert_eq!(
            threshold_compaction(&view, &planned, &JsOpt::Val(json!(0.0)), &policy(json!(true), json!(995.0), json!(2.0), json!(0.0))).unwrap(),
            None
        );
        assert_eq!(
            threshold_compaction(&view, &planned, &JsOpt::Val(json!("1000")), &policy(json!(5), json!("995"), json!(2.0), json!(0.0))).unwrap(),
            Some("blocking")
        );
    }

    #[test]
    fn compaction_failure_message() {
        assert_eq!(
            compaction_failure(&OutcomeWire {
                status: "failed".into(),
                result: None,
                error: Some(json!({"message": "boom"})),
                reason: None,
            }),
            "Compaction failed: boom"
        );
        assert_eq!(
            compaction_failure(&OutcomeWire {
                status: "orphaned".into(),
                result: None,
                error: None,
                reason: Some("missing_task".into()),
            }),
            "Compaction failed: missing_task"
        );
        assert_eq!(
            compaction_failure(&OutcomeWire { status: "aborted".into(), result: None, error: None, reason: None }),
            "Compaction was aborted"
        );
    }

    #[test]
    fn poll_at_arithmetic_js() {
        assert_eq!(
            js_plus_number(1000.0, &json!("55")),
            Value::String("100055".to_string())
        );
        assert_eq!(js_plus_number(1000.0, &json!(500.0)), json!(1500.0));
        assert_eq!(
            js_max_wire(&json!("10005"), &json!("10001")),
            10005.0
        );
        assert_eq!(js_max_wire(&json!(10500.0), &Value::from(f64::NEG_INFINITY)), 10500.0);
        assert_eq!(js_max_wire(&json!(10500.0), &json!(9000.0 + 1.0)), 10500.0);
        assert_eq!(poll_after_ms(&json!({"pollAfterMs": null})), json!(5000.0));
        assert_eq!(poll_after_ms(&json!({})), json!(5000.0));
        assert_eq!(poll_after_ms(&json!({"pollAfterMs": 120.0})), json!(120.0));
        assert_eq!(DEFAULT_POLL_AFTER_MS, 5000.0);
    }

    #[test]
    fn overflow_pattern_basic_cases() {
        let message = |text: &str, provider: &str| {
            serde_json::from_value::<Message>(json!({
                "role": "assistant", "content": [],
                "api": "a", "provider": provider, "model": "m",
                "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                    "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0,
                    "cacheWrite": 0, "total": 0}},
                "stopReason": "error", "errorMessage": text, "timestamp": 1.0
            }))
            .unwrap()
        };
        let overflow = |text: &str, provider: &str| match message(text, provider) {
            Message::Assistant(assistant) => is_context_overflow(&assistant, None),
            _ => panic!("assistant"),
        };
        assert!(overflow("prompt is too long: 213462 tokens > 200000 maximum", "anthropic"));
        assert!(overflow("Your input exceeds the context window of this model", "openai"));
        assert!(overflow("input token count 5 exceeds the maximum 4", "google"));
        assert!(overflow("Requested token count exceeds the model's maximum context length of 131072 tokens", "litellm"));
        assert!(overflow("413 {\"error\":{\"type\":\"request_too_large\"}}", "anthropic"));
        assert!(overflow("400 (no body)", "cerebras"));
        assert!(overflow("github-copilot API error (413): boom", "copilot"));
        assert!(overflow("maximum prompt length is 131072", "xai"));
        assert!(overflow("prompt too long; exceeded max context length", "ollama"));
        assert!(overflow("model_context_window_exceeded", "zai"));
        assert!(!overflow("rate limit exceeded", "x"));
        assert!(!overflow("Throttling error: Too many tokens, wait", "bedrock"));
        assert!(!overflow("quota exceeded", "x"));
        assert!(!overflow("boom", "x"));
    }

    #[test]
    fn harness_error_and_append_tool_result_shape() {
        let error = harness_error("tool_unavailable", "Tool f is not available");
        assert_eq!(error["isError"], json!(true));
        assert_eq!(error["diagnostics"][0]["code"], json!("tool_unavailable"));
        assert_eq!(render_diagnostics(error["diagnostics"].as_array().unwrap()), "<harness>\n[error] Tool f is not available\n</harness>");
    }

    #[test]
    fn tool_task_ref_equals_builtin() {
        let reference = tool_task_ref();
        let builtin = crate::harness::registry::builtin_tasks()
            .into_iter()
            .find(|task| task.definition.name == "pi.tool")
            .expect("pi.tool builtin");
        assert_eq!(reference.name, builtin.definition.name);
        assert_eq!(reference.version, builtin.definition.version);
        assert_eq!((reference.initial)(&json!({})).unwrap(), (builtin.definition.initial)(&json!({})).unwrap());
    }

    #[test]
    fn section_extension_last_wins() {
        use crate::harness::agent::SectionExtensionInfo;
        let extensions = vec![
            SectionExtensionInfo { name: "a".into(), section_keys: vec!["s".into()], wrapped_section_keys: vec![] },
            SectionExtensionInfo { name: "b".into(), section_keys: vec![], wrapped_section_keys: vec!["s".into()] },
        ];
        assert_eq!(section_extension(&extensions, "s"), Some("b".to_string()));
        assert_eq!(section_extension(&extensions, "t"), None);
    }
}
