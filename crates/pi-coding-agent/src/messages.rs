use serde::{Deserialize, Serialize};
use serde_json::Value;

use js_semantics::date_parse::js_date_parse;
use pi_ai::jssemantics::js_number_to_string;
use pi_ai::types::{Message, TextContent, TextOrImage, UserContent};

pub use js_semantics::date_parse;

pub const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";
pub const BRANCH_SUMMARY_PREFIX: &str = "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
pub const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashExecutionMessage {
    pub command: String,
    pub output: String,
    /// number | undefined (JSON: absent)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<f64>,
    pub cancelled: bool,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<String>,
    pub timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_from_context: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CustomContent {
    Str(String),
    Blocks(Vec<TextOrImage>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessage {
    #[serde(rename = "customType")]
    pub custom_type: String,
    pub content: CustomContent,
    pub display: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    pub timestamp: f64,
}

/// `BranchSummaryMessage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryMessage {
    pub summary: String,
    /// string | null
    pub from_id: Option<String>,
    pub timestamp: f64,
}

/// `CompactionSummaryMessage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryMessage {
    pub summary: String,
    #[serde(rename = "tokensBefore")]
    pub tokens_before: f64,
    pub timestamp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role")]
pub enum CodingAgentMessage {
    #[serde(rename = "system")]
    System(pi_ai::types::SystemMessage),
    #[serde(rename = "user")]
    User(pi_ai::types::UserMessage),
    #[serde(rename = "assistant")]
    Assistant(pi_ai::types::AssistantMessage),
    #[serde(rename = "toolResult")]
    ToolResult(pi_ai::types::ToolResultMessage),
    #[serde(rename = "bashExecution")]
    BashExecution(BashExecutionMessage),
    #[serde(rename = "custom")]
    Custom(CustomMessage),
    #[serde(rename = "branchSummary")]
    BranchSummary(BranchSummaryMessage),
    #[serde(rename = "compactionSummary")]
    CompactionSummary(CompactionSummaryMessage),
}

impl CodingAgentMessage {
    pub fn to_standard(&self) -> Option<Message> {
        match self {
            CodingAgentMessage::System(s) => Some(Message::System(s.clone())),
            CodingAgentMessage::User(u) => Some(Message::User(u.clone())),
            CodingAgentMessage::Assistant(a) => Some(Message::Assistant(a.clone())),
            CodingAgentMessage::ToolResult(t) => Some(Message::ToolResult(t.clone())),
            _ => None,
        }
    }
}

pub fn bash_execution_to_text(msg: &BashExecutionMessage) -> String {
    let mut text = format!("Ran `{}`\n", msg.command);
    if !msg.output.is_empty() {
        text.push_str(&format!("```\n{}\n```", msg.output));
    } else {
        text.push_str("(no output)");
    }
    if msg.cancelled {
        text.push_str("\n\n(command cancelled)");
    } else if let Some(exit_code) = msg.exit_code {
        if exit_code != 0.0 {
            text.push_str(&format!(
                "\n\nCommand exited with code {}",
                js_number_to_string(exit_code)
            ));
        }
    }
    if msg.truncated {
        if let Some(path) = &msg.full_output_path {
            text.push_str(&format!("\n\n[Output truncated. Full output: {path}]"));
        }
    }
    text
}

pub fn create_branch_summary_message(
    summary: &str,
    from_id: &str,
    timestamp: &str,
) -> CodingAgentMessage {
    CodingAgentMessage::BranchSummary(BranchSummaryMessage {
        summary: summary.to_string(),
        from_id: Some(from_id.to_string()),
        timestamp: js_date_parse(timestamp),
    })
}

/// `createCompactionSummaryMessage` (messages.ts:103-112).
pub fn create_compaction_summary_message(
    summary: &str,
    tokens_before: f64,
    timestamp: &str,
) -> CodingAgentMessage {
    CodingAgentMessage::CompactionSummary(CompactionSummaryMessage {
        summary: summary.to_string(),
        tokens_before,
        timestamp: js_date_parse(timestamp),
    })
}

#[derive(Debug, Clone)]
pub struct CustomMessageOptions<'a> {
    pub custom_type: &'a str,
    pub content: CustomContent,
    pub display: bool,
    pub details: Option<Value>,
    pub timestamp: &'a str,
}

/// `createCustomMessage` (messages.ts:114-130).
pub fn create_custom_message(options: &CustomMessageOptions) -> CodingAgentMessage {
    CodingAgentMessage::Custom(CustomMessage {
        custom_type: options.custom_type.to_string(),
        content: options.content.clone(),
        display: options.display,
        details: options.details.clone(),
        timestamp: js_date_parse(options.timestamp),
    })
}

// ─── convertToLlm (messages.ts:137-183) ──────────────────────────────────────

fn user_text_message(text: String, timestamp: f64) -> Message {
    Message::User(pi_ai::types::UserMessage {
        content: UserContent::Blocks(vec![TextOrImage::Text(TextContent {
            text,
            text_signature: None,
        })]),
        timestamp,
    })
}

pub fn convert_to_llm(messages: &[CodingAgentMessage]) -> Vec<Message> {
    messages
        .iter()
        .filter_map(|m| match m {
            CodingAgentMessage::BashExecution(b) => {
                if b.exclude_from_context == Some(true) {
                    return None;
                }
                Some(user_text_message(bash_execution_to_text(b), b.timestamp))
            }
            CodingAgentMessage::Custom(c) => {
                let content = match &c.content {
                    CustomContent::Str(s) => UserContent::Blocks(vec![TextOrImage::Text(
                        TextContent {
                            text: s.clone(),
                            text_signature: None,
                        },
                    )]),
                    CustomContent::Blocks(blocks) => UserContent::Blocks(blocks.clone()),
                };
                Some(Message::User(pi_ai::types::UserMessage {
                    content,
                    timestamp: c.timestamp,
                }))
            }
            CodingAgentMessage::BranchSummary(b) => Some(user_text_message(
                format!("{}{}{}", BRANCH_SUMMARY_PREFIX, b.summary, BRANCH_SUMMARY_SUFFIX),
                b.timestamp,
            )),
            CodingAgentMessage::CompactionSummary(c) => Some(user_text_message(
                format!(
                    "{}{}{}",
                    COMPACTION_SUMMARY_PREFIX,
                    c.summary,
                    COMPACTION_SUMMARY_SUFFIX
                ),
                c.timestamp,
            )),
            CodingAgentMessage::System(_)
            | CodingAgentMessage::User(_)
            | CodingAgentMessage::Assistant(_)
            | CodingAgentMessage::ToolResult(_) => m.to_standard(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_text() {
        let msg = BashExecutionMessage {
            command: "ls".to_string(),
            output: "a".to_string(),
            exit_code: Some(2.0),
            cancelled: false,
            truncated: true,
            full_output_path: Some("/tmp/o".to_string()),
            timestamp: 0.0,
            exclude_from_context: None,
        };
        let text = bash_execution_to_text(&msg);
        assert_eq!(
            text,
            "Ran `ls`\n```\na\n```\n\nCommand exited with code 2\n\n[Output truncated. Full output: /tmp/o]"
        );
    }

    #[test]
    fn date_iso() {
        let m = create_branch_summary_message("s", "from-1", "2026-10-27T11:20:00Z");
        let CodingAgentMessage::BranchSummary(b) = &m else {
            panic!("variant BranchSummary");
        };
        assert_eq!(b.timestamp, 1_793_100_000_000.0);
        let m = create_branch_summary_message("s", "from-1", "not a date");
        let CodingAgentMessage::BranchSummary(b) = m else {
            panic!("variant BranchSummary");
        };
        assert!(b.timestamp.is_nan());
    }
}
