use std::rc::Rc;

use pi_chord::delta::{Draft, Seg};
use serde_json::{json, Value};

use crate::documents::{AnyDocDefinition, DocToken};
use crate::entries::user_entry;
use crate::errors::{error_message, ThrownValue};
use crate::session::transaction::Transaction;
use crate::types::{
    CheckpointInfo, ConversationId, DocumentFork, DocumentHistory, EntryDraft, EntryId, EntryRecord,
    SubmissionId, SubmissionSettlement,
};
use pi_ai::types::{Message, UserMessage};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: message.into() })
}

type InboxDraft = std::rc::Rc<Draft>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueMode {
    /// `"all"`.
    All,
    /// `"one-at-a-time"`.
    OneAtATime,
}

impl QueueMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            QueueMode::All => "all",
            QueueMode::OneAtATime => "one-at-a-time",
        }
    }

    pub fn from_wire(value: &Value) -> Result<QueueMode, ThrownValue> {
        match value.as_str() {
            Some("all") => Ok(QueueMode::All),
            Some("one-at-a-time") => Ok(QueueMode::OneAtATime),
            _ => Err(plain_error(format!(
                "invalid queue mode: {}",
                error_message(&ThrownValue::Json(value.clone()))
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct QueueModes {
    pub steering_mode: QueueMode,
    pub follow_up_mode: QueueMode,
}

pub struct InboxDocDefinition;

impl AnyDocDefinition for InboxDocDefinition {
    fn kind(&self) -> &str {
        "pi.inbox"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "conversation"
    }
    fn history(&self) -> Option<DocumentHistory> {
        Some(DocumentHistory::Latest)
    }
    fn fork(&self) -> Option<DocumentFork> {
        Some(DocumentFork::Initial)
    }
    fn initial(&self, _seed: Option<&Value>) -> Result<serde_json::Map<String, Value>, ThrownValue> {
        let mut initial = serde_json::Map::new();
        initial.insert("items".to_string(), json!([]));
        Ok(initial)
    }
    fn migrate(&self, _value: serde_json::Map<String, Value>, _from_version: f64) -> Result<serde_json::Map<String, Value>, ThrownValue> {
        Err(plain_error("Document pi.inbox has no migrate"))
    }
    /// `checkpointWhen: (value) => value.items.length === 0` (inbox.ts:28).
    fn checkpoint_when(&self, value: &serde_json::Map<String, Value>, _ops: &[pi_chord::delta::Op], _info: CheckpointInfo) -> bool {
        value.get("items").and_then(Value::as_array).map(Vec::len).unwrap_or(0) == 0
    }
}

pub fn inbox_doc() -> DocToken {
    DocToken { definition: Rc::new(InboxDocDefinition) }
}

fn items_path() -> Vec<Seg> {
    vec![Seg::Key("items".to_string())]
}

fn read_items(inbox: &InboxDraft) -> Result<Vec<Value>, ThrownValue> {
    let value = inbox.read_value(&items_path()).map_err(thrown)?;
    Ok(match value {
        Some(Value::Array(items)) => items,
        Some(other) => return Err(plain_error(format!("pi.inbox items is not an array: {}", kind_of(&other)))),
        None => Vec::new(),
    })
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: failure.message() })
}

#[derive(Clone)]
pub struct Boundary {
    pub conversation_id: ConversationId,
    pub inbox: InboxDraft,
    pub steering_mode: QueueMode,
    pub follow_up_mode: QueueMode,
    pub head: Option<EntryId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoundaryResult {
    pub users: Vec<SubmissionId>,
    pub reset: bool,
}

pub fn prepare_boundary(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    modes: QueueModes,
) -> Result<Boundary, ThrownValue> {
    let head = tx.latest_head_marker(conversation_id)?.and_then(|marker| marker.head);
    let inbox = tx.doc(&inbox_doc(), Some(conversation_id), None, None)?;
    Ok(Boundary { conversation_id, inbox, steering_mode: modes.steering_mode, follow_up_mode: modes.follow_up_mode, head })
}

/// Mode item wire (`"write" | "steer" | "followUp"`).
fn item_mode(item: &Value) -> Option<&str> {
    item.get("mode").and_then(Value::as_str)
}

fn item_id(item: &Value) -> Option<SubmissionId> {
    item.get("id").and_then(Value::as_f64)
}

pub fn has_queued_reset(items: &[Value]) -> bool {
    items.iter().any(|item| {
        item_mode(item) == Some("write")
            && item.get("entry").and_then(|entry| entry.get("head")) == Some(&Value::String("self".to_string()))
    })
}

pub fn is_stale(boundary: &Boundary, entry: &Value) -> bool {
    let head = entry.get("head").and_then(Value::as_f64);
    match (head, boundary.head) {
        (Some(entry_head), Some(boundary_head)) => entry_head < boundary_head,
        _ => false,
    }
}

pub fn is_display_only(entry: &EntryDraft) -> bool {
    entry.model.is_none() && entry.head.is_none() && entry.edits.is_none()
}

pub fn pick_input_entry(kind: &str, data: Option<&Value>) -> Value {
    match data {
        None => json!({ "kind": kind }),
        Some(data) => json!({ "kind": kind, "data": data }),
    }
}

fn entry_draft_from_wire(value: &Value) -> Result<EntryDraft, ThrownValue> {
    serde_json::from_value(value.clone())
        .map_err(|_| plain_error("inbox write entry is not a valid entry draft"))
}

pub fn apply_boundary(
    tx: &mut Transaction,
    boundary: &mut Boundary,
    at: BoundaryAt,
    now: f64,
) -> Result<BoundaryResult, ThrownValue> {
    let items = read_items(&boundary.inbox)?;
    let reset = has_queued_reset(&items);
    let is_final = at == BoundaryAt::Final || reset;
    let pick = |mode: &str, queue_mode: QueueMode| -> Vec<usize> {
        let indexes: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item_mode(item) == Some(mode))
            .map(|(index, _)| index)
            .collect();
        match queue_mode {
            QueueMode::All => indexes,
            QueueMode::OneAtATime => indexes.into_iter().take(1).collect(),
        }
    };
    let writes: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item_mode(item) == Some("write"))
        .map(|(index, _)| index)
        .collect();
    let mut users = pick("steer", boundary.steering_mode);
    if is_final {
        users.extend(pick("followUp", boundary.follow_up_mode));
    }
    users.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    for index in &writes {
        let item = &items[*index];
        let entry_wire = item.get("entry").cloned().unwrap_or(Value::Null);
        let draft = entry_draft_from_wire(&entry_wire)?;
        if is_stale(boundary, &entry_wire) {
            tx.settle_submission(item_id(item).unwrap_or(f64::NAN), SubmissionSettlement::Unanswered {
                reason: "stale".to_string(),
                detail: None,
            })?;
            continue;
        }
        let entry = tx.append_entry(boundary.conversation_id, draft)?;
        if let Some(head) = entry_wire.get("head") {
            boundary.head = if head == &Value::String("self".to_string()) {
                Some(entry.id)
            } else {
                head.as_f64()
            };
        }
        tx.place_submission(item_id(item).unwrap_or(f64::NAN), entry.id)?;
    }
    let mut placed: Vec<SubmissionId> = Vec::new();
    for index in &users {
        let item = &items[*index];
        let content = item.get("content").cloned();
        let entry_wire = item.get("entry").cloned();
        let entry = append_input(tx, boundary.conversation_id, content, entry_wire, now)?;
        tx.place_submission(item_id(item).unwrap_or(f64::NAN), entry.id)?;
        placed.push(item_id(item).unwrap_or(f64::NAN));
    }
    let mut removed: Vec<usize> = writes.iter().copied().chain(users.iter().copied()).collect();
    removed.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    for index in removed {
        boundary
            .inbox
            .array_splice(&items_path(), &[json!(index), json!(1)])
            .map_err(thrown)?;
    }
    Ok(BoundaryResult { users: placed, reset })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryAt {
    /// `"postTools"`.
    PostTools,
    /// `"final"`.
    Final,
}

pub fn append_input(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    content: Option<Value>,
    entry: Option<Value>,
    now: f64,
) -> Result<EntryRecord, ThrownValue> {
    let content = content
        .ok_or_else(|| plain_error("inbox input content is required"))?;
    let message = Message::User(UserMessage {
        content: serde_json::from_value(content.clone())
            .map_err(|_| plain_error("inbox input content must be a user message content"))?,
        timestamp: now,
    });
    match entry {
        None | Some(Value::Null) => tx.append_entry(
            conversation_id,
            EntryDraft {
                kind: user_entry().kind().to_string(),
                model: Some(vec![message]),
                data: None,
                edits: None,
                head: None,
            },
        ),
        Some(entry) => {
            let object = entry.as_object().ok_or_else(|| plain_error("inbox input entry must be an object"))?;
            let kind = object.get("kind").and_then(Value::as_str).ok_or_else(|| plain_error("inbox input entry kind must be a string"))?;
            let data = object.get("data");
            let draft = EntryDraft {
                kind: kind.to_string(),
                model: Some(vec![message]),
                data: data.cloned(),
                edits: None,
                head: None,
            };
            tx.append_entry(conversation_id, draft)
        }
    }
}

pub fn remove_inbox_item(tx: &mut Transaction, conversation_id: ConversationId, id: SubmissionId) -> Result<(), ThrownValue> {
    let inbox = tx.doc(&inbox_doc(), Some(conversation_id), None, None)?;
    let items = read_items(&inbox)?;
    let index = items.iter().position(|item| same_id(item, id));
    if let Some(index) = index {
        inbox.array_splice(&items_path(), &[json!(index), json!(1)]).map_err(thrown)?;
    }
    Ok(())
}

pub fn withdraw_queued_inputs(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    reason: Option<&str>,
) -> Result<(), ThrownValue> {
    let reason = reason.unwrap_or("aborted").to_string();
    let inbox = tx.doc(&inbox_doc(), Some(conversation_id), None, None)?;
    let items = read_items(&inbox)?;
    for index in (0..items.len()).rev() {
        let item = &items[index];
        if item_mode(item) == Some("write") {
            continue;
        }
        tx.settle_submission(item_id(item).unwrap_or(f64::NAN), SubmissionSettlement::Unanswered {
            reason: reason.clone(),
            detail: None,
        })?;
        inbox.array_splice(&items_path(), &[json!(index), json!(1)]).map_err(thrown)?;
    }
    Ok(())
}

fn same_id(item: &Value, id: SubmissionId) -> bool {
    match item.get("id").and_then(Value::as_f64) {
        Some(value) => value == id || (value == 0.0 && id == 0.0),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn display_only_present_counted() {
        let draft = |model: Option<Value>, edits: Option<Value>| EntryDraft {
            kind: "k".into(),
            model: model.map(|value| serde_json::from_value(value).unwrap()),
            data: None,
            edits: edits.map(|value| serde_json::from_value(value).unwrap()),
            head: None,
        };
        assert!(is_display_only(&draft(None, None)));
        assert!(!is_display_only(&draft(Some(json!([])), None)));
        let mut with_head = draft(None, None);
        with_head.head = Some(crate::types::EntryDraftHead::Id(1.0));
        assert!(!is_display_only(&with_head));
        let with_edits = draft(None, Some(json!([{"target": 1.0, "action": "omit"}])));
        assert!(!is_display_only(&with_edits));
    }

    #[test]
    fn has_queued_reset_only_head_self() {
        let items = vec![
            json!({"id": 1.0, "mode": "write", "entry": {"kind": "k", "head": 5.0}}),
            json!({"id": 2.0, "mode": "steer", "content": "x"}),
        ];
        assert!(!has_queued_reset(&items));
        let items = vec![json!({"id": 1.0, "mode": "write", "entry": {"kind": "k", "head": "self"}})];
        assert!(has_queued_reset(&items));
    }

    #[test]
    fn is_stale_number_only() {
        let boundary = Boundary {
            conversation_id: 1.0,
            inbox: std::rc::Rc::new(pi_chord::delta::track(json!({})).unwrap().begin_change().draft().unwrap()),
            steering_mode: QueueMode::All,
            follow_up_mode: QueueMode::All,
            head: Some(5.0),
        };
        assert!(is_stale(&boundary, &json!({"head": 4.0})));
        assert!(!is_stale(&boundary, &json!({"head": 5.0})));
        assert!(!is_stale(&boundary, &json!({"head": "self"})));
        assert!(!is_stale(&boundary, &json!({"kind": "k"})));
        let without_head = Boundary { head: None, ..boundary };
        assert!(!is_stale(&without_head, &json!({"head": 1.0})));
    }

    #[test]
    fn pick_input_entry_data_optional() {
        assert_eq!(pick_input_entry("custom", None), json!({"kind": "custom"}));
        assert_eq!(pick_input_entry("custom", Some(&json!({"z": 1}))), json!({"kind": "custom", "data": {"z": 1}}));
    }

    #[test]
    fn queue_mode_wire() {
        assert_eq!(QueueMode::from_wire(&json!("all")).unwrap(), QueueMode::All);
        assert_eq!(QueueMode::from_wire(&json!("one-at-a-time")).unwrap(), QueueMode::OneAtATime);
        assert!(QueueMode::from_wire(&json!("sometimes")).is_err());
    }
}
