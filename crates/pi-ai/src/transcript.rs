use serde_json::{Map, Value};

use crate::jssemantics::js_json_stringify;
use crate::types::{Message, SystemContent, SystemMessage, Tool, ToolReference};

pub fn create_initial_system_message(
    system_prompt: Option<&str>,
    tools: Option<&[Tool]>,
) -> Option<SystemMessage> {
    let has_system_prompt = system_prompt.map(|p| !p.is_empty()).unwrap_or(false);
    let has_tools = tools.map(|t| !t.is_empty()).unwrap_or(false);
    if !has_system_prompt && !has_tools {
        return None;
    }
    Some(SystemMessage {
        role: "system".to_string(),
        content: SystemContent::Str(system_prompt.unwrap_or("").to_string()),
        sections: None,
        tools_added: if has_tools { Some(tools.unwrap().to_vec()) } else { None },
        tools_removed: None,
        timestamp: 0.0,
    })
}

pub fn normalize_context(system_prompt: Option<&str>, tools: Option<&[Tool]>, messages: &[Message]) -> Vec<Message> {
    match create_initial_system_message(system_prompt, tools) {
        Some(initial) => {
            let mut all = Vec::with_capacity(messages.len() + 1);
            all.push(Message::System(initial));
            all.extend_from_slice(messages);
            all
        }
        None => messages.to_vec(),
    }
}

fn is_system_message(message: &Message) -> bool {
    matches!(message, Message::System(_))
}

fn as_system(message: &Message) -> Option<&SystemMessage> {
    match message {
        Message::System(m) => Some(m),
        _ => None,
    }
}

pub fn get_initial_system_message(messages: &[Message]) -> Option<&SystemMessage> {
    let first = messages.first()?;
    if is_system_message(first) {
        as_system(first)
    } else {
        None
    }
}

/// `withoutInitialSystemMessage` — drop leading system message.
pub fn without_initial_system_message(messages: &[Message]) -> Vec<Message> {
    if get_initial_system_message(messages).is_some() {
        messages[1..].to_vec()
    } else {
        messages.to_vec()
    }
}

pub fn get_current_tools(messages: &[Message]) -> Vec<Tool> {
    let mut tools: Vec<(String, Tool)> = Vec::new();
    for message in messages {
        let Some(system) = as_system(message) else { continue };
        for tool in system.tools_removed.iter().flatten() {
            tools.retain(|(name, _)| *name != tool.name);
        }
        for tool in system.tools_added.iter().flatten() {
            match tools.iter_mut().find(|(name, _)| *name == tool.name) {
                Some((_, existing)) => *existing = tool.clone(),
                None => tools.push((tool.name.clone(), tool.clone())),
            }
        }
    }
    tools.into_iter().map(|(_, tool)| tool).collect()
}

pub fn get_current_system_message(messages: &[Message]) -> Option<SystemMessage> {
    let mut content: Vec<String> = Vec::new();
    let mut sections: Vec<(String, Value)> = Vec::new();
    let mut timestamp: Option<f64> = None;
    for message in messages {
        let Some(system) = as_system(message) else { continue };
        if timestamp.is_none() {
            timestamp = Some(system.timestamp);
        }
        let text = crate::text::content_text_system(&system.content);
        if !text.is_empty() {
            content.push(text);
        }
        for (name, value) in system.sections.iter().flatten() {
            if value.is_null() {
                sections.retain(|(existing, _)| existing != name);
            } else {
                match sections.iter_mut().find(|(existing, _)| existing == name) {
                    Some(slot) => slot.1 = value.clone(),
                    None => sections.push((name.clone(), value.clone())),
                }
            }
        }
    }
    let tools = get_current_tools(messages);
    if timestamp.is_none() && tools.is_empty() {
        return None;
    }
    Some(SystemMessage {
        role: "system".to_string(),
        content: SystemContent::Str(content.join("\n\n")),
        sections: if sections.is_empty() {
            None
        } else {
            let mut map = Map::new();
            for (name, value) in sections {
                map.insert(name, value);
            }
            Some(map)
        },
        tools_added: if tools.is_empty() { None } else { Some(tools) },
        tools_removed: None,
        timestamp: timestamp.unwrap_or(0.0),
    })
}

/// `getCurrentSystemPrompt` (transcript.ts:99-102).
pub fn get_current_system_prompt(messages: &[Message]) -> String {
    match get_current_system_message(messages) {
        Some(message) => get_system_message_text_public(&message),
        None => String::new(),
    }
}

fn get_system_message_text_public(message: &SystemMessage) -> String {
    crate::text::get_system_message_text(message)
}

pub fn collapse_system_messages(messages: &[Message]) -> Vec<Message> {
    let head = get_current_system_message(messages);
    let rest: Vec<Message> = messages.iter().filter(|m| !is_system_message(m)).cloned().collect();
    match head {
        Some(head) => {
            let mut all = vec![Message::System(head)];
            all.extend(rest);
            all
        }
        None => rest,
    }
}

pub fn resolve_transcript(messages: &[Message], supports_mid_convo_system_messages: bool) -> Vec<Message> {
    if supports_mid_convo_system_messages {
        messages.to_vec()
    } else {
        collapse_system_messages(messages)
    }
}

pub fn to_tool_declaration(tool: &Tool) -> Value {
    let mut out = Map::new();
    out.insert("name".to_string(), Value::String(tool.name.clone()));
    out.insert("description".to_string(), Value::String(tool.description.clone()));
    out.insert("parameters".to_string(), tool.parameters.clone());
    if let Some(constrained) = &tool.constrained_sampling {
        out.insert(
            "constrainedSampling".to_string(),
            serde_json::to_value(constrained).unwrap_or(Value::Null),
        );
    }
    Value::Object(out)
}

pub fn declarations_equal(left: &Tool, right: &Tool) -> bool {
    js_json_stringify(&to_tool_declaration(left)) == js_json_stringify(&to_tool_declaration(right))
}

/// `ToolStateChanges` (transcript.ts:144-148).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStateChanges {
    pub tools_added: Vec<Value>,
    pub tools_removed: Vec<ToolReference>,
}

pub fn get_tool_state_changes(previous: &[Tool], current: &[Tool]) -> ToolStateChanges {
    let tools_added = current
        .iter()
        .filter(|tool| match previous.iter().find(|p| p.name == tool.name) {
            None => true,
            Some(previous_tool) => !declarations_equal(previous_tool, tool),
        })
        .map(to_tool_declaration)
        .collect();
    let tools_removed = previous
        .iter()
        .filter(|tool| match current.iter().find(|c| c.name == tool.name) {
            None => true,
            Some(current_tool) => !declarations_equal(tool, current_tool),
        })
        .map(|tool| ToolReference { name: tool.name.clone() })
        .collect();
    ToolStateChanges {
        tools_added,
        tools_removed,
    }
}

pub fn get_declared_tools(messages: &[Message]) -> Vec<Tool> {
    let mut definitions: Vec<(String, Tool)> = Vec::new();
    for message in messages {
        let Some(system) = as_system(message) else { continue };
        for tool in system.tools_added.iter().flatten() {
            match definitions.iter_mut().find(|(name, _)| *name == tool.name) {
                Some((_, existing)) => *existing = tool.clone(),
                None => definitions.push((tool.name.clone(), tool.clone())),
            }
        }
    }
    definitions.into_iter().map(|(_, tool)| tool).collect()
}

pub fn has_tool_redefinitions(messages: &[Message]) -> bool {
    let mut declared: Vec<(String, Tool)> = Vec::new();
    for message in messages {
        let Some(system) = as_system(message) else { continue };
        for tool in system.tools_added.iter().flatten() {
            let previous = declared.iter().find(|(name, _)| *name == tool.name);
            if let Some((_, previous_tool)) = previous {
                if !declarations_equal(previous_tool, tool) {
                    return true;
                }
            }
            match declared.iter_mut().find(|(name, _)| *name == tool.name) {
                Some((_, existing)) => *existing = tool.clone(),
                None => declared.push((tool.name.clone(), tool.clone())),
            }
        }
    }
    false
}

/// `hasNonAdditiveToolChanges` (transcript.ts:200-202).
pub fn has_non_additive_tool_changes(messages: &[Message]) -> bool {
    let system_messages: Vec<&SystemMessage> =
        messages.iter().filter_map(as_system).collect();
    find_last_non_additive_tool_change(&system_messages) >= 0
}

fn find_last_non_additive_tool_change(system_messages: &[&SystemMessage]) -> i64 {
    let mut declared: Vec<String> = Vec::new();
    let mut last: i64 = -1;
    for (index, message) in system_messages.iter().enumerate() {
        if message.tools_removed.as_ref().map(|t| !t.is_empty()).unwrap_or(false) {
            last = index as i64;
        }
        for tool in message.tools_added.iter().flatten() {
            if declared.contains(&tool.name) {
                last = index as i64;
            }
            declared.push(tool.name.clone());
        }
    }
    last
}

/// `TranscriptToolSupport` (transcript.ts:230).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TranscriptToolSupport {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "additions")]
    Additions,
    #[serde(rename = "changes")]
    Changes,
}

/// `TranscriptTools` (transcript.ts:232-240).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptTools {
    pub request_tools: Vec<Value>,
    pub folded_system_messages: f64,
}

pub fn resolve_transcript_tools(messages: &[Message], support: TranscriptToolSupport) -> TranscriptTools {
    let system_messages: Vec<&SystemMessage> = messages.iter().filter_map(as_system).collect();
    match support {
        TranscriptToolSupport::None => {
            let system_only: Vec<Message> = system_messages
                .iter()
                .map(|m| Message::System((*m).clone()))
                .collect();
            TranscriptTools {
                request_tools: tools_to_json(&get_current_tools(&system_only)),
                folded_system_messages: system_messages.len() as f64,
            }
        }
        TranscriptToolSupport::Changes => TranscriptTools {
            request_tools: Vec::new(),
            folded_system_messages: 0.0,
        },
        TranscriptToolSupport::Additions => {
            let initial = i64::from(get_initial_system_message(messages).is_some());
            let last_change = find_last_non_additive_tool_change(&system_messages) + 1;
            let folded = initial.max(last_change).max(0) as usize;
            let system_only: Vec<Message> = system_messages
                .iter()
                .take(folded)
                .map(|m| Message::System((*m).clone()))
                .collect();
            TranscriptTools {
                request_tools: tools_to_json(&get_current_tools(&system_only)),
                folded_system_messages: folded as f64,
            }
        }
    }
}

/// Tool → Value JSON (Tool struct serde camelCase).
fn tools_to_json(tools: &[Tool]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| serde_json::to_value(tool).unwrap_or(Value::Null))
        .collect()
}
