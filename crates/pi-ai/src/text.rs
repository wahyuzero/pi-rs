use crate::jssemantics::{utf16_len, utf16_slice, utf16_to_string, utf16_units};
use crate::types::{AssistantBlock, SystemContent, SystemMessage, TextOrImage, TextContent, UserContent};

pub enum AnyBlock<'a> {
    Text(&'a crate::types::TextContent),
    Image(&'a crate::types::ImageContent),
    Thinking(&'a crate::types::ThinkingContent),
    ToolCall(&'a crate::types::ToolCall),
}

pub fn content_text_of_blocks(blocks: &[AnyBlock<'_>], separator: &str) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            AnyBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(separator)
}

pub fn content_text_system(content: &SystemContent) -> String {
    match content {
        SystemContent::Str(s) => s.clone(),
        SystemContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| b.as_text().map(|t| t.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        SystemContent::Null => String::new(),
    }
}

pub fn content_text_user(content: &UserContent) -> String {
    match content {
        UserContent::Str(s) => s.clone(),
        UserContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| b.as_text().map(|t| t.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        UserContent::Null => String::new(),
    }
}

pub fn get_system_message_text(message: &SystemMessage) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(content_text_system(&message.content));
    if let Some(sections) = &message.sections {
        for (_name, text) in sections.iter() {
            if let Some(text) = text.as_str() {
                parts.push(text.to_string());
            }
        }
    }
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn render_system_message_update(message: &SystemMessage) -> String {
    let mut parts: Vec<String> = Vec::new();
    let text = content_text_system(&message.content);
    if !text.is_empty() {
        parts.push(text);
    }
    if let Some(sections) = &message.sections {
        for (name, value) in sections.iter() {
            match value.as_str() {
                None => parts.push(format!("Removed system prompt section \"{}\".", name)),
                Some(value) => parts.push(format!("Updated system prompt section \"{}\":\n\n{}", name, value)),
            }
        }
    }
    parts.join("\n\n")
}

pub fn js_slice(text: &str, start: i64, end: Option<i64>) -> String {
    let len = utf16_len(text) as i64;
    let start = if start < 0 { len.saturating_add(start) } else { start }.clamp(0, len);
    let raw_end = end.unwrap_or(len);
    let end = if raw_end < 0 { len.saturating_add(raw_end) } else { raw_end }.clamp(0, len);
    if start >= end {
        return String::new();
    }
    utf16_to_string(utf16_slice(&utf16_units(text), start as usize, end as usize))
}

pub fn owned_slice(text: &str, start: i64, end: i64) -> String {
    js_slice(text, start, Some(end))
}

pub fn owned_slice_to_end(text: &str, start: i64) -> String {
    js_slice(text, start, None)
}

pub fn content_text_assistant(blocks: &[AssistantBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| b.as_text().map(|t| t.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn text_or_image_as_any(b: &TextOrImage) -> AnyBlock<'_> {
    match b {
        TextOrImage::Text(t) => AnyBlock::Text(t),
        TextOrImage::Image(i) => AnyBlock::Image(i),
    }
}

pub fn text_content_text(t: &TextContent) -> &str {
    &t.text
}
