use std::cmp::Ordering;

use serde::Serialize;
use serde_json::Value;

use pi_ai::jssemantics::{js_json_stringify, js_number_to_string, utf16_slice, utf16_to_string, utf16_units};
use pi_ai::text::{content_text_of_blocks, AnyBlock};
use pi_ai::types::{AssistantBlock, Message, TextOrImage};

pub(crate) fn js_cmp_str(a: &str, b: &str) -> Ordering {
    let ua = utf16_units(a);
    let ub = utf16_units(b);
    for (x, y) in ua.iter().zip(ub.iter()) {
        match x.cmp(y) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    ua.len().cmp(&ub.len())
}

// ============================================================================
// File Operation Tracking
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct FileOperations {
    pub read: Vec<String>,
    pub written: Vec<String>,
    pub edited: Vec<String>,
}

fn set_add(set: &mut Vec<String>, value: String) {
    if !set.contains(&value) {
        set.push(value);
    }
}

/// `createFileOps` (utils.ts:17-23).
pub fn create_file_ops() -> FileOperations {
    FileOperations::default()
}

pub fn extract_file_ops_from_message(message: &Message, file_ops: &mut FileOperations) {
    match message {
        Message::ToolResult(t) => {
            // Calls made from codemode scripts are recorded on the script's result.
            for call in t.nested_calls.as_ref().map(|n| n.calls.as_slice()).unwrap_or(&[]) {
                add_file_op(Some(call.name.as_str()), call.arguments.as_ref(), file_ops);
            }
        }
        Message::Assistant(a) => {
            for block in &a.content {
                if let AssistantBlock::ToolCall(call) = block {
                    add_file_op(call.name.as_ref().and_then(Value::as_str), Some(&call.arguments), file_ops);
                }
            }
        }
        _ => {}
    }
}

fn add_file_op(tool_name: Option<&str>, args: Option<&Value>, file_ops: &mut FileOperations) {
    let path = args.and_then(|a| a.get("path")).and_then(Value::as_str);
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return;
    };
    match tool_name {
        Some("read") => set_add(&mut file_ops.read, path.to_string()),
        Some("write") => set_add(&mut file_ops.written, path.to_string()),
        Some("edit") => set_add(&mut file_ops.edited, path.to_string()),
        _ => {}
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileLists {
    #[serde(rename = "readFiles")]
    pub read_files: Vec<String>,
    #[serde(rename = "modifiedFiles")]
    pub modified_files: Vec<String>,
}

/// `computeFileLists` (utils.ts:76-82) — modified = edited ∪ written
/// (insertion order), sort string JS default (UTF-16).
pub fn compute_file_lists(file_ops: &FileOperations) -> FileLists {
    let mut modified: Vec<String> = Vec::new();
    for p in file_ops.edited.iter().chain(file_ops.written.iter()) {
        set_add(&mut modified, p.clone());
    }
    let read_files: Vec<String> = file_ops
        .read
        .iter()
        .filter(|f| !modified.contains(f))
        .cloned()
        .collect();
    let mut read_files_sorted = read_files;
    read_files_sorted.sort_by(|a, b| js_cmp_str(a, b));
    let mut modified_files = modified;
    modified_files.sort_by(|a, b| js_cmp_str(a, b));
    FileLists {
        read_files: read_files_sorted,
        modified_files,
    }
}

pub fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
    let mut sections: Vec<String> = Vec::new();
    if !read_files.is_empty() {
        sections.push(format!("<read-files>\n{}\n</read-files>", read_files.join("\n")));
    }
    if !modified_files.is_empty() {
        sections.push(format!(
            "<modified-files>\n{}\n</modified-files>",
            modified_files.join("\n")
        ));
    }
    if sections.is_empty() {
        return String::new();
    }
    format!("\n\n{}", sections.join("\n\n"))
}

// ============================================================================
// Message Serialization
// ============================================================================

const TOOL_RESULT_MAX_CHARS: f64 = 2000.0;

fn truncate_for_summary(text: &str, max_chars: f64) -> String {
    let units = utf16_units(text);
    if (units.len() as f64) <= max_chars {
        return text.to_string();
    }
    let truncated_chars = units.len() as f64 - max_chars;
    format!(
        "{}\n\n[... {} more characters truncated]",
        utf16_to_string(utf16_slice(&units, 0, max_chars as usize)),
        js_number_to_string(truncated_chars)
    )
}

pub fn serialize_conversation(messages: &[Message]) -> String {
    let mut parts: Vec<String> = Vec::new();

    for msg in messages {
        match msg {
            Message::User(u) => {
                let content = content_text_user_empty(&u.content);
                if !content.is_empty() {
                    parts.push(format!("[User]: {content}"));
                }
            }
            Message::Assistant(a) => {
                let mut tool_calls: Vec<String> = Vec::new();
                for block in &a.content {
                    if let AssistantBlock::ToolCall(call) = block {
                        let entries: Vec<(String, &Value)> = call
                            .arguments
                            .as_object()
                            .map(|o| o.iter().map(|(k, v)| (k.clone(), v)).collect())
                            .unwrap_or_default();
                        let args_str = entries
                            .iter()
                            .map(|(k, v)| format!("{k}={}", js_json_stringify(v)))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let name_display = match &call.name {
                            Some(v) => pi_ai::jssemantics::js_value_to_string(v),
                            None => "undefined".to_string(),
                        };
                        tool_calls.push(format!("{}({})", name_display, args_str));
                    }
                }

                if a.content.iter().any(|b| matches!(b, AssistantBlock::Text(_))) {
                    let blocks: Vec<AnyBlock> = a
                        .content
                        .iter()
                        .map(|b| match b {
                            AssistantBlock::Text(t) => AnyBlock::Text(t),
                            AssistantBlock::Thinking(t) => AnyBlock::Thinking(t),
                            AssistantBlock::ToolCall(t) => AnyBlock::ToolCall(t),
                        })
                        .collect();
                    parts.push(format!("[Assistant]: {}", content_text_of_blocks(&blocks, "\n")));
                }
                if !tool_calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", tool_calls.join("; ")));
                }
            }
            Message::ToolResult(t) => {
                let content = content_text_tool_result_empty(&t.content);
                if !content.is_empty() {
                    parts.push(format!(
                        "[Tool result]: {}",
                        truncate_for_summary(&content, TOOL_RESULT_MAX_CHARS)
                    ));
                }
            }
            Message::System(_) => {}
        }
    }

    parts.join("\n\n")
}

fn content_text_user_empty(content: &pi_ai::types::UserContent) -> String {
    match content {
        pi_ai::types::UserContent::Str(s) => s.clone(),
        pi_ai::types::UserContent::Blocks(blocks) => {
            let any: Vec<AnyBlock> = blocks
                .iter()
                .map(|b| match b {
                    TextOrImage::Text(t) => AnyBlock::Text(t),
                    TextOrImage::Image(i) => AnyBlock::Image(i),
                })
                .collect();
            content_text_of_blocks(&any, "")
        }
        pi_ai::types::UserContent::Null => String::new(),
    }
}

fn content_text_tool_result_empty(content: &pi_ai::types::ToolResultContent) -> String {
    match content {
        pi_ai::types::ToolResultContent::Blocks(blocks) => {
            let any: Vec<AnyBlock> = blocks
                .iter()
                .map(|b| match b {
                    TextOrImage::Text(t) => AnyBlock::Text(t),
                    TextOrImage::Image(i) => AnyBlock::Image(i),
                })
                .collect();
            content_text_of_blocks(&any, "")
        }
        pi_ai::types::ToolResultContent::Null => String::new(),
    }
}

// ============================================================================
// Summarization System Prompt
// ============================================================================

pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_for_summary_basic() {
        assert_eq!(truncate_for_summary("short", 2000.0), "short");
        let long = "a".repeat(2500);
        let out = truncate_for_summary(&long, 2000.0);
        assert!(out.starts_with(&"a".repeat(2000)));
        assert!(out.ends_with("[... 500 more characters truncated]"));
    }

    #[test]
    fn file_ops() {
        let mut ops = create_file_ops();
        let msg = serde_json::from_value::<Message>(serde_json::json!({
            "role": "assistant",
            "content": [
                {"type": "toolCall", "id": "t1", "name": "read", "arguments": {"path": "/a"}},
                {"type": "text", "text": "hi"}
            ],
            "api": "x", "provider": "p", "model": "m", "usage":
                {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
                 "totalTokens": 0, "cost": {"input": 0, "output": 0,
                 "cacheRead": 0, "cacheWrite": 0, "total": 0}},
            "stopReason": "stop", "timestamp": 0
        }))
        .expect("message valid");
        extract_file_ops_from_message(&msg, &mut ops);
        let lists = compute_file_lists(&ops);
        assert_eq!(lists.read_files, vec!["/a"]);
        assert!(lists.modified_files.is_empty());
    }
}
