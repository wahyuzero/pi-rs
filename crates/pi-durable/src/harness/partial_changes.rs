use pi_chord::delta::{Draft, Seg};
use serde_json::{json, Value};

use crate::errors::{JsError, ThrownValue};
use crate::harness::json::{assign_json, AssignPlan, PlanKey};

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub enum PartialEvent {
    TextDelta { content_index: f64, delta: String },
    ThinkingDelta { content_index: f64, delta: String },
    ToolcallStart { content_index: f64 },
    ToolcallDelta { content_index: f64, delta: String },
    TextEnd { content_index: f64 },
    ThinkingEnd { content_index: f64 },
    ToolcallEnd { content_index: f64 },
}

struct ToolCallState {
    parser: pi_ai::streaming_json::StreamingJsonParser,
    changes: Vec<pi_ai::streaming_json::JsonChange>,
    committed: bool,
}

struct TextPending {
    field: &'static str,
    text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackedCall {
    pub changes: Vec<pi_ai::streaming_json::JsonChange>,
    pub snapshot: Value,
}

#[derive(Debug, Clone)]
pub struct PartialCommit {
    pub plan: AssignPlan,
    /// Map insertion-order contentIndex → tracked call.
    pub tool_calls: Vec<(f64, TrackedCall)>,
}

#[derive(Default)]
pub struct PartialChanges {
    text: Vec<(f64, TextPending)>,
    tool_calls: Vec<(f64, ToolCallState)>,
}

fn is_record(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Object(_)))
}

fn map_set(blocks: &mut Vec<(f64, AssignPlan)>, index: f64, plan: AssignPlan) {
    match blocks.iter_mut().find(|(existing, _)| *existing == index) {
        Some(slot) => slot.1 = plan,
        None => blocks.push((index, plan)),
    }
}

fn content_block<'a>(content: Option<&'a Vec<Value>>, index: f64) -> Option<&'a Value> {
    let content = content?;
    if index < 0.0 || index.fract() != 0.0 {
        return None;
    }
    content.get(index as usize)
}

impl PartialChanges {
    pub fn new() -> PartialChanges {
        PartialChanges::default()
    }

    fn call_at(&self, index: f64) -> Option<&ToolCallState> {
        self.tool_calls.iter().find(|(existing, _)| *existing == index).map(|(_, call)| call)
    }

    fn call_at_mut(&mut self, index: f64) -> Option<&mut ToolCallState> {
        self.tool_calls.iter_mut().find(|(existing, _)| *existing == index).map(|(_, call)| call)
    }

    fn call_committed(&self, index: f64) -> Option<bool> {
        self.call_at(index).map(|call| call.committed)
    }

    fn mark_committed(&mut self, index: f64) {
        if let Some(call) = self.call_at_mut(index) {
            call.committed = true;
        }
    }

    fn observe_delta(&mut self, content_index: f64, field: &'static str, delta: String) {
        let same_field = self
            .text
            .iter()
            .any(|(existing, pending)| *existing == content_index && pending.field == field);
        if same_field {
            let at = self.text.iter().position(|(existing, _)| *existing == content_index).expect("checked");
            self.text[at].1.text.push_str(&delta);
        } else {
            match self.text.iter_mut().find(|(existing, _)| *existing == content_index) {
                Some((_, slot)) => *slot = TextPending { field, text: delta },
                None => self.text.push((content_index, TextPending { field, text: delta })),
            }
        }
    }

    /// `observe(event)` (partial-changes.ts:46-84).
    pub fn observe(&mut self, event: PartialEvent) {
        match event {
            PartialEvent::TextDelta { content_index, delta } => {
                self.observe_delta(content_index, "text", delta);
            }
            PartialEvent::ThinkingDelta { content_index, delta } => {
                self.observe_delta(content_index, "thinking", delta);
            }
            PartialEvent::ToolcallStart { content_index } => {
                match self.tool_calls.iter_mut().find(|(existing, _)| *existing == content_index) {
                    Some((_, call)) => {
                        *call = ToolCallState {
                            parser: pi_ai::streaming_json::StreamingJsonParser::new(),
                            changes: Vec::new(),
                            committed: false,
                        };
                    }
                    None => self.tool_calls.push((
                        content_index,
                        ToolCallState {
                            parser: pi_ai::streaming_json::StreamingJsonParser::new(),
                            changes: Vec::new(),
                            committed: false,
                        },
                    )),
                }
            }
            PartialEvent::ToolcallDelta { content_index, delta } => {
                let Some(position) =
                    self.tool_calls.iter().position(|(existing, _)| *existing == content_index)
                else {
                    return;
                };
                let changes = self.tool_calls[position].1.parser.append(&delta);
                for change in changes {
                    // Arguments are an object: any other root shows as no
                    // arguments, so the snapshot is committed instead
                    // (partial-changes.ts:67-71).
                    let empty_path = match &change {
                        pi_ai::streaming_json::JsonChange::Set { path, .. } => path.is_empty(),
                        pi_ai::streaming_json::JsonChange::Append { path, .. } => path.is_empty(),
                    };
                    if empty_path {
                        let root = match &change {
                            pi_ai::streaming_json::JsonChange::Set { value, .. } => Some(value),
                            _ => None,
                        };
                    if !is_record(root) {
                        self.tool_calls.retain(|(existing, _)| *existing != content_index);
                        return;
                    }
                    }
                    self.tool_calls[position].1.changes.push(change);
                }
            }
            PartialEvent::TextEnd { content_index } | PartialEvent::ThinkingEnd { content_index } => {
                self.text.retain(|(existing, _)| *existing != content_index);
            }
            PartialEvent::ToolcallEnd { content_index } => {
                self.tool_calls.retain(|(existing, _)| *existing != content_index);
            }
        }
    }

    pub fn take(&mut self, message: &mut Value) -> PartialCommit {
        let mut blocks: Vec<(f64, AssignPlan)> = Vec::new();
        for (index, pending) in self.text.iter() {
            map_set(
                &mut blocks,
                *index,
                AssignPlan::Fields(vec![(
                    PlanKey::Name(pending.field.to_string()),
                    AssignPlan::Append { text: pending.text.clone() },
                )]),
            );
        }
        self.text = Vec::new();
        let mut tool_calls: Vec<(f64, TrackedCall)> = Vec::new();
        for (index, call) in self.tool_calls.iter_mut() {
            let content = message.get("content").and_then(Value::as_array);
            let block = content_block(content, *index);
            // A tracked call is the tool call its `toolcall_start` named;
            // the narrowing only tells TypeScript (partial-changes.ts:99).
            if !block.map(|block| block.get("type").and_then(Value::as_str) == Some("toolCall")).unwrap_or(false) {
                continue;
            }
            let snapshot = block
                .and_then(|block| block.get("arguments").cloned())
                .unwrap_or(Value::Null);
            tool_calls.push((*index, TrackedCall { changes: std::mem::take(&mut call.changes), snapshot }));
            // block.arguments = {}
            if let Some(block) = message
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .and_then(|content| content.get_mut(*index as usize))
            {
                if let Some(map) = block.as_object_mut() {
                    map.insert("arguments".to_string(), json!({}));
                }
            }
            map_set(
                &mut blocks,
                *index,
                AssignPlan::Fields(vec![(
                    PlanKey::Name("arguments".to_string()),
                    AssignPlan::Keep,
                )]),
            );
        }
        PartialCommit {
            plan: AssignPlan::Fields(vec![(
                PlanKey::Name("content".to_string()),
                AssignPlan::Fields(blocks.into_iter().map(|(index, plan)| (PlanKey::Index(index), plan)).collect()),
            )]),
            tool_calls,
        }
    }

    pub fn commit(
        &mut self,
        generation: &Draft,
        message: &mut Value,
        commit: &PartialCommit,
    ) -> Result<(), ThrownValue> {
        self.commit_at(generation, &[], message, commit)
    }

    pub fn commit_at(
        &mut self,
        generation: &Draft,
        prefix: &[Seg],
        message: &mut Value,
        commit: &PartialCommit,
    ) -> Result<(), ThrownValue> {
        let mut message_path: Vec<Seg> = prefix.to_vec();
        message_path.push(seg("message"));
        let mut committed_path = message_path.clone();
        committed_path.push(seg("content"));
        let committed_blocks = generation
            .read_value(&committed_path)
            .map_err(thrown)?
            .and_then(|content| content.as_array().map(Vec::len))
            .unwrap_or(0) as f64;
        let mut apply: Vec<(f64, Vec<pi_ai::streaming_json::JsonChange>)> = Vec::new();
        for (index, tracked) in commit.tool_calls.iter() {
            let Some(call_committed) = self.call_committed(*index) else { continue };
            let content = message.get("content").and_then(Value::as_array);
            let block = content_block(content, *index);
            let block_is_call =
                block.map(|block| block.get("type").and_then(Value::as_str) == Some("toolCall")).unwrap_or(false);
            if *index >= committed_blocks && call_committed && block_is_call {
                // The earlier changes are not in the committed message:
                // commit the snapshot and stop tracking the call
                // (partial-changes.ts:129-134).
                self.tool_calls.retain(|(existing, _)| *existing != *index);
                apply_snapshot_to_message(message, *index, &tracked.snapshot);
                continue;
            }
            self.mark_committed(*index);
            apply.push((*index, tracked.changes.clone()));
        }
        assign_json(generation, prefix, false, &seg("message"), message, Some(&commit.plan)).map_err(thrown)?;
        for (index, changes) in apply {
            let block_path: Vec<Seg> = {
                let mut path = message_path.clone();
                path.push(seg("content"));
                path.push(Seg::Index(index));
                path
            };
            let block = generation.read_value(&block_path).map_err(thrown)?;
            if !block
                .as_ref()
                .map(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"))
                .unwrap_or(false)
            {
                continue;
            }
            for change in changes {
                apply_change(generation, &block_path, &change)?;
            }
        }
        Ok(())
    }

    pub fn restore(&mut self, commit: &PartialCommit) {
        for (index, tracked) in commit.tool_calls.iter() {
            if let Some(call) = self.call_at_mut(*index) {
                let mut restored = tracked.changes.clone();
                restored.extend(call.changes.drain(..));
                call.changes = restored;
            }
        }
    }
}

fn apply_snapshot_to_message(message: &mut Value, index: f64, snapshot: &Value) {
    if let Some(block) = message
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|content| content.get_mut(index as usize))
    {
        if let Some(map) = block.as_object_mut() {
            map.insert("arguments".to_string(), snapshot.clone());
        }
    }
}

fn apply_change(generation: &Draft, block_path: &[Seg], change: &pi_ai::streaming_json::JsonChange) -> Result<(), ThrownValue> {
    let segments: Vec<Seg> = match change {
        pi_ai::streaming_json::JsonChange::Set { path, .. } => path,
        pi_ai::streaming_json::JsonChange::Append { path, .. } => path,
    }
    .iter()
    .map(|segment| match segment {
        pi_ai::streaming_json::PathSeg::Key(key) => Seg::Key(key.clone()),
        pi_ai::streaming_json::PathSeg::Index(index) => Seg::Index(*index as f64),
    })
    .collect();
    let arguments_path: Vec<Seg> = {
        let mut path = block_path.to_vec();
        path.push(seg("arguments"));
        path
    };
    // key = change.path.at(-1); undefined = root.
    let Some((last, parents)) = segments.split_last() else {
        // Only an object root is tracked (observe drops any other), and
        // only `set` starts it (partial-changes.ts:160-164).
        let root = match change {
            pi_ai::streaming_json::JsonChange::Set { value, .. } => Some(value),
            _ => None,
        };
        if is_record(Some(root.unwrap_or(&Value::Null))) {
            generation.set(&arguments_path, root.unwrap_or(&Value::Null).clone()).map_err(thrown)?;
        }
        return Ok(());
    };
    let mut parent_path = arguments_path.clone();
    parent_path.extend_from_slice(parents);
    match change {
        pi_ai::streaming_json::JsonChange::Set { value, .. } => {
            generation.set(&parent_path_with(parent_path, last), value.clone()).map_err(thrown)
        }
        pi_ai::streaming_json::JsonChange::Append { text, .. } => {
            let parent_value = generation.read_value(&parent_path).map_err(thrown)?;
            match parent_value {
                // appendText() takes object members; a string in an array is
                // reassigned, which compares it whole (partial-changes.ts:172).
                Some(Value::Array(_)) => {
                    let mut slot = parent_path.clone();
                    slot.push(last.clone());
                    let current = generation.read_value(&slot).map_err(thrown)?;
                    // `${slots[key]}${change.text}` — template literal JS.
                    let current_text = match &current {
                        Some(value) => pi_ai::jssemantics::js_value_to_string(value),
                        None => "undefined".to_string(),
                    };
                    generation
                        .set(&slot, Value::String(format!("{}{}", current_text, text)))
                        .map_err(thrown)
                }
                _ => {
                    // appendText(parent, String(key), change.text).
                    generation.append_text_at(&parent_path, &last.to_js_string(), text).map_err(thrown)
                }
            }
        }
    }
}

fn parent_path_with(mut path: Vec<Seg>, last: &Seg) -> Vec<Seg> {
    path.push(last.clone());
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn appended_text(commit: &PartialCommit) -> Vec<(f64, String, String)> {
        let AssignPlan::Fields(top) = &commit.plan else { return Vec::new() };
        let Some((PlanKey::Name(name), AssignPlan::Fields(blocks))) = top.first() else { return Vec::new() };
        assert_eq!(name, "content");
        blocks
            .iter()
            .filter_map(|(key, plan)| {
                let PlanKey::Index(index) = key else { return None };
                let AssignPlan::Fields(fields) = plan else { return None };
                fields.iter().find_map(|(field_key, field_plan)| match (field_key, field_plan) {
                    (PlanKey::Name(field), AssignPlan::Append { text }) => {
                        Some((*index, field.clone(), text.clone()))
                    }
                    _ => None,
                })
            })
            .collect()
    }

    #[test]
    fn text_delta_merges_then_take_empties() {
        let mut changes = PartialChanges::new();
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "Hel".into() });
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "lo".into() });
        let mut message = json!({"content":[{"type":"text","text":"Hello"}]});
        let commit = changes.take(&mut message);
        assert_eq!(appended_text(&commit), vec![(0.0, "text".to_string(), "Hello".to_string())]);
        assert!(commit.tool_calls.is_empty());
        let second = changes.take(&mut message);
        assert!(appended_text(&second).is_empty());
    }

    #[test]
    fn field_different_on_index_same_replaces_not_appends() {
        let mut changes = PartialChanges::new();
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "a".into() });
        changes.observe(PartialEvent::ThinkingDelta { content_index: 0.0, delta: "b".into() });
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "c".into() });
        let mut message = json!({"content":[{"type":"text","text":"c"}]});
        let commit = changes.take(&mut message);
        assert_eq!(appended_text(&commit), vec![(0.0, "text".to_string(), "c".to_string())]);
    }

    #[test]
    fn text_end_drops_pending() {
        let mut changes = PartialChanges::new();
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "drop".into() });
        changes.observe(PartialEvent::TextEnd { content_index: 0.0 });
        let mut message = json!({"content":[{"type":"text","text":"drop"}]});
        let commit = changes.take(&mut message);
        assert!(appended_text(&commit).is_empty());
    }

    #[test]
    fn toolcall_take_records_changes_and_snapshot() {
        let mut changes = PartialChanges::new();
        changes.observe(PartialEvent::ToolcallStart { content_index: 1.0 });
        changes.observe(PartialEvent::ToolcallDelta { content_index: 1.0, delta: "{\"a\":".into() });
        changes.observe(PartialEvent::ToolcallDelta { content_index: 1.0, delta: "1}".into() });
        let mut message = json!({"content":[{"type":"text","text":"x"},{"type":"toolCall","arguments":{}}]});
        let commit = changes.take(&mut message);
        assert_eq!(commit.tool_calls.len(), 1);
        let (index, tracked) = &commit.tool_calls[0];
        assert_eq!(*index, 1.0);
        assert_eq!(tracked.changes.len(), 2);
        assert_eq!(tracked.snapshot, json!({}));
        assert_eq!(message["content"][1]["arguments"], json!({}));
    }

    #[test]
    fn take_overwrites_plan_text_on_index_call_position_first_preserved() {
        let mut changes = PartialChanges::new();
        changes.observe(PartialEvent::TextDelta { content_index: 0.0, delta: "a".into() });
        changes.observe(PartialEvent::TextDelta { content_index: 2.0, delta: "b".into() });
        changes.observe(PartialEvent::ToolcallStart { content_index: 2.0 });
        changes.observe(PartialEvent::ToolcallDelta { content_index: 2.0, delta: "{\"z\":1}".into() });
        let mut message = json!({"content":[{"type":"text","text":"a"},{"type":"text","text":""},{"type":"toolCall","arguments":{}}]});
        let commit = changes.take(&mut message);
        assert_eq!(
            commit.plan,
            AssignPlan::Fields(vec![(
                PlanKey::Name("content".to_string()),
                AssignPlan::Fields(vec![
                    (
                        PlanKey::Index(0.0),
                        AssignPlan::Fields(vec![(
                            PlanKey::Name("text".to_string()),
                            AssignPlan::Append { text: "a".to_string() }
                        )])
                    ),
                    (
                        PlanKey::Index(2.0),
                        AssignPlan::Fields(vec![(PlanKey::Name("arguments".to_string()), AssignPlan::Keep)])
                    ),
                ])
            )])
        );
        assert_eq!(commit.tool_calls.len(), 1);
        assert_eq!(commit.tool_calls[0].0, 2.0);
    }
}
