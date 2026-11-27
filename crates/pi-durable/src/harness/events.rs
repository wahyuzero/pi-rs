use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use pi_chord::watch::{NativeWatch, NativeWatchListener, WatchEnd};
use serde_json::{json, Map, Value};

use crate::errors::{error_message, JsError, ThrownValue};
use crate::harness::agent::agent_doc;
use crate::harness::usage::usage_doc;
use crate::harness::util::scan_all;
use crate::harness::view::{ConversationViews, ViewObserver};
use crate::session::transaction::IdKey;
use crate::session::{ObservedCommit, SessionContext};
use crate::types::{
    CommitChange, ConversationId, DocumentCommitChange, EntryId, TaskQuery, TaskState, TaskStatus,
};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

const NESTED_CALL_KIND: &str = "pi.tool.nested-call";

fn partial_path() -> Vec<Value> {
    vec![json!("docs"), json!("pi.live"), json!("generation"), json!("message")]
}

struct Parts<'a> {
    live: Option<&'a Value>,
    inbox: Option<&'a Value>,
    agent: Option<&'a Value>,
    usage: Option<&'a Value>,
}

fn parts(view: &Value) -> Parts<'_> {
    let docs = view.get("docs");
    Parts {
        live: docs.and_then(|docs| docs.get("pi.live")),
        inbox: docs.and_then(|docs| docs.get("pi.inbox")),
        agent: docs.and_then(|docs| docs.get("pi.agent")),
        usage: docs.and_then(|docs| docs.get("pi.usage")),
    }
}

fn live_get<'a>(live: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    live.and_then(|live| live.get(key))
}

const QUEUED_NOT_FUNCTION: &str = "(inbox?.items ?? []).map is not a function. (In '(inbox?.items ?? []).map((item) => ({ id: item.id, mode: item.mode }))', '(inbox?.items ?? []).map' is undefined)";

fn queued(inbox: Option<&Value>) -> Result<Value, ThrownValue> {
    let items = match inbox.and_then(|inbox| inbox.get("items")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            return Err(ThrownValue::Error(JsError {
                name: "TypeError".to_string(),
                message: QUEUED_NOT_FUNCTION.to_string(),
            }))
        }
    };
    Ok(Value::Array(
        items
            .iter()
            .map(|item| {
                let mut out = Map::new();
                if let Some(id) = item.get("id") {
                    out.insert("id".to_string(), id.clone());
                }
                if let Some(mode) = item.get("mode") {
                    out.insert("mode".to_string(), mode.clone());
                }
                Value::Object(out)
            })
            .collect(),
    ))
}

fn agent_initial() -> Value {
    agent_doc().definition().initial(None).map(Value::Object).expect("initial AgentDoc infallible")
}

fn usage_initial() -> Value {
    usage_doc().definition().initial(None).map(Value::Object).expect("initial UsageDoc infallible")
}

pub fn snapshot_of(view: &Value) -> Result<Value, ThrownValue> {
    let was = parts(view);
    let mut out = Map::new();
    out.insert("type".to_string(), json!("snapshot"));
    out.insert(
        "entries".to_string(),
        view.get("entries").cloned().unwrap_or_else(|| Value::Array(Vec::new())),
    );
    // `live.run === undefined ? {} : { run: { inputs: live.run.inputs } }`.
    if let Some(run) = live_get(was.live, "run") {
        if run.is_null() {
            return Err(ThrownValue::Error(JsError {
                name: "TypeError".to_string(),
                message: "null is not an object (evaluating 'live.run.inputs')".to_string(),
            }));
        }
        let mut projected = Map::new();
        if let Some(inputs) = run.get("inputs") {
            projected.insert("inputs".to_string(), inputs.clone());
        }
        out.insert("run".to_string(), Value::Object(projected));
    }
    // `live.generation === undefined ? {} : { generation: live.generation }`
    // — passthrough verbatim (attempt/message/retry/deferred).
    if let Some(generation) = live_get(was.live, "generation") {
        out.insert("generation".to_string(), generation.clone());
    }
    out.insert(
        "tools".to_string(),
        live_get(was.live, "tools").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([])),
    );
    out.insert(
        "nestedTools".to_string(),
        live_get(was.live, "nestedTools").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([])),
    );
    out.insert(
        "compactions".to_string(),
        live_get(was.live, "compactions").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([])),
    );
    if let Some(failure) = live_get(was.live, "compactionFailure") {
        out.insert("compactionFailure".to_string(), failure.clone());
    }
    out.insert("inbox".to_string(), queued(was.inbox)?);
    out.insert(
        "agent".to_string(),
        was.agent.filter(|value| !value.is_null()).cloned().unwrap_or_else(agent_initial),
    );
    out.insert(
        "usage".to_string(),
        was.usage.filter(|value| !value.is_null()).cloned().unwrap_or_else(usage_initial),
    );
    Ok(Value::Object(out))
}

fn starts_with(path: &[Value], prefix: &[Value]) -> bool {
    prefix.len() <= path.len() && prefix.iter().zip(path).all(|(segment, actual)| segment == actual)
}

fn op_path(op: &Value) -> Option<&Vec<Value>> {
    op.get(1).and_then(Value::as_array)
}

fn identity_changed(view_ops: &[Value], prefix: &[Value]) -> bool {
    view_ops.iter().any(|op| {
        op_path(op).map(|path| starts_with(path, prefix) || starts_with(prefix, path)).unwrap_or(false)
    })
}

// ─── watchEvents (events.ts:164-213) ────────────────────────────────────────

pub struct AgentEventStream {
    pub snapshot: Value,
    watch: Rc<NativeWatch>,
}

impl AgentEventStream {
    pub fn start(&self, listener: NativeWatchListener) -> Result<(), ThrownValue> {
        self.watch.start(listener).map_err(|failure| plain_error(failure.message()))
    }

    /// `stop()`.
    pub fn stop(&self) -> WatchEnd {
        self.watch.stop()
    }

    pub fn closed(&self) -> Option<WatchEnd> {
        self.watch.closed()
    }

    pub fn pump(&self) {
        self.watch.pump();
    }
}

pub fn watch_events(
    views: &Rc<ConversationViews>,
    conversation_id: ConversationId,
    context: &SessionContext,
) -> Result<AgentEventStream, ThrownValue> {
    let held: Rc<RefCell<HashSet<IdKey>>> = Rc::new(RefCell::new(HashSet::new()));
    let current: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Null));
    let snapshot_slot: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let watch_slot: Rc<RefCell<Option<Rc<NativeWatch>>>> = Rc::new(RefCell::new(None));
    let session = views.report_session();

    let create_held = Rc::clone(&held);
    let create_current = Rc::clone(&current);
    let create_snapshot = Rc::clone(&snapshot_slot);
    let create_watch_slot = Rc::clone(&watch_slot);
    let create_session = session.clone();
    let storage_ctx = context.storage_ctx();

    views.attach(
        conversation_id,
        Box::new(move |initial: &Value, release, storage| {
            let query = TaskQuery {
                conversation_id: Some(conversation_id),
                kind: Some("pi.generation".to_string()),
                status: Some(TaskStatus::Completing),
                abort_requested: None,
                background: None,
                order: None,
            };
            let completing =
                scan_all(|cursor| storage.borrow_mut().scan_tasks(&query, 100.0, cursor, &storage_ctx))
                    .map_err(|error| plain_error(error.message()))?;
            *create_held.borrow_mut() = completing.iter().map(|record| IdKey::new(record.base.id)).collect();
            *create_current.borrow_mut() = initial.clone();
            *create_snapshot.borrow_mut() = Some(snapshot_of(initial)?);
            let replace_current = Rc::clone(&create_current);
            let watch = Rc::new(NativeWatch::new(
                Value::Array(Vec::new()),
                Some(Box::new(move || release())),
                Some(Box::new(move |message: &str| {
                    create_session.report(&ThrownValue::Error(JsError {
                        name: "Error".to_string(),
                        message: message.to_string(),
                    }));
                })),
                Some(Box::new(move || match snapshot_of(&replace_current.borrow()) {
                    Ok(snapshot) => json!([snapshot]),
                    Err(_) => json!([]),
                })),
            ));
            let advance_watch = Rc::clone(&watch);
            let end_watch = Rc::clone(&watch);
            let publication_held = Rc::clone(&create_held);
            let publication_current = Rc::clone(&create_current);
            *create_watch_slot.borrow_mut() = Some(watch);
            Ok(Rc::new(ViewObserver {
                advance: None,
                publication: Some(Rc::new(
                    move |before: &Value,
                          after: &Value,
                          ops: &[Value],
                          publication: &ObservedCommit,
                          commit_context: &SessionContext| {
                        *publication_current.borrow_mut() = after.clone();
                        let events = translate(
                            conversation_id,
                            before,
                            after,
                            ops,
                            publication,
                            &mut publication_held.borrow_mut(),
                        );
                        if !events.is_empty() {
                            advance_watch.advance(Value::Array(events), commit_context.context.clone());
                        }
                    },
                )),
                end: Rc::new(move |failure: Option<&ThrownValue>| {
                    end_watch.end(failure.map(error_message));
                }),
            }))
        }),
        context,
    )?;
    // Like a watch, the acquisition context governs the stream's lifetime.
    let signal = context.abort_state();
    if signal.aborted {
        if let Some(watch) = watch_slot.borrow().as_ref() {
            watch.cancel();
        }
        return Err(crate::harness::view::cancellation_error(&signal));
    }
    if let Some(watch) = watch_slot.borrow().as_ref() {
        watch.observe_cancellation(&signal).map_err(|failure| plain_error(failure.message()))?;
    }
    let snapshot = snapshot_slot.borrow_mut().take().expect("create populates snapshot");
    let watch = watch_slot.borrow_mut().take().expect("create populates watch");
    Ok(AgentEventStream { snapshot, watch })
}

// ─── translate (events.ts:226-417) ──────────────────────────────────────────

fn map_set<T>(entries: &mut Vec<(Value, T)>, key: Value, value: T) {
    if let Some(slot) = entries.iter_mut().find(|(existing, _)| *existing == key) {
        slot.1 = value;
    } else {
        entries.push((key, value));
    }
}

fn result_of(entries: &[crate::types::EntryRecord], call_id: &str) -> Option<usize> {
    entries.iter().position(|entry| {
        entry
            .model
            .as_ref()
            .and_then(|model| model.first())
            .map(|message| message.role() == "toolResult" && message_tool_call_id(message) == Some(call_id))
            .unwrap_or(false)
    })
}

fn message_tool_call_id(message: &pi_ai::types::Message) -> Option<&str> {
    match message {
        pi_ai::types::Message::ToolResult(result) => Some(&result.tool_call_id),
        _ => None,
    }
}

fn slot_is_nested(slot: &Value) -> bool {
    slot.get("parentCallId").is_some()
}

fn call_of(slot: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(call_id) = slot.get("callId") {
        out.insert("toolCallId".to_string(), call_id.clone());
    }
    if let Some(name) = slot.get("name") {
        out.insert("toolName".to_string(), name.clone());
    }
    if let Some(task_id) = slot.get("taskId") {
        out.insert("taskId".to_string(), task_id.clone());
    }
    if slot_is_nested(slot) {
        if let Some(parent_call) = slot.get("parentCallId") {
            out.insert("parentToolCallId".to_string(), parent_call.clone());
        }
        if let Some(parent_task) = slot.get("parentTaskId") {
            out.insert("parentTaskId".to_string(), parent_task.clone());
        }
    }
    out
}

fn state_status(state: &TaskState) -> &str {
    state.status_str().unwrap_or("")
}

fn outcome_failure_message(state: &TaskState) -> Option<String> {
    match state {
        TaskState::Completing { outcome } | TaskState::Terminal { outcome } => match outcome {
            crate::types::TaskOutcome::Faulted { error } => Some(error.message.clone()),
            crate::types::TaskOutcome::Orphaned { reason } => Some(reason.clone()),
            _ => None,
        },
        TaskState::Raw(value) if matches!(state.status_str(), Some("completing" | "terminal")) => {
            let outcome = value.get("outcome")?;
            match outcome.get("status").and_then(Value::as_str) {
                Some("faulted") => outcome.get("error")?.get("message").and_then(Value::as_str).map(str::to_string),
                Some("orphaned") => outcome.get("reason").and_then(Value::as_str).map(str::to_string),
                _ => None,
            }
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum FirstInput {
    /// `undefined`.
    Missing,
    Json(Value),
    Unit(u16),
}

fn first_input(run: Option<&Value>) -> Result<FirstInput, ()> {
    let Some(run) = run else { return Ok(FirstInput::Missing) };
    match run {
        Value::Null => Ok(FirstInput::Missing),
        Value::Object(map) => match map.get("inputs") {
            None => Err(()),
            Some(inputs) => index_zero(inputs),
        },
        _ => Err(()),
    }
}

fn index_zero(value: &Value) -> Result<FirstInput, ()> {
    match value {
        Value::Null => Err(()),
        Value::Array(items) => Ok(items.first().cloned().map_or(FirstInput::Missing, FirstInput::Json)),
        Value::String(text) => Ok(match pi_ai::jssemantics::utf16_units(text).first().copied() {
            None => FirstInput::Missing,
            Some(unit) if (0xD800..=0xDFFF).contains(&unit) => FirstInput::Unit(unit),
            Some(unit) => {
                let character = char::from_u32(u32::from(unit)).expect("unit non-surrogate = char BMP");
                FirstInput::Json(Value::String(character.to_string()))
            }
        }),
        Value::Object(map) => Ok(map.get("0").cloned().map_or(FirstInput::Missing, FirstInput::Json)),
        Value::Number(_) | Value::Bool(_) => Ok(FirstInput::Missing),
    }
}

pub(crate) fn translate(
    conversation_id: ConversationId,
    before: &Value,
    after: &Value,
    view_ops: &[Value],
    publication: &ObservedCommit,
    held: &mut HashSet<IdKey>,
) -> Vec<Value> {
    let mut entries: Vec<crate::types::EntryRecord> = Vec::new();
    // `tasks` — Map<TaskId, TaskChange["value"]> insert-order (K1).
    let mut tasks: Vec<(Value, crate::types::TaskRecord)> = Vec::new();
    let mut submissions: Vec<crate::types::SubmissionRecord> = Vec::new();
    let mut nested_results: Vec<(Value, Value)> = Vec::new();
    let memory_changes: Vec<CommitChange> = match publication {
        ObservedCommit::Memory { changes } => {
            changes.iter().map(|change| CommitChange::Document(change.clone())).collect()
        }
        _ => Vec::new(),
    };
    let changes: Vec<&CommitChange> = match publication {
        ObservedCommit::Stored { changes, .. } => changes.iter().collect(),
        ObservedCommit::Memory { .. } => memory_changes.iter().collect(),
    };
    for change in changes {
        match change {
            CommitChange::Document(DocumentCommitChange::Document { record, conversation_id: owner, value, .. }) => {
                if record.kind == NESTED_CALL_KIND && value.is_some() && *owner == Some(conversation_id) {
                    let state = value.as_ref().expect("checked is_some");
                    let task_id = state.get("taskId");
                    let result = state.get("result");
                    if let (Some(task_id), Some(result)) = (task_id, result) {
                        map_set(&mut nested_results, task_id.clone(), result.clone());
                    }
                }
            }
            CommitChange::Table(crate::types::TableCommitChange::Entry { value }) => {
                if value.conversation_id == conversation_id {
                    entries.push(value.clone());
                }
            }
            CommitChange::Table(crate::types::TableCommitChange::Task { value }) => {
                if value.base.conversation_id == conversation_id {
                    map_set(&mut tasks, json!(value.base.id), value.clone());
                }
            }
            CommitChange::Table(crate::types::TableCommitChange::Submission { value }) => {
                if value.base.conversation_id == conversation_id {
                    submissions.push(value.clone());
                }
            }
            _ => {}
        }
    }
    if view_ops.is_empty() && entries.is_empty() && tasks.is_empty() && submissions.is_empty() {
        return Vec::new();
    }
    let was = parts(before);
    let now = parts(after);
    let malformed = [
        live_get(was.live, "tools"),
        live_get(was.live, "nestedTools"),
        live_get(was.live, "compactions"),
        live_get(now.live, "tools"),
        live_get(now.live, "nestedTools"),
        live_get(now.live, "compactions"),
    ]
    .iter()
    .any(|value| value.map(|value| !value.is_null() && !value.is_array()).unwrap_or(false));
    if malformed {
        return Vec::new();
    }
    submissions.sort_by(|a, b| a.base.id.partial_cmp(&b.base.id).unwrap_or(std::cmp::Ordering::Equal));
    let mut events: Vec<Value> = Vec::new();

    let slots_before = slot_index(live_get(was.live, "tools"), "callId");
    let slots = live_get(now.live, "tools").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([]));
    let nested_before = slot_index(live_get(was.live, "nestedTools"), "taskId");
    let nested =
        live_get(now.live, "nestedTools").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([]));
    let slots_list = slots.as_array().expect("slots array");
    let nested_list = nested.as_array().expect("nested array");
    for slot in slots_list.iter().chain(nested_list.iter()) {
        let is_nested = slot_is_nested(slot);
        let index = if is_nested { &nested_before } else { &slots_before };
        let previous = slot
            .get(if is_nested { "taskId" } else { "callId" })
            .and_then(|key| index.iter().find(|(existing, _)| *existing == *key))
            .map(|(_, value)| value);
        if slot.get("status").and_then(Value::as_str) != Some("running")
            || previous
                .map(|previous| previous.get("status").and_then(Value::as_str) == Some("running"))
                .unwrap_or(false)
        {
            continue;
        }
        let checkpoint = slot
            .get("taskId")
            .and_then(|task_id| tasks.iter().find(|(key, _)| *key == *task_id))
            .and_then(|(_, record)| state_checkpoint(&record.state));
        let mut event = Map::new();
        event.insert("type".to_string(), json!("tool_execution_start"));
        for (key, value) in call_of(slot) {
            event.insert(key, value);
        }
        let args = if is_nested {
            slot.get("arguments").cloned()
        } else {
            Some(
                checkpoint
                    .and_then(|checkpoint| checkpoint.get("arguments"))
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            )
        };
        if let Some(args) = args {
            event.insert("args".to_string(), args);
        }
        events.push(Value::Object(event));
    }
    let partial_before = live_get(was.live, "generation").and_then(|generation| generation.get("message"));
    let partial = live_get(now.live, "generation").and_then(|generation| generation.get("message"));
    if let Some(partial) = partial {
        if partial_before.is_none() {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("message_start"));
            event.insert("message".to_string(), partial.clone());
            events.push(Value::Object(event));
        } else if identity_changed(view_ops, &partial_path()) {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("message_update"));
            if let Some(usage) = partial.get("usage") {
                event.insert("usage".to_string(), usage.clone());
            }
            event.insert("changes".to_string(), message_changes(view_ops, partial));
            events.push(Value::Object(event));
        }
    }
    for (label, list, key) in [("tools", &slots, "callId"), ("nestedTools", &nested, "taskId")] {
        for (at, slot) in list.as_array().expect("slot array").iter().enumerate() {
            let Some(previous) = slot
                .get(key)
                .and_then(|key_value| {
                    let index = if label == "tools" { &slots_before } else { &nested_before };
                    index.iter().find(|(existing, _)| *existing == *key_value)
                })
                .map(|(_, value)| value)
            else {
                continue;
            };
            if slot.get("status").and_then(Value::as_str) != Some("running")
                || previous.get("status").and_then(Value::as_str) != Some("running")
            {
                continue;
            }
            let update = tool_update(view_ops, &[json!(label), json!(at)], slot, previous);
            let Some(update) = update else { continue };
            let mut event = Map::new();
            event.insert("type".to_string(), json!("tool_execution_update"));
            for (key, value) in call_of(slot) {
                event.insert(key, value);
            }
            for (key, value) in update {
                event.insert(key, value);
            }
            events.push(Value::Object(event));
        }
    }
    let generation = live_get(now.live, "generation");
    let generation_before = live_get(was.live, "generation");
    if let Some(retry) = generation.and_then(|generation| generation.get("retry")) {
        if generation_before.and_then(|generation| generation.get("retry")).is_none() {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("auto_retry_start"));
            if let Some(attempt) = generation.and_then(|generation| generation.get("attempt")) {
                event.insert("attempt".to_string(), attempt.clone());
            }
            if let Some(at) = retry.get("at") {
                event.insert("at".to_string(), at.clone());
            }
            if let Some(error) = retry.get("error") {
                event.insert("errorMessage".to_string(), error.clone());
            }
            events.push(Value::Object(event));
        }
    }
    if let Some(generation_before) = generation_before {
        if let Some(attempt) = generation_before.get("attempt") {
            if generation_before.get("retry").is_some()
                && generation.and_then(|generation| generation.get("retry")).is_none()
            {
                let mut event = Map::new();
                event.insert("type".to_string(), json!("auto_retry_end"));
                event.insert("attempt".to_string(), attempt.clone());
                events.push(Value::Object(event));
            }
        }
    }
    if let Some(deferred) = generation.and_then(|generation| generation.get("deferred")) {
        let poll_at = deferred.get("pollAt");
        let poll_at_before =
            generation_before.and_then(|generation| generation.get("deferred")).and_then(|deferred| deferred.get("pollAt"));
        if poll_at != poll_at_before {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("deferred_poll"));
            if let Some(poll_at) = poll_at {
                event.insert("pollAt".to_string(), poll_at.clone());
            }
            events.push(Value::Object(event));
        }
    }

    let mut tool_ends: Vec<(Map<String, Value>, Option<usize>)> = Vec::new();
    {
        let mut end_tool = |slot: &Value, entry_id: Option<EntryId>| {
            let entry = entry_id.and_then(|entry_id| entries.iter().position(|entry| entry.id == entry_id));
            tool_ends.push((call_of(slot), entry));
        };
        for (_, previous) in &slots_before {
            if previous.get("status").and_then(Value::as_str) == Some("done") {
                continue;
            }
            let previous_call = previous.get("callId").cloned().unwrap_or(Value::Null);
            let found = slots_list
                .iter()
                .find(|candidate| candidate.get("callId").map(|call| call == &previous_call).unwrap_or(false));
            match found {
                Some(slot) => {
                    if slot.get("status").and_then(Value::as_str) == Some("done") {
                        end_tool(slot, slot.get("entry").and_then(Value::as_f64));
                    }
                }
                None => {
                    let entry = previous
                        .get("callId")
                        .and_then(Value::as_str)
                        .and_then(|call_id| result_of(&entries, call_id))
                        .map(|at| entries[at].id);
                    end_tool(previous, entry);
                }
            }
        }
        for slot in slots_list {
            let absent_before = !slot
                .get("callId")
                .map(|key| slots_before.iter().any(|(existing, _)| *existing == *key))
                .unwrap_or(false);
            if slot.get("status").and_then(Value::as_str) == Some("done") && absent_before {
                end_tool(slot, slot.get("entry").and_then(Value::as_f64));
            }
        }
    }
    {
        let end_nested = |events: &mut Vec<Value>, slot: &Value| {
            let result = slot
                .get("taskId")
                .and_then(|task_id| nested_results.iter().find(|(key, _)| *key == *task_id))
                .map(|(_, result)| result.clone());
            let mut event = Map::new();
            event.insert("type".to_string(), json!("tool_execution_end"));
            for (key, value) in call_of(slot) {
                event.insert(key, value);
            }
            if let Some(result) = result {
                event.insert("result".to_string(), result);
            }
            events.push(Value::Object(event));
        };
        let mut reversed_before: Vec<&Value> = nested_before.iter().map(|(_, value)| value).collect();
        reversed_before.reverse();
        for previous in reversed_before {
            if previous.get("status").and_then(Value::as_str) == Some("done") {
                continue;
            }
            let previous_task = previous.get("taskId").cloned().unwrap_or(Value::Null);
            let found = nested_list
                .iter()
                .find(|candidate| candidate.get("taskId").map(|task| task == &previous_task).unwrap_or(false));
            let ended = match found {
                Some(slot) if slot.get("status").and_then(Value::as_str) == Some("done") => Some(slot),
                None => Some(previous),
                _ => None,
            };
            if let Some(slot) = ended {
                end_nested(&mut events, slot);
            }
        }
        let mut reversed_now: Vec<&Value> = nested_list.iter().collect();
        reversed_now.reverse();
        for slot in reversed_now {
            let absent_before = !slot
                .get("taskId")
                .map(|key| nested_before.iter().any(|(existing, _)| *existing == *key))
                .unwrap_or(false);
            if slot.get("status").and_then(Value::as_str) == Some("done") && absent_before {
                end_nested(&mut events, slot);
            }
        }
    }

    let mut assistant_appended = false;
    for (entry_at, entry) in entries.iter().enumerate() {
        for (call, end_entry) in &tool_ends {
            if *end_entry == Some(entry_at) {
                let mut event = Map::new();
                event.insert("type".to_string(), json!("tool_execution_end"));
                for (key, value) in call {
                    event.insert(key.clone(), value.clone());
                }
                event.insert("entry".to_string(), serde_json::to_value(entry).expect("entry serializable"));
                events.push(Value::Object(event));
            }
        }
        let message = entry.model.as_ref().and_then(|model| model.first());
        let Some(message) = message else {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("entry_appended"));
            event.insert("entry".to_string(), serde_json::to_value(entry).expect("entry serializable"));
            events.push(Value::Object(event));
            continue;
        };
        let streamed = message.role() == "assistant" && partial_before.is_some() && !assistant_appended;
        if message.role() == "assistant" {
            assistant_appended = true;
        }
        if !streamed {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("message_start"));
            event.insert("message".to_string(), serde_json::to_value(message).expect("message serializable"));
            events.push(Value::Object(event));
        }
        let mut event = Map::new();
        event.insert("type".to_string(), json!("message_end"));
        event.insert("entry".to_string(), serde_json::to_value(entry).expect("entry serializable"));
        events.push(Value::Object(event));
    }
    for (call, end_entry) in &tool_ends {
        if end_entry.is_none() {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("tool_execution_end"));
            for (key, value) in call {
                event.insert(key.clone(), value.clone());
            }
            events.push(Value::Object(event));
        }
    }

    let compactions_before =
        live_get(was.live, "compactions").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([]));
    let compactions =
        live_get(now.live, "compactions").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([]));
    let failure = live_get(now.live, "compactionFailure");
    let before_list = compactions_before.as_array().expect("compactions array");
    let now_list = compactions.as_array().expect("compactions array");
    for status in before_list {
        let task_id = status.get("taskId");
        let still_there = now_list.iter().any(|candidate| candidate.get("taskId") == task_id);
        if !still_there {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("compaction_end"));
            if let Some(task_id) = task_id {
                event.insert("taskId".to_string(), task_id.clone());
            }
            if let Some(reason) = status.get("reason") {
                event.insert("reason".to_string(), reason.clone());
            }
            // `failure?.taskId === taskId` → error = failure.error.
            let matches = failure.and_then(|failure| failure.get("taskId")) == task_id;
            let error = matches.then(|| failure.and_then(|failure| failure.get("error")).cloned()).flatten();
            if let Some(error) = error {
                event.insert("error".to_string(), error);
            }
            events.push(Value::Object(event));
        }
    }
    let mut turn_ended = false;
    for (_, task) in &tasks {
        let status = state_status(&task.state);
        if task.base.kind == "pi.generation" && status == "completing" && !held.contains(&IdKey::new(task.base.id)) {
            held.insert(IdKey::new(task.base.id));
            turn_ended = true;
        }
        if status != "terminal" {
            continue;
        }
        if task.base.kind == "pi.generation" && !held.remove(&IdKey::new(task.base.id)) {
            turn_ended = true;
        }
        if let Some(message) = outcome_failure_message(&task.state) {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("task_failed"));
            event.insert("taskId".to_string(), json!(task.base.id));
            event.insert("kind".to_string(), json!(task.base.kind));
            event.insert("message".to_string(), json!(message));
            events.push(Value::Object(event));
        }
    }
    if turn_ended {
        events.push(json!({ "type": "turn_end" }));
    }
    let run = live_get(now.live, "run");
    let run_before = live_get(was.live, "run");
    let run_changed = match (first_input(run), first_input(run_before)) {
        (Ok(now_input), Ok(before_input)) => now_input != before_input,
        _ => return Vec::new(),
    };
    if matches!(run, Some(Value::Null)) || (run_changed && matches!(run_before, Some(Value::Null))) {
        return Vec::new();
    }
    if run_before.is_some() && run_changed {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("run_end"));
        if let Some(inputs) = run_before.and_then(|run| run.get("inputs")) {
            event.insert("inputs".to_string(), inputs.clone());
        }
        events.push(Value::Object(event));
    }

    for record in &submissions {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("submission"));
        event.insert("record".to_string(), serde_json::to_value(record).expect("submission record serializable"));
        events.push(Value::Object(event));
    }
    if identity_changed(view_ops, &[json!("docs"), json!("pi.inbox")]) {
        let Ok(items) = queued(now.inbox) else { return Vec::new() };
        let mut event = Map::new();
        event.insert("type".to_string(), json!("inbox_update"));
        event.insert("items".to_string(), items);
        events.push(Value::Object(event));
    }
    if identity_changed(view_ops, &[json!("docs"), json!("pi.agent")]) {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("agent_changed"));
        event.insert(
            "agent".to_string(),
            now.agent.filter(|value| !value.is_null()).cloned().unwrap_or_else(agent_initial),
        );
        events.push(Value::Object(event));
    }
    if identity_changed(view_ops, &[json!("docs"), json!("pi.usage")]) {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("usage_changed"));
        event.insert(
            "usage".to_string(),
            now.usage.filter(|value| !value.is_null()).cloned().unwrap_or_else(usage_initial),
        );
        events.push(Value::Object(event));
    }
    for status in now_list {
        let task_id = status.get("taskId");
        let was_there = before_list.iter().any(|candidate| candidate.get("taskId") == task_id);
        if !was_there {
            let mut event = Map::new();
            event.insert("type".to_string(), json!("compaction_start"));
            if let Some(task_id) = task_id {
                event.insert("taskId".to_string(), task_id.clone());
            }
            if let Some(reason) = status.get("reason") {
                event.insert("reason".to_string(), reason.clone());
            }
            if let Some(blocking) = status.get("blocking") {
                event.insert("blocking".to_string(), blocking.clone());
            }
            events.push(Value::Object(event));
        }
    }
    if run.is_some() && run_changed {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("run_start"));
        if let Some(inputs) = run.and_then(|run| run.get("inputs")) {
            event.insert("inputs".to_string(), inputs.clone());
        }
        events.push(Value::Object(event));
    }
    if let Some(run) = run {
        let task_id = run.get("taskId");
        let before_task = run_before.and_then(|run| run.get("taskId"));
        if task_id != before_task
            && task_id
                .and_then(|task_id| tasks.iter().find(|(key, _)| *key == *task_id))
                .map(|(_, task)| task.base.kind == "pi.generation")
                .unwrap_or(false)
        {
            events.push(json!({ "type": "turn_start" }));
        }
    }
    events
}

fn state_checkpoint(state: &TaskState) -> Option<&Value> {
    state.checkpoint_value()
}

type SlotIndex = Vec<(Value, Value)>;

fn slot_index(list: Option<&Value>, key: &str) -> SlotIndex {
    let mut out: SlotIndex = Vec::new();
    let Some(items) = list.and_then(Value::as_array) else {
        return out;
    };
    for slot in items {
        if let Some(key_value) = slot.get(key) {
            map_set(&mut out, key_value.clone(), slot.clone());
        }
    }
    out
}

fn message_changes(view_ops: &[Value], message: &Value) -> Value {
    let mut changes: Vec<Value> = Vec::new();
    let mut whole: Vec<Value> = Vec::new();
    let partial = partial_path();
    for op in view_ops {
        let Some(path) = op_path(op) else { continue };
        if !starts_with(path, &partial) {
            if starts_with(&partial, path) {
                return json!([{ "type": "message", "message": message }]);
            }
            continue;
        }
        let rest = &path[partial.len()..];
        if rest.first().map(|segment| segment == &json!("usage")).unwrap_or(false) {
            continue;
        }
        if !rest.first().map(|segment| segment == &json!("content")).unwrap_or(false) {
            return json!([{ "type": "message", "message": message }]);
        }
        if rest.len() == 1 {
            if op.get(0).and_then(Value::as_str) != Some("p") || op.get(3).and_then(Value::as_f64) != Some(0.0) {
                return json!([{ "type": "message", "message": message }]);
            }
            let at = op.get(2).and_then(Value::as_f64).unwrap_or(0.0);
            let items = op.get(4).and_then(Value::as_array).cloned().unwrap_or_default();
            for (offset, block) in items.iter().enumerate() {
                let kind = match block.get("type").and_then(Value::as_str) {
                    Some("text") => "text_start",
                    Some("thinking") => "thinking_start",
                    _ => "toolcall_start",
                };
                let mut change = Map::new();
                change.insert("type".to_string(), json!(kind));
                change.insert("contentIndex".to_string(), json!(at + offset as f64));
                change.insert("block".to_string(), block.clone());
                changes.push(Value::Object(change));
            }
            continue;
        }
        let content_index = rest[1].clone();
        let field = rest.get(2);
        // `whole.has(contentIndex)` — SameValueZero (Value equality).
        if whole.iter().any(|existing| *existing == content_index) {
            continue;
        }
        let is_append = op.get(0).and_then(Value::as_str) == Some("a");
        let field_text = field.map(|value| value == &json!("text")).unwrap_or(false);
        let field_thinking = field.map(|value| value == &json!("thinking")).unwrap_or(false);
        if is_append && rest.len() == 3 && (field_text || field_thinking) {
            let mut change = Map::new();
            change.insert("type".to_string(), json!(if field_text { "text_delta" } else { "thinking_delta" }));
            change.insert("contentIndex".to_string(), content_index.clone());
            change.insert("delta".to_string(), op.get(2).cloned().unwrap_or(Value::Null));
            changes.push(Value::Object(change));
        } else if is_append && field.map(|value| value == &json!("arguments")).unwrap_or(false) {
            let mut change = Map::new();
            change.insert("type".to_string(), json!("toolcall_delta"));
            change.insert("contentIndex".to_string(), content_index.clone());
            change.insert("path".to_string(), Value::Array(rest[3..].to_vec()));
            change.insert("delta".to_string(), op.get(2).cloned().unwrap_or(Value::Null));
            changes.push(Value::Object(change));
        } else {
            whole.push(content_index.clone());
            let mut change = Map::new();
            change.insert("type".to_string(), json!("block"));
            change.insert("contentIndex".to_string(), content_index.clone());
            if let Some(block) = content_at(message, &content_index) {
                change.insert("block".to_string(), block);
            }
            changes.push(Value::Object(change));
        }
    }
    Value::Array(changes)
}

fn content_at(message: &Value, content_index: &Value) -> Option<Value> {
    let content = message.get("content").and_then(Value::as_array)?;
    let index: Option<usize> = match content_index {
        Value::Number(number) => number
            .as_f64()
            .filter(|value| *value >= 0.0 && value.fract() == 0.0 && *value <= usize::MAX as f64)
            .map(|value| value as usize),
        Value::String(text) => {
            if text.is_empty()
                || (text.len() > 1 && text.starts_with('0'))
                || !text.bytes().all(|byte| byte.is_ascii_digit())
            {
                None
            } else {
                text.parse::<usize>().ok()
            }
        }
        _ => None,
    };
    content.get(index?).cloned()
}

fn slot_reference_differ(
    view_ops: &[Value],
    path: &[Value],
    now: Option<&Value>,
    before: Option<&Value>,
) -> bool {
    match (now, before) {
        (None, None) => false,
        (Some(a), Some(b)) if a.is_object() && b.is_object() || a.is_array() && b.is_array() => {
            identity_changed(view_ops, path)
        }
        (Some(a), Some(b)) => a != b,
        _ => true,
    }
}

fn tool_update(view_ops: &[Value], at: &[Value], slot: &Value, previous: &Value) -> Option<Map<String, Value>> {
    let mut output_path = vec![json!("docs"), json!("pi.live")];
    output_path.extend_from_slice(at);
    output_path.push(json!("output"));
    let mut trim_start = 0.0f64;
    let mut append = String::new();
    let mut set = false;
    for op in view_ops {
        let Some(path) = op_path(op) else { continue };
        if !starts_with(path, &output_path) {
            continue;
        }
        match op.get(0).and_then(Value::as_str) {
            Some("t") => trim_start += op.get(2).and_then(Value::as_f64).unwrap_or(f64::NAN),
            Some("a") => append.push_str(op.get(2).and_then(Value::as_str).unwrap_or_default()),
            _ => set = true,
        }
    }
    let output = slot.get("output");
    let output_before = previous.get("output");
    let mut update: Map<String, Value> = Map::new();
    let output_differ = match (output, output_before) {
        (None, None) => false,
        (Some(a), Some(b)) => a != b,
        _ => true,
    };
    if set || (output_differ && trim_start == 0.0 && append.is_empty()) {
        update.insert(
            "output".to_string(),
            json!({ "set": output.filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!("")) }),
        );
    } else if trim_start > 0.0 || !append.is_empty() {
        // `{ ...(trimStart > 0 ? { trimStart } : {}), ...(append === "" ? {} : { append }) }`.
        let mut projected = Map::new();
        if trim_start > 0.0 {
            projected.insert("trimStart".to_string(), json!(trim_start));
        }
        if !append.is_empty() {
            projected.insert("append".to_string(), json!(append));
        }
        update.insert("output".to_string(), Value::Object(projected));
    }
    let mut details_path = vec![json!("docs"), json!("pi.live")];
    details_path.extend_from_slice(at);
    details_path.push(json!("details"));
    if slot_reference_differ(view_ops, &details_path, slot.get("details"), previous.get("details")) {
        update.insert(
            "details".to_string(),
            slot.get("details").filter(|value| !value.is_null()).cloned().unwrap_or(Value::Null),
        );
    }
    let mut diagnostics_path = vec![json!("docs"), json!("pi.live")];
    diagnostics_path.extend_from_slice(at);
    diagnostics_path.push(json!("diagnostics"));
    if slot_reference_differ(
        view_ops,
        &diagnostics_path,
        slot.get("diagnostics"),
        previous.get("diagnostics"),
    ) {
        update.insert(
            "diagnostics".to_string(),
            slot.get("diagnostics").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!([])),
        );
    }
    if update.is_empty() {
        None
    } else {
        Some(update)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_of_projection_and_default() {
        let view = json!({
            "conversation": {"id": 1.0},
            "entries": [{"id": 5.0, "conversationId": 1.0, "kind": "user"}],
            "docs": {
                "pi.live": {"run": {"taskId": 7.0, "inputs": [3.0, 4.0]}, "generation": {"attempt": 2.0},
                    "tools": [{"callId": "c", "name": "n", "status": "running"}],
                    "compactionFailure": {"taskId": 9.0, "reason": "threshold", "error": "boom"}},
                "pi.inbox": {"items": [{"id": 3.0, "mode": "steer", "content": {}}, {"id": 4.0, "mode": "write"}]},
                "pi.agent": {"model": "m"}
            }
        });
        let snapshot = snapshot_of(&view).expect("valid snapshot");
        let keys: Vec<String> = snapshot.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "type", "entries", "run", "generation", "tools", "nestedTools", "compactions",
                "compactionFailure", "inbox", "agent", "usage"
            ]
        );
        assert_eq!(snapshot.get("run").unwrap(), &json!({"inputs": [3.0, 4.0]}));
        // generation passthrough.
        assert_eq!(snapshot.get("generation").unwrap(), &json!({"attempt": 2.0}));
        assert_eq!(
            snapshot.get("inbox").unwrap(),
            &json!([{"id": 3.0, "mode": "steer"}, {"id": 4.0, "mode": "write"}])
        );
        assert_eq!(snapshot.get("agent").unwrap(), &json!({"model": "m"}));
        // nestedTools/compactions default [].
        assert_eq!(snapshot.get("nestedTools").unwrap(), &json!([]));
        assert_eq!(snapshot.get("compactions").unwrap(), &json!([]));
        assert_eq!(snapshot.get("compactionFailure").unwrap()["error"], json!("boom"));
        let empty = snapshot_of(&json!({"conversation": {}, "entries": [], "docs": {}})).expect("valid snapshot");
        assert_eq!(empty.get("agent").unwrap(), &json!({}));
        assert_eq!(empty.get("usage").unwrap(), &json!({"models": {}, "tools": {}}));
        assert_eq!(empty.get("run"), None);
        assert_eq!(empty.get("compactionFailure"), None);
    }

    #[test]
    fn identity_changed_relation_prefix() {
        let ops = vec![
            json!(["s", ["docs", "pi.live", "tools", 0, "output"], "x"]),
            json!(["p", ["entries"], 1.0, 0.0, []]),
        ];
        let output_path = vec![json!("docs"), json!("pi.live"), json!("tools"), json!(0), json!("output")];
        let details_path = vec![json!("docs"), json!("pi.live"), json!("tools"), json!(0), json!("details")];
        assert!(identity_changed(&ops, &output_path));
        assert!(!identity_changed(&ops, &details_path));
        assert!(identity_changed(&[json!(["s", ["docs", "pi.live"], {}])], &[json!("docs"), json!("pi.live"), json!("tools")]));
        assert!(!identity_changed(&ops, &[json!("docs"), json!("pi.inbox")]));
    }

    #[test]
    fn queued_and_run_inputs_semantics_js() {
        assert!(queued(Some(&json!({"items": {"not": "array"}}))).is_err());
        assert!(queued(Some(&json!({"items": 5}))).is_err());
        assert_eq!(queued(Some(&json!({"items": null}))).unwrap(), json!([]));
        assert_eq!(queued(None).unwrap(), json!([]));
        assert_eq!(
            queued(Some(&json!({"items": [{"id": 1, "mode": "steer", "x": 2}]}))).unwrap(),
            json!([{"id": 1, "mode": "steer"}])
        );

        // run?.inputs[0] — property access JS.
        assert_eq!(first_input(None).unwrap(), FirstInput::Missing);
        assert_eq!(first_input(Some(&json!({"inputs": [1, 2]}))).unwrap(), FirstInput::Json(json!(1)));
        assert_eq!(first_input(Some(&json!({"inputs": "ab"}))).unwrap(), FirstInput::Json(json!("a")));
        assert_eq!(first_input(Some(&json!({"inputs": "𝄞x"}))).unwrap(), FirstInput::Unit(0xD834));
        assert_eq!(first_input(Some(&json!({"inputs": {"0": "z"}}))).unwrap(), FirstInput::Json(json!("z")));
        assert_eq!(first_input(Some(&json!({"inputs": 5}))).unwrap(), FirstInput::Missing);
        assert!(first_input(Some(&json!({"inputs": null}))).is_err());
        assert!(first_input(Some(&json!({"taskId": 9}))).is_err());
    }

    #[test]
    fn message_changes_splice_and_delta() {
        let message = json!({"role": "assistant", "content": [
            {"type": "text", "text": "hello"}, {"type": "toolcall", "id": "c1", "arguments": {"a": "1"}}
        ]});
        let ops = vec![
            json!(["p", ["docs", "pi.live", "generation", "message", "content"], 0.0, 0.0,
                [{"type": "text", "text": "h"}, {"type": "toolcall", "id": "c1", "arguments": {}}]]),
            json!(["a", ["docs", "pi.live", "generation", "message", "content", 0, "text"], "ello"]),
            json!(["a", ["docs", "pi.live", "generation", "message", "content", 1, "arguments", "a"], "2"]),
            json!(["s", ["docs", "pi.live", "generation", "message", "usage"], {"input": 1.0}]),
        ];
        let changes = message_changes(&ops, &message);
        assert_eq!(
            changes,
            json!([
                {"type": "text_start", "contentIndex": 0.0, "block": {"type": "text", "text": "h"}},
                {"type": "toolcall_start", "contentIndex": 1.0, "block": {"type": "toolcall", "id": "c1", "arguments": {}}},
                {"type": "text_delta", "contentIndex": 0, "delta": "ello"},
                {"type": "toolcall_delta", "contentIndex": 1, "path": ["a"], "delta": "2"}
            ])
        );
    }

    #[test]
    fn message_changes_whole_set_and_fallback() {
        let message = json!({"role": "assistant", "content": [{"type": "text", "text": "x"}]});
        let ops = vec![json!(["s", ["docs", "pi.live", "generation", "message", "content", 0],
            {"type": "text", "text": "y"}])];
        assert_eq!(
            message_changes(&ops, &message),
            json!([{"type": "block", "contentIndex": 0, "block": {"type": "text", "text": "x"}}])
        );
        let ops = vec![json!(["s", ["docs", "pi.live", "generation", "message", "finishReason"], "stop"])];
        assert_eq!(message_changes(&ops, &message), json!([{"type": "message", "message": message}]));
        let ops = vec![json!(["s", ["docs", "pi.live", "generation"], {"message": {}}])];
        assert_eq!(message_changes(&ops, &message), json!([{"type": "message", "message": message}]));
        let ops = vec![json!(["s", ["docs", "pi.live", "generation", "message", "content", 5], {}])];
        let changes = message_changes(&ops, &message);
        assert_eq!(changes[0].get("block"), None);
        assert_eq!(changes[0].get("contentIndex"), Some(&json!(5)));
    }

    #[test]
    fn tool_update_trim_append_set() {
        let at = [json!("tools"), json!(0)];
        let slot = json!({"callId": "c", "name": "n", "status": "running", "output": "hello"});
        let previous = json!({"callId": "c", "name": "n", "status": "running", "output": "hel"});
        let ops = vec![
            json!(["t", ["docs", "pi.live", "tools", 0, "output"], 2.0]),
            json!(["a", ["docs", "pi.live", "tools", 0, "output"], "lo"]),
        ];
        let update = tool_update(&ops, &at, &slot, &previous).unwrap();
        assert_eq!(update.get("output").unwrap(), &json!({"trimStart": 2.0, "append": "lo"}));
        assert_eq!(update.len(), 1);
        let ops = vec![json!(["s", ["docs", "pi.live", "tools", 0, "output"], "new"])];
        let update = tool_update(&ops, &at, &slot, &previous).unwrap();
        assert_eq!(update.get("output").unwrap(), &json!({"set": "hello"}));
        let update = tool_update(&[], &at, &json!({"output": "different"}), &previous).unwrap();
        assert_eq!(update.get("output").unwrap(), &json!({"set": "different"}));
        let update = tool_update(&[], &at, &previous, &previous);
        assert_eq!(update, None);
        let update = tool_update(&[], &at, &json!({"output": null}), &previous).unwrap();
        assert_eq!(update.get("output").unwrap(), &json!({"set": ""}));
    }

    #[test]
    fn tool_update_details_identity_from_ops() {
        let at = [json!("tools"), json!(0)];
        let slot = json!({"callId": "c", "name": "n", "status": "running", "details": {"x": 1.0}});
        let previous = json!({"callId": "c", "name": "n", "status": "running"});
        let ops = vec![json!(["s", ["docs", "pi.live", "tools", 0, "details"], {"x": 1.0}])];
        let update = tool_update(&ops, &at, &slot, &previous).unwrap();
        assert_eq!(update.get("details").unwrap(), &json!({"x": 1.0}));
        let both = json!({"callId": "c", "name": "n", "status": "running", "details": {"x": 1.0}});
        let ops = vec![json!(["a", ["docs", "pi.live", "tools", 0, "output"], "hi"])];
        let update = tool_update(&ops, &at, &both, &both).unwrap();
        assert!(update.get("details").is_none());
        let ops = vec![json!(["s", ["docs", "pi.live", "tools", 0],
            {"callId": "c", "name": "n", "status": "running", "output": "x"}])];
        let update = tool_update(&ops, &at, &json!({"callId": "c", "status": "running"}), &slot).unwrap();
        assert_eq!(update.get("details").unwrap(), &Value::Null);
        let ops = vec![json!(["d", ["docs", "pi.live", "tools", 0, "details"]])];
        let update = tool_update(&ops, &at, &previous, &slot).unwrap();
        assert_eq!(update.get("details").unwrap(), &Value::Null);
        let with_diag = json!({"callId": "c", "name": "n", "status": "running",
            "diagnostics": [{"severity": "warn", "message": "w"}]});
        let ops = vec![json!(["d", ["docs", "pi.live", "tools", 0, "diagnostics"]])];
        let update = tool_update(&ops, &at, &previous, &with_diag).unwrap();
        assert_eq!(update.get("diagnostics").unwrap(), &json!([]));
    }

    #[test]
    fn map_set_overwrite_position_first() {
        let mut entries: Vec<(Value, f64)> = Vec::new();
        map_set(&mut entries, json!(5.0), 1.0);
        map_set(&mut entries, json!(6.0), 2.0);
        map_set(&mut entries, json!(5.0), 3.0);
        assert_eq!(entries, vec![(json!(5.0), 3.0), (json!(6.0), 2.0)]);
    }
}
