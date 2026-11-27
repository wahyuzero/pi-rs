use pi_ai::types::Message;
use serde_json::{json, Map, Value};

use crate::errors::ThrownValue;
use crate::session::{Storage, StorageCallError};
use crate::types::{ConversationId, EntryId, EntryQuery, EntryRecord};
use crate::{errors::JsError, session::SessionContext};

const SCAN_PAGE_SIZE: f64 = 256.0;

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn js_number_to_string(value: f64) -> String {
    pi_ai::jssemantics::js_number_to_string(value)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextBounds {
    pub head: Option<ContextBoundsHead>,
    pub tail: EntryId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextBoundsHead {
    pub record: EntryRecord,
    pub head: EntryId,
}

pub fn capture_context_bounds(
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    context: &SessionContext,
    at: Option<EntryId>,
) -> Result<Option<ContextBounds>, ThrownValue> {
    let ctx = &context.storage_ctx();
    let tail: EntryId = match at {
        None => {
            let query = EntryQuery {
                conversation_id,
                min_entry_id: None,
                max_entry_id: None,
                order: None,
            };
            let page = storage.scan_entries(&query, 1.0, None, ctx).map_err(storage_thrown)?;
            match page.items.into_iter().next() {
                Some(newest) => newest.id,
                None => return Ok(None),
            }
        }
        Some(at) => {
            if storage.entry_scoped(conversation_id, at, ctx).map_err(storage_thrown)?.is_none() {
                return Err(plain_error(format!(
                    "Entry {} is not visible from conversation {}",
                    js_number_to_string(at),
                    js_number_to_string(conversation_id)
                )));
            }
            at
        }
    };
    let head = storage
        .find_latest_head_marker(conversation_id, Some(tail), ctx)
        .map_err(storage_thrown)?
        .map(|record| ContextBoundsHead { head: record.head.expect("marker always has head"), record });
    Ok(Some(ContextBounds { head, tail }))
}

pub fn active_entries(
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    bounds: Option<&ContextBounds>,
    context: &SessionContext,
) -> Result<Vec<EntryRecord>, ThrownValue> {
    let Some(bounds) = bounds else { return Ok(Vec::new()) };
    let range = scan_range(storage, conversation_id, range_query(bounds), context)?;
    Ok(select_active(bounds.head.as_ref(), range))
}

fn range_query(bounds: &ContextBounds) -> (Option<EntryId>, Option<EntryId>) {
    match &bounds.head {
        None => (None, Some(bounds.tail)),
        Some(head) => (Some(head.head), Some(bounds.tail)),
    }
}

fn scan_range(
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    range: (Option<EntryId>, Option<EntryId>),
    context: &SessionContext,
) -> Result<Vec<EntryRecord>, ThrownValue> {
    let ctx = &context.storage_ctx();
    let mut entries: Vec<EntryRecord> = Vec::new();
    let mut cursor: Option<crate::types::Cursor> = None;
    loop {
        let query = EntryQuery {
            conversation_id,
            min_entry_id: range.0,
            max_entry_id: range.1,
            order: None,
        };
        let page = storage.scan_entries(&query, SCAN_PAGE_SIZE, cursor.as_ref(), ctx).map_err(storage_thrown)?;
        entries.extend(page.items);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    entries.reverse();
    Ok(entries)
}

fn select_active(head: Option<&ContextBoundsHead>, range: Vec<EntryRecord>) -> Vec<EntryRecord> {
    match head {
        None => range,
        Some(head) => {
            let mut active = Vec::with_capacity(range.len() + 1);
            active.push(head.record.clone());
            active.extend(range.into_iter().filter(|entry| entry.head.is_none()));
            active
        }
    }
}

const MISSING_RESULT_TEXT: &str = "Tool result unavailable: history ends before this call completed.";

pub fn order_tool_results(messages: &[Message]) -> Vec<Message> {
    order_tool_results_provenanced(
        &messages
            .iter()
            .map(|message| ProvenancedMessage {
                message: message.clone(),
                provenance: (usize::MAX, ProvSource::Model, usize::MAX),
            })
            .collect::<Vec<_>>(),
    )
    .into_iter()
    .map(|item| item.message)
    .collect()
}

/// `missingResult(call, timestamp)` (context.ts:326-339).
fn missing_result(call: &pi_ai::types::ToolCall, timestamp: f64) -> Message {
    Message::ToolResult(pi_ai::types::ToolResultMessage {
        tool_call_id: call.id.clone(),
        tool_name: call.name.clone(),
        content: pi_ai::types::ToolResultContent::Blocks(vec![pi_ai::types::TextOrImage::Text(
            pi_ai::types::TextContent { text: MISSING_RESULT_TEXT.to_string(), text_signature: None },
        )]),
        details: Some(serde_json::json!({"reason": "missing_result"})),
        usage: None,
        nested_calls: None,
        is_error: true,
        timestamp,
        duration_ms: None,
    })
}

fn storage_thrown(error: StorageCallError) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: error.message() })
}

fn is_excluded_stop_reason(reason: &pi_ai::types::StopReason) -> bool {
    matches!(
        reason,
        pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error | pi_ai::types::StopReason::Deferred
    )
}

#[derive(Clone, PartialEq, Debug)]
pub enum ProvSource {
    Model,
    Edit,
}

pub type Provenance = (usize, ProvSource, usize);

impl Copy for ProvSource {}

#[derive(Clone)]
pub struct ProvenancedMessage {
    pub message: Message,
    pub provenance: Provenance,
}

#[derive(Clone, Debug)]
pub enum Baseline {
    Message(Provenance),
    Null,
    Undefined,
}

#[derive(Clone)]
pub struct ContextRange {
    pub bounds: ContextBounds,
    pub entries: Vec<EntryRecord>,
    pub view: ContextViewWire,
    pub edited: Vec<EntryId>,
    pub settled: Vec<ProvenancedMessage>,
    pub open: Vec<ProvenancedMessage>,
    pub baseline: Baseline,
}

#[derive(Clone)]
pub struct ContextViewWire {
    pub head: Option<EntryRecord>,
    pub entries: Vec<EntryRecord>,
    pub contributions: Vec<Vec<Message>>,
    pub messages: Vec<Message>,
}

impl ContextViewWire {
    pub fn to_wire(&self) -> Value {
        let mut map = Map::new();
        if let Some(head) = &self.head {
            map.insert("head".to_string(), serde_json::to_value(head).unwrap_or(Value::Null));
        }
        map.insert("entries".to_string(), entries_wire(&self.entries));
        map.insert(
            "contributions".to_string(),
            Value::Array(
                self.contributions
                    .iter()
                    .map(|contribution| Value::Array(contribution.iter().map(message_wire).collect()))
                    .collect(),
            ),
        );
        map.insert(
            "messages".to_string(),
            Value::Array(self.messages.iter().map(message_wire).collect()),
        );
        Value::Object(map)
    }
}

fn entries_wire(entries: &[EntryRecord]) -> Value {
    Value::Array(entries.iter().map(|entry| serde_json::to_value(entry).unwrap_or(Value::Null)).collect())
}

fn message_wire(message: &Message) -> Value {
    serde_json::to_value(message).unwrap_or(Value::Null)
}

fn empty_view() -> ContextViewWire {
    ContextViewWire { head: None, entries: Vec::new(), contributions: Vec::new(), messages: Vec::new() }
}

pub fn read_context(
    session: &crate::session::SessionImpl,
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    context: &SessionContext,
    at: Option<EntryId>,
) -> Result<ContextViewWire, ThrownValue> {
    let bounds = session.read_on_line(|| capture_context_bounds(storage, conversation_id, context, at))?;
    derive_context(storage, conversation_id, bounds.as_ref(), context)
}

/// `deriveContext(storage, conversationId, bounds, context)` (context.ts:115-124).
pub fn derive_context(
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    bounds: Option<&ContextBounds>,
    context: &SessionContext,
) -> Result<ContextViewWire, ThrownValue> {
    let Some(bounds) = bounds else { return Ok(empty_view()) };
    let entries = scan_range(storage, conversation_id, range_query(bounds), context)?;
    Ok(derive_range(bounds, entries).view)
}

pub fn read_context_from(
    session: &crate::session::SessionImpl,
    storage: &mut dyn Storage,
    conversation_id: ConversationId,
    context: &SessionContext,
    at: Option<EntryId>,
    previous: Option<&ContextRange>,
) -> Result<(ContextViewWire, Option<ContextRange>), ThrownValue> {
    let bounds = session.read_on_line(|| capture_context_bounds(storage, conversation_id, context, at))?;
    let Some(bounds) = bounds else {
        return Ok((empty_view(), None));
    };
    let range: ContextRange = match previous {
        None => derive_range(&bounds, scan_range(storage, conversation_id, range_query(&bounds), context)?),
        Some(previous) if previous.bounds.head.as_ref().map(|head| head.record.id) != bounds.head.as_ref().map(|head| head.record.id) => {
            derive_range(&bounds, scan_range(storage, conversation_id, range_query(&bounds), context)?)
        }
        Some(previous) if previous.bounds.tail == bounds.tail => previous.clone(),
        Some(previous) if previous.bounds.tail > bounds.tail => derive_range(
            &bounds,
            previous
                .entries
                .iter()
                .filter(|entry| entry.id <= bounds.tail)
                .cloned()
                .collect(),
        ),
        Some(previous) => {
            let min_entry_id = crate::ids::id_from_number(previous.bounds.tail + 1.0);
            let added = scan_range(
                storage,
                conversation_id,
                (Some(min_entry_id), Some(bounds.tail)),
                context,
            )?;
            extend_range(previous, &bounds, added)
        }
    };
    Ok((range.view.clone(), Some(range)))
}

fn derive_range(bounds: &ContextBounds, entries: Vec<EntryRecord>) -> ContextRange {
    let mut edits: Vec<(EntryId, crate::types::ContextEdit)> = Vec::new();
    for entry in &entries {
        for edit in entry.edits.iter().flatten() {
            map_set_edits(&mut edits, edit.target, edit.clone());
        }
    }
    let active = select_active(bounds.head.as_ref(), entries.clone());
    let contributions: Vec<Vec<ProvenancedMessage>> = active
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let edit = edits.iter().find(|(target, _)| *target == entry.id).map(|(_, edit)| edit);
            contribute(entry, edit, index)
        })
        .collect();
    let flat: Vec<ProvenancedMessage> = contributions.concat();
    let (settled, open) = settle(Vec::new(), flat);
    let baseline = find_baseline(bounds.head.as_ref(), &active, 0);
    let messages = lead_with_system([settled.clone(), order_tool_results_provenanced(&open)].concat(), baseline.clone());
    let view = ContextViewWire {
        head: bounds.head.as_ref().map(|head| head.record.clone()),
        entries: active.clone(),
        contributions: contributions
            .iter()
            .map(|contribution| contribution.iter().map(|item| item.message.clone()).collect())
            .collect(),
        messages,
    };
    ContextRange {
        bounds: bounds.clone(),
        entries,
        view,
        edited: edits.into_iter().map(|(target, _)| target).collect(),
        settled,
        open,
        baseline,
    }
}

fn map_set_edits(edits: &mut Vec<(EntryId, crate::types::ContextEdit)>, target: EntryId, edit: crate::types::ContextEdit) {
    if let Some(slot) = edits.iter_mut().find(|(existing, _)| *existing == target) {
        slot.1 = edit;
    } else {
        edits.push((target, edit));
    }
}

fn extend_range(previous: &ContextRange, bounds: &ContextBounds, added: Vec<EntryRecord>) -> ContextRange {
    let entries: Vec<EntryRecord> = previous.entries.iter().cloned().chain(added.iter().cloned()).collect();
    let needs_full = added.iter().any(|entry| {
        entry.edits.is_some() || entry.head.is_some() || previous.edited.iter().any(|target| *target == entry.id)
    });
    if needs_full {
        return derive_range(bounds, entries);
    }
    let contributions: Vec<Vec<ProvenancedMessage>> = added
        .iter()
        .enumerate()
        .map(|(index, entry)| contribute(entry, None, previous.view.entries.len() + index))
        .collect();
    let flat: Vec<ProvenancedMessage> = contributions.concat();
    let (settled, open) = settle(previous.settled.clone(), [previous.open.clone(), flat].concat());
    let baseline = match previous.baseline {
        Baseline::Undefined => find_baseline(bounds.head.as_ref(), &added, previous.view.entries.len()),
        ref other => other.clone(),
    };
    let view = ContextViewWire {
        head: bounds.head.as_ref().map(|head| head.record.clone()),
        entries: previous.view.entries.iter().cloned().chain(added.iter().cloned()).collect(),
        contributions: previous
            .view
            .contributions
            .iter()
            .cloned()
            .chain(contributions.iter().map(|contribution| contribution.iter().map(|item| item.message.clone()).collect()))
            .collect(),
        messages: lead_with_system([settled.clone(), order_tool_results_provenanced(&open)].concat(), baseline.clone()),
    };
    ContextRange {
        bounds: bounds.clone(),
        entries,
        view,
        edited: previous.edited.clone(),
        settled,
        open,
        baseline,
    }
}

fn find_baseline(head: Option<&ContextBoundsHead>, entries: &[EntryRecord], offset: usize) -> Baseline {
    for (index, entry) in entries.iter().enumerate() {
        if let Some(head) = head {
            if entry.id <= head.record.id {
                continue;
            }
        }
        if crate::entries::system_entry().is(Some(entry)) {
            return match entry.model.iter().flatten().position(|message| message.role() == "system") {
                Some(position) => Baseline::Message((offset + index, ProvSource::Model, position)),
                None => Baseline::Null,
            };
        }
        if head.is_none() && carries_system_message(entry) {
            return Baseline::Null;
        }
    }
    Baseline::Undefined
}

impl ContextRange {
    pub fn baseline_wire(&self) -> Value {
        match &self.baseline {
            Baseline::Undefined => json!("UNDEFINED"),
            Baseline::Null => Value::Null,
            Baseline::Message((index, ProvSource::Model, position)) => {
                let message = self
                    .view
                    .entries
                    .get(*index)
                    .and_then(|entry| entry.model.as_ref().and_then(|model| model.get(*position)));
                match message {
                    Some(message) => message_wire(message),
                    None => Value::Null,
                }
            }
            Baseline::Message(_) => Value::Null,
        }
    }
}

/// `carriesSystemMessage(entry)` (context.ts:193-197).
fn carries_system_message(entry: &EntryRecord) -> bool {
    entry.model.iter().flatten().any(|message| message.role() == "system")
        || entry.edits.iter().flatten().any(|edit| {
            matches!(edit.action, crate::types::ContextEditAction::Replace { ref messages }
                if messages.iter().any(|message| message.role() == "system"))
        })
}

fn lead_with_system(messages: Vec<ProvenancedMessage>, baseline: Baseline) -> Vec<Message> {
    let index = messages.iter().position(|item| item.message.role() == "system");
    let Some(index) = index else { return messages.into_iter().map(|item| item.message).collect() };
    if index == 0 {
        return messages.into_iter().map(|item| item.message).collect();
    }
    let system_provenance = messages[index].provenance.clone();
    let is_baseline = matches!(&baseline, Baseline::Message(provenance) if *provenance == system_provenance);
    let has_non_user_before = messages[..index].iter().any(|item| item.message.role() != "user");
    if !is_baseline && has_non_user_before {
        return messages.into_iter().map(|item| item.message).collect();
    }
    let mut ordered: Vec<ProvenancedMessage> = Vec::with_capacity(messages.len());
    ordered.push(messages[index].clone());
    ordered.extend(messages[..index].iter().cloned());
    ordered.extend(messages[index + 1..].iter().cloned());
    ordered.into_iter().map(|item| item.message).collect()
}

fn contribute(entry: &EntryRecord, edit: Option<&crate::types::ContextEdit>, entry_index: usize) -> Vec<ProvenancedMessage> {
    if let Some(edit) = edit {
        if edit.action == crate::types::ContextEditAction::Omit {
            return Vec::new();
        }
        if let crate::types::ContextEditAction::Replace { messages } = &edit.action {
            return messages
                .iter()
                .enumerate()
                .map(|(position, message)| ProvenancedMessage {
                    message: message.clone(),
                    provenance: (entry_index, ProvSource::Edit, position),
                })
                .collect();
        }
    }
    entry
        .model
        .iter()
        .flatten()
        .enumerate()
        .filter(|(_, message)| message.role() != "assistant" || {
            match message {
                Message::Assistant(assistant) => !is_excluded_stop_reason(&assistant.stop_reason),
                _ => true,
            }
        })
        .map(|(position, message)| ProvenancedMessage {
            message: message.clone(),
            provenance: (entry_index, ProvSource::Model, position),
        })
        .collect()
}

fn settle(settled: Vec<ProvenancedMessage>, open: Vec<ProvenancedMessage>) -> (Vec<ProvenancedMessage>, Vec<ProvenancedMessage>) {
    let last = open.iter().rposition(|item| item.message.role() == "assistant");
    match last {
        None | Some(0) => (settled, open),
        Some(last) => {
            let mut settled = settled;
            settled.extend(order_tool_results_provenanced(&open[..last]));
            (settled, open[last..].to_vec())
        }
    }
}

fn order_tool_results_provenanced(messages: &[ProvenancedMessage]) -> Vec<ProvenancedMessage> {
    let mut ordered: Vec<ProvenancedMessage> = Vec::with_capacity(messages.len());
    for (index, item) in messages.iter().enumerate() {
        if item.message.role() == "toolResult" {
            continue;
        }
        ordered.push(item.clone());
        let Message::Assistant(assistant) = &item.message else { continue };
        let calls: Vec<&pi_ai::types::ToolCall> =
            assistant.content.iter().filter_map(|block| block.as_tool_call()).collect();
        if calls.is_empty() {
            continue;
        }
        let mut results: Vec<(&str, usize)> = Vec::new();
        let mut next = index + 1;
        while next < messages.len() && messages[next].message.role() != "assistant" {
            if let Message::ToolResult(result) = &messages[next].message {
                if !results.iter().any(|(id, _)| *id == result.tool_call_id) {
                    results.push((result.tool_call_id.as_str(), next));
                }
            }
            next += 1;
        }
        for call in calls {
            match results.iter().find(|(id, _)| *id == call.id) {
                Some((_, result_index)) => ordered.push(messages[*result_index].clone()),
                None => ordered.push(ProvenancedMessage {
                    message: missing_result(call, assistant.timestamp),
                    provenance: (usize::MAX, ProvSource::Model, usize::MAX),
                }),
            }
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EntryRecord;

    fn entry(id: f64, head: Option<f64>) -> EntryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "conversationId": 1.0, "kind": "user",
            "head": head,
        }))
        .unwrap()
    }

    #[test]
    fn select_active_marker_and_non_head() {
        let marker = ContextBoundsHead { record: entry(9.0, Some(7.0)), head: 7.0 };
        let range = vec![entry(7.0, Some(7.0)), entry(8.0, None), entry(10.0, None)];
        let active = select_active(Some(&marker), range);
        assert_eq!(active.iter().map(|entry| entry.id).collect::<Vec<_>>(), vec![9.0, 8.0, 10.0]);
        let range = vec![entry(7.0, Some(7.0)), entry(8.0, None)];
        let active = select_active(None, range);
        assert_eq!(active.iter().map(|entry| entry.id).collect::<Vec<_>>(), vec![7.0, 8.0]);
    }

    #[test]
    fn range_query_with_and_without_marker() {
        let bounds = ContextBounds { head: None, tail: 5.0 };
        assert_eq!(range_query(&bounds), (None, Some(5.0)));
        let bounds = ContextBounds {
            head: Some(ContextBoundsHead { record: entry(9.0, Some(4.0)), head: 4.0 }),
            tail: 6.0,
        };
        assert_eq!(range_query(&bounds), (Some(4.0), Some(6.0)));
    }

    fn ctx_entry(id: f64, model: Option<Vec<Message>>) -> EntryRecord {
        ctx_entry_kind(id, "pi.user", model)
    }

    fn ctx_entry_kind(id: f64, kind: &str, model: Option<Vec<Message>>) -> EntryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "conversationId": 1.0, "kind": kind, "model": model,
        }))
        .unwrap()
    }

    #[test]
    fn find_baseline_matrix() {
        let entries = vec![ctx_entry_kind(7.0, "pi.system", Some(vec![system_message("sys", 1.0)]))];
        match find_baseline(None, &entries, 0) {
            Baseline::Message(_) => {}
            other => panic!("expected Message, got {other:?}"),
        }
        let entries = vec![ctx_entry_kind(7.0, "pi.system", None)];
        assert!(matches!(find_baseline(None, &entries, 0), Baseline::Null));
        let entries = vec![ctx_entry(7.0, Some(vec![user_message("q", 1.0), system_message("sneaky", 2.0)]))];
        assert!(matches!(find_baseline(None, &entries, 0), Baseline::Null));
        assert!(matches!(find_baseline(None, &[], 0), Baseline::Undefined));
    }

    #[test]
    fn lead_with_system_moves_only_when_baseline_or_user() {
        let messages = vec![
            prov(user_message("q", 1.0), (0, ProvSource::Model, 0)),
            prov(assistant_stop("a", 2.0), (1, ProvSource::Model, 0)),
            prov(system_message("sys", 3.0), (2, ProvSource::Model, 0)),
        ];
        let moved = lead_with_system(messages.clone(), Baseline::Message((2, ProvSource::Model, 0)));
        assert_eq!(moved[0].role(), "system");
        let kept = lead_with_system(messages, Baseline::Undefined);
        assert_eq!(kept[0].role(), "user");
        let messages = vec![
            prov(user_message("q", 1.0), (0, ProvSource::Model, 0)),
            prov(system_message("sys", 3.0), (1, ProvSource::Model, 0)),
            prov(user_message("q2", 4.0), (2, ProvSource::Model, 0)),
        ];
        let moved = lead_with_system(messages, Baseline::Undefined);
        assert_eq!(moved[0].role(), "system");
    }

    #[test]
    fn settle_splits_on_assistant_last() {
        let open = vec![
            prov(user_message("q", 1.0), (0, ProvSource::Model, 0)),
            prov(assistant_stop("a1", 2.0), (1, ProvSource::Model, 0)),
            prov(assistant_stop("a2", 3.0), (2, ProvSource::Model, 0)),
        ];
        let (settled, open) = settle(Vec::new(), open);
        assert_eq!(settled.len(), 2);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].message.role(), "assistant");
    }

    fn user_message(text: &str, timestamp: f64) -> Message {
        serde_json::from_value(serde_json::json!({
            "role": "user", "content": [{"type": "text", "text": text}], "timestamp": timestamp,
        }))
        .unwrap()
    }

    fn system_message(text: &str, timestamp: f64) -> Message {
        serde_json::from_value(serde_json::json!({
            "role": "system", "content": text, "timestamp": timestamp,
        }))
        .unwrap()
    }

    fn assistant_stop(text: &str, timestamp: f64) -> Message {
        serde_json::from_value(serde_json::json!({
            "role": "assistant", "content": [{"type": "text", "text": text}],
            "api": "a", "provider": "p", "model": "m",
            "usage": {"input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
                      "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
            "stopReason": "stop", "timestamp": timestamp,
        }))
        .unwrap()
    }

    fn prov(message: Message, provenance: Provenance) -> ProvenancedMessage {
        ProvenancedMessage { message, provenance }
    }
}
