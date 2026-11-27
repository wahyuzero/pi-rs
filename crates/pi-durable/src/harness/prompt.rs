use pi_ai::transcript::{declarations_equal, get_current_tools, to_tool_declaration};
use pi_ai::types::{Message, SystemContent, SystemMessage, Tool, ToolReference};
use pi_chord::context::Context;
use serde_json::{Map, Value};

use crate::entries::system_entry;
use crate::errors::ThrownValue;
use crate::types::{ContextEdit, ContextEditAction, EntryDraft, EntryRecord};

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "TypeError".to_string(), message: message.into() })
}

pub fn replay_sections(messages: &[Message]) -> Map<String, Value> {
    let mut shown = Map::new();
    for message in messages {
        let Message::System(system) = message else { continue };
        let Some(sections) = &system.sections else { continue };
        for (key, value) in sections {
            if value.is_null() {
                shown.remove(key);
            } else {
                shown.insert(key.clone(), value.clone());
            }
        }
    }
    shown
}

#[derive(Clone)]
pub struct PromptSection {
    pub key: String,
    pub tag: Option<bool>,
    pub render: std::rc::Rc<dyn Fn(&Context) -> Result<Option<String>, ThrownValue>>,
}

pub fn render_sections(
    sections: &[PromptSection],
    shown: &Map<String, Value>,
    report: &mut dyn FnMut(&ThrownValue, &PromptSection),
    context: &Context,
) -> Result<Map<String, Value>, ThrownValue> {
    let mut desired = Map::new();
    for section in sections {
        let text = match (section.render)(context) {
            Ok(text) => text,
            Err(error) => {
                if context.abort_state().aborted {
                    return Err(error);
                }
                report(&error, section);
                if let Some(kept) = shown.get(&section.key) {
                    desired.insert(section.key.clone(), kept.clone());
                }
                continue;
            }
        };
        let Some(text) = text else { continue };
        let rendered = if section.tag == Some(false) {
            text
        } else {
            format!("<{}>\n{}\n</{}>", section.key, text, section.key)
        };
        desired.insert(section.key.clone(), Value::String(rendered));
    }
    Ok(desired)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolChanges {
    pub tools_removed: Vec<ToolReference>,
    pub tools_added: Vec<Tool>,
}

impl ToolChanges {
    fn empty() -> ToolChanges {
        ToolChanges { tools_removed: Vec::new(), tools_added: Vec::new() }
    }
}

pub struct ContextViewInput<'a> {
    pub head: Option<&'a EntryRecord>,
    pub entries: &'a [EntryRecord],
    pub messages: &'a [Message],
}

fn system_entry_is(entry: &EntryRecord) -> bool {
    system_entry().is(Some(entry))
}

/// `planSystemEntries(view, desired, tools, timestamp)` (prompt.ts:66-93).
pub fn plan_system_entries(
    view: &ContextViewInput,
    desired: &Map<String, Value>,
    tools: &[Tool],
    timestamp: f64,
) -> Vec<EntryDraft> {
    if let Some(head) = view.head {
        let has_newer_system = view
            .entries
            .iter()
            .any(|entry| system_entry_is(entry) && entry.id > head.id);
        if !has_newer_system {
            let edits: Vec<ContextEdit> = view
                .entries
                .iter()
                .filter(|entry| system_entry_is(entry))
                .map(|entry| ContextEdit {
                    target: entry.id,
                    action: ContextEditAction::Omit,
                })
                .collect();
            let mut baseline =
                system_entry_draft(Some(desired.clone()), ToolChanges { tools_removed: Vec::new(), tools_added: tools.to_vec() }, timestamp);
            if !edits.is_empty() {
                baseline.edits = Some(edits);
            }
            return vec![baseline];
        }
    }
    let shown = replay_sections(view.messages);
    let sections = plan_sections(&shown, desired);
    let changes = plan_tools(&get_current_tools(view.messages), tools);
    if changes.tools_removed.is_empty() && changes.tools_added.is_empty() {
        return sections
            .into_iter()
            .map(|patch| system_entry_draft(Some(patch), ToolChanges::empty(), timestamp))
            .collect();
    }
    if sections.is_empty() {
        return vec![system_entry_draft(None, changes, timestamp)];
    }
    let last = sections.len() - 1;
    sections
        .into_iter()
        .enumerate()
        .map(|(index, patch)| {
            let tools = if index == last { changes.clone() } else { ToolChanges::empty() };
            system_entry_draft(Some(patch), tools, timestamp)
        })
        .collect()
}

fn plan_tools(offered: &[Tool], desired: &[Tool]) -> ToolChanges {
    let wanted_last = |name: &str| -> Option<&Tool> { desired.iter().rev().find(|wanted| wanted.name == name) };
    let kept: Vec<&Tool> = offered
        .iter()
        .filter(|tool| wanted_last(&tool.name).map(|wanted| declarations_equal(tool, wanted)).unwrap_or(false))
        .collect();
    let kept_names: Vec<&str> = kept.iter().map(|tool| tool.name.as_str()).collect();
    let added: Vec<&Tool> = desired.iter().filter(|tool| !kept_names.contains(&tool.name.as_str())).collect();
    let replayed: Vec<&Tool> = kept.iter().copied().chain(added.iter().copied()).collect();
    let order_differs = replayed
        .iter()
        .enumerate()
        .any(|(index, tool)| desired.get(index).map(|wanted| wanted.name.as_str()) != Some(tool.name.as_str()));
    if order_differs {
        return ToolChanges {
            tools_removed: offered.iter().map(|tool| ToolReference { name: tool.name.clone() }).collect(),
            tools_added: desired.iter().map(declaration_tool).collect(),
        };
    }
    ToolChanges {
        tools_removed: offered
            .iter()
            .filter(|tool| !kept_names.contains(&tool.name.as_str()))
            .map(|tool| ToolReference { name: tool.name.clone() })
            .collect(),
        tools_added: added.iter().map(|tool| declaration_tool(tool)).collect(),
    }
}

fn declaration_tool(tool: &Tool) -> Tool {
    serde_json::from_value(to_tool_declaration(tool))
        .expect("toToolDeclaration round-trip must produce a valid Tool")
}

fn plan_sections(shown: &Map<String, Value>, desired: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let patched_order: Vec<&String> = shown
        .keys()
        .filter(|key| desired.contains_key(*key))
        .chain(desired.keys().filter(|key| !shown.contains_key(*key)))
        .collect();
    let desired_order: Vec<&String> = desired.keys().collect();
    let order_differs = patched_order
        .iter()
        .enumerate()
        .any(|(index, key)| desired_order.get(index) != Some(key));
    if order_differs {
        let mut remove_all = Map::new();
        for key in shown.keys() {
            remove_all.insert(key.clone(), Value::Null);
        }
        return vec![remove_all, desired.clone()];
    }
    let mut patch = Map::new();
    for (key, value) in shown {
        let next = desired.get(key);
        if next != Some(value) {
            patch.insert(key.clone(), next.cloned().unwrap_or(Value::Null));
        }
    }
    for (key, value) in desired {
        if !shown.contains_key(key) {
            patch.insert(key.clone(), value.clone());
        }
    }
    if patch.is_empty() {
        Vec::new()
    } else {
        vec![patch]
    }
}

pub fn system_entry_draft(
    sections: Option<Map<String, Value>>,
    tools: ToolChanges,
    timestamp: f64,
) -> EntryDraft {
    let message = Message::System(SystemMessage {
        role: "system".to_string(),
        content: SystemContent::Str(String::new()),
        sections,
        tools_added: if tools.tools_added.is_empty() { None } else { Some(tools.tools_added) },
        tools_removed: if tools.tools_removed.is_empty() { None } else { Some(tools.tools_removed) },
        timestamp,
    });
    EntryDraft {
        kind: system_entry().kind().to_string(),
        model: Some(vec![message]),
        data: None,
        edits: None,
        head: None,
    }
}

pub fn sections_from_wire(value: &Value) -> Result<Map<String, Value>, ThrownValue> {
    let Some(object) = value.as_object() else {
        return Err(type_error("sections must be an object"));
    };
    Ok(object.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message_with_sections(sections: Value) -> Message {
        Message::System(SystemMessage {
            role: "system".to_string(),
            content: SystemContent::Str(String::new()),
            sections: Some(serde_json::from_value(sections).unwrap()),
            tools_added: None,
            tools_removed: None,
            timestamp: 1.0,
        })
    }

    #[test]
    fn replay_sections_order_and_null_deletes() {
        let messages = vec![
            message_with_sections(json!({"a": "1", "b": "2"})),
            message_with_sections(json!({"a": null, "c": "3"})),
        ];
        let shown = replay_sections(&messages);
        let keys: Vec<&String> = shown.keys().collect();
        assert_eq!(keys, ["b", "c"]);
    }

    #[test]
    fn plan_sections_three_paths() {
        let shown: Map<String, Value> = serde_json::from_value(json!({"a": "1"})).unwrap();
        let desired: Map<String, Value> = serde_json::from_value(json!({"a": "1"})).unwrap();
        assert!(plan_sections(&shown, &desired).is_empty());
        let desired: Map<String, Value> = serde_json::from_value(json!({"a": "1", "b": "3"})).unwrap();
        let patches = plan_sections(&shown, &desired);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].get("b").and_then(Value::as_str), Some("3"));
        let desired: Map<String, Value> = serde_json::from_value(json!({"b": "2", "a": "1"})).unwrap();
        let patches = plan_sections(&shown, &desired);
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].get("a"), Some(&Value::Null));
        assert_eq!(patches[1].get("b").and_then(Value::as_str), Some("2"));
        assert_eq!(patches[1].get("a").and_then(Value::as_str), Some("1"));
    }

    #[test]
    fn plan_tools_order_and_declaration() {
        let offered = vec![
            Tool { name: "a".into(), description: "da".into(), parameters: json!({"type": "object"}), constrained_sampling: None },
            Tool { name: "b".into(), description: "db".into(), parameters: json!({"type": "object"}), constrained_sampling: None },
        ];
        let changes = plan_tools(&offered, &offered);
        assert!(changes.tools_removed.is_empty() && changes.tools_added.is_empty());
        let reversed = vec![offered[1].clone(), offered[0].clone()];
        let changes = plan_tools(&offered, &reversed);
        let removed: Vec<&str> = changes.tools_removed.iter().map(|reference| reference.name.as_str()).collect();
        assert_eq!(removed, ["a", "b"]);
        let added: Vec<&str> = changes.tools_added.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(added, ["b", "a"]);
        let changed = vec![Tool { name: "a".into(), description: "OTHER".into(), parameters: json!({}), constrained_sampling: None }];
        let changes = plan_tools(&offered, &changed);
        let removed: Vec<&str> = changes.tools_removed.iter().map(|reference| reference.name.as_str()).collect();
        assert_eq!(removed, ["a", "b"]);
        assert_eq!(changes.tools_added[0].description, "OTHER");
    }

    #[test]
    fn plan_system_entries_baseline_with_edits_omit() {
        let entries = vec![
            EntryRecord { id: 6.0, conversation_id: 1.0, kind: "pi.system".into(), model: None, data: None, head: None, edits: None, by_task_id: None },
        ];
        let head = EntryRecord { id: 9.0, conversation_id: 1.0, kind: "note".into(), model: None, data: None, head: None, edits: None, by_task_id: None };
        let view = ContextViewInput { head: Some(&head), entries: &entries, messages: &[] };
        let desired: Map<String, Value> = serde_json::from_value(json!({"a": "x"})).unwrap();
        let drafts = plan_system_entries(&view, &desired, &[], 100.0);
        assert_eq!(drafts.len(), 1);
        let edits = drafts[0].edits.as_ref().unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].target, 6.0);
        let head_old = EntryRecord { id: 5.0, conversation_id: 1.0, kind: "note".into(), model: None, data: None, head: None, edits: None, by_task_id: None };
        let view = ContextViewInput { head: Some(&head_old), entries: &entries, messages: &[] };
        let drafts = plan_system_entries(&view, &desired, &[], 100.0);
        assert!(drafts[0].edits.is_none());
    }
}
