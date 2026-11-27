use std::rc::Rc;

use pi_ai::estimate::{calculate_context_tokens, estimate_message_tokens};
use pi_ai::jssemantics::{js_number_to_string, js_trim, utf16_len, utf16_slice, utf16_units, utf16_to_string};
use pi_ai::types::{
    AssistantBlock, AssistantMessage, Message, StopReason, TextOrImage, ToolCall, UserContent,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::{JsError, ThrownValue};
use crate::harness::context::order_tool_results;
use crate::harness::inbox::QueueModes;
use crate::harness::live::{add_compaction_status, live_doc};
use crate::session::transaction::{TaskCreationOptions, TaskDefinitionRef, Transaction};
use crate::types::{ConversationId, EntryId, EntryRecord, TaskId, TaskOptions, TaskOwnership};

/// Longest tool result text a serialized summary source keeps (compaction.ts:64).
pub const TOOL_RESULT_MAX_CHARS: f64 = 2000.0;

pub const SUMMARY_PREFIX: &str =
    "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const SUMMARY_SUFFIX: &str = "\n</summary>";

pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

pub const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work. If the conversation starts with an earlier summary, preserve its information and fold the newer messages into it.\n\nUse this EXACT format:\n\n## Goal\n[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned by user]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Current work]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [Ordered list of what should happen next]\n\n## Critical Context\n- [Any data, examples, or references needed to continue]\n- [Or \"(none)\" if not applicable]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

/// `ModelRef` (harness/types.ts:51-54).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRef {
    pub provider: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionInput {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

pub type ConversationStreamOptions = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryRequest {
    pub attempt: f64,
    pub model: ModelRef,
    pub thinking_level: String,
    pub stream_options: ConversationStreamOptions,
    #[serde(deserialize_with = "de_number_null_nan")]
    pub max_tokens: f64,
    pub tail: EntryId,
    pub first_kept: EntryId,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CompactionCheckpoint {
    Select,
    Summarize(SummaryRequest),
    Retry { until: f64, request: SummaryRequest },
}

impl Serialize for CompactionCheckpoint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            CompactionCheckpoint::Select => serde_json::json!({"phase": "select"}),
            CompactionCheckpoint::Summarize(request) => flatten_request("summarize", request, None),
            CompactionCheckpoint::Retry { until, request } => flatten_request("retry", request, Some(*until)),
        };
        value.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CompactionCheckpoint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = Value::deserialize(deserializer)?;
        let Value::Object(map) = value else {
            return Err(D::Error::custom("invalid checkpoint"));
        };
        let phase = map.get("phase").and_then(Value::as_str).unwrap_or_default().to_string();
        match phase.as_str() {
            "select" => Ok(CompactionCheckpoint::Select),
            "summarize" => Ok(CompactionCheckpoint::Summarize(request_from_map(map)?)),
            "retry" => {
                let until = match map.get("until") {
                    Some(Value::Null) | None => f64::NAN,
                    Some(Value::Number(number)) => number.as_f64().ok_or_else(|| D::Error::custom("invalid checkpoint"))?,
                    _ => return Err(D::Error::custom("invalid checkpoint")),
                };
                Ok(CompactionCheckpoint::Retry { until, request: request_from_map(map)? })
            }
            _ => Err(D::Error::custom("invalid checkpoint")),
        }
    }
}

fn flatten_request(phase: &str, request: &SummaryRequest, until: Option<f64>) -> Value {
    let mut map = Map::new();
    map.insert("phase".to_string(), Value::String(phase.to_string()));
    if let Value::Object(fields) = serde_json::to_value(request).unwrap_or(Value::Null) {
        for (key, value) in fields {
            map.insert(key, value);
        }
    }
    if let Some(until) = until {
        map.insert("until".to_string(), serde_json::json!(until));
    }
    Value::Object(map)
}

fn request_from_map<E: serde::de::Error>(mut map: Map<String, Value>) -> Result<SummaryRequest, E> {
    map.remove("phase");
    map.remove("until");
    serde_json::from_value(Value::Object(map)).map_err(E::custom)
}

fn de_number_null_nan<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(f64::NAN),
        other => f64::deserialize(other).map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JsOpt<T> {
    #[default]
    Absent,
    Null,
    Val(T),
}

impl<T> JsOpt<T> {
    pub fn is_absent(&self) -> bool {
        matches!(self, JsOpt::Absent)
    }

    fn or(self, fallback: JsOpt<T>) -> JsOpt<T> {
        match self {
            JsOpt::Absent | JsOpt::Null => fallback,
            JsOpt::Val(value) => JsOpt::Val(value),
        }
    }
}

impl JsOpt<Value> {
    pub fn to_js_number(&self) -> f64 {
        match self {
            JsOpt::Absent => f64::NAN,
            JsOpt::Null => 0.0,
            JsOpt::Val(value) => js_value_to_number(value),
        }
    }
}

pub fn js_value_to_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::String(text) => pi_ai::jssemantics::js_string_to_number(text),
        Value::Object(_) | Value::Array(_) => f64::NAN,
    }
}

pub fn js_opt_truthy(value: &JsOpt<Value>) -> bool {
    match value {
        JsOpt::Absent | JsOpt::Null => false,
        JsOpt::Val(value) => pi_ai::jssemantics::js_truthy(value),
    }
}

impl<T: Serialize> Serialize for JsOpt<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            JsOpt::Absent | JsOpt::Null => serializer.serialize_none(),
            JsOpt::Val(value) => value.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for JsOpt<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::Null => Ok(JsOpt::Null),
            other => T::deserialize(other).map(JsOpt::Val).map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionPolicy {
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub enabled: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub reserve_tokens: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub keep_recent_tokens: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub background_tokens: JsOpt<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub enabled: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub reserve_tokens: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub keep_recent_tokens: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub background_tokens: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_overrides: Option<std::collections::BTreeMap<String, Option<CompactionPolicy>>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextView {
    pub head: Option<EntryRecord>,
    pub entries: Vec<EntryRecord>,
    pub contributions: Vec<Vec<Message>>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<EntryId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<f64>,
}

/// `CompactionTask` (compaction.ts:112-115) — `name`, `version`, `initial`.
pub struct CompactionTask;

impl CompactionTask {
    /// `definition.name` — kind persist `pi.compaction`.
    pub const NAME: &'static str = "pi.compaction";
    /// `definition.version`.
    pub const VERSION: f64 = 1.0;
    /// `initial: () => ({ phase: "select" })`.
    pub fn initial() -> Value {
        serde_json::json!({"phase": "select"})
    }
}

pub fn compaction_task_ref() -> TaskDefinitionRef {
    TaskDefinitionRef {
        name: CompactionTask::NAME.to_string(),
        version: CompactionTask::VERSION,
        initial: Rc::new(|_input: &Value| Ok(CompactionTask::initial())),
        phases: Rc::new(Vec::new()),
    }
}

pub fn create_compaction(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    input: &CompactionInput,
    owner: Option<TaskId>,
) -> Result<TaskId, ThrownValue> {
    let ownership = match owner {
        None => TaskOwnership::Conversation,
        Some(task_id) => TaskOwnership::Task { task_id },
    };
    let background = owner.is_none() && input.reason != "manual";
    let task_id = tx.create_task(
        &compaction_task_ref(),
        serde_json::to_value(input).map_err(|error| plain_error(error.to_string()))?,
        TaskCreationOptions {
            options: TaskOptions {
                trace: None,
                links: None,
                ownership,
                conversation_id: Some(conversation_id),
                background: Some(background),
                abandon_on_restart: None,
            },
            submission_ids: None,
        },
    )?;
    let status = serde_json::json!({
        "taskId": task_id,
        "reason": input.reason,
        "blocking": owner.is_some(),
        "attempt": 1,
    });
    let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
    add_compaction_status(&live, status)?;
    Ok(task_id)
}

pub fn compaction_policy(settings: &CompactionSettings, model: &ModelRef) -> CompactionPolicy {
    let key = format!("{}/{}", model.provider, model.model_id);
    let override_policy = settings
        .model_overrides
        .as_ref()
        .and_then(|overrides| overrides.get(&key))
        .and_then(|policy| policy.as_ref());
    let field = |pick: fn(&CompactionPolicy) -> JsOpt<Value>| {
        override_policy.map(pick).unwrap_or_default()
    };
    CompactionPolicy {
        enabled: override_policy.map(|policy| policy.enabled.clone()).unwrap_or_default().or(settings.enabled.clone()),
        reserve_tokens: field(|policy| policy.reserve_tokens.clone()).or(settings.reserve_tokens.clone()),
        keep_recent_tokens: field(|policy| policy.keep_recent_tokens.clone()).or(settings.keep_recent_tokens.clone()),
        background_tokens: field(|policy| policy.background_tokens.clone()).or(settings.background_tokens.clone()),
    }
}

fn estimate_error(message: String) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message })
}

pub fn select_cut(view: &ContextView, keep_recent_tokens: f64) -> Result<Option<usize>, ThrownValue> {
    let contributions = &view.contributions;
    let start = if view.head.is_none() { 0 } else { 1 };
    let mut candidates: Vec<usize> = Vec::new();
    let mut index = start;
    while index < contributions.len() {
        if is_candidate(contributions, index).unwrap_or(false) {
            candidates.push(index);
        }
        index += 1;
    }
    let mut kept = 0.0;
    let mut cut: Option<usize> = None;
    if contributions.len() > start {
        let mut index = contributions.len() - 1;
        loop {
            if let Some(contribution) = contributions.get(index) {
                for message in contribution {
                    kept += estimate_message_tokens(message).map_err(estimate_error)?;
                }
            }
            if !(kept < keep_recent_tokens) {
                // `candidates.find(c => c >= index) ?? candidates.at(-1)`
                cut = candidates.iter().copied().find(|candidate| *candidate >= index).or(candidates.last().copied());
                break;
            }
            if index == start {
                break;
            }
            index -= 1;
        }
    }
    let Some(cut) = cut else { return Ok(None) };
    let mut index = start;
    while index < cut {
        if contributions.get(index).map_or(false, |contribution| !contribution.is_empty()) {
            return Ok(Some(cut));
        }
        index += 1;
    }
    Ok(None)
}

pub fn is_candidate(contributions: &[Vec<Message>], index: usize) -> Result<bool, ThrownValue> {
    let Some(first) = contributions.get(index).and_then(|contribution| contribution.first()) else {
        return Err(ThrownValue::Error(JsError {
            name: "TypeError".to_string(),
            message: "undefined is not an object (evaluating 'contributions[index][0]')".to_string(),
        }));
    };
    if first.role() == "assistant" {
        return Ok(true);
    }
    if first.role() != "user" {
        return Ok(false);
    }
    let mut calls: Vec<String> = Vec::new();
    let mut before = index;
    while before > 0 {
        before -= 1;
        let assistant = contributions
            .get(before)
            .and_then(|contribution| contribution.iter().rev().find(|message| message.role() == "assistant"));
        let Some(Message::Assistant(assistant)) = assistant else { continue };
        calls = tool_call_ids(assistant);
        break;
    }
    if calls.is_empty() {
        return Ok(true);
    }
    let mut after = index;
    while after < contributions.len() {
        if let Some(contribution) = contributions.get(after) {
            for (position, message) in contribution.iter().enumerate() {
                if message.role() == "assistant" && (after > index || position > 0) {
                    return Ok(true);
                }
                if let Message::ToolResult(result) = message {
                    if calls.iter().any(|id| *id == result.tool_call_id) {
                        return Ok(false);
                    }
                }
            }
        }
        after += 1;
    }
    Ok(true)
}

/// `assistant.content.flatMap(c => c.type === "toolCall" ? [c.id] : [])`.
fn tool_call_ids(assistant: &AssistantMessage) -> Vec<String> {
    assistant
        .content
        .iter()
        .filter_map(|block| block.as_tool_call().map(|call| call.id.clone()))
        .collect()
}

pub fn summarized_messages(view: &ContextView, cut: i64) -> Vec<Message> {
    let length = view.contributions.len() as i64;
    let end = if cut < 0 { (length + cut).max(0) } else { cut.min(length) } as usize;
    let mut flat: Vec<Message> = Vec::new();
    for contribution in view.contributions.iter().take(end) {
        flat.extend(contribution.iter().cloned());
    }
    order_tool_results(&flat)
}

pub fn estimate_context(view: &ContextView, extra: &[Message]) -> Result<f64, ThrownValue> {
    let after = view.head.as_ref().map_or(f64::NEG_INFINITY, |head| head.id);
    let mut measured: Option<&AssistantMessage> = None;
    let mut index = view.entries.len();
    while index > 0 && measured.is_none() {
        index -= 1;
        if view.entries[index].id <= after {
            continue;
        }
        measured = view
            .contributions
            .get(index)
            .and_then(|contribution| {
                contribution.iter().rev().find_map(|message| match message {
                    Message::Assistant(assistant) if calculate_context_tokens(&assistant.usage) > 0.0 => {
                        Some(assistant)
                    }
                    _ => None,
                })
            });
    }
    let from = match measured {
        None => 0,
        Some(measured_message) => {
            let value = Message::Assistant(measured_message.clone());
            last_index_of(&view.messages, &value).map_or(0, |index| index + 1)
        }
    };
    let mut tokens = measured.map_or(0.0, |message| calculate_context_tokens(&message.usage));
    for message in view.messages.iter().skip(from) {
        tokens += estimate_message_tokens(message).map_err(estimate_error)?;
    }
    for message in extra {
        tokens += estimate_message_tokens(message).map_err(estimate_error)?;
    }
    Ok(tokens)
}

fn last_index_of(messages: &[Message], target: &Message) -> Option<usize> {
    messages.iter().rposition(|message| message == target)
}

pub fn summary_text(message: &AssistantMessage) -> Option<String> {
    if message.stop_reason != StopReason::Stop
        || message.content.iter().any(|block| matches!(block, AssistantBlock::ToolCall(_)))
    {
        return None;
    }
    let text = message
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let text = js_trim(&text);
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// `summaryFailure(message)` (compaction.ts:359-366).
pub fn summary_failure(message: &AssistantMessage) -> String {
    if message.stop_reason == StopReason::Error || message.stop_reason == StopReason::Aborted {
        return format!(
            "Summarization failed: {}",
            message.error_message.as_deref().unwrap_or(message.stop_reason.as_str())
        );
    }
    if message.stop_reason == StopReason::Length {
        return "Summarization hit the token limit; the summary is incomplete".to_string();
    }
    if message.content.iter().any(|block| matches!(block, AssistantBlock::ToolCall(_))) {
        return "Summarization attempted to call a tool".to_string();
    }
    "Summarization produced no text".to_string()
}

pub fn summary_prompt(messages: &[Message], instructions: Option<&str>) -> Result<String, ThrownValue> {
    let focus = match instructions {
        None => String::new(),
        Some(instructions) => format!("\n\nAdditional focus: {instructions}"),
    };
    Ok(format!(
        "<conversation>\n{}\n</conversation>\n\n{}{}",
        serialize_conversation(messages)?,
        SUMMARIZATION_PROMPT,
        focus
    ))
}

pub fn serialize_conversation(messages: &[Message]) -> Result<String, ThrownValue> {
    let mut parts: Vec<String> = Vec::new();
    for message in messages {
        match message {
            Message::User(user) => {
                let text = user_content_text(&user.content);
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            Message::Assistant(assistant) => {
                let text: Vec<&str> = assistant
                    .content
                    .iter()
                    .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
                    .collect();
                let mut calls: Vec<String> = Vec::new();
                for block in &assistant.content {
                    if let AssistantBlock::ToolCall(call) = block {
                        let name = match &call.name {
                            Some(value) => pi_ai::jssemantics::js_value_to_string(value),
                            None => "undefined".to_string(),
                        };
                        calls.push(format!("{}({})", name, serialize_arguments(&call.arguments)?));
                    }
                }
                if !text.is_empty() {
                    parts.push(format!("[Assistant]: {}", text.join("\n")));
                }
                if !calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", calls.join("; ")));
                }
            }
            Message::ToolResult(result) => {
                let text = match &result.content {
                    pi_ai::types::ToolResultContent::Blocks(blocks) => blocks_text(blocks),
                    pi_ai::types::ToolResultContent::Null => String::new(),
                };
                if !text.is_empty() {
                    parts.push(format!("[Tool result]: {}", truncate_text(&text, TOOL_RESULT_MAX_CHARS)));
                }
            }
            Message::System(_) => {}
        }
    }
    Ok(parts.join("\n\n"))
}

/// `Object.entries(content.arguments).map(([k,v]) => `${k}=${JSON.stringify(v)}`).join(", ")`.
fn serialize_arguments(arguments: &Value) -> Result<String, ThrownValue> {
    let mut entries: Vec<(String, String)> = Vec::new();
    match arguments {
        Value::Object(map) => {
            for (key, value) in map {
                entries.push((key.clone(), pi_ai::jssemantics::js_json_stringify(value)));
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                entries.push((index.to_string(), pi_ai::jssemantics::js_json_stringify(value)));
            }
        }
        Value::String(text) => {
            for (index, unit) in utf16_units(text).into_iter().enumerate() {
                entries.push((index.to_string(), json_stringify_utf16_unit(unit)));
            }
        }
        Value::Number(_) | Value::Bool(_) => {}
        Value::Null => {
            return Err(ThrownValue::Error(JsError {
                name: "TypeError".to_string(),
                message: "Object.entries requires that input parameter not be null or undefined".to_string(),
            }));
        }
    }
    Ok(entries
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", "))
}

fn json_stringify_utf16_unit(unit: u16) -> String {
    if (0xD800..=0xDFFF).contains(&unit) {
        return format!("\"\\u{unit:04x}\"");
    }
    let character = char::from_u32(u32::from(unit)).expect("unit non-surrogate = char BMP");
    pi_ai::jssemantics::js_json_stringify(&Value::String(character.to_string()))
}

fn user_content_text(content: &UserContent) -> String {
    match content {
        UserContent::Str(text) => text.clone(),
        UserContent::Blocks(blocks) => blocks_text(blocks),
        UserContent::Null => String::new(),
    }
}

/// `content.flatMap(b => b.type === "text" && b.text !== undefined ? [b.text] : []).join("\n")`.
fn blocks_text(blocks: &[TextOrImage]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            TextOrImage::Text(text) => Some(text.text.as_str()),
            TextOrImage::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn truncate_text(text: &str, max_chars: f64) -> String {
    let length = utf16_len(text) as f64;
    if length <= max_chars {
        return text.to_string();
    }
    let units = utf16_units(text);
    let end = js_slice_end(units.len(), max_chars);
    let kept = utf16_to_string(utf16_slice(&units, 0, end));
    format!("{kept}\n\n[... {} more characters truncated]", js_number_to_string(length - max_chars))
}

fn js_slice_end(length: usize, end: f64) -> usize {
    let integer = if end.is_nan() { 0.0 } else if end.is_infinite() { end } else { end.trunc() };
    let length = length as f64;
    let resolved = if integer < 0.0 { (length + integer).max(0.0) } else { integer.min(length) };
    resolved as usize
}

pub fn content_text(content: &ContentLike) -> String {
    match content {
        ContentLike::Str(text) => text.clone(),
        ContentLike::Blocks(blocks) => blocks_text(blocks),
    }
}

/// `string | readonly {type, text?}[]` — parameter `contentText`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContentLike {
    Str(String),
    Blocks(Vec<TextOrImage>),
}

pub type CompactionToolCall = ToolCall;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionRetryPolicy {
    pub enabled: JsOpt<Value>,
    pub max_retries: JsOpt<Value>,
    pub base_delay_ms: JsOpt<Value>,
    #[serde(default, skip_serializing_if = "JsOpt::is_absent")]
    pub max_agent_delay_ms: JsOpt<Value>,
}

/// `policy.enabled` truthy (undefined/null = falsy).
pub fn retry_enabled(policy: &CompactionRetryPolicy) -> bool {
    js_opt_truthy(&policy.enabled)
}

/// `DEFAULT_MAX_AGENT_RETRY_DELAY_MS` (pi-ai utils/retry.ts).
pub const DEFAULT_MAX_AGENT_RETRY_DELAY_MS: f64 = 60_000.0;

enum RetryTok {
    /// Literal (matched case-insensitively).
    Lit(&'static str),
    AnyOpt,
    NonSpacePlus,
    Optional(&'static [&'static [RetryTok]]),
}

const NON_RETRYABLE: &[&[RetryTok]] = &[
    &[RetryTok::Lit("GoUsageLimitError")],
    &[RetryTok::Lit("FreeUsageLimitError")],
    &[RetryTok::Lit("Monthly usage limit reached")],
    &[RetryTok::Lit("available balance")],
    &[RetryTok::Lit("insufficient_quota")],
    &[RetryTok::Lit("out of budget")],
    &[RetryTok::Lit("quota exceeded")],
    &[RetryTok::Lit("billing")],
    &[RetryTok::Lit("subscription_sharing_usage_limit_exceeded")],
    &[RetryTok::Lit("subscription_sharing_workplace_individual_usage_limit_exceeded")],
];

/// Pattern RETRYABLE (transien).
const RETRYABLE: &[&[RetryTok]] = &[
    &[RetryTok::Lit("overloaded")],
    &[RetryTok::Lit("server_busy")],
    &[RetryTok::Lit("servers are currently busy")],
    &[RetryTok::Lit("currently experiencing high demand")],
    &[RetryTok::Lit("model is at capacity")],
    &[RetryTok::Lit("rate"), RetryTok::AnyOpt, RetryTok::Lit("limit")],
    &[RetryTok::Lit("too many requests")],
    &[RetryTok::Lit("service"), RetryTok::AnyOpt,
      RetryTok::Optional(&[&[RetryTok::Lit("is"), RetryTok::AnyOpt]]),
      RetryTok::Optional(&[&[RetryTok::Lit("temporarily"), RetryTok::AnyOpt]]),
      RetryTok::Lit("unavailable")],
    &[RetryTok::Lit("server"), RetryTok::AnyOpt, RetryTok::Lit("error")],
    &[RetryTok::Lit("internal"), RetryTok::AnyOpt, RetryTok::Lit("error")],
    &[RetryTok::Lit("provider"), RetryTok::AnyOpt, RetryTok::Lit("returned"), RetryTok::AnyOpt,
      RetryTok::Optional(&[&[RetryTok::Lit("an"), RetryTok::AnyOpt]]),
      RetryTok::Lit("error")],
    &[RetryTok::Lit("exceeded request buffer limit while retrying upstream")],
    &[RetryTok::Lit("unable to forward upstream")],
    &[RetryTok::Lit("upstream"), RetryTok::AnyOpt, RetryTok::Lit("request"), RetryTok::AnyOpt,
      RetryTok::Lit("failed")],
    &[RetryTok::Lit("upstream_stream_read_error")],
    &[RetryTok::Lit("stream was interrupted")],
    &[RetryTok::Lit("http"), RetryTok::Optional(&[&[RetryTok::Lit("/")]]), RetryTok::Lit("2 stream failed")],
    &[RetryTok::Lit("network"), RetryTok::AnyOpt, RetryTok::Lit("error")],
    &[RetryTok::Lit("connection"), RetryTok::AnyOpt, RetryTok::Lit("error")],
    &[RetryTok::Lit("connection"), RetryTok::AnyOpt, RetryTok::Lit("refused")],
    &[RetryTok::Lit("connection"), RetryTok::AnyOpt, RetryTok::Lit("lost")],
    &[RetryTok::Lit("other side closed")],
    &[RetryTok::Lit("fetch failed")],
    &[RetryTok::Lit("request to "), RetryTok::NonSpacePlus, RetryTok::Lit(" failed, reason:")],
    &[RetryTok::Lit("getaddrinfo")],
    &[RetryTok::Lit("ENOTFOUND")],
    &[RetryTok::Lit("EAI_AGAIN")],
    &[RetryTok::Lit("upstream"), RetryTok::AnyOpt, RetryTok::Lit("connect")],
    &[RetryTok::Lit("reset before headers")],
    &[RetryTok::Lit("socket hang up")],
    &[RetryTok::Lit("socket connection was closed")],
    &[RetryTok::Lit("time"), RetryTok::Optional(&[&[RetryTok::Lit("d")]]), RetryTok::Lit(" out")],
    &[RetryTok::Lit("timeout")],
    &[RetryTok::Lit("terminated")],
    &[RetryTok::Lit("websocket"), RetryTok::AnyOpt, RetryTok::Lit("closed")],
    &[RetryTok::Lit("websocket"), RetryTok::AnyOpt, RetryTok::Lit("error")],
    &[RetryTok::Lit("ended without")],
    &[RetryTok::Lit("stream ended before message_stop")],
    &[RetryTok::Lit("stream ended before a terminal response event")],
    &[RetryTok::Lit("http2 request did not get a response")],
    &[RetryTok::Lit("stream disconnected before completion")],
    &[RetryTok::Lit("pending stream has been canceled")],
    &[RetryTok::Lit("retry delay")],
    &[RetryTok::Lit("you can retry your request")],
    &[RetryTok::Lit("try your request again")],
    &[RetryTok::Lit("please retry your request")],
    &[RetryTok::Lit("ResourceExhausted")],
    &[RetryTok::Lit("subscription_sharing_usage_unavailable")],
    &[RetryTok::Lit("subscription_sharing_user_unavailable")],
];

const STATUS_CODES: [&str; 7] = ["429", "500", "502", "503", "504", "520", "524"];

fn ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn char_eq_ci(a: char, b: char) -> bool {
    a == b || a.to_ascii_lowercase() == b.to_ascii_lowercase()
}

fn lit_matches(literal: &str, text: &[char], pos: usize) -> bool {
    let mut index = pos;
    for lit in literal.chars() {
        match text.get(index) {
            Some(actual) if char_eq_ci(*actual, lit) => index += 1,
            _ => return false,
        }
    }
    true
}

fn match_tokens(tokens: &[RetryTok], text: &[char], pos: usize, out: &mut Vec<usize>) {
    let Some((head, rest)) = tokens.split_first() else {
        out.push(pos);
        return;
    };
    match head {
        RetryTok::Lit(literal) => {
            if lit_matches(literal, text, pos) {
                match_tokens(rest, text, pos + literal.chars().count(), out);
            }
        }
        RetryTok::AnyOpt => {
            if let Some(c) = text.get(pos) {
                if !pi_ai::jssemantics::is_line_terminator(*c) {
                    match_tokens(rest, text, pos + 1, out);
                }
            }
            match_tokens(rest, text, pos, out);
        }
        RetryTok::NonSpacePlus => {
            let mut end = pos;
            while let Some(c) = text.get(end) {
                if pi_ai::jssemantics::is_js_ws(*c) {
                    break;
                }
                end += 1;
            }
            let mut cursor = end;
            while cursor > pos {
                match_tokens(rest, text, cursor, out);
                cursor -= 1;
            }
        }
        RetryTok::Optional(alternatives) => {
            let mut ends = Vec::new();
            for alternative in alternatives.iter() {
                match_tokens(alternative, text, pos, &mut ends);
            }
            for end in ends {
                match_tokens(rest, text, end, out);
            }
            match_tokens(rest, text, pos, out);
        }
    }
}

fn pattern_matches(tokens: &[RetryTok], text: &[char]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let mut out = Vec::new();
    for start in 0..=text.len() {
        out.clear();
        match_tokens(tokens, text, start, &mut out);
        if out.iter().any(|end| *end <= text.len()) {
            return true;
        }
    }
    false
}

fn status_code_matches(text: &[char]) -> bool {
    for code in STATUS_CODES {
        let mut start = 0;
        while start + code.len() <= text.len() {
            if lit_matches(code, text, start)
                && (start == 0 || !ascii_alnum(text[start - 1]))
                && (start + code.len() == text.len() || !ascii_alnum(text[start + code.len()]))
            {
                return true;
            }
            start += 1;
        }
    }
    false
}

fn patterns_match(patterns: &[&[RetryTok]], text: &[char]) -> bool {
    patterns.iter().any(|tokens| pattern_matches(tokens, text))
}

/// `isRetryableAssistantError(message)` (pi-ai utils/retry.ts).
pub fn is_retryable_assistant_error(message: &AssistantMessage) -> bool {
    if message.stop_reason != StopReason::Error {
        return false;
    }
    let Some(error_message) = message.error_message.as_deref() else { return false };
    if error_message.is_empty() {
        return false;
    }
    let text: Vec<char> = error_message.chars().collect();
    if patterns_match(NON_RETRYABLE, &text) {
        return false;
    }
    if status_code_matches(&text) {
        return true;
    }
    patterns_match(RETRYABLE, &text)
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}

/// `Number.isSafeInteger(value)`.
fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

pub fn retry_delay_ms(policy: &CompactionRetryPolicy, attempt: f64) -> f64 {
    let base = policy.base_delay_ms.to_js_number();
    let delay = base * 2f64.powf(js_max(0.0, attempt - 1.0));
    let safe_delay = if is_safe_integer(delay) { delay } else { 9_007_199_254_740_991.0 };
    let cap = match &policy.max_agent_delay_ms {
        JsOpt::Absent | JsOpt::Null => DEFAULT_MAX_AGENT_RETRY_DELAY_MS,
        JsOpt::Val(value) => js_value_to_number(value),
    };
    js_min(safe_delay, cap)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    pub thinking_level: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelCapabilities {
    pub max_tokens: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactionHookInput {
    pub reason: String,
    pub entries: Vec<EntryRecord>,
    pub messages: Vec<Message>,
    pub first_kept: EntryId,
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HookDecision {
    Decline,
    Summary(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunningCompaction {
    pub task_id: TaskId,
    pub conversation_id: ConversationId,
    pub input: CompactionInput,
    pub checkpoint: CompactionCheckpoint,
    pub owner: Option<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum CompactionNext {
    Running { checkpoint: CompactionCheckpoint },
    Sleeping { checkpoint: CompactionCheckpoint, until: f64 },
    Terminal { outcome: crate::types::TaskOutcome },
}

pub trait CompactionRuntime {
    fn conversation_id(&self) -> ConversationId;
    fn task_id(&self) -> TaskId;
    /// `runtime.now()`.
    fn now(&self) -> f64;
    /// `runtime.settings.compaction`.
    fn compaction_settings(&self) -> &CompactionSettings;
    /// `runtime.settings.stream`.
    fn stream_options(&self) -> &ConversationStreamOptions;
    /// `runtime.settings.retry`.
    fn retry_policy(&self) -> &CompactionRetryPolicy;
    /// `runtime.settings.steeringMode/followUpMode` (admitSubmission).
    fn queue_modes(&self) -> QueueModes;
    fn agent(&mut self) -> Result<CompactionAgent, ThrownValue>;
    /// `runtime.models.getModel(provider, modelId)`.
    fn get_model(&mut self, model: &ModelRef) -> Option<ModelCapabilities>;
    /// `await runtime.context(conversationId, context, { at })`.
    fn context(&mut self, at: Option<EntryId>) -> Result<ContextView, ThrownValue>;
    fn each_before_compact(&mut self, compaction: &CompactionHookInput)
        -> Result<Option<HookDecision>, ThrownValue>;
    fn commit(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningCompaction) -> Result<Option<CompactionNext>, ThrownValue>,
    ) -> Result<(), ThrownValue>;
    /// `runtime.signal.throwIfAborted()`.
    fn throw_if_aborted(&self) -> Result<(), ThrownValue>;
    /// `await runtime.models.completeSimple(model, { messages }, options)`.
    fn complete_simple(
        &mut self,
        model: &ModelRef,
        messages: &[Message],
        options: &ConversationStreamOptions,
    ) -> Result<AssistantMessage, ThrownValue>;
    fn ensure_provider_session_id(&mut self) -> Result<String, ThrownValue>;
    /// `await runtime.sleepUntil(until, checkpoint, context)`.
    fn sleep_until(&mut self, until: f64, checkpoint: &CompactionCheckpoint) -> Result<(), ThrownValue>;
}

fn required_entry(view: &ContextView, index: usize) -> Result<EntryRecord, ThrownValue> {
    view.entries.get(index).cloned().ok_or_else(|| {
        plain_error("Context view entries and contributions disagree")
    })
}

pub fn select_phase(rt: &mut dyn CompactionRuntime, task: &RunningCompaction) -> Result<(), ThrownValue> {
    let agent = rt.agent()?;
    let Some(reference) = agent.model.clone() else { return fail_no_model(rt, None) };
    let Some(model) = rt.get_model(&reference) else {
        return fail_no_model(rt, Some(&reference));
    };
    let policy = compaction_policy(rt.compaction_settings(), &reference);
    let view = rt.context(None)?;
    let keep = policy.keep_recent_tokens.to_js_number();
    let Some(cut) = select_cut(&view, keep)? else { return complete(rt, task) };
    let first_kept = required_entry(&view, cut)?.id;
    let compaction = CompactionHookInput {
        reason: task.input.reason.clone(),
        entries: view.entries.iter().take(cut).cloned().collect(),
        messages: summarized_messages(&view, cut as i64),
        first_kept,
        instructions: task.input.instructions.clone(),
    };
    match rt.each_before_compact(&compaction)? {
        Some(HookDecision::Decline) => return complete(rt, task),
        Some(HookDecision::Summary(summary)) => return place(rt, task, first_kept, &summary),
        None => {}
    }
    let reserve = policy.reserve_tokens.to_js_number();
    let max_tokens = js_min(
        (0.8 * reserve).floor(),
        if model.max_tokens > 0.0 { model.max_tokens } else { f64::INFINITY },
    );
    let tail = view
        .entries
        .iter()
        .fold(first_kept, |tail, entry| if entry.id > tail { entry.id } else { tail });
    let request = SummaryRequest {
        attempt: 1.0,
        model: reference,
        thinking_level: agent.thinking_level,
        stream_options: rt.stream_options().clone(),
        max_tokens,
        tail,
        first_kept,
    };
    let current = task.clone();
    let mut change = move |_tx: &mut Transaction, _current: &RunningCompaction| {
        Ok(Some(CompactionNext::Running { checkpoint: CompactionCheckpoint::Summarize(request.clone()) }))
    };
    let _ = current;
    rt.commit(&mut change)
}

pub fn summarize_phase(rt: &mut dyn CompactionRuntime, task: &RunningCompaction) -> Result<(), ThrownValue> {
    let request = match &task.checkpoint {
        CompactionCheckpoint::Summarize(request) => request.clone(),
        CompactionCheckpoint::Retry { request, .. } => request.clone(),
        CompactionCheckpoint::Select => return Err(plain_error("invalid input for harness.ops")),
    };
    if rt.get_model(&request.model).is_none() {
        return fail_no_model(rt, Some(&request.model));
    }
    let view = rt.context(Some(request.tail))?;
    let cut = view
        .entries
        .iter()
        .position(|entry| entry.id == request.first_kept)
        .map_or(-1i64, |index| index as i64);
    let now = rt.now();
    let prompt = summary_prompt(&summarized_messages(&view, cut), task.input.instructions.as_deref())?;
    let messages = vec![
        Message::System(pi_ai::types::SystemMessage {
            role: "system".to_string(),
            content: pi_ai::types::SystemContent::Str(SUMMARIZATION_SYSTEM_PROMPT.to_string()),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: now,
        }),
        Message::User(pi_ai::types::UserMessage {
            content: UserContent::Blocks(vec![TextOrImage::Text(pi_ai::types::TextContent {
                text: prompt,
                text_signature: None,
            })]),
            timestamp: now,
        }),
    ];
    let mut options: ConversationStreamOptions = Map::new();
    for (key, value) in &request.stream_options {
        if key != "deferred" {
            options.insert(key.clone(), value.clone());
        }
    }
    options.insert("cacheRetention".to_string(), Value::String("none".to_string()));
    options.insert("maxTokens".to_string(), serde_json::json!(request.max_tokens));
    options.insert("signal".to_string(), Value::Bool(true));
    options.insert("telemetry".to_string(), Value::Bool(true));
    options.insert("sessionId".to_string(), Value::String(rt.ensure_provider_session_id()?));
    if request.thinking_level != "off" {
        options.insert("reasoning".to_string(), Value::String(request.thinking_level.clone()));
    }
    let message = rt.complete_simple(&request.model, &messages, &options)?;
    rt.throw_if_aborted()?;
    let summary = summary_text(&message);
    let policy = rt.retry_policy().clone();
    let retry = message.stop_reason == StopReason::Error
        && is_retryable_assistant_error(&message)
        && retry_enabled(&policy)
        && request.attempt <= policy.max_retries.to_js_number();
    let until = if retry { rt.now() + retry_delay_ms(&policy, request.attempt) } else { 0.0 };
    let place_context = PlaceContext {
        task_id: rt.task_id(),
        conversation_id: rt.conversation_id(),
        now: rt.now(),
        queue_modes: rt.queue_modes(),
    };
    let usage_value = serde_json::to_value(&message.usage).map_err(|error| plain_error(error.to_string()))?;
    let usage_key = format!("{}/{}", message.provider, message.model);
    let error_message = message.error_message.clone();
    let current = task.clone();
    let _ = current;
    let mut change = move |tx: &mut Transaction, current: &RunningCompaction| {
        crate::harness::usage::record_usage(tx, place_context.conversation_id, "models", &usage_key, &usage_value)?;
        let live = tx.doc(&live_doc(), Some(place_context.conversation_id), None, None)?;
        if let Some(summary) = &summary {
            return Ok(Some(place_summary(tx, &place_context, current, &live, request.first_kept, summary)?));
        }
        if retry {
            set_compaction_status_retry(&live, place_context.task_id, until, error_message.as_deref().unwrap_or(""))?;
            return Ok(Some(CompactionNext::Sleeping {
                checkpoint: CompactionCheckpoint::Retry { until, request: request.clone() },
                until,
            }));
        }
        let text = summary_failure(&message);
        crate::harness::live::fail_compaction_status(&live, place_context.task_id, &text)?;
        Ok(Some(CompactionNext::Terminal {
            outcome: crate::types::TaskOutcome::Failed {
                error: crate::types::TaskOutcomeError {
                    message: text,
                    detail: Some(Some(serde_json::json!({"reason": "model_error"}))),
                },
                result: None,
            },
        }))
    };
    rt.commit(&mut change)
}

pub fn retry_phase(rt: &mut dyn CompactionRuntime, task: &RunningCompaction) -> Result<(), ThrownValue> {
    let (until, request) = match &task.checkpoint {
        CompactionCheckpoint::Retry { until, request } => (Some(*until), request.clone()),
        CompactionCheckpoint::Summarize(request) => (None, request.clone()),
        CompactionCheckpoint::Select => return Err(plain_error("invalid input for harness.ops")),
    };
    if let Some(until) = until {
        if until > rt.now() {
            return rt.sleep_until(until, &task.checkpoint);
        }
    }
    let attempt = request.attempt + 1.0;
    let place_context = PlaceContext {
        task_id: rt.task_id(),
        conversation_id: rt.conversation_id(),
        now: rt.now(),
        queue_modes: rt.queue_modes(),
    };
    let mut change = move |tx: &mut Transaction, _current: &RunningCompaction| {
        let live = tx.doc(&live_doc(), Some(place_context.conversation_id), None, None)?;
        set_compaction_status_attempt(&live, place_context.task_id, attempt)?;
        Ok(Some(CompactionNext::Running {
            checkpoint: CompactionCheckpoint::Summarize(SummaryRequest { attempt, ..request.clone() }),
        }))
    };
    rt.commit(&mut change)
}

/// Handler `abort` (compaction.ts:234-239).
pub fn abort_phase(rt: &mut dyn CompactionRuntime, _task: &RunningCompaction) -> Result<(), ThrownValue> {
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let mut change = move |tx: &mut Transaction, _current: &RunningCompaction| {
        let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
        crate::harness::live::remove_compaction_status(&live, task_id)?;
        Ok(Some(CompactionNext::Terminal { outcome: crate::types::TaskOutcome::Aborted { reason: None, result: None } }))
    };
    rt.commit(&mut change)
}

#[derive(Debug, Clone)]
struct PlaceContext {
    task_id: TaskId,
    conversation_id: ConversationId,
    now: f64,
    queue_modes: QueueModes,
}

/// `place(runtime, firstKept, summary, context)` (compaction.ts:420-426).
fn place(
    rt: &mut dyn CompactionRuntime,
    _task: &RunningCompaction,
    first_kept: EntryId,
    summary: &str,
) -> Result<(), ThrownValue> {
    let context = PlaceContext {
        task_id: rt.task_id(),
        conversation_id: rt.conversation_id(),
        now: rt.now(),
        queue_modes: rt.queue_modes(),
    };
    let summary = summary.to_string();
    let mut change = move |tx: &mut Transaction, current: &RunningCompaction| {
        let live = tx.doc(&live_doc(), Some(context.conversation_id), None, None)?;
        Ok(Some(place_summary(tx, &context, current, &live, first_kept, &summary)?))
    };
    rt.commit(&mut change)
}

fn place_summary(
    tx: &mut Transaction,
    context: &PlaceContext,
    current: &RunningCompaction,
    live: &Rc<pi_chord::delta::Draft>,
    first_kept: EntryId,
    summary: &str,
) -> Result<CompactionNext, ThrownValue> {
    crate::harness::live::remove_compaction_status(live, context.task_id)?;
    // `delete live.compactionFailure`.
    live.delete(&[pi_chord::delta::Seg::Key("compactionFailure".to_string())])
        .map_err(|failure| plain_error(failure.message()))?;
    let text = format!("{SUMMARY_PREFIX}{summary}{SUMMARY_SUFFIX}");
    let entry = crate::types::EntryDraft {
        kind: "pi.compaction".to_string(),
        model: Some(vec![Message::User(pi_ai::types::UserMessage {
            content: UserContent::Blocks(vec![TextOrImage::Text(pi_ai::types::TextContent {
                text,
                text_signature: None,
            })]),
            timestamp: context.now,
        })]),
        data: Some(serde_json::json!({"reason": current.input.reason})),
        edits: None,
        head: Some(crate::types::EntryDraftHead::Id(first_kept)),
    };
    let result = match current.owner {
        None => {
            let admission = crate::harness::submissions::admit_submission(
                tx,
                context.conversation_id,
                &crate::harness::submissions::SubmissionDraft::Write {
                    request_id: Some(format!(
                        "compaction:{}",
                        pi_ai::jssemantics::js_number_to_string(context.task_id)
                    )),
                    entry,
                },
                context.now,
                context.queue_modes,
                None,
            )?;
            CompactionResult { entry_id: None, submission_id: Some(admission.id) }
        }
        Some(_) => {
            let record = tx.append_entry(context.conversation_id, entry)?;
            CompactionResult { entry_id: Some(record.id), submission_id: None }
        }
    };
    Ok(CompactionNext::Terminal {
        outcome: crate::types::TaskOutcome::Completed {
            result: serde_json::to_value(result).map_err(|error| plain_error(error.to_string()))?,
        },
    })
}

fn complete(rt: &mut dyn CompactionRuntime, _task: &RunningCompaction) -> Result<(), ThrownValue> {
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let mut change = move |tx: &mut Transaction, _current: &RunningCompaction| {
        let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
        crate::harness::live::remove_compaction_status(&live, task_id)?;
        Ok(Some(CompactionNext::Terminal {
            outcome: crate::types::TaskOutcome::Completed { result: serde_json::json!({}) },
        }))
    };
    rt.commit(&mut change)
}

/// `failNoModel(runtime, ref, context)` (compaction.ts:476-483).
fn fail_no_model(rt: &mut dyn CompactionRuntime, reference: Option<&ModelRef>) -> Result<(), ThrownValue> {
    let message = match reference {
        None => "No model is configured".to_string(),
        Some(reference) => format!("Model {}/{} is not available", reference.provider, reference.model_id),
    };
    let conversation_id = rt.conversation_id();
    let task_id = rt.task_id();
    let outcome_message = message.clone();
    let mut change = move |tx: &mut Transaction, _current: &RunningCompaction| {
        let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
        crate::harness::live::fail_compaction_status(&live, task_id, &message)?;
        Ok(Some(CompactionNext::Terminal {
            outcome: crate::types::TaskOutcome::Failed {
                error: crate::types::TaskOutcomeError {
                    message: outcome_message.clone(),
                    detail: Some(Some(serde_json::json!({"reason": "no_model"}))),
                },
                result: None,
            },
        }))
    };
    rt.commit(&mut change)
}

fn set_compaction_status_retry(
    live: &Rc<pi_chord::delta::Draft>,
    task_id: TaskId,
    until: f64,
    error: &str,
) -> Result<(), ThrownValue> {
    let Some(index) = compaction_status_index(live, task_id)? else { return Ok(()) };
    live.set(
        &[
            pi_chord::delta::Seg::Key("compactions".to_string()),
            pi_chord::delta::Seg::Index(index as f64),
            pi_chord::delta::Seg::Key("retry".to_string()),
        ],
        serde_json::json!({"at": until, "error": error}),
    )
    .map_err(|failure| plain_error(failure.message()))
}

fn set_compaction_status_attempt(
    live: &Rc<pi_chord::delta::Draft>,
    task_id: TaskId,
    attempt: f64,
) -> Result<(), ThrownValue> {
    let Some(index) = compaction_status_index(live, task_id)? else { return Ok(()) };
    live.set(
        &[
            pi_chord::delta::Seg::Key("compactions".to_string()),
            pi_chord::delta::Seg::Index(index as f64),
            pi_chord::delta::Seg::Key("attempt".to_string()),
        ],
        serde_json::json!(attempt),
    )
    .map_err(|failure| plain_error(failure.message()))?;
    live.delete(&[
        pi_chord::delta::Seg::Key("compactions".to_string()),
        pi_chord::delta::Seg::Index(index as f64),
        pi_chord::delta::Seg::Key("retry".to_string()),
    ])
    .map_err(|failure| plain_error(failure.message()))
}

fn compaction_status_index(
    live: &Rc<pi_chord::delta::Draft>,
    task_id: TaskId,
) -> Result<Option<usize>, ThrownValue> {
    let statuses = live
        .read_value(&[pi_chord::delta::Seg::Key("compactions".to_string())])
        .map_err(|failure| plain_error(failure.message()))?;
    let Some(Value::Array(statuses)) = statuses else { return Ok(None) };
    Ok(statuses
        .iter()
        .position(|status| status.get("taskId").and_then(Value::as_f64) == Some(task_id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(value: Value) -> Message {
        serde_json::from_value(value).expect("valid message")
    }

    fn entry(id: f64, head: Option<f64>) -> EntryRecord {
        serde_json::from_value(json!({"id": id, "conversationId": 1.0, "kind": "pi.user", "head": head}))
            .expect("valid entry")
    }

    fn view(entries: Vec<EntryRecord>, contributions: Vec<Vec<Message>>, messages: Vec<Message>) -> ContextView {
        ContextView { head: None, entries, contributions, messages }
    }

    #[test]
    fn compaction_policy_override_per_field() {
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert(
            "openai/gpt".to_string(),
            Some(CompactionPolicy { reserve_tokens: JsOpt::Val(json!(999.0)), ..CompactionPolicy::default() }),
        );
        let settings = CompactionSettings {
            enabled: JsOpt::Val(json!(true)),
            reserve_tokens: JsOpt::Val(json!(100.0)),
            keep_recent_tokens: JsOpt::Val(json!(50.0)),
            background_tokens: JsOpt::Val(json!(10.0)),
            model_overrides: Some(overrides),
        };
        let policy = compaction_policy(&settings, &ModelRef { provider: "openai".into(), model_id: "gpt".into() });
        assert_eq!(policy.enabled, JsOpt::Val(json!(true)));
        assert_eq!(policy.reserve_tokens, JsOpt::Val(json!(999.0)));
        assert_eq!(policy.keep_recent_tokens, JsOpt::Val(json!(50.0)));
        let other = compaction_policy(&settings, &ModelRef { provider: "other".into(), model_id: "x".into() });
        assert_eq!(other.reserve_tokens, JsOpt::Val(json!(100.0)));
    }

    #[test]
    fn compaction_policy_scalar_wrong_type_accepted_coerced() {
        let settings: CompactionSettings = serde_json::from_value(json!({
            "enabled": 5, "reserveTokens": "100", "keepRecentTokens": "50", "backgroundTokens": 1
        }))
        .unwrap();
        let policy = compaction_policy(&settings, &ModelRef { provider: "p".into(), model_id: "m".into() });
        assert_eq!(
            serde_json::to_value(&policy).unwrap(),
            json!({"enabled": 5, "reserveTokens": "100", "keepRecentTokens": "50", "backgroundTokens": 1})
        );
        assert_eq!(policy.reserve_tokens.to_js_number(), 100.0);
        assert!(policy.keep_recent_tokens.to_js_number() == 50.0);
        assert_eq!(js_value_to_number(&json!(5)), 5.0);
        assert!(js_value_to_number(&json!("10abc")).is_nan());
        assert!(js_value_to_number(&json!({})).is_nan());
        assert_eq!(js_value_to_number(&json!(null)), 0.0);
        assert_eq!(js_value_to_number(&json!(true)), 1.0);
        // Truthiness: enabled 5 = truthy; 0/null/"" = falsy.
        assert!(js_opt_truthy(&policy.enabled));
        assert!(!js_opt_truthy(&JsOpt::Val(json!(0))));
        assert!(!js_opt_truthy(&JsOpt::Val(json!(""))));
        assert!(!js_opt_truthy(&JsOpt::<Value>::Null));
        assert!(!js_opt_truthy(&JsOpt::<Value>::Absent));
    }

    #[test]
    fn compaction_policy_null_not_absent() {
        let settings: CompactionSettings =
            serde_json::from_value(json!({"modelOverrides": {"p/m": null}})).unwrap();
        let policy = compaction_policy(&settings, &ModelRef { provider: "p".into(), model_id: "m".into() });
        assert_eq!(serde_json::to_value(&policy).unwrap(), json!({}));

        let settings: CompactionSettings = serde_json::from_value(json!({
            "enabled": null, "reserveTokens": null, "keepRecentTokens": null, "backgroundTokens": null
        }))
        .unwrap();
        let policy = compaction_policy(&settings, &ModelRef { provider: "p".into(), model_id: "m".into() });
        assert_eq!(
            serde_json::to_value(&policy).unwrap(),
            json!({"enabled": null, "reserveTokens": null, "keepRecentTokens": null, "backgroundTokens": null})
        );

        assert_eq!(JsOpt::<Value>::Null.to_js_number(), 0.0);
        assert!(JsOpt::<Value>::Absent.to_js_number().is_nan());
    }

    #[test]
    fn summary_request_max_tokens_null_round_trip() {
        let checkpoint: CompactionCheckpoint = serde_json::from_value(json!({
            "phase": "summarize", "attempt": 1.0, "model": {"provider": "p", "modelId": "m"},
            "thinkingLevel": "off", "streamOptions": {}, "maxTokens": null, "tail": 3.0, "firstKept": 2.0
        }))
        .unwrap();
        let CompactionCheckpoint::Summarize(request) = checkpoint else { panic!("summarize") };
        assert!(request.max_tokens.is_nan());
        let written = serde_json::to_value(CompactionCheckpoint::Summarize(request)).unwrap();
        assert_eq!(written["maxTokens"], Value::Null);
    }

    #[test]
    fn select_cut_without_head_and_candidate() {
        let entries = vec![entry(1.0, None), entry(2.0, None), entry(3.0, None)];
        let contributions = vec![
            vec![message(json!({"role": "user", "content": "abcdefghij", "timestamp": 1.0}))],
            vec![message(json!({"role": "assistant", "content": [{"type": "text", "text": "ok"}],
                "api": "a", "provider": "p", "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0,
                "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                "total": 0}}, "stopReason": "stop", "timestamp": 2.0}))],
            vec![message(json!({"role": "user", "content": "klmnopqrst", "timestamp": 3.0}))],
        ];
        let v = view(entries, contributions.clone(), vec![]);
        assert_eq!(select_cut(&v, 100.0).unwrap(), None);
        assert_eq!(select_cut(&v, 4.0).unwrap(), Some(1));
    }

    #[test]
    fn serialize_conversation_shape_four_kinds() {
        let messages = vec![
            message(json!({"role": "system", "content": "sys", "timestamp": 1.0})),
            message(json!({"role": "user", "content": "hello", "timestamp": 2.0})),
            message(json!({"role": "assistant", "content": [
                {"type": "text", "text": "a"},
                {"type": "toolCall", "id": "c1", "name": "f", "arguments": {"x": 1, "y": "z"}}
            ], "api": "a", "provider": "p", "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0,
                "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                "total": 0}}, "stopReason": "stop", "timestamp": 3.0})),
            message(json!({"role": "toolResult", "toolCallId": "c1", "toolName": "f",
                "content": [{"type": "text", "text": "result"}], "isError": false, "timestamp": 4.0})),
        ];
        assert_eq!(
            serialize_conversation(&messages).unwrap(),
            "[User]: hello\n\n[Assistant]: a\n\n[Assistant tool calls]: f(x=1, y=\"z\")\n\n[Tool result]: result"
        );
    }

    #[test]
    fn truncate_truncates_unit_utf16() {
        assert_eq!(truncate_text("abc", 3.0), "abc");
        assert_eq!(truncate_text("abcde", 2.0), "ab\n\n[... 3 more characters truncated]");
        assert_eq!(truncate_text("abc", -1.0), "ab\n\n[... 4 more characters truncated]");
        assert_eq!(truncate_text("abcde", 2.5), "ab\n\n[... 2.5 more characters truncated]");
        assert_eq!(truncate_text("𝄞", 2.0), "𝄞");
        assert_eq!(truncate_text("𝄞", 1.0), "\u{FFFD}\n\n[... 1 more characters truncated]");
    }

    #[test]
    fn summary_text_and_failure() {
        let stop = message(json!({"role": "assistant", "content": [{"type": "text", "text": "  result  "}],
            "api": "a", "provider": "p", "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0,
            "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "total": 0}}, "stopReason": "stop", "timestamp": 1.0}));
        let Message::Assistant(stop) = &stop else { panic!("assistant") };
        assert_eq!(summary_text(stop).as_deref(), Some("result"));

        let error = message(json!({"role": "assistant", "content": [],
            "api": "a", "provider": "p", "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0,
            "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "total": 0}}, "stopReason": "error", "errorMessage": "boom", "timestamp": 1.0}));
        let Message::Assistant(error) = &error else { panic!("assistant") };
        assert_eq!(summary_failure(error), "Summarization failed: boom");
    }

    #[test]
    fn retry_classifier_and_delay() {
        let error = |text: &str| match message(json!({"role": "assistant", "content": [],
            "api": "a", "provider": "p", "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0,
            "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "total": 0}}, "stopReason": "error", "errorMessage": text, "timestamp": 1.0})) {
            Message::Assistant(message) => message,
            _ => panic!("assistant"),
        };
        assert!(is_retryable_assistant_error(&error("rate limit exceeded")));
        assert!(is_retryable_assistant_error(&error("HTTP 503 from gateway")));
        assert!(!is_retryable_assistant_error(&error("a503b")));
        assert!(!is_retryable_assistant_error(&error("billing timeout")));
        assert!(!is_retryable_assistant_error(&error("")));
        let policy = CompactionRetryPolicy {
            enabled: JsOpt::Val(json!(true)),
            max_retries: JsOpt::Val(json!(3.0)),
            base_delay_ms: JsOpt::Val(json!(100.0)),
            max_agent_delay_ms: JsOpt::Absent,
        };
        assert_eq!(retry_delay_ms(&policy, 0.0), 100.0);
        assert_eq!(retry_delay_ms(&policy, 3.0), 400.0);
        let capped = CompactionRetryPolicy {
            max_agent_delay_ms: JsOpt::Val(json!(5000.0)),
            ..policy.clone()
        };
        let nulled = CompactionRetryPolicy {
            max_agent_delay_ms: JsOpt::Null,
            ..policy.clone()
        };
        assert_eq!(retry_delay_ms(&nulled, 0.0), 100.0);
        let big = CompactionRetryPolicy { base_delay_ms: JsOpt::Val(json!(100000.0)), ..policy.clone() };
        assert_eq!(retry_delay_ms(&big, 0.0), DEFAULT_MAX_AGENT_RETRY_DELAY_MS);
        let stringy = CompactionRetryPolicy {
            base_delay_ms: JsOpt::Val(json!("100")),
            ..policy.clone()
        };
        assert_eq!(retry_delay_ms(&stringy, 0.0), 100.0);
        assert_eq!(retry_delay_ms(&capped, 10.0), 5000.0);
        assert_eq!(retry_delay_ms(&capped, 1.5), 5000.0);
        assert!(retry_delay_ms(&policy, 2.0).is_finite());
    }

    #[test]
    fn checkpoint_shape_wire_spread() {
        let request = SummaryRequest {
            attempt: 1.0,
            model: ModelRef { provider: "p".into(), model_id: "m".into() },
            thinking_level: "off".into(),
            stream_options: Map::new(),
            max_tokens: 80.0,
            tail: 2.0,
            first_kept: 2.0,
        };
        let summarize = serde_json::to_value(CompactionCheckpoint::Summarize(request.clone())).unwrap();
        assert_eq!(summarize["phase"], "summarize");
        assert_eq!(summarize["attempt"], 1.0);
        assert!(summarize.get("until").is_none());
        let retry = serde_json::to_value(CompactionCheckpoint::Retry { until: 1100.0, request: request.clone() }).unwrap();
        let keys: Vec<&String> = retry.as_object().unwrap().keys().collect();
        assert_eq!(keys.last().map(|key| key.as_str()), Some("until"));
        assert_eq!(retry["phase"], "retry");
        assert_eq!(
            serde_json::from_value::<CompactionCheckpoint>(retry).unwrap(),
            CompactionCheckpoint::Retry { until: 1100.0, request }
        );
        assert_eq!(
            serde_json::from_value::<CompactionCheckpoint>(json!({"phase": "select"})).unwrap(),
            CompactionCheckpoint::Select
        );
        let resumed = serde_json::from_value::<CompactionCheckpoint>(json!({
            "phase": "retry", "until": null, "attempt": 1.0,
            "model": {"provider": "p", "modelId": "m"}, "thinkingLevel": "off",
            "streamOptions": {}, "maxTokens": 80.0, "tail": 2.0, "firstKept": 2.0
        }))
        .unwrap();
        let CompactionCheckpoint::Retry { until, .. } = resumed else { panic!("retry") };
        assert!(until.is_nan());
        let absent: CompactionCheckpoint = serde_json::from_value(json!({
            "phase": "retry", "attempt": 1.0,
            "model": {"provider": "p", "modelId": "m"}, "thinkingLevel": "off",
            "streamOptions": {}, "maxTokens": 80.0, "tail": 2.0, "firstKept": 2.0
        }))
        .unwrap();
        let CompactionCheckpoint::Retry { until: absent_until, .. } = absent else { panic!("retry") };
        assert!(absent_until.is_nan());
    }

    #[test]
    fn summarized_messages_slice_negative_and_title() {
        let v = view(
            vec![entry(1.0, None), entry(2.0, None)],
            vec![vec![message(json!({"role": "user", "content": "a", "timestamp": 1.0}))],
                 vec![message(json!({"role": "user", "content": "b", "timestamp": 2.0}))]],
            vec![],
        );
        assert_eq!(summarized_messages(&v, 1).len(), 1);
        assert_eq!(summarized_messages(&v, -1).len(), 1);
        assert_eq!(summarized_messages(&v, -5).len(), 0);
        assert_eq!(summarized_messages(&v, 99).len(), 2);
    }

    #[test]
    fn estimate_context_uses_usage_latest() {
        let assistant = message(json!({"role": "assistant", "content": [{"type": "text", "text": "ok"}],
            "api": "a", "provider": "p", "model": "m", "usage": {"input": 10, "output": 0, "cacheRead": 0,
            "cacheWrite": 0, "totalTokens": 10, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "total": 0}}, "stopReason": "stop", "timestamp": 2.0}));
        let user = message(json!({"role": "user", "content": "abcdefghij", "timestamp": 1.0}));
        let v = view(
            vec![entry(1.0, None), entry(2.0, None)],
            vec![vec![user.clone()], vec![assistant.clone()]],
            vec![user, assistant],
        );
        assert_eq!(estimate_context(&v, &[]).unwrap(), 10.0);
        assert_eq!(
            estimate_context(
                &v,
                &[message(json!({"role": "user", "content": "abcdefghij", "timestamp": 9.0}))]
            )
            .unwrap(),
            13.0
        );
    }

    #[test]
    fn estimate_context_view_without_identity_shared() {
        let assistant = message(json!({"role": "assistant", "content": [{"type": "text", "text": "ok"}],
            "api": "a", "provider": "p", "model": "m", "usage": {"input": 10, "output": 0, "cacheRead": 0,
            "cacheWrite": 0, "totalTokens": 10, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "total": 0}}, "stopReason": "stop", "timestamp": 1.0}));
        let v = view(vec![entry(1.0, None)], vec![vec![assistant.clone()]], vec![assistant]);
        assert_eq!(estimate_context(&v, &[]).unwrap(), 10.0);
    }
}
