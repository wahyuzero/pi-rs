use serde_json::Value;

use crate::jssemantics::utf16_len;
use crate::text::get_system_message_text;
use crate::types::{AssistantBlock, Message, StopReason, TextOrImage, Usage};

/// `ContextUsageEstimate` (estimate.ts:4-13).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsageEstimate {
    pub tokens: f64,
    pub usage_tokens: f64,
    pub trailing_tokens: f64,
    pub last_usage_index: Option<f64>,
}

const CHARS_PER_TOKEN: f64 = 3.5;
const ESTIMATED_IMAGE_CHARS: usize = 4800;

pub fn calculate_context_tokens(usage: &Usage) -> f64 {
    if usage.total_tokens != 0.0 && !usage.total_tokens.is_nan() {
        return usage.total_tokens;
    }
    usage.input + usage.output + usage.cache_read + usage.cache_write
}

fn safe_json_stringify(value: &Value) -> String {
    crate::utf16_json::js_json_stringify_utf16(value)
}

fn estimate_text_and_image_content_chars(content: &str) -> usize {
    utf16_len(content)
}

fn estimate_blocks_chars(blocks: &[TextOrImage]) -> usize {
    let mut chars = 0usize;
    for block in blocks {
        chars += match block {
            TextOrImage::Text(t) => utf16_len(&t.text),
            TextOrImage::Image(_) => ESTIMATED_IMAGE_CHARS,
        };
    }
    chars
}

/// `estimateTextTokens` — `Math.ceil(text.length / CHARS_PER_TOKEN)`.
pub fn estimate_text_tokens(text: &str) -> f64 {
    (utf16_len(text) as f64 / CHARS_PER_TOKEN).ceil()
}

/// `estimateTextAndImageContentTokens`.
pub fn estimate_text_and_image_content_tokens_str(content: &str) -> f64 {
    (estimate_text_and_image_content_chars(content) as f64 / CHARS_PER_TOKEN).ceil()
}

pub fn estimate_text_and_image_content_tokens(blocks: &[TextOrImage]) -> f64 {
    (estimate_blocks_chars(blocks) as f64 / CHARS_PER_TOKEN).ceil()
}

pub fn estimate_message_tokens(message: &Message) -> Result<f64, String> {
    Ok(match message {
        Message::System(system) => {
            estimate_text_tokens(&get_system_message_text(system))
                + estimate_tools_tokens(system.tools_added.as_deref())
                + estimate_tools_tokens(system.tools_removed.as_deref())
        }
        Message::User(user) => match &user.content {
            crate::types::UserContent::Str(s) => estimate_text_and_image_content_tokens_str(s),
            crate::types::UserContent::Blocks(blocks) => estimate_text_and_image_content_tokens(blocks),
            crate::types::UserContent::Null => estimate_text_and_image_content_tokens_str(""),
        },
        Message::ToolResult(result) => match &result.content {
            crate::types::ToolResultContent::Blocks(blocks) => estimate_text_and_image_content_tokens(blocks),
            crate::types::ToolResultContent::Null => 0.0,
        },
        Message::Assistant(assistant) => {
            let mut chars = 0.0f64;
            for block in &assistant.content {
                match block {
                    AssistantBlock::Text(t) => chars += utf16_len(&t.text) as f64,
                    AssistantBlock::Thinking(t) => chars += utf16_len(&t.thinking) as f64,
                    AssistantBlock::ToolCall(call) => {
                        match &call.name {
                            Some(Value::String(text)) => chars += utf16_len(text) as f64,
                            Some(Value::Null) => {
                                return Err("null is not an object (evaluating 'block.name.length')".to_string())
                            }
                            None => {
                                return Err(
                                    "undefined is not an object (evaluating 'block.name.length')".to_string()
                                )
                            }
                            Some(_) => chars = f64::NAN,
                        }
                        chars += utf16_len(&safe_json_stringify(&call.arguments)) as f64;
                    }
                }
            }
            (chars / CHARS_PER_TOKEN).ceil()
        }
    })
}

struct LastAssistantUsageInfo {
    usage: Usage,
    index: usize,
}

fn get_last_assistant_usage_info(messages: &[Message]) -> Option<LastAssistantUsageInfo> {
    let mut latest_prefix_timestamp = f64::NEG_INFINITY;
    let mut usage_info: Option<LastAssistantUsageInfo> = None;

    for (i, message) in messages.iter().enumerate() {
        if let Message::Assistant(assistant) = message {
            let usage_applies_to_prefix = assistant.timestamp >= latest_prefix_timestamp;
            if usage_applies_to_prefix
                && assistant.stop_reason != StopReason::Aborted
                && assistant.stop_reason != StopReason::Error
                && calculate_context_tokens(&assistant.usage) > 0.0
            {
                usage_info = Some(LastAssistantUsageInfo {
                    usage: assistant.usage.clone(),
                    index: i,
                });
            }
        }
        latest_prefix_timestamp = latest_prefix_timestamp.max(message_timestamp(message));
    }

    usage_info
}

fn message_timestamp(message: &Message) -> f64 {
    match message {
        Message::System(m) => m.timestamp,
        Message::User(m) => m.timestamp,
        Message::Assistant(m) => m.timestamp,
        Message::ToolResult(m) => m.timestamp,
    }
}

pub fn estimate_context_tokens(messages: &[Message]) -> Result<ContextUsageEstimate, String> {
    if let Some(info) = get_last_assistant_usage_info(messages) {
        let usage_tokens = calculate_context_tokens(&info.usage);
        let mut trailing_tokens = 0.0;
        for message in &messages[info.index + 1..] {
            trailing_tokens += estimate_message_tokens(message)?;
        }
        return Ok(ContextUsageEstimate {
            tokens: usage_tokens + trailing_tokens,
            usage_tokens,
            trailing_tokens,
            last_usage_index: Some(info.index as f64),
        });
    }

    let mut tokens = 0.0;
    for message in messages {
        tokens += estimate_message_tokens(message)?;
    }
    Ok(ContextUsageEstimate {
        tokens,
        usage_tokens: 0.0,
        trailing_tokens: tokens,
        last_usage_index: None,
    })
}

fn estimate_tools_tokens<T: serde::Serialize>(tools: Option<&[T]>) -> f64 {
    match tools {
        None => 0.0,
        Some(tools) if tools.is_empty() => 0.0,
        Some(tools) => {
            let value = serde_json::to_value(tools).unwrap_or(Value::Null);
            estimate_text_tokens(&safe_json_stringify(&value))
        }
    }
}
