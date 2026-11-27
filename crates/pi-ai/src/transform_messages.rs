//! Placeholder EXACT (transform-messages.ts:12-14):
//!   "(image omitted: model does not support images)",
//!   "(tool image omitted: model does not support images)",
//!   "(image attached after the tool results)".

use crate::types::{
    AssistantBlock, AssistantMessage, Message, StopReason, SystemContent,
    SystemMessage, TextContent, TextOrImage, ToolCall, ToolResultContent, ToolResultMessage,
    UserContent,
};

const NON_VISION_USER_IMAGE_PLACEHOLDER: &str = "(image omitted: model does not support images)";
const NON_VISION_TOOL_IMAGE_PLACEHOLDER: &str = "(tool image omitted: model does not support images)";
const ERROR_TOOL_IMAGE_PLACEHOLDER: &str = "(image attached after the tool results)";

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitErrorToolResult {
    pub content: Vec<TextOrImage>,
    pub caption: String,
    pub images: Vec<TextOrImage>,
}

pub fn split_error_tool_result_images(msg: &ToolResultMessage) -> Option<SplitErrorToolResult> {
    if !msg.is_error {
        return None;
    }
    let blocks = match &msg.content {
        ToolResultContent::Blocks(blocks) => blocks,
        ToolResultContent::Null => return None,
    };
    let images: Vec<TextOrImage> = blocks
        .iter()
        .filter(|block| block.as_image().is_some())
        .cloned()
        .collect();
    if images.is_empty() {
        return None;
    }
    Some(SplitErrorToolResult {
        content: replace_images_with_placeholder(blocks, ERROR_TOOL_IMAGE_PLACEHOLDER),
        caption: format!(
            "Images from the error result of tool call {} ({}):",
            msg.tool_call_id,
            match &msg.tool_name {
                Some(value) => crate::jssemantics::js_value_to_string(value),
                None => "undefined".to_string(),
            }
        ),
        images,
    })
}

pub fn replace_images_with_placeholder(content: &[TextOrImage], placeholder: &str) -> Vec<TextOrImage> {
    let mut result: Vec<TextOrImage> = Vec::new();
    let mut previous_was_placeholder = false;

    for block in content {
        if block.as_image().is_some() {
            if !previous_was_placeholder {
                result.push(TextOrImage::Text(TextContent {
                    text: placeholder.to_string(),
                    text_signature: None,
                }));
            }
            previous_was_placeholder = true;
            continue;
        }
        if let Some(text_block) = block.as_text() {
            result.push(TextOrImage::Text(text_block.clone()));
            previous_was_placeholder = text_block.text == placeholder;
        }
    }

    result
}

fn downgrade_unsupported_images(messages: &[Message], model_supports_images: bool) -> Vec<Message> {
    if model_supports_images {
        return messages.to_vec();
    }

    messages
        .iter()
        .map(|msg| match msg {
            Message::User(user) => {
                let content = match &user.content {
                    UserContent::Blocks(blocks) => {
                        UserContent::Blocks(replace_blocks(blocks, NON_VISION_USER_IMAGE_PLACEHOLDER))
                    }
                    other => other.clone(),
                };
                Message::User(crate::types::UserMessage { content, ..user.clone() })
            }
            Message::ToolResult(result) => {
                let content = match &result.content {
                    ToolResultContent::Blocks(blocks) => {
                        ToolResultContent::Blocks(replace_blocks(blocks, NON_VISION_TOOL_IMAGE_PLACEHOLDER))
                    }
                    other => other.clone(),
                };
                Message::ToolResult(crate::types::ToolResultMessage { content, ..result.clone() })
            }
            other => other.clone(),
        })
        .collect()
}

fn replace_blocks(blocks: &[TextOrImage], placeholder: &str) -> Vec<TextOrImage> {
    replace_images_with_placeholder(blocks, placeholder)
}

pub enum NormalizeToolCallId {
    None,
    Constant(String),
    Fn(std::sync::Arc<dyn Fn(&str) -> String + Send + Sync>),
    FnSource(std::sync::Arc<dyn Fn(&str, &crate::types::AssistantMessage) -> String + Send + Sync>),
}

impl std::fmt::Debug for NormalizeToolCallId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NormalizeToolCallId::None => write!(f, "None"),
            NormalizeToolCallId::Constant(v) => write!(f, "Constant({v})"),
            NormalizeToolCallId::Fn(_) => write!(f, "Fn(..)"),
            NormalizeToolCallId::FnSource(_) => write!(f, "FnSource(..)"),
        }
    }
}

impl Clone for NormalizeToolCallId {
    fn clone(&self) -> Self {
        match self {
            NormalizeToolCallId::None => NormalizeToolCallId::None,
            NormalizeToolCallId::Constant(v) => NormalizeToolCallId::Constant(v.clone()),
            NormalizeToolCallId::Fn(f) => NormalizeToolCallId::Fn(f.clone()),
            NormalizeToolCallId::FnSource(f) => NormalizeToolCallId::FnSource(f.clone()),
        }
    }
}

pub fn transform_messages(
    messages: &[Message],
    model_provider: &str,
    model_api: &str,
    model_id: &str,
    model_supports_images: bool,
    normalize_tool_call_id: NormalizeToolCallId,
    now: f64,
) -> Vec<Message> {
    let mut tool_call_id_map: Vec<(String, String)> = Vec::new();
    let normalized_messages: Vec<Message> = messages
        .iter()
        .map(|msg| normalize_null_content(msg.clone()))
        .collect();
    let image_aware_messages = downgrade_unsupported_images(&normalized_messages, model_supports_images);

    let mut transformed: Vec<Message> = Vec::with_capacity(image_aware_messages.len());
    for msg in image_aware_messages {
        match msg {
            Message::System(_) | Message::User(_) => transformed.push(msg),
            Message::ToolResult(mut result) => {
                let normalized_id = tool_call_id_map
                    .iter()
                    .find(|(original, _)| *original == result.tool_call_id)
                    .map(|(_, normalized)| normalized.clone());
                if let Some(normalized_id) = normalized_id {
                    if normalized_id != result.tool_call_id {
                        result.tool_call_id = normalized_id;
                        transformed.push(Message::ToolResult(result));
                        continue;
                    }
                }
                transformed.push(Message::ToolResult(result));
            }
            Message::Assistant(assistant) => {
                let is_same_model = assistant.provider == model_provider
                    && assistant.api == model_api
                    && assistant.model == model_id;

                let mut transformed_content: Vec<AssistantBlock> = Vec::new();
                for block in &assistant.content {
                    match block {
                        AssistantBlock::Thinking(thinking) => {
                            if !is_same_model {
                                continue;
                            }
                            if thinking.redacted == Some(true)
                                || thinking.thinking_signature.is_some()
                            {
                                transformed_content.push(block.clone());
                                continue;
                            }
                            if thinking.thinking.trim().is_empty() {
                                continue;
                            }
                            transformed_content.push(block.clone());
                        }
                        AssistantBlock::Text(text) => {
                            if is_same_model {
                                transformed_content.push(block.clone());
                            } else {
                                transformed_content.push(AssistantBlock::Text(TextContent {
                                    text: text.text.clone(),
                                    text_signature: None,
                                }));
                            }
                        }
                        AssistantBlock::ToolCall(tool_call) => {
                            let mut normalized = tool_call.clone();

                            if !is_same_model && normalized.thought_signature.is_some() {
                                normalized.thought_signature = None;
                            }

                            if !is_same_model {
                                let mapped = match &normalize_tool_call_id {
                                    NormalizeToolCallId::Constant(value) => Some(value.clone()),
                                    NormalizeToolCallId::Fn(f) => Some(f(&tool_call.id)),
                                    NormalizeToolCallId::FnSource(f) => Some(f(&tool_call.id, &assistant)),
                                    NormalizeToolCallId::None => None,
                                };
                                if let Some(value) = mapped {
                                    if *value != tool_call.id {
                                        tool_call_id_map.push((tool_call.id.clone(), value.clone()));
                                        normalized.id = value.clone();
                                    }
                                }
                            }

                            transformed_content.push(AssistantBlock::ToolCall(normalized));
                        }
                    }
                }

                transformed.push(Message::Assistant(AssistantMessage {
                    content: transformed_content,
                    ..assistant.clone()
                }));
            }
        }
    }

    let mut result: Vec<Message> = Vec::new();
    let mut pending_tool_calls: Vec<ToolCall> = Vec::new();
    let mut existing_tool_result_ids: Vec<String> = Vec::new();
    let mut held_system_messages: Vec<SystemMessage> = Vec::new();

    macro_rules! close_pending_tool_calls {
        () => {
            if !pending_tool_calls.is_empty() {
                for tc in &pending_tool_calls {
                    if !existing_tool_result_ids.contains(&tc.id) {
                        result.push(Message::ToolResult(ToolResultMessage {
                            tool_call_id: tc.id.clone(),
                            tool_name: tc.name.clone(),
                            content: ToolResultContent::Blocks(vec![TextOrImage::Text(TextContent {
                                text: "No result provided".to_string(),
                                text_signature: None,
                            })]),
                            details: None,
                            usage: None,
                            nested_calls: None,
                            is_error: true,
                            timestamp: now,
                            duration_ms: None,
                        }));
                    }
                }
                pending_tool_calls.clear();
                existing_tool_result_ids.clear();
            }
            result.extend(held_system_messages.drain(..).map(Message::System));
        };
    }

    for msg in &transformed {
        match msg {
            Message::Assistant(assistant) => {
                close_pending_tool_calls!();

                if assistant.stop_reason == StopReason::Error || assistant.stop_reason == StopReason::Aborted {
                    continue;
                }

                let tool_calls: Vec<ToolCall> = assistant
                    .content
                    .iter()
                    .filter_map(|block| block.as_tool_call().cloned())
                    .collect();
                if !tool_calls.is_empty() {
                    pending_tool_calls = tool_calls;
                    existing_tool_result_ids.clear();
                }

                result.push(msg.clone());
            }
            Message::ToolResult(tool_result) => {
                existing_tool_result_ids.push(tool_result.tool_call_id.clone());
                result.push(msg.clone());
            }
            Message::System(system) => {
                if !pending_tool_calls.is_empty() {
                    held_system_messages.push(system.clone());
                } else {
                    result.push(msg.clone());
                }
            }
            Message::User(_) => {
                close_pending_tool_calls!();
                result.push(msg.clone());
            }
        }
    }

    close_pending_tool_calls!();

    result
}

fn normalize_null_content(msg: Message) -> Message {
    match msg {
        Message::System(mut system) => {
            if system.content == SystemContent::Null {
                system.content = SystemContent::Blocks(Vec::new());
            }
            Message::System(system)
        }
        Message::User(mut user) => {
            if user.content == UserContent::Null {
                user.content = UserContent::Blocks(Vec::new());
            }
            Message::User(user)
        }
        Message::ToolResult(mut result) => {
            if result.content == ToolResultContent::Null {
                result.content = ToolResultContent::Blocks(Vec::new());
            }
            Message::ToolResult(result)
        }
        other => other,
    }
}
