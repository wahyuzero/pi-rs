use std::collections::HashSet;
use std::sync::OnceLock;

use pi_agent_core::{AgentEvent, AgentMessage, ThinkingLevel};
use pi_ai::types::{ImageContent, Model};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Map, Value};

use crate::rpc_types::{CompactionResultView, SessionEntryView};

// ============================================================================
// Skill Block Parsing (agent-session.ts:161-186)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedSkillBlock {
    pub name: String,
    pub location: String,
    pub content: String,
    #[serde(rename = "userMessage", skip_serializing_if = "Option::is_none")]
    pub user_message: Option<String>,
}

const SKILL_BLOCK_RE: &str =
    r#"^<skill name="([^"]+)" location="([^"]+)">\n([\s\S]*?)\n<\/skill>(?:\n\n([\s\S]+))?$"#;

fn skill_block_pattern() -> &'static pi_tui::jsregex::Pattern {
    static PATTERN: OnceLock<Option<pi_tui::jsregex::Pattern>> = OnceLock::new();
    PATTERN.get_or_init(|| pi_tui::jsregex::Pattern::compile(SKILL_BLOCK_RE, "").ok())
        .as_ref()
        .expect("skill-block regex constant must be valid")
}

pub fn parse_skill_block(text: &str) -> Option<ParsedSkillBlock> {
    let pattern = skill_block_pattern();
    let units = js_semantics::utf16_units(text);
    let m = pattern.exec(&units, 0)?;
    let name = js_semantics::utf16_to_string(m.group_text(&units, 1)?);
    let location = js_semantics::utf16_to_string(m.group_text(&units, 2)?);
    let content = m
        .group_text(&units, 3)
        .map(js_semantics::utf16_to_string)
        .unwrap_or_default();
    let user_message = m
        .group_text(&units, 4)
        .map(|u| js_semantics::js_trim(&js_semantics::utf16_to_string(u)).to_string())
        .filter(|s| !s.is_empty());
    Some(ParsedSkillBlock {
        name,
        location,
        content,
        user_message,
    })
}

// ============================================================================
// withoutDeletedHeaders (agent-session.ts:246-250, module-private)
// ============================================================================

fn canonical_array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|i| *i < 4294967295)
        .map(|i| i as u32)
}

fn js_own_property_order<'a, I>(entries: I) -> Vec<(String, Value)>
where
    I: IntoIterator<Item = (String, Value)>,
{
    let mut indices: Vec<(u32, String, Value)> = Vec::new();
    let mut strings: Vec<(String, Value)> = Vec::new();
    for (k, v) in entries {
        match canonical_array_index(&k) {
            Some(i) => indices.push((i, k, v)),
            None => strings.push((k, v)),
        }
    }
    indices.sort_by_key(|(i, _, _)| *i);
    indices
        .into_iter()
        .map(|(_, k, v)| (k, v))
        .chain(strings)
        .collect()
}

pub fn without_deleted_headers(headers: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let headers = headers?;
    Some(js_own_property_order(
        headers
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), v.clone())),
    )
    .into_iter()
    .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionReason {
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "threshold")]
    Threshold,
    #[serde(rename = "overflow")]
    Overflow,
}

impl CompactionReason {
    fn as_str(self) -> &'static str {
        match self {
            CompactionReason::Manual => "manual",
            CompactionReason::Threshold => "threshold",
            CompactionReason::Overflow => "overflow",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentSessionEvent {
    Core {
        event: AgentEvent,
        parent_tool_call_id: Option<String>,
    },
    /// `{ type: "agent_end"; messages: AgentMessage[]; willRetry: boolean }`
    AgentEnd {
        messages: Vec<AgentMessage>,
        will_retry: bool,
    },
    /// `{ type: "agent_settled"; aborted: boolean }`
    AgentSettled { aborted: bool },
    /// `{ type: "queue_update"; steering: readonly string[]; followUp:
    /// readonly string[] }`
    QueueUpdate {
        steering: Vec<String>,
        follow_up: Vec<String>,
    },
    /// `{ type: "compaction_start"; reason }`
    CompactionStart { reason: CompactionReason },
    EntryAppended { entry: SessionEntryView },
    SessionInfoChanged { name: Option<String> },
    /// `{ type: "thinking_level_changed"; level: ThinkingLevel }`
    ThinkingLevelChanged { level: ThinkingLevel },
    /// `{ type: "compaction_end"; reason; result: CompactionResult |
    /// undefined; aborted; willRetry; errorMessage? }`
    CompactionEnd {
        reason: CompactionReason,
        result: Option<CompactionResultView>,
        aborted: bool,
        will_retry: bool,
        error_message: Option<String>,
    },
    /// `{ type: "auto_retry_start"; attempt; maxAttempts; delayMs;
    /// errorMessage }`
    AutoRetryStart {
        attempt: u32,
        max_attempts: u32,
        delay_ms: f64,
        error_message: String,
    },
    /// `{ type: "auto_retry_end"; success; attempt; finalError? }`
    AutoRetryEnd {
        success: bool,
        attempt: u32,
        final_error: Option<String>,
    },
    /// `{ type: "summarization_retry_scheduled"; attempt; maxAttempts;
    /// delayMs; errorMessage }`
    SummarizationRetryScheduled {
        attempt: u32,
        max_attempts: u32,
        delay_ms: f64,
        error_message: String,
    },
    /// `{ type: "summarization_retry_attempt_start"; source: "branchSummary" }`
    SummarizationRetryAttemptStartBranchSummary,
    /// `{ type: "summarization_retry_attempt_start"; source: "compaction";
    /// reason }`
    SummarizationRetryAttemptStartCompaction { reason: CompactionReason },
    /// `{ type: "summarization_retry_finished" }`
    SummarizationRetryFinished,
    /// `{ type: "bash_execution_update"; id?: string; delta: string }`
    BashExecutionUpdate { id: Option<String>, delta: String },
}

const CORE_TAGS: [&str; 9] = [
    "agent_start",
    "turn_start",
    "turn_end",
    "message_start",
    "message_update",
    "message_end",
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
];

impl AgentSessionEvent {
    pub fn to_value(&self) -> Result<Value, String> {
        match self {
            AgentSessionEvent::Core {
                event,
                parent_tool_call_id,
            } => {
                if matches!(event, AgentEvent::AgentEnd { .. }) {
                    return Err(
                        "core agent_end not allowed here; use AgentSessionEvent::AgentEnd"
                            .to_string(),
                    );
                }
                let mut value = serde_json::to_value(event).map_err(|e| e.to_string())?;
                if let Some(pid) = parent_tool_call_id {
                    let obj = value
                        .as_object_mut()
                        .ok_or_else(|| "core event must be an object".to_string())?;
                    obj.insert("parentToolCallId".to_string(), Value::String(pid.clone()));
                }
                Ok(value)
            }
            AgentSessionEvent::AgentEnd {
                messages,
                will_retry,
            } => Ok(json!({
                "type": "agent_end",
                "messages": messages,
                "willRetry": will_retry,
            })),
            AgentSessionEvent::AgentSettled { aborted } => Ok(json!({
                "type": "agent_settled",
                "aborted": aborted,
            })),
            AgentSessionEvent::QueueUpdate {
                steering,
                follow_up,
            } => Ok(json!({
                "type": "queue_update",
                "steering": steering,
                "followUp": follow_up,
            })),
            AgentSessionEvent::CompactionStart { reason } => Ok(json!({
                "type": "compaction_start",
                "reason": reason.as_str(),
            })),
            AgentSessionEvent::EntryAppended { entry } => {
                let entry_value = serde_json::to_value(entry).map_err(|e| e.to_string())?;
                let mut out = Map::new();
                out.insert("type".to_string(), Value::String("entry_appended".to_string()));
                out.insert("entry".to_string(), entry_value);
                Ok(Value::Object(out))
            }
            AgentSessionEvent::SessionInfoChanged { name } => {
                let mut out = Map::new();
                out.insert("type".to_string(), Value::String("session_info_changed".to_string()));
                if let Some(n) = name {
                    out.insert("name".to_string(), Value::String(n.clone()));
                }
                Ok(Value::Object(out))
            }
            AgentSessionEvent::ThinkingLevelChanged { level } => Ok(json!({
                "type": "thinking_level_changed",
                "level": level.as_str(),
            })),
            AgentSessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                will_retry,
                error_message,
            } => {
                let mut out = Map::new();
                out.insert("type".to_string(), Value::String("compaction_end".to_string()));
                out.insert("reason".to_string(), Value::String(reason.as_str().to_string()));
                if let Some(r) = result {
                    out.insert(
                        "result".to_string(),
                        serde_json::to_value(r).map_err(|e| e.to_string())?,
                    );
                }
                out.insert("aborted".to_string(), Value::Bool(*aborted));
                out.insert("willRetry".to_string(), Value::Bool(*will_retry));
                if let Some(e) = error_message {
                    out.insert("errorMessage".to_string(), Value::String(e.clone()));
                }
                Ok(Value::Object(out))
            }
            AgentSessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => Ok(json!({
                "type": "auto_retry_start",
                "attempt": attempt,
                "maxAttempts": max_attempts,
                "delayMs": delay_ms,
                "errorMessage": error_message,
            })),
            AgentSessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                let mut out = Map::new();
                out.insert("type".to_string(), Value::String("auto_retry_end".to_string()));
                out.insert("success".to_string(), Value::Bool(*success));
                out.insert("attempt".to_string(), json!(attempt));
                if let Some(e) = final_error {
                    out.insert("finalError".to_string(), Value::String(e.clone()));
                }
                Ok(Value::Object(out))
            }
            AgentSessionEvent::SummarizationRetryScheduled {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => Ok(json!({
                "type": "summarization_retry_scheduled",
                "attempt": attempt,
                "maxAttempts": max_attempts,
                "delayMs": delay_ms,
                "errorMessage": error_message,
            })),
            AgentSessionEvent::SummarizationRetryAttemptStartBranchSummary => Ok(json!({
                "type": "summarization_retry_attempt_start",
                "source": "branchSummary",
            })),
            AgentSessionEvent::SummarizationRetryAttemptStartCompaction { reason } => Ok(json!({
                "type": "summarization_retry_attempt_start",
                "source": "compaction",
                "reason": reason.as_str(),
            })),
            AgentSessionEvent::SummarizationRetryFinished => Ok(json!({
                "type": "summarization_retry_finished",
            })),
            AgentSessionEvent::BashExecutionUpdate { id, delta } => {
                let mut out = Map::new();
                out.insert("type".to_string(), Value::String("bash_execution_update".to_string()));
                if let Some(i) = id {
                    out.insert("id".to_string(), Value::String(i.clone()));
                }
                out.insert("delta".to_string(), Value::String(delta.clone()));
                Ok(Value::Object(out))
            }
        }
    }

    pub fn from_value(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "agent session event must be an object".to_string())?;
        let tag = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "agent session event must have a string type".to_string())?;
        if tag == "agent_end" {
            let messages: Vec<AgentMessage> = serde_json::from_value(
                obj.get("messages").cloned().ok_or_else(|| "agent_end must have messages".to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let will_retry = obj
                .get("willRetry")
                .and_then(Value::as_bool)
                .ok_or_else(|| "agent_end must have boolean willRetry".to_string())?;
            return Ok(AgentSessionEvent::AgentEnd {
                messages,
                will_retry,
            });
        }
        if CORE_TAGS.contains(&tag) {
            let mut obj = obj.clone();
            let parent_tool_call_id = match obj.remove("parentToolCallId") {
                None => None,
                Some(Value::String(s)) => Some(s),
                Some(_) => return Err("parentToolCallId must be a string".to_string()),
            };
            let event: AgentEvent =
                serde_json::from_value(Value::Object(obj)).map_err(|e| e.to_string())?;
            return Ok(AgentSessionEvent::Core {
                event,
                parent_tool_call_id,
            });
        }
        match tag {
            "agent_settled" => {
                let aborted = obj
                    .get("aborted")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "agent_settled must have boolean aborted".to_string())?;
                Ok(AgentSessionEvent::AgentSettled { aborted })
            }
            "queue_update" => {
                let steering: Vec<String> = serde_json::from_value(
                    obj.get("steering").cloned().unwrap_or(Value::Null),
                )
                .map_err(|e| e.to_string())?;
                let follow_up: Vec<String> = serde_json::from_value(
                    obj.get("followUp").cloned().unwrap_or(Value::Null),
                )
                .map_err(|e| e.to_string())?;
                Ok(AgentSessionEvent::QueueUpdate {
                    steering,
                    follow_up,
                })
            }
            "compaction_start" => Ok(AgentSessionEvent::CompactionStart {
                reason: parse_reason(obj.get("reason"))?,
            }),
            "entry_appended" => {
                let entry: SessionEntryView = serde_json::from_value(
                    obj.get("entry").cloned().ok_or_else(|| "entry_appended must have entry".to_string())?,
                )
                .map_err(|e| e.to_string())?;
                Ok(AgentSessionEvent::EntryAppended { entry })
            }
            "session_info_changed" => {
                let name = match obj.get("name") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err("session_info_changed name must be string or undefined".to_string()),
                };
                Ok(AgentSessionEvent::SessionInfoChanged { name })
            }
            "thinking_level_changed" => {
                let level = obj
                    .get("level")
                    .and_then(Value::as_str)
                    .and_then(ThinkingLevel::from_name)
                    .ok_or_else(|| "unknown thinking_level_changed level".to_string())?;
                Ok(AgentSessionEvent::ThinkingLevelChanged { level })
            }
            "compaction_end" => Ok(AgentSessionEvent::CompactionEnd {
                reason: parse_reason(obj.get("reason"))?,
                result: match obj.get("result") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| e.to_string())?),
                },
                aborted: obj
                    .get("aborted")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "compaction_end must have boolean aborted".to_string())?,
                will_retry: obj
                    .get("willRetry")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "compaction_end must have boolean willRetry".to_string())?,
                error_message: match obj.get("errorMessage") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err("compaction_end errorMessage must be a string".to_string()),
                },
            }),
            "auto_retry_start" => Ok(AgentSessionEvent::AutoRetryStart {
                attempt: parse_u32_field(obj, "attempt")?,
                max_attempts: parse_u32_field(obj, "maxAttempts")?,
                delay_ms: obj
                    .get("delayMs")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "auto_retry_start must have numeric delayMs".to_string())?,
                error_message: parse_string_field(obj, "errorMessage")?,
            }),
            "auto_retry_end" => Ok(AgentSessionEvent::AutoRetryEnd {
                success: obj
                    .get("success")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "auto_retry_end must have boolean success".to_string())?,
                attempt: parse_u32_field(obj, "attempt")?,
                final_error: match obj.get("finalError") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err("auto_retry_end finalError must be a string".to_string()),
                },
            }),
            "summarization_retry_scheduled" => Ok(AgentSessionEvent::SummarizationRetryScheduled {
                attempt: parse_u32_field(obj, "attempt")?,
                max_attempts: parse_u32_field(obj, "maxAttempts")?,
                delay_ms: obj
                    .get("delayMs")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "summarization_retry_scheduled must have numeric delayMs".to_string())?,
                error_message: parse_string_field(obj, "errorMessage")?,
            }),
            "summarization_retry_attempt_start" => {
                match obj.get("source").and_then(Value::as_str) {
                    Some("branchSummary") => {
                        Ok(AgentSessionEvent::SummarizationRetryAttemptStartBranchSummary)
                    }
                    Some("compaction") => Ok(
                        AgentSessionEvent::SummarizationRetryAttemptStartCompaction {
                            reason: parse_reason(obj.get("reason"))?,
                        },
                    ),
                    _ => Err("unknown summarization_retry_attempt_start source".to_string()),
                }
            }
            "summarization_retry_finished" => Ok(AgentSessionEvent::SummarizationRetryFinished),
            "bash_execution_update" => {
                let id = match obj.get("id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err("bash_execution_update id must be a string".to_string()),
                };
                Ok(AgentSessionEvent::BashExecutionUpdate {
                    id,
                    delta: parse_string_field(obj, "delta")?,
                })
            }
            other => Err(format!("unknown agent session event type: {other}")),
        }
    }
}

fn parse_reason(value: Option<&Value>) -> Result<CompactionReason, String> {
    match value.and_then(Value::as_str) {
        Some("manual") => Ok(CompactionReason::Manual),
        Some("threshold") => Ok(CompactionReason::Threshold),
        Some("overflow") => Ok(CompactionReason::Overflow),
        _ => Err("reason must be manual, threshold, or overflow".to_string()),
    }
}

fn parse_u32_field(obj: &Map<String, Value>, key: &str) -> Result<u32, String> {
    let n = obj
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("{key} must be a number"))?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
        return Err(format!("{key} must be an integer in 0..=2^32-1"));
    }
    Ok(n as u32)
}

fn parse_string_field(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{key} must be a string"))
}

impl Serialize for AgentSessionEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AgentSessionEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionMode {
    #[serde(rename = "tui")]
    Tui,
    #[serde(rename = "rpc")]
    Rpc,
    #[serde(rename = "json")]
    Json,
    #[serde(rename = "print")]
    Print,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtensionBindings {
    #[serde(rename = "mode", skip_serializing_if = "Option::is_none")]
    pub mode: Option<ExtensionMode>,
}

/// `StreamingBehavior` (PromptOptions.streamingBehavior) = `"steer" |
/// "followUp"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamingBehavior {
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "followUp")]
    FollowUp,
}

/// `InputSource` (extensions/types.ts:1168) = `"interactive" | "rpc" |
/// "extension"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputSource {
    #[serde(rename = "interactive")]
    Interactive,
    #[serde(rename = "rpc")]
    Rpc,
    #[serde(rename = "extension")]
    Extension,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expand_prompt_templates: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ImageContent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_behavior: Option<StreamingBehavior>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<InputSource>,
}

/// `ModelMutationOptions` (agent-session.ts:329-332).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelMutationOptions {
    #[serde(rename = "persist", skip_serializing_if = "Option::is_none")]
    pub persist: Option<bool>,
}

/// Entry `scopedModels` (AgentSessionConfig) = `{ model: Model<any>;
/// thinkingLevel?: ThinkingLevel }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopedModel {
    pub model: Model,
    #[serde(rename = "thinkingLevel", skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionConfig {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scoped_models: Option<Vec<ScopedModel>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_active_tool_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_default_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_tool_modifiers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_tool_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_tool_names: Option<Vec<String>>,
}

/// `ModelCycleResult` (agent-session.ts:335-340).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCycleResult {
    pub model: Model,
    #[serde(rename = "thinkingLevel")]
    pub thinking_level: ThinkingLevel,
    #[serde(rename = "isScoped")]
    pub is_scoped: bool,
}

pub use crate::rpc_types::{PromptDisposition, QueuedInputDisposition, SessionStatsView as SessionStats};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillEntryView {
    pub name: String,
    #[serde(rename = "filePath")]
    pub file_path: String,
    #[serde(rename = "baseDir")]
    pub base_dir: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputHandlerResult {
    Handled,
    Transform {
        text: String,
        images: Option<Vec<Value>>,
    },
    Passthrough,
}

pub trait QueueHost {
    fn agent_steer(&mut self, message: &Value);
    /// `agent.followUp(message)`
    fn agent_follow_up(&mut self, message: &Value);
    /// `agent.clearAllQueues()`
    fn agent_clear_all_queues(&mut self);
    /// `_extensionRunner.getCommand(name) !== undefined`
    fn extension_get_command(&mut self, name: &str) -> bool;
    /// `_extensionRunner.hasHandlers("input")`
    fn extension_has_input_handlers(&mut self) -> bool;
    /// `_extensionRunner.emitInput(text, images, source, streamingBehavior)`
    fn extension_emit_input(
        &mut self,
        text: &str,
        images: Option<&Vec<Value>>,
        source: &str,
        streaming_behavior: Option<&str>,
    ) -> Result<InputHandlerResult, String>;
    /// `_extensionRunner.emit(event)` (dispatch message_start user)
    fn extension_emit(&mut self, event: &Value);
    fn extension_emit_error(&mut self, payload: &Value);
    /// `resourceLoader.getSkills().skills`
    fn skills(&mut self) -> Vec<SkillEntryView>;
    /// `resourceLoader.getPrompts().prompts`
    fn prompt_templates(&mut self) -> Vec<crate::prompt_templates::PromptTemplate>;
    fn fs_read_file(&mut self, path: &str) -> Result<String, String>;
    fn now_ms(&mut self) -> f64;
    fn settings_get_steering_mode(&mut self) -> String;
    fn settings_set_steering_mode(&mut self, mode: &str);
    /// `settingsManager.getFollowUpMode()`.
    fn settings_get_follow_up_mode(&mut self) -> String;
    /// `settingsManager.setFollowUpMode(mode)`.
    fn settings_set_follow_up_mode(&mut self, mode: &str);
    fn listener_emit(&mut self, event: &Value);
}

#[derive(Debug, Clone)]
pub struct ExtraQueueListener {
    pub id: String,
    pub seq: u64,
    pub active: bool,
    pub log: Vec<Value>,
}

pub struct AgentSessionQueue {
    /// `_steeringMessages`
    pub steering_messages: Vec<String>,
    /// `_followUpMessages`
    pub follow_up_messages: Vec<String>,
    pub event_log: Vec<Value>,
    /// `_isAgentRunActive` — getter `isStreaming`.
    pub is_streaming: bool,
    /// `_overflowRecoveryAttempted`
    pub overflow_recovery_attempted: bool,
    pub steering_mode: String,
    /// `agent.followUpMode`.
    pub follow_up_mode: String,
    pub auto_compacting: bool,
    /// `_compactionAbortController !== undefined`.
    pub manual_compacting: bool,
    /// `_branchSummaryAbortController !== undefined`.
    pub branch_summarizing: bool,
    pub idle_wait_pending: bool,
    pub extra_listeners: Vec<ExtraQueueListener>,
    pub next_listener_seq: u64,
    /// `_agentRunAbortRequested`.
    pub agent_run_abort_requested: bool,
    pub retry_attempt: f64,
    /// `_turnIndex`.
    pub turn_index: f64,
    /// `_lastAssistantMessage`.
    pub last_assistant_message: Option<Value>,
    /// `_pendingCustomMessages`.
    pub pending_custom_messages: Vec<Value>,
    /// `_isEmittingAgentSettled`.
    pub is_emitting_agent_settled: bool,
    pub deferred_settled_actions: Vec<Value>,
    pub entry_ids_writes: Vec<(u64, String)>,
    pub next_entry_identity: u64,
}

impl Default for AgentSessionQueue {
    fn default() -> Self {
        Self {
            steering_messages: Vec::new(),
            follow_up_messages: Vec::new(),
            event_log: Vec::new(),
            is_streaming: false,
            overflow_recovery_attempted: false,
            steering_mode: "all".to_string(),
            follow_up_mode: "all".to_string(),
            auto_compacting: false,
            manual_compacting: false,
            branch_summarizing: false,
            idle_wait_pending: false,
            extra_listeners: Vec::new(),
            next_listener_seq: 0,
            agent_run_abort_requested: false,
            retry_attempt: 0.0,
            turn_index: 0.0,
            last_assistant_message: None,
            pending_custom_messages: Vec::new(),
            is_emitting_agent_settled: false,
            deferred_settled_actions: Vec::new(),
            entry_ids_writes: Vec::new(),
            next_entry_identity: 0,
        }
    }
}

impl AgentSessionQueue {
    pub fn emit(&mut self, host: &mut dyn QueueHost, event: Value) {
        for listener in &mut self.extra_listeners {
            if listener.active {
                listener.log.push(event.clone());
            }
        }
        host.listener_emit(&event);
        self.event_log.push(event);
    }

    pub fn subscribe(&mut self, id: &str) -> u64 {
        let seq = self.next_listener_seq;
        self.next_listener_seq += 1;
        self.extra_listeners.push(ExtraQueueListener {
            id: id.to_string(),
            seq,
            active: true,
            log: Vec::new(),
        });
        seq
    }

    pub fn unsubscribe(&mut self, seq: u64) -> bool {
        let index = self
            .extra_listeners
            .iter()
            .position(|l| l.seq == seq && l.active);
        match index {
            Some(i) => {
                self.extra_listeners[i].active = false;
                true
            }
            None => false,
        }
    }

    /// `isStreaming` getter (1479-1481).
    pub fn is_streaming(&self) -> bool {
        self.is_streaming
    }

    pub fn is_compacting(&self) -> bool {
        self.auto_compacting || self.manual_compacting || self.branch_summarizing
    }

    /// `isIdle` getter (1484-1486): `!isStreaming && !isCompacting`.
    pub fn is_idle(&self) -> bool {
        !self.is_streaming && !self.is_compacting()
    }

    pub fn wait_for_idle(&mut self) -> (bool, bool) {
        let already = self.idle_wait_pending;
        if self.is_idle() {
            return (true, already);
        }
        self.idle_wait_pending = true;
        (false, already)
    }

    pub fn resolve_idle_wait_if_idle(&mut self) -> bool {
        if !self.is_idle() || !self.idle_wait_pending {
            return false;
        }
        self.idle_wait_pending = false;
        true
    }

    pub fn set_steering_mode(&mut self, host: &mut dyn QueueHost, mode: &str) {
        self.steering_mode = mode.to_string();
        host.settings_set_steering_mode(mode);
    }

    /// `setFollowUpMode(mode)` (2773-2776).
    pub fn set_follow_up_mode(&mut self, host: &mut dyn QueueHost, mode: &str) {
        self.follow_up_mode = mode.to_string();
        host.settings_set_follow_up_mode(mode);
    }

    pub fn sync_queue_modes_from_settings(&mut self, host: &mut dyn QueueHost) {
        self.steering_mode = host.settings_get_steering_mode();
        self.follow_up_mode = host.settings_get_follow_up_mode();
    }

    pub fn emit_queue_update(&mut self, host: &mut dyn QueueHost) {
        self.emit(
            host,
            json!({
                "type": "queue_update",
                "steering": self.steering_messages.clone(),
                "followUp": self.follow_up_messages.clone(),
            }),
        );
    }

    /// `getSteeringMessages`/`getFollowUpMessages`/`pendingMessageCount`
    /// (2482/2487/2477).
    pub fn pending_message_count(&self) -> usize {
        self.steering_messages.len() + self.follow_up_messages.len()
    }

    pub fn throw_if_extension_command(&self, host: &mut dyn QueueHost, text: &str) -> Result<(), String> {
        let space_index = text.find(' ');
        let command_name = match space_index {
            Some(i) => &text[1..i],
            None => &text[1..],
        };
        if host.extension_get_command(command_name) {
            return Err(format!(
                "Extension command \"/{command_name}\" cannot be queued. Use prompt() or execute the command when not streaming."
            ));
        }
        Ok(())
    }

    pub fn run_input_handlers(
        &self,
        host: &mut dyn QueueHost,
        text: &str,
        images: Option<&Vec<Value>>,
        source: &str,
        streaming_behavior: Option<&str>,
    ) -> Result<Option<(String, Option<Vec<Value>>)>, String> {
        if !host.extension_has_input_handlers() {
            return Ok(Some((text.to_string(), images.cloned())));
        }
        match host.extension_emit_input(text, images, source, streaming_behavior)? {
            InputHandlerResult::Handled => Ok(None),
            InputHandlerResult::Transform {
                text: new_text,
                images: new_images,
            } => Ok(Some((new_text, new_images.or_else(|| images.cloned())))),
            InputHandlerResult::Passthrough => Ok(Some((text.to_string(), images.cloned()))),
        }
    }

    pub fn expand_skill_command(&self, host: &mut dyn QueueHost, text: &str) -> Result<String, String> {
        if !text.starts_with("/skill:") {
            return Ok(text.to_string());
        }
        let space_index = text.find(' ');
        let skill_name = match space_index {
            Some(i) => &text[7..i],
            None => &text[7..],
        };
        let args = match space_index {
            Some(i) => js_semantics::js_trim(&text[i + 1..]).to_string(),
            None => String::new(),
        };
        let skill = host
            .skills()
            .into_iter()
            .find(|s| s.name == skill_name);
        let Some(skill) = skill else {
            return Ok(text.to_string()); // Unknown skill, pass through
        };
        let expanded = (|| -> Result<String, String> {
            let content = host.fs_read_file(&skill.file_path)?;
            let body =
                js_semantics::js_trim(crate::utils::frontmatter::strip_frontmatter(&content)?.as_str())
                    .to_string();
            let skill_block = format!(
                "<skill name=\"{}\" location=\"{}\">\nReferences are relative to {}.\n\n{}\n</skill>",
                skill.name, skill.file_path, skill.base_dir, body
            );
            Ok(if args.is_empty() {
                skill_block
            } else {
                format!("{skill_block}\n\n{args}")
            })
        })();
        match expanded {
            Ok(block) => Ok(block),
            Err(err) => {
                host.extension_emit_error(&json!({
                    "extensionPath": skill.file_path,
                    "event": "skill_expansion",
                    "error": err,
                }));
                Ok(text.to_string()) // Return original on error
            }
        }
    }

    pub fn queue_user_input(
        &mut self,
        host: &mut dyn QueueHost,
        text: &str,
        images: Option<Vec<Value>>,
        behavior: QueueBehavior,
        source: &str,
    ) -> Result<QueuedInputDisposition, String> {
        if text.starts_with('/') {
            self.throw_if_extension_command(host, text)?;
        }
        let streaming_behavior = if self.is_streaming {
            Some(behavior.as_str())
        } else {
            None
        };
        let Some((processed_text, processed_images)) =
            self.run_input_handlers(host, text, images.as_ref(), source, streaming_behavior)?
        else {
            return Ok(QueuedInputDisposition::Handled);
        };
        let mut expanded = self.expand_skill_command(host, &processed_text)?;
        expanded = crate::prompt_templates::expand_prompt_template(
            &expanded,
            &host.prompt_templates(),
        );
        match behavior {
            QueueBehavior::Steer => self.queue_steer(host, &expanded, processed_images),
            QueueBehavior::FollowUp => self.queue_follow_up(host, &expanded, processed_images),
        }
        Ok(QueuedInputDisposition::Queued)
    }

    pub fn queue_steer(&mut self, host: &mut dyn QueueHost, text: &str, images: Option<Vec<Value>>) {
        self.steering_messages.push(text.to_string());
        self.emit_queue_update(host);
        let mut content = vec![json!({"type": "text", "text": text})];
        if let Some(imgs) = images {
            content.extend(imgs);
        }
        let message = json!({
            "role": "user",
            "content": content,
            "timestamp": js_number_value(host.now_ms()),
        });
        host.agent_steer(&message);
    }

    /// `_queueFollowUp` (2319-2327).
    pub fn queue_follow_up(&mut self, host: &mut dyn QueueHost, text: &str, images: Option<Vec<Value>>) {
        self.follow_up_messages.push(text.to_string());
        self.emit_queue_update(host);
        let mut content = vec![json!({"type": "text", "text": text})];
        if let Some(imgs) = images {
            content.extend(imgs);
        }
        let message = json!({
            "role": "user",
            "content": content,
            "timestamp": js_number_value(host.now_ms()),
        });
        host.agent_follow_up(&message);
    }

    pub fn clear_queue(&mut self, host: &mut dyn QueueHost) -> (Vec<String>, Vec<String>) {
        let steering = self.steering_messages.clone();
        let follow_up = self.follow_up_messages.clone();
        self.steering_messages.clear();
        self.follow_up_messages.clear();
        host.agent_clear_all_queues();
        self.emit_queue_update(host);
        (steering, follow_up)
    }

    pub fn handle_message_start_user(
        &mut self,
        host: &mut dyn QueueHost,
        event: &Value,
    ) -> Result<(), String> {
        let message = event.get("message").cloned().unwrap_or(Value::Null);
        self.overflow_recovery_attempted = false;
        let message_text = content_text_value_opt(message.get("content"), "")?;
        if !message_text.is_empty() {
            // Check steering queue first
            if let Some(i) = self.steering_messages.iter().position(|t| *t == message_text) {
                self.steering_messages.remove(i);
                self.emit_queue_update(host);
            } else {
                // Check follow-up queue
                if let Some(i) = self.follow_up_messages.iter().position(|t| *t == message_text) {
                    self.follow_up_messages.remove(i);
                    self.emit_queue_update(host);
                }
            }
        }
        // Emit to extensions first, then notify public listeners.
        host.extension_emit(&json!({
            "type": "message_start",
            "message": message,
        }));
        self.emit(host, event.clone());
        Ok(())
    }
}

/// `behavior` queue — `"steer" | "followUp"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueBehavior {
    Steer,
    FollowUp,
}

impl QueueBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            QueueBehavior::Steer => "steer",
            QueueBehavior::FollowUp => "followUp",
        }
    }
}

fn js_number_value(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

pub trait ModelHost {
    fn check_auth(&mut self, provider: &str) -> bool;
    fn available_snapshot(&mut self) -> Vec<Value>;
    /// `sessionManager.appendModelChange(provider, id)`.
    fn append_model_change(&mut self, provider: &str, model_id: &str);
    /// `sessionManager.appendThinkingLevelChange(level)`.
    fn append_thinking_level_change(&mut self, level: &str);
    /// `settingsManager.setDefaultModelAndProvider(provider, id)`.
    fn set_default_model_and_provider(&mut self, provider: &str, model_id: &str);
    fn set_default_thinking_level(&mut self, level: Option<&str>);
    /// `settingsManager.getDefaultThinkingLevel()` — undefined → None.
    fn get_default_thinking_level(&mut self) -> Option<String>;
    /// `settingsManager.getModelThinkingLevel(provider, id)`.
    fn get_model_thinking_level(&mut self, provider: &str, model_id: &str) -> Option<String>;
    /// `settingsManager.getEnabledModels()` — undefined → None.
    fn get_enabled_models(&mut self) -> Option<Vec<String>>;
    /// `settingsManager.setEnabledModels(models)`.
    fn set_enabled_models(&mut self, models: Vec<String>);
    fn listener_emit(&mut self, event: &Value);
    fn extension_emit(&mut self, event: &Value);
}

fn model_key(model: &Value) -> Option<String> {
    let provider = model.get("provider")?.as_str()?;
    let id = model.get("id")?.as_str()?;
    Some(format!("{provider}\u{0}{id}"))
}

fn model_provider_id(model: &Value) -> Result<(&str, &str), String> {
    let provider = model
        .get("provider")
        .and_then(Value::as_str)
        .ok_or_else(|| "invalid model".to_string())?;
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "invalid model".to_string())?;
    Ok((provider, id))
}

const EXTENDED_THINKING_LEVELS: [&str; 7] =
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `getModelType(model)` (model-operations.ts:18): `model.type ?? "chat"`.
fn model_type_of(model: &Value) -> &str {
    model.get("type").and_then(Value::as_str).unwrap_or("chat")
}

fn supported_thinking_levels(model: &Value) -> Vec<String> {
    let reasoning = model
        .get("reasoning")
        .map(js_semantics::js_truthy)
        .unwrap_or(false);
    if !reasoning {
        return vec!["off".to_string()];
    }
    let map = model.get("thinkingLevelMap").and_then(Value::as_object);
    let mut out = Vec::new();
    for level in EXTENDED_THINKING_LEVELS {
        let mapped = map.and_then(|m| m.get(level));
        if matches!(mapped, Some(Value::Null)) {
            continue;
        }
        if (level == "xhigh" || level == "max") && mapped.is_none() {
            continue;
        }
        out.push(level.to_string());
    }
    out
}

fn models_equal(a: Option<&Value>, b: Option<&Value>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    if a.is_null() || b.is_null() {
        return false;
    }
    model_type_of(a) == model_type_of(b)
        && a.get("id").and_then(Value::as_str) == b.get("id").and_then(Value::as_str)
        && a.get("provider").and_then(Value::as_str) == b.get("provider").and_then(Value::as_str)
}

fn clamp_level_for(model: &Value, level: &str) -> String {
    let available = supported_thinking_levels(model);
    if available.iter().any(|l| l == level) {
        return level.to_string();
    }
    let Some(requested_index) = EXTENDED_THINKING_LEVELS.iter().position(|l| *l == level) else {
        return available
            .first()
            .cloned()
            .unwrap_or_else(|| "off".to_string());
    };
    for candidate in &EXTENDED_THINKING_LEVELS[requested_index..] {
        if available.iter().any(|l| l == candidate) {
            return candidate.to_string();
        }
    }
    for candidate in EXTENDED_THINKING_LEVELS[..requested_index].iter().rev() {
        if available.iter().any(|l| l == candidate) {
            return candidate.to_string();
        }
    }
    available
        .first()
        .cloned()
        .unwrap_or_else(|| "off".to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelCycleOutcome {
    pub model: Value,
    pub thinking_level: String,
    pub is_scoped: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AgentSessionModel {
    pub model: Option<Value>,
    pub thinking_level: String,
    pub scoped_models: Vec<Value>,
    pub event_log: Vec<Value>,
}

impl AgentSessionModel {
    pub fn new(model: Option<Value>, thinking_level: String, scoped_models: Vec<Value>) -> Self {
        Self {
            model,
            thinking_level,
            scoped_models,
            event_log: Vec::new(),
        }
    }

    /// `_emit(event)` (1039-1043) — fan-out listener (capture push).
    pub fn emit(&mut self, event: Value) {
        self.event_log.push(event);
    }

    pub fn get_available_thinking_levels(&self) -> Vec<String> {
        match &self.model {
            None => crate::defaults::thinking_level_names()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            Some(m) => supported_thinking_levels(m),
        }
    }

    pub fn supports_thinking(&self) -> bool {
        self.model
            .as_ref()
            .and_then(|m| m.get("reasoning"))
            .map(js_semantics::js_truthy)
            .unwrap_or(false)
    }

    fn clamp_level(&self, level: Option<&str>) -> String {
        match &self.model {
            Some(m) => match level {
                Some(level) => clamp_level_for(m, level),
                None => supported_thinking_levels(m)
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "off".to_string()),
            },
            None => "off".to_string(),
        }
    }

    pub fn get_thinking_level_for_model_switch(
        &mut self,
        host: &mut dyn ModelHost,
        target: Option<&Value>,
        explicit: Option<&str>,
    ) -> String {
        if let Some(level) = explicit {
            return level.to_string();
        }
        if let Some(target) = target {
            if let Ok((provider, id)) = model_provider_id(target) {
                if let Some(per_model) = host.get_model_thinking_level(provider, id) {
                    return per_model;
                }
            }
        }
        host.get_default_thinking_level()
            .unwrap_or_else(|| self.thinking_level.clone())
    }

    /// `setThinkingLevel(level, options)` (2676-2703).
    pub fn set_thinking_level(
        &mut self,
        host: &mut dyn ModelHost,
        level: &str,
        options: ModelMutationOptions,
    ) {
        self.set_thinking_level_opt(host, Some(level), options);
    }

    fn set_thinking_level_opt(
        &mut self,
        host: &mut dyn ModelHost,
        level: Option<&str>,
        options: ModelMutationOptions,
    ) {
        let available = self.get_available_thinking_levels();
        let effective = match level {
            Some(level) if available.iter().any(|l| l == level) => level.to_string(),
            _ => self.clamp_level(level),
        };
        let previous = self.thinking_level.clone();
        let is_changing = effective != previous;
        self.thinking_level = effective.clone();
        if options.persist == Some(true) {
            host.set_default_thinking_level(level);
        }
        if is_changing {
            host.append_thinking_level_change(&effective);
            let listener_event = json!({"type": "thinking_level_changed", "level": effective});
            self.emit(listener_event.clone());
            host.listener_emit(&listener_event);
            host.extension_emit(&json!({
                "type": "thinking_level_select",
                "level": effective,
                "previousLevel": previous,
            }));
        }
    }

    pub fn cycle_thinking_level(
        &mut self,
        host: &mut dyn ModelHost,
        options: ModelMutationOptions,
    ) -> Option<String> {
        if !self.supports_thinking() {
            return None;
        }
        let levels = self.get_available_thinking_levels();
        let next_level: Option<String> = if levels.is_empty() {
            None
        } else {
            let current_index = levels
                .iter()
                .position(|l| *l == self.thinking_level)
                .map(|i| i as i64)
                .unwrap_or(-1);
            let len = levels.len() as i64;
            let next_index = (current_index + 1) % len;
            Some(levels[next_index as usize].clone())
        };
        self.set_thinking_level_opt(host, next_level.as_deref(), options);
        next_level
    }

    /// `_emitModelSelect(next, previous, source)` (2521-2535).
    fn emit_model_select(
        &mut self,
        host: &mut dyn ModelHost,
        next: &Value,
        previous: Option<&Value>,
        source: &str,
    ) {
        if models_equal(previous, Some(next)) {
            return;
        }
        let mut event = Map::new();
        event.insert("type".to_string(), json!("model_select"));
        event.insert("model".to_string(), next.clone());
        if let Some(previous) = previous {
            event.insert("previousModel".to_string(), previous.clone());
        }
        event.insert("source".to_string(), json!(source));
        host.extension_emit(&Value::Object(event));
    }

    /// `_addPersistedDefaultToNonEmptyScope(model)` (2563-2578).
    fn add_persisted_default_to_non_empty_scope(
        &mut self,
        host: &mut dyn ModelHost,
        model: &Value,
    ) {
        if self.scoped_models.is_empty() {
            return;
        }
        for scoped in &self.scoped_models {
            let scoped_model = scoped.get("model").cloned().unwrap_or(Value::Null);
            if models_equal(Some(&scoped_model), Some(model)) {
                return;
            }
        }
        self.scoped_models.push(json!({ "model": model.clone() }));

        let Some(enabled) = host.get_enabled_models() else {
            return;
        };
        if enabled.is_empty() {
            return;
        }
        let (provider, id) = match model_provider_id(model) {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let model_reference = format!("{provider}/{id}");
        let lower = model_reference.to_lowercase();
        if enabled.iter().any(|p| p.to_lowercase() == lower) {
            return;
        }
        let mut next = enabled;
        next.push(model_reference);
        host.set_enabled_models(next);
    }

    pub fn set_model(
        &mut self,
        host: &mut dyn ModelHost,
        model: Value,
        options: ModelMutationOptions,
    ) -> Result<(), String> {
        let (provider, id) = model_provider_id(&model)?;
        let (provider, id) = (provider.to_string(), id.to_string());
        if !host.check_auth(&provider) {
            return Err(format!("No API key for {provider}/{id}"));
        }
        let previous_model = self.model.clone();
        let thinking_level = self.get_thinking_level_for_model_switch(host, Some(&model), None);
        self.model = Some(model.clone());
        host.append_model_change(&provider, &id);
        if options.persist == Some(true) {
            host.set_default_model_and_provider(&provider, &id);
            self.add_persisted_default_to_non_empty_scope(host, &model);
        }
        self.set_thinking_level(host, &thinking_level, ModelMutationOptions::default());
        self.emit_model_select(host, &model, previous_model.as_ref(), "set");
        Ok(())
    }

    /// `cycleModel(direction, options)` (2583-2591).
    pub fn cycle_model(
        &mut self,
        host: &mut dyn ModelHost,
        direction: &str,
        options: ModelMutationOptions,
    ) -> Option<ModelCycleOutcome> {
        if !self.scoped_models.is_empty() {
            return self.cycle_scoped_model(host, direction, options);
        }
        self.cycle_available_model(host, direction, options)
    }

    /// `_cycleScopedModel(direction, options)` (2593-2632).
    fn cycle_scoped_model(
        &mut self,
        host: &mut dyn ModelHost,
        direction: &str,
        options: ModelMutationOptions,
    ) -> Option<ModelCycleOutcome> {
        let snapshot = host.available_snapshot();
        let available_ids: HashSet<String> = snapshot.iter().filter_map(model_key).collect();
        let filtered: Vec<Value> = self
            .scoped_models
            .iter()
            .filter(|scoped| {
                scoped
                    .get("model")
                    .and_then(model_key)
                    .map(|key| available_ids.contains(&key))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        if filtered.len() <= 1 {
            return None;
        }

        let current = self.model.clone();
        let mut current_index: i64 = -1;
        for (i, scoped) in filtered.iter().enumerate() {
            let scoped_model = scoped.get("model").cloned().unwrap_or(Value::Null);
            if models_equal(Some(&scoped_model), current.as_ref()) {
                current_index = i as i64;
                break;
            }
        }
        if current_index == -1 {
            current_index = 0;
        }
        let len = filtered.len() as i64;
        let next_index = next_index(current_index, len, direction);
        let next_entry = filtered[next_index].clone();
        let next_model = next_entry.get("model").cloned().unwrap_or(Value::Null);
        let explicit = next_entry.get("thinkingLevel").and_then(Value::as_str);
        let thinking_level =
            self.get_thinking_level_for_model_switch(host, Some(&next_model), explicit);
        let (provider, id) = match model_provider_id(&next_model) {
            Ok(pair) => pair,
            Err(_) => return None,
        };
        let (provider, id) = (provider.to_string(), id.to_string());

        self.model = Some(next_model.clone());
        host.append_model_change(&provider, &id);
        if options.persist == Some(true) {
            host.set_default_model_and_provider(&provider, &id);
            self.add_persisted_default_to_non_empty_scope(host, &next_model);
        }
        self.set_thinking_level(host, &thinking_level, ModelMutationOptions::default());
        self.emit_model_select(host, &next_model, current.as_ref(), "cycle");

        Some(ModelCycleOutcome {
            model: next_model,
            thinking_level: self.thinking_level.clone(),
            is_scoped: true,
        })
    }

    /// `_cycleAvailableModel(direction, options)` (2634-2674).
    fn cycle_available_model(
        &mut self,
        host: &mut dyn ModelHost,
        direction: &str,
        options: ModelMutationOptions,
    ) -> Option<ModelCycleOutcome> {
        let available = host.available_snapshot();
        if available.len() <= 1 {
            return None;
        }

        let current = self.model.clone();
        let mut current_index: i64 = -1;
        for (i, model) in available.iter().enumerate() {
            if models_equal(Some(model), current.as_ref()) {
                current_index = i as i64;
                break;
            }
        }
        if current_index == -1 {
            current_index = 0;
        }
        let len = available.len() as i64;
        let next_index = next_index(current_index, len, direction);
        let next_model = available[next_index].clone();
        let thinking_level = self.get_thinking_level_for_model_switch(host, Some(&next_model), None);
        let (provider, id) = match model_provider_id(&next_model) {
            Ok(pair) => pair,
            Err(_) => return None,
        };
        let (provider, id) = (provider.to_string(), id.to_string());

        self.model = Some(next_model.clone());
        host.append_model_change(&provider, &id);
        if options.persist == Some(true) {
            host.set_default_model_and_provider(&provider, &id);
            self.add_persisted_default_to_non_empty_scope(host, &next_model);
        }
        self.set_thinking_level(host, &thinking_level, ModelMutationOptions::default());
        self.emit_model_select(host, &next_model, current.as_ref(), "cycle");

        Some(ModelCycleOutcome {
            model: next_model,
            thinking_level: self.thinking_level.clone(),
            is_scoped: false,
        })
    }
}

fn next_index(current: i64, len: i64, direction: &str) -> usize {
    if direction == "forward" {
        ((current + 1) % len) as usize
    } else {
        ((current - 1 + len) % len) as usize
    }
}

impl AgentSessionQueue {

    pub fn handle_agent_event(&mut self, host: &mut dyn EventHost, event: &Value) -> Result<(), String> {
        let mut event = event.clone();
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        if event_type == "agent_start" && self.agent_run_abort_requested {
            host.agent_abort();
        }
        if host.nested_is_active() {
            if event_type == "message_start" {
                let tool_call_id: Option<Option<Value>> = {
                    let message = event_message_ref(&event, "event.message.role")?;
                    if message.get("role").and_then(Value::as_str) == Some("toolResult") {
                        Some(message.get("toolCallId").cloned())
                    } else {
                        None
                    }
                };
                if let Some(tool_call_id) = tool_call_id {
                    // takeRecord(undefined) → Map.get(undefined) → undefined.
                    let summary = host.nested_take_record(tool_call_id.as_ref());
                    if let Some(summary) = summary {
                        let message = event.get_mut("message").unwrap();
                        if let Some(calls) = summary.get("calls") {
                            if js_semantics::js_truthy(calls) {
                                if let Some(obj) = message.as_object_mut() {
                                    obj.insert("nestedCalls".to_string(), calls.clone());
                                }
                            }
                        }
                        if let Some(usage) = summary.get("usage") {
                            if js_semantics::js_truthy(usage) {
                                let combined = match message.get("usage") {
                                    Some(existing) if js_semantics::js_truthy(existing) => {
                                        combine_usage_value(existing, usage)?
                                    }
                                    _ => usage.clone(),
                                };
                                if let Some(obj) = message.as_object_mut() {
                                    obj.insert("usage".to_string(), combined);
                                }
                            }
                        }
                    }
                }
            } else if event_type == "agent_end" {
                host.nested_clear();
            }
        }
        if event_type == "message_start" {
            let message = event_message_ref(&event, "event.message.role")?;
            if message.get("role").and_then(Value::as_str) == Some("user") {
                return self.handle_message_start_user(host, &event);
            }
        }
        self.emit_extension_event(host, &mut event)?;
        if event_type == "agent_end" {
            let will_retry = self.will_retry_after_agent_end(host, &event)?;
            let mut obj = event.as_object().cloned().unwrap_or_default();
            obj.insert("willRetry".to_string(), json!(will_retry));
            self.emit(host, Value::Object(obj));
        } else {
            self.emit(host, event.clone());
        }
        if event_type == "message_end" {
            let message = event_message_ref(&event, "event.message.role")?;
            let role = message.get("role").and_then(Value::as_str);
            let entry_id = match role {
                Some("custom") => host.session_append_custom_entry(
                    message.get("customType"),
                    message.get("content"),
                    message.get("display"),
                    message.get("details"),
                ),
                Some("system" | "user" | "assistant" | "toolResult") => {
                    host.session_append_message(message)
                }
                _ => None,
            };
            if let Some(id) = entry_id {
                let identity = self.next_entry_identity;
                self.next_entry_identity += 1;
                self.entry_ids_writes.push((identity, id));
            }
            if role == Some("assistant") {
                self.last_assistant_message = Some(message.clone());
                let stop = message.get("stopReason").and_then(Value::as_str);
                if stop != Some("error") && stop != Some("length") {
                    self.overflow_recovery_attempted = false;
                }
                if stop != Some("error") && self.retry_attempt > 0.0 {
                    let attempt = self.retry_attempt;
                    self.emit(
                        host,
                        json!({"type": "auto_retry_end", "success": true, "attempt": js_number_value(attempt)}),
                    );
                    self.retry_attempt = 0.0;
                }
            }
        }
        if event_type == "turn_end" {
            self.flush_pending_custom_messages(host);
        }
        Ok(())
    }

    fn emit_extension_event(&mut self, host: &mut dyn EventHost, event: &mut Value) -> Result<(), String> {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        match event_type.as_str() {
            "agent_start" => {
                self.turn_index = 0.0;
                host.extension_emit(&json!({"type": "agent_start"}));
            }
            "agent_end" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("agent_end"));
                if let Some(messages) = event.get("messages") {
                    obj.insert("messages".to_string(), messages.clone());
                }
                host.extension_emit(&Value::Object(obj));
            }
            "turn_start" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("turn_start"));
                obj.insert("turnIndex".to_string(), js_number_value(self.turn_index));
                obj.insert("timestamp".to_string(), js_number_value(host.now_ms()));
                host.extension_emit(&Value::Object(obj));
            }
            "turn_end" => {
                let message = event_message_ref(event, "event.message.role")?;
                if message.get("role").and_then(Value::as_str) == Some("assistant")
                {
                    host.boundary_dispatch_turn_end(message, event.get("toolResults"));
                }
                self.turn_index += 1.0;
            }
            "message_start" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("message_start"));
                if let Some(message) = event.get("message") {
                    obj.insert("message".to_string(), message.clone());
                }
                host.extension_emit(&Value::Object(obj));
            }
            "message_update" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("message_update"));
                if let Some(message) = event.get("message") {
                    obj.insert("message".to_string(), message.clone());
                }
                if let Some(ame) = event.get("assistantMessageEvent") {
                    obj.insert("assistantMessageEvent".to_string(), ame.clone());
                }
                host.extension_emit(&Value::Object(obj));
            }
            "message_end" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("message_end"));
                if let Some(message) = event.get("message") {
                    obj.insert("message".to_string(), message.clone());
                }
                let replacement = host.extension_emit_message_end(&Value::Object(obj))?;
                if let Some(replacement) = replacement.filter(js_semantics::js_truthy) {
                    let role_ok = matches!(
                        replacement.get("role").and_then(Value::as_str),
                        Some("user" | "assistant" | "toolResult" | "custom")
                    );
                    let content_null = matches!(
                        replacement.get("content"),
                        None | Some(Value::Null)
                    );
                    let normalized = if role_ok && content_null {
                        let mut map = replacement.as_object().cloned().unwrap_or_default();
                        map.insert("content".to_string(), json!([]));
                        Value::Object(map)
                    } else {
                        replacement
                    };
                    let Some(message) = event.get_mut("message") else {
                        return Err(
                            "undefined is not an object (evaluating 'Object.keys(targetRecord)')"
                                .to_string(),
                        );
                    };
                    replace_message_in_place(message, &normalized)?;
                    host.amend_message_end_log(message);
                }
            }
            "tool_execution_start" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("tool_execution_start"));
                for key in ["toolCallId", "toolName", "args"] {
                    if let Some(v) = event.get(key) {
                        obj.insert(key.to_string(), v.clone());
                    }
                }
                host.extension_emit(&Value::Object(obj));
            }
            "tool_execution_update" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("tool_execution_update"));
                for key in ["toolCallId", "toolName", "args", "partialResult"] {
                    if let Some(v) = event.get(key) {
                        obj.insert(key.to_string(), v.clone());
                    }
                }
                host.extension_emit(&Value::Object(obj));
            }
            "tool_execution_end" => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("tool_execution_end"));
                for key in ["toolCallId", "toolName", "result", "isError"] {
                    if let Some(v) = event.get(key) {
                        obj.insert(key.to_string(), v.clone());
                    }
                }
                // `...(event.durationMs === undefined ? {} : {durationMs})`.
                if let Some(v) = event.get("durationMs") {
                    obj.insert("durationMs".to_string(), v.clone());
                }
                host.extension_emit(&Value::Object(obj));
            }
            _ => {}
        }
        Ok(())
    }

    fn will_retry_after_agent_end(
        &mut self,
        host: &mut dyn EventHost,
        event: &Value,
    ) -> Result<bool, String> {
        if self.agent_run_abort_requested {
            return Ok(false);
        }
        let settings = host.retry_settings();
        let enabled = settings
            .get("enabled")
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if !enabled {
            return Ok(false);
        }
        if let Some(max_retries) = settings.get("maxRetries") {
            if self.retry_attempt >= js_to_number_loose(max_retries) {
                return Ok(false);
            }
        }
        let messages = match event.get("messages") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'event.messages.length')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'event.messages.length')".to_string(),
                )
            }
            Some(v) => v,
        };
        if matches!(messages, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            return Ok(false);
        }
        let mut i = array_like_length(messages) - 1.0;
        while i >= 0.0 {
            match array_like_get(messages, i) {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'message.role')".to_string()
                    )
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'message.role')".to_string())
                }
                Some(m) if m.get("role").and_then(Value::as_str) == Some("assistant") => {
                    return self.is_retryable_error(host, &m);
                }
                _ => {}
            }
            i -= 1.0;
        }
        Ok(false)
    }

    fn is_retryable_error(
        &self,
        host: &mut dyn EventHost,
        message: &Value,
    ) -> Result<bool, String> {
        let model = self.model_for_message(host, message)?;
        let context_window = match &model {
            Some(m) => m.get("contextWindow").map(js_to_number_loose).unwrap_or(0.0),
            None => host
                .agent_state_model()
                .and_then(|m| m.get("contextWindow").map(js_to_number_loose))
                .unwrap_or(0.0),
        };
        match is_context_overflow(message, context_window)? {
            true => Ok(false),
            false => Ok(is_retryable_assistant_error(message)),
        }
    }

    fn model_for_message(
        &self,
        host: &mut dyn EventHost,
        message: &Value,
    ) -> Result<Option<Value>, String> {
        let Some(model) = host.agent_state_model() else {
            if message.get("provider").is_none() {
                return Err("undefined is not an object (evaluating 'model.id')".to_string());
            }
            return Ok(None);
        };
        if is_virtual_model(&model) {
            return Ok(host.get_physical_model(
                message.get("provider").unwrap_or(&Value::Null),
                message.get("model").unwrap_or(&Value::Null),
            ));
        }
        if js_strict_eq(model.get("provider"), message.get("provider"))
            && js_strict_eq(model.get("id"), message.get("model"))
        {
            Ok(Some(model))
        } else {
            Ok(None)
        }
    }

    /// `_emitAgentSettled()` (1078-1101).
    pub fn emit_agent_settled(&mut self, host: &mut dyn EventHost) -> Result<(), String> {
        host.cache_warmer_on_agent_settled();
        self.is_streaming = false;
        self.is_emitting_agent_settled = true;
        let aborted = self.agent_run_abort_requested;
        host.extension_emit(&json!({"type": "agent_settled", "aborted": aborted}));
        self.is_emitting_agent_settled = false;
        self.emit(host, json!({"type": "agent_settled", "aborted": aborted}));
        let deferred = std::mem::take(&mut self.deferred_settled_actions);
        if !deferred.is_empty() {
            let result = (|| -> Result<(), String> {
                for (index, action) in deferred.iter().enumerate() {
                    host.deferred_action(index, action);
                }
                Ok(())
            })();
            self.resolve_idle_wait_if_idle();
            result?;
            return Ok(());
        }
        self.resolve_idle_wait_if_idle();
        Ok(())
    }

    pub fn emit_session_compact_failed(
        &mut self,
        host: &mut dyn EventHost,
        event: &Value,
    ) -> Result<(), String> {
        if host.extension_has_handlers("session_compact_failed") {
            let mut obj = Map::new();
            obj.insert("type".to_string(), json!("session_compact_failed"));
            if let Some(map) = event.as_object() {
                for (k, v) in map {
                    obj.insert(k.clone(), v.clone());
                }
            }
            host.extension_emit(&Value::Object(obj));
        }
        Ok(())
    }

    pub fn find_last_assistant_message(
        &mut self,
        host: &mut dyn EventHost,
    ) -> Result<Option<Value>, String> {
        let messages = host.agent_state_messages();
        for message in messages.iter().rev() {
            if message.is_null() {
                return Err("null is not an object (evaluating 'msg.role')".to_string());
            }
            if message.get("role").and_then(Value::as_str) == Some("assistant") {
                return Ok(Some(message.clone()));
            }
        }
        Ok(None)
    }

    fn flush_pending_custom_messages(&mut self, host: &mut dyn EventHost) {
        if self.pending_custom_messages.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_custom_messages);
        for app_message in &pending {
            host.session_append_custom_entry(
                app_message.get("customType"),
                app_message.get("content"),
                app_message.get("display"),
                app_message.get("details"),
            );
            host.session_refresh_context();
            self.emit(
                host,
                json!({"type": "message_start", "message": app_message}),
            );
            self.emit(host, json!({"type": "message_end", "message": app_message}));
        }
    }
}

const MAX_ARRAY_EXTEND_LEN: usize = 1_000_001;

fn replace_message_in_place(target: &mut Value, replacement: &Value) -> Result<(), String> {
    match target {
        Value::Null => Err(
            "null is not an object (evaluating 'Object.keys(targetRecord)')".to_string(),
        ),
        Value::String(s) => {
            if s.is_empty() {
                Ok(())
            } else {
                Err("Unable to delete property.".to_string())
            }
        }
        Value::Number(_) | Value::Bool(_) => Ok(()),
        Value::Object(map) => {
            map.clear();
            copy_own_enumerable_into_object(map, replacement);
            Ok(())
        }
        Value::Array(arr) => {
            let entries = own_enumerable_entries(replacement);
            if let Some((index, _)) = entries
                .iter()
                .find(|(index, _)| *index + 1 > MAX_ARRAY_EXTEND_LEN)
            {
                return Err(format!(
                    "array extension index {index} exceeds limit {MAX_ARRAY_EXTEND_LEN} (declared deviation: JSC sparse arrays)"
                ));
            }
            let old_len = arr.len();
            for slot in arr.iter_mut() {
                *slot = Value::Null;
            }
            let mut new_len = old_len;
            for (index, value) in entries {
                if index >= arr.len() {
                    arr.resize(index + 1, Value::Null);
                }
                arr[index] = value;
                new_len = new_len.max(index + 1);
            }
            if arr.len() < new_len {
                arr.resize(new_len, Value::Null);
            }
            Ok(())
        }
    }
}

fn copy_own_enumerable_into_object(map: &mut Map<String, Value>, replacement: &Value) {
    match replacement {
        Value::Object(src) => {
            for (key, value) in src {
                if key == "__proto__" {
                    continue;
                }
                map.insert(key.clone(), value.clone());
            }
        }
        Value::Array(src) => {
            for (index, value) in src.iter().enumerate() {
                map.insert(index.to_string(), value.clone());
            }
        }
        Value::String(s) => {
            for (index, unit) in s.encode_utf16().enumerate() {
                map.insert(index.to_string(), js_code_unit_value(unit));
            }
        }
        _ => {}
    }
}

fn own_enumerable_entries(replacement: &Value) -> Vec<(usize, Value)> {
    match replacement {
        Value::Array(src) => src.iter().cloned().enumerate().collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(index, unit)| (index, js_code_unit_value(unit)))
            .collect(),
        Value::Object(src) => src
            .iter()
            .filter_map(|(key, value)| {
                js_array_index_key(key).map(|index| (index, value.clone()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn js_code_unit_value(unit: u16) -> Value {
    if (0xD800..=0xDFFF).contains(&unit) {
        Value::String(crate::js_wire::encode_utf16_units(&[unit]))
    } else {
        Value::String(
            char::from_u32(u32::from(unit))
                .expect("unit BMP non-surrogate = scalar")
                .to_string(),
        )
    }
}

fn js_array_index_key(key: &str) -> Option<usize> {
    canonical_array_index(key).map(|n| n as usize)
}

pub fn get_user_messages_for_forking(entries: &[Value]) -> Result<Vec<Value>, String> {
    let mut result = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let message = entry
            .get("message")
            .ok_or_else(|| "entry message missing".to_string())?;
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let text = content_text_value_opt(message.get("content"), "")?;
        if !text.is_empty() {
            result.push(json!({
                "entryId": entry.get("id").cloned().unwrap_or(Value::Null),
                "text": text,
            }));
        }
    }
    Ok(result)
}

pub fn get_last_assistant_text(messages: &[Value]) -> Result<Option<String>, String> {
    let last = messages.iter().rev().find(|m| {
        if m.get("role").and_then(Value::as_str) != Some("assistant") {
            return false;
        }
        let aborted = m.get("stopReason").and_then(Value::as_str) == Some("aborted");
        let content_len = m
            .get("content")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        !(aborted && content_len == 0)
    });
    let Some(last) = last else {
        return Ok(None);
    };
    let mut text = String::new();
    for content in last
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        if content.get("type").and_then(Value::as_str) == Some("text") {
            match content.get("text") {
                Some(value) => text.push_str(&js_semantics::js_value_to_string(value)),
                // `text += undefined` → "undefined" (ToString JS).
                None => text.push_str("undefined"),
            }
        }
    }
    let trimmed = js_semantics::js_trim(&text).to_string();
    Ok(if trimmed.is_empty() { None } else { Some(trimmed) })
}

pub trait EventHost: QueueHost {
    fn agent_abort(&mut self);
    fn nested_is_active(&mut self) -> bool;
    fn nested_take_record(&mut self, tool_call_id: Option<&Value>) -> Option<Value>;
    /// `_nestedToolCalls.clear()`.
    fn nested_clear(&mut self);
    fn extension_has_handlers(&mut self, event_type: &str) -> bool;
    fn extension_emit_message_end(&mut self, event: &Value) -> Result<Option<Value>, String>;
    fn amend_message_end_log(&mut self, message: &Value) { let _ = message; }
    /// `sessionManager.appendMessage(message)` → entryId | undefined.
    fn session_append_message(&mut self, message: &Value) -> Option<String>;
    fn session_append_custom_entry(
        &mut self,
        custom_type: Option<&Value>,
        content: Option<&Value>,
        display: Option<&Value>,
        details: Option<&Value>,
    ) -> Option<String>;
    fn session_refresh_context(&mut self);
    fn boundary_dispatch_turn_end(&mut self, message: &Value, tool_results: Option<&Value>);
    fn get_physical_model(&mut self, provider: &Value, model: &Value) -> Option<Value>;
    fn retry_settings(&mut self) -> Value;
    fn cache_warmer_on_agent_settled(&mut self);
    fn agent_state_messages(&mut self) -> Vec<Value>;
    /// `agent.state.model` (getter `model`).
    fn agent_state_model(&mut self) -> Option<Value>;
    fn deferred_action(&mut self, index: usize, action: &Value);
}

fn event_message_ref<'a>(event: &'a Value, expr: &str) -> Result<&'a Value, String> {
    match event.get("message") {
        None | Some(Value::Null) => {
            let kind = if event.get("message").is_some() { "null" } else { "undefined" };
            Err(format!("{kind} is not an object (evaluating '{expr}')"))
        }
        Some(v) => Ok(v),
    }
}

pub(crate) fn content_text_value_opt(content: Option<&Value>, separator: &str) -> Result<String, String> {
    let content = match content {
        None => return Err("undefined is not an object (evaluating 'content.filter')".to_string()),
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'content.filter')".to_string())
        }
        Some(v) => v,
    };
    match content {
        Value::String(s) => Ok(s.clone()),
        Value::Array(blocks) => {
            let mut parts: Vec<String> = Vec::new();
            for b in blocks {
                let btype = match b {
                    Value::Null => {
                        return Err("null is not an object (evaluating 'block.type')".to_string())
                    }
                    Value::Object(_) => b.get("type"),
                    _ => None,
                };
                if btype.and_then(Value::as_str) == Some("text") {
                    parts.push(match b.get("text") {
                        None | Some(Value::Null) => String::new(),
                        Some(other) => js_semantics::js_value_to_string(other),
                    });
                }
            }
            Ok(parts.join(separator))
        }
        _ => Err(
            "content.filter is not a function. (In 'content.filter((block) => block.type === \"text\")', 'content.filter' is undefined)"
                .to_string(),
        ),
    }
}

pub(crate) fn js_add(a: Option<&Value>, b: Option<&Value>) -> Value {
    let as_prim = |v: Option<&Value>| -> Primitive {
        match v {
            None => Primitive::Undefined,
            Some(Value::Null) => Primitive::Null,
            Some(Value::Bool(b)) => Primitive::Bool(*b),
            Some(Value::Number(n)) => Primitive::Num(n.as_f64().unwrap_or(f64::NAN)),
            Some(Value::String(s)) => Primitive::Str(s.clone()),
            Some(other) => Primitive::Str(js_semantics::js_value_to_string(other)),
        }
    };
    let prim_to_string = |p: &Primitive| -> String {
        match p {
            Primitive::Undefined => "undefined".to_string(),
            Primitive::Null => "null".to_string(),
            Primitive::Bool(true) => "true".to_string(),
            Primitive::Bool(false) => "false".to_string(),
            Primitive::Num(n) => js_semantics::js_number_to_string(*n),
            Primitive::Str(s) => s.clone(),
        }
    };
    match (as_prim(a), as_prim(b)) {
        (Primitive::Str(x), py) => Value::String(format!("{x}{}", prim_to_string(&py))),
        (px, Primitive::Str(y)) => Value::String(format!("{}{y}", prim_to_string(&px))),
        (px, py) => {
            let num = |p: Primitive| -> f64 {
                match p {
                    Primitive::Undefined => f64::NAN,
                    Primitive::Null => 0.0,
                    Primitive::Bool(true) => 1.0,
                    Primitive::Bool(false) => 0.0,
                    Primitive::Num(n) => n,
                    Primitive::Str(s) => js_semantics::js_string_to_number(&s),
                }
            };
            js_num_value(num(px) + num(py))
        }
    }
}

enum Primitive {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

pub(crate) fn js_to_number_loose(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(true) => 1.0,
        Value::Bool(false) => 0.0,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_semantics::js_string_to_number(s),
        other => js_semantics::js_string_to_number(&js_semantics::js_value_to_string(other)),
    }
}

fn js_num_value(v: f64) -> Value {
    if v.is_nan() {
        Value::Null
    } else {
        json!(v)
    }
}

fn array_like_length(value: &Value) -> f64 {
    match value {
        Value::Array(a) => a.len() as f64,
        Value::String(s) => js_semantics::utf16_len(s) as f64,
        Value::Object(_) => value
            .get("length")
            .map(js_to_number_loose)
            .unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn array_like_get(value: &Value, i: f64) -> Option<Value> {
    let in_range = i.fract() == 0.0 && i >= 0.0;
    match value {
        Value::Array(a) => {
            if in_range && i < a.len() as f64 {
                Some(a[i as usize].clone())
            } else {
                None
            }
        }
        Value::Object(_) => value
            .get(&js_semantics::js_number_to_string(i))
            .cloned(),
        Value::String(s) => {
            let units = js_semantics::utf16_units(s);
            if in_range && i < units.len() as f64 {
                Some(Value::String(js_semantics::utf16_to_string(
                    &units[i as usize..i as usize + 1],
                )))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn combine_usage_value(first: &Value, second: &Value) -> Result<Value, String> {
    let sum = |k: &str| js_add(first.get(k), second.get(k));
    // `first.cacheWrite1h !== undefined || second.cacheWrite1h !== undefined`
    let defined = |v: &Value, k: &str| !matches!(v.get(k), None);
    let coalesce_sum = |a: Option<&Value>, b: Option<&Value>| -> Value {
        let to_num = |v: Option<&Value>| -> f64 {
            match v {
                None | Some(Value::Null) => 0.0,
                Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
                Some(Value::Bool(true)) => 1.0,
                Some(Value::Bool(false)) => 0.0,
                Some(Value::String(s)) => js_semantics::js_string_to_number(s),
                Some(other) => js_semantics::js_string_to_number(&js_semantics::js_value_to_string(other)),
            }
        };
        js_num_value(to_num(a) + to_num(b))
    };
    let mut out = Map::new();
    out.insert("input".to_string(), sum("input"));
    out.insert("output".to_string(), sum("output"));
    out.insert("cacheRead".to_string(), sum("cacheRead"));
    out.insert("cacheWrite".to_string(), sum("cacheWrite"));
    if defined(first, "cacheWrite1h") || defined(second, "cacheWrite1h") {
        out.insert(
            "cacheWrite1h".to_string(),
            coalesce_sum(first.get("cacheWrite1h"), second.get("cacheWrite1h")),
        );
    }
    if defined(first, "reasoning") || defined(second, "reasoning") {
        out.insert(
            "reasoning".to_string(),
            coalesce_sum(first.get("reasoning"), second.get("reasoning")),
        );
    }
    out.insert("totalTokens".to_string(), sum("totalTokens"));
    let cost_field = |side: &str, usage: &Value, key: &str| -> Result<Option<Value>, String> {
        match usage.get("cost") {
            None => Err(format!(
                "undefined is not an object (evaluating '{side}.cost.{key}')"
            )),
            Some(Value::Null) => Err(format!(
                "null is not an object (evaluating '{side}.cost.{key}')"
            )),
            Some(cost) => Ok(cost.get(key).cloned()),
        }
    };
    let mut cost_obj = Map::new();
    for key in ["input", "output", "cacheRead", "cacheWrite", "total"] {
        let a = cost_field("first", first, key)?;
        let b = cost_field("second", second, key)?;
        cost_obj.insert(key.to_string(), js_add(a.as_ref(), b.as_ref()));
    }
    let tp = |v: &Value| {
        matches!(
            v.get("cost").and_then(|c| c.get("totalFromProvider")),
            Some(Value::Bool(true))
        )
    };
    cost_obj.insert(
        "totalFromProvider".to_string(),
        json!(tp(first) && tp(second)),
    );
    out.insert("cost".to_string(), Value::Object(cost_obj));
    Ok(Value::Object(out))
}

pub(crate) fn js_strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Null), Some(Value::Null)) => true,
        (None, Some(Value::Null)) | (Some(Value::Null), None) => false,
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => {
            let (x, y) = (
                x.as_f64().unwrap_or(f64::NAN),
                y.as_f64().unwrap_or(f64::NAN),
            );
            if x.is_nan() || y.is_nan() {
                false
            } else {
                x == y || (x == 0.0 && y == 0.0)
            }
        }
        _ => false,
    }
}

/// `isVirtualModel(model)` (virtual-models.ts:105): `model.api === "pi-virtual"`.
fn is_virtual_model(model: &Value) -> bool {
    js_strict_eq(model.get("api"), Some(&json!(VIRTUAL_MODEL_API)))
}

pub(crate) const VIRTUAL_MODEL_API: &str = "pi-virtual";

const OVERFLOW_PATTERNS: [&str; 26] = [
    r#"prompt (?:is )?too long"#,
    r#"prompt exceeds max length"#,
    r#"request_too_large"#,
    r#"input is too long for requested model"#,
    r#"exceeds the context window"#,
    r#"exceeds (?:the )?(?:model'?s )?maximum context length(?: of [\d,]+ tokens?|\s*\([\d,]+\))"#,
    r#"input token count.*exceeds the maximum"#,
    r#"maximum prompt length is \d+"#,
    r#"reduce the length of the messages"#,
    r#"maximum context length is \d+ tokens"#,
    r#"exceeds (?:the )?maximum allowed input length of [\d,]+ tokens?"#,
    r#"input \(\d+ tokens\) is longer than the model'?s context length \(\d+ tokens\)"#,
    r#"exceeds the limit of \d+"#,
    r#"exceeds the available context size"#,
    r#"greater than the context length"#,
    r#"context window exceeds limit"#,
    r#"exceeded model token limit"#,
    r#"too large for model with \d+ maximum context length"#,
    r#"prompt has [\d,]+ tokens?, but the configured context size is [\d,]+ tokens?"#,
    r#"model_context_window_exceeded"#,
    r#"prompt too long; exceeded (?:max )?context length"#,
    r#"range of input length should be"#,
    r#"context[_ ]length[_ ]exceeded"#,
    r#"too many tokens"#,
    r#"token limit exceeded"#,
    r#"^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))"#,
];

const NON_OVERFLOW_PATTERNS: [&str; 3] =
    [r#"^(Throttling error|Service unavailable):"#, r#"rate limit"#, r#"too many requests"#];

/// `CEREBRAS_BODYLESS_OVERFLOW_PATTERN` (overflow.ts:95) — VERBATIM.
const CEREBRAS_BODYLESS_OVERFLOW_PATTERN: &str = r#"^4(?:00|13)\s*(?:status code)?\s*\(no body\)"#;

const NON_RETRYABLE_PROVIDER_LIMIT_ERROR_PATTERN: &str = concat!(
    "GoUsageLimitError|FreeUsageLimitError|Monthly usage limit reached|available balance|",
    "insufficient_quota|out of budget|quota exceeded|billing|",
    "subscription_sharing_usage_limit_exceeded|",
    "subscription_sharing_workplace_individual_usage_limit_exceeded"
);

const RETRYABLE_PROVIDER_ERROR_PATTERN: &str = concat!(
    "overloaded|server_busy|servers are currently busy|currently experiencing high demand|",
    "model is at capacity|rate.?limit|too many requests|",
    "(?<![a-z0-9])(?:429|500|502|503|504|520|524)(?![a-z0-9])|",
    "service.?(?:is.?)?(?:temporarily.?)?unavailable|server.?error|internal.?error|",
    "provider.?returned.?(?:an.?)?error|exceeded request buffer limit while retrying upstream|",
    "unable to forward upstream|upstream.?request.?failed|upstream_stream_read_error|",
    "stream was interrupted|http/?2 stream failed|network.?error|connection.?error|",
    "connection.?refused|connection.?lost|other side closed|fetch failed|",
    "request to \\S+ failed, reason:|getaddrinfo|ENOTFOUND|EAI_AGAIN|upstream.?connect|",
    "reset before headers|socket hang up|socket connection was closed|timed? out|timeout|",
    "terminated|websocket.?closed|websocket.?error|ended without|",
    "stream ended before message_stop|stream ended before a terminal response event|",
    "http2 request did not get a response|stream disconnected before completion|",
    "pending stream has been canceled|retry delay|you can retry your request|",
    "try your request again|please retry your request|ResourceExhausted|",
    "subscription_sharing_usage_unavailable|subscription_sharing_user_unavailable"
);

fn overflow_table() -> &'static Vec<Option<pi_tui::jsregex::Pattern>> {
    static TABLE: OnceLock<Vec<Option<pi_tui::jsregex::Pattern>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        OVERFLOW_PATTERNS
            .iter()
            .map(|src| pi_tui::jsregex::Pattern::compile(src, "i").ok())
            .collect()
    })
}

fn non_overflow_table() -> &'static Vec<Option<pi_tui::jsregex::Pattern>> {
    static TABLE: OnceLock<Vec<Option<pi_tui::jsregex::Pattern>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        NON_OVERFLOW_PATTERNS
            .iter()
            .map(|src| pi_tui::jsregex::Pattern::compile(src, "i").ok())
            .collect()
    })
}

fn table_test(table: &[Option<pi_tui::jsregex::Pattern>], text: &str) -> bool {
    let units = js_semantics::utf16_units(text);
    table.iter().any(|p| {
        p.as_ref()
            .map(|pat| pat.exec(&units, 0).is_some())
            .unwrap_or(false)
    })
}

fn cerebras_pattern() -> &'static pi_tui::jsregex::Pattern {
    static PATTERN: OnceLock<pi_tui::jsregex::Pattern> = OnceLock::new();
    PATTERN.get_or_init(|| {
        pi_tui::jsregex::Pattern::compile(CEREBRAS_BODYLESS_OVERFLOW_PATTERN, "i")
            .expect("cerebras regex constant must be valid")
    })
}

fn cerebras_test(text: &str) -> bool {
    let units = js_semantics::utf16_units(text);
    cerebras_pattern().exec(&units, 0).is_some()
}

fn non_retryable_pattern() -> &'static pi_tui::jsregex::Pattern {
    static PATTERN: OnceLock<pi_tui::jsregex::Pattern> = OnceLock::new();
    PATTERN.get_or_init(|| {
        pi_tui::jsregex::Pattern::compile(NON_RETRYABLE_PROVIDER_LIMIT_ERROR_PATTERN, "i")
            .expect("non-retryable regex constant must be valid")
    })
}

fn retryable_pattern() -> &'static pi_tui::jsregex::Pattern {
    static PATTERN: OnceLock<pi_tui::jsregex::Pattern> = OnceLock::new();
    PATTERN.get_or_init(|| {
        pi_tui::jsregex::Pattern::compile(RETRYABLE_PROVIDER_ERROR_PATTERN, "i")
            .expect("retryable regex constant must be valid")
    })
}

fn is_context_overflow(message: &Value, context_window: f64) -> Result<bool, String> {
    let stop = message.get("stopReason").and_then(Value::as_str);
    let error_message = message.get("errorMessage");
    if stop == Some("error") && error_message.map(js_semantics::js_truthy).unwrap_or(false) {
        let text = js_semantics::js_value_to_string(error_message.unwrap());
        let is_non_overflow = table_test(non_overflow_table(), &text);
        if !is_non_overflow {
            if table_test(overflow_table(), &text) {
                return Ok(true);
            }
            if message.get("provider").and_then(Value::as_str) == Some("cerebras")
                && cerebras_test(&text)
            {
                return Ok(true);
            }
        }
    }
    // Case 2: silent overflow (z.ai) — contextWindow truthy (0/NaN falsy)
    let cw_truthy = context_window != 0.0 && !context_window.is_nan();
    if cw_truthy && stop == Some("stop") {
        let usage = message.get("usage").ok_or_else(|| {
            "undefined is not an object (evaluating 'message.usage.input')".to_string()
        })?;
        if usage.is_null() {
            return Err("null is not an object (evaluating 'message.usage.input')".to_string());
        }
        let input = js_add(usage.get("input"), usage.get("cacheRead"));
        if js_to_number_loose(&input) > context_window {
            return Ok(true);
        }
    }
    // Case 3: length-stop overflow (Xiaomi MiMo) — output === 0 strict
    if cw_truthy && stop == Some("length") {
        let usage = message.get("usage").ok_or_else(|| {
            "undefined is not an object (evaluating 'message.usage.output')".to_string()
        })?;
        if usage.is_null() {
            return Err("null is not an object (evaluating 'message.usage.output')".to_string());
        }
        let output = usage.get("output");
        if js_strict_eq(output, Some(&json!(0))) {
            let input = js_add(usage.get("input"), usage.get("cacheRead"));
            if js_to_number_loose(&input) >= context_window * 0.99 {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn is_retryable_assistant_error(message: &Value) -> bool {
    let stop = message.get("stopReason").and_then(Value::as_str);
    let error_message = message.get("errorMessage");
    if stop != Some("error") || !error_message.map(js_semantics::js_truthy).unwrap_or(false) {
        return false;
    }
    let text = js_semantics::js_value_to_string(error_message.unwrap());
    let units = js_semantics::utf16_units(&text);
    if non_retryable_pattern().exec(&units, 0).is_some() {
        return false;
    }
    retryable_pattern().exec(&units, 0).is_some()
}

pub struct GetAuthOutcome {
    pub value: Option<Value>,
    pub aborted: bool,
    pub error: Option<String>,
}

pub struct ExtEmitOutcome {
    pub value: Option<Value>,
    pub aborted: bool,
    pub error: Option<String>,
}

pub trait CompactionHost: EventHost {
    fn settings_compaction_settings(&mut self, model: Option<&Value>) -> Option<Value>;
    fn settings_retry_settings_raw(&mut self) -> Option<Value>;
    /// `settingsManager.getRetryEnabled()` — getter `autoRetryEnabled`.
    fn settings_get_retry_enabled(&mut self) -> bool;
    /// `settingsManager.setRetryEnabled(enabled)`.
    fn settings_set_retry_enabled(&mut self, enabled: bool);
    /// `settingsManager.getCompactionEnabled()` — getter `autoCompactionEnabled`.
    fn settings_get_compaction_enabled(&mut self) -> bool;
    /// `settingsManager.setCompactionEnabled(enabled)`.
    fn settings_set_compaction_enabled(&mut self, enabled: bool);
    /// `agent.hasQueuedMessages()`.
    fn agent_has_queued_messages(&mut self) -> bool;
    /// `agent.state.thinkingLevel` (getter `thinkingLevel`) — None = undefined.
    fn agent_state_thinking_level(&mut self) -> Option<Value>;
    fn agent_stream_is_simple(&mut self) -> bool;
    fn summarization_stream(
        &mut self,
        model: &Value,
        context: &Value,
        options: &Value,
    ) -> Result<Option<Value>, String>;
    fn summarization_sleep(&mut self, delay_ms: &Value, signal_aborted: bool) -> Result<(), String>;
    fn model_runtime_resolve_model(
        &mut self,
        model: &Value,
        messages: &Value,
        options: &Value,
    ) -> Result<GetAuthOutcome, String>;
    fn model_runtime_required_auth(&mut self, model: &Value) -> Result<GetAuthOutcome, String>;
    fn model_runtime_get_auth(
        &mut self,
        model: &Value,
        options: &Value,
    ) -> Result<GetAuthOutcome, String>;
    fn extension_emit_result(&mut self, event: &Value) -> Result<ExtEmitOutcome, String>;
    fn provider_login_help(&mut self) -> String;
    fn agent_previous_prepare_request(&mut self, _request: &Value) -> Result<GetAuthOutcome, String> {
        Ok(GetAuthOutcome {
            value: None,
            aborted: false,
            error: None,
        })
    }
    fn agent_state_tools(&mut self) -> Vec<Value> {
        Vec::new()
    }
    fn ext_emit_tool_result(&mut self, _event: &Value) -> Result<GetAuthOutcome, String> {
        Ok(GetAuthOutcome {
            value: None,
            aborted: false,
            error: None,
        })
    }
    /// `settingsManager.getImageAutoResize()` — None = undefined (normalize
    /// `?? true`).
    fn settings_image_auto_resize(&mut self) -> Option<Value> {
        None
    }
    fn tool_images_process(
        &mut self,
        _bytes_len: usize,
        _mime_type: Option<&Value>,
        _options: &Value,
    ) -> Result<Option<Value>, String> {
        Ok(None)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CompactionSignal {
    /// `this._compactionAbortController.signal` (manual compact).
    Manual,
    Auto,
    BranchSummary,
    BugReport,
}

fn for_of_raw(
    value: &Value,
    expr: &str,
    f: &mut dyn FnMut(&Value) -> Result<(), String>,
) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for item in items {
                f(item)?;
            }
            Ok(())
        }
        Value::String(s) => {
            for ch in s.chars() {
                f(&Value::String(ch.to_string()))?;
            }
            Ok(())
        }
        other => Err(crate::compaction_core::not_iterable_message_pub(Some(other), expr)),
    }
}

pub fn estimate_messages_tokens(messages: Option<&Value>) -> Result<Value, String> {
    let Some(messages) = messages else {
        return Err("undefined is not an object (evaluating 'messages')".to_string());
    };
    let mut tokens: f64 = 0.0;
    for_of_raw(messages, "messages", &mut |m| {
        let t = crate::compaction_core::estimate_tokens(m)?;
        tokens += t;
        Ok(())
    })?;
    Ok(crate::session_projection::js_num_wire(tokens))
}

pub struct CompactSessionManager {
    pub state: crate::session_projection::SessionWriteState,
    pub by_id: std::collections::HashMap<String, usize>,
    pub entry_msg_slots: Vec<Option<usize>>,
    pub session_file: Option<Value>,
    pub session_id: Option<Value>,
    pub cwd: Option<Value>,
}

impl CompactSessionManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        entries: Vec<Value>,
        entry_msg_slots: Vec<Option<usize>>,
        leaf_id: Value,
        ids: Vec<String>,
        now_ms: f64,
        session_file: Option<Value>,
        session_id: Option<Value>,
    ) -> Self {
        let mut by_id: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            let key = crate::session_projection::entry_id_key(e);
            by_id.insert(key, i);
        }
        Self {
            state: crate::session_projection::SessionWriteState::new(entries, leaf_id, ids, now_ms),
            by_id,
            entry_msg_slots,
            session_file,
            session_id,
            cwd: None,
        }
    }

    fn projection_leaf(&self) -> crate::session_projection::LeafId<'_> {
        match &self.state.leaf_id {
            Value::Null => crate::session_projection::LeafId::Null,
            Value::String(s) => crate::session_projection::LeafId::Id(s),
            _ => crate::session_projection::LeafId::Absent,
        }
    }

    pub fn get_branch_from(&self, from_id: Option<&Value>) -> Vec<(usize, Value)> {
        let start_id: &Value = match from_id {
            Some(Value::Null) | None => &self.state.leaf_id,
            Some(v) => v,
        };
        let mut path: Vec<(usize, Value)> = Vec::new();
        let start: Option<usize> = match start_id {
            Value::String(s) if !s.is_empty() => self.by_id.get(s).copied(),
            _ => None, // falsy → undefined; truthy non-string → Map.get miss
        };
        let mut current = start;
        while let Some(idx) = current {
            let entry = &self.state.entries[idx];
            if !js_semantics::js_truthy(entry) {
                break;
            }
            let parent = match entry.get("parentId") {
                Some(Value::String(s)) if !s.is_empty() => self.by_id.get(s).copied(),
                _ => None, // falsy/absent/non-string → undefined/miss
            };
            path.push((idx, entry.clone()));
            current = parent;
        }
        path.reverse();
        path
    }

    pub fn get_branch_indexed(&self) -> Vec<(usize, Value)> {
        self.get_branch_from(None)
    }

    pub fn get_branch(&self) -> Vec<Value> {
        self.get_branch_indexed().into_iter().map(|(_, e)| e).collect()
    }

    pub fn get_leaf_id(&self) -> &Value {
        &self.state.leaf_id
    }

    pub fn append_session_info(&mut self, name: Option<&Value>) -> Result<String, String> {
        let Some(Value::String(raw)) = name else {
            return Err(match name {
                None => {
                    "undefined is not an object (evaluating 'name.replace')".to_string()
                }
                Some(Value::Null) => {
                    "null is not an object (evaluating 'name.replace')".to_string()
                }
                Some(_) => {
                    "name.replace is not a function. (In 'name.replace(/[\\r\\n]+/g, \" \")', 'name.replace' is undefined)".to_string()
                }
            });
        };
        let mut sanitized = String::with_capacity(raw.len());
        let mut in_run = false;
        for ch in raw.chars() {
            if ch == '\r' || ch == '\n' {
                if !in_run {
                    sanitized.push(' ');
                    in_run = true;
                }
            } else {
                in_run = false;
                sanitized.push(ch);
            }
        }
        let sanitized = js_semantics::js_trim(&sanitized);
        let id = self.state.next_id()?;
        let timestamp = self.state.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("session_info"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.state.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        entry.insert("name".into(), json!(sanitized));
        self.state.append_entry(Value::Object(entry));
        self.sync_last_entry();
        Ok(id)
    }

    pub fn get_session_name(&self) -> Result<Option<Value>, String> {
        for entry in self.state.entries.iter().rev() {
            if entry.is_null() {
                return Err("null is not an object (evaluating 'entry.type')".to_string());
            }
            if entry.get("type").and_then(Value::as_str) == Some("session_info") {
                return Ok(match entry.get("name") {
                    None | Some(Value::Null) => None, // ?. → undefined → || undefined
                    Some(Value::String(s)) => {
                        let trimmed = js_semantics::js_trim(s);
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(json!(trimmed))
                        }
                    }
                    Some(_) => {
                        return Err("entry.name?.trim is not a function. (In 'entry.name?.trim()', 'entry.name?.trim' is undefined)".to_string());
                    }
                });
            }
        }
        Ok(None)
    }

    pub fn append_label_change(
        &mut self,
        target_id: &Value,
        label: Option<&Value>,
    ) -> Result<String, String> {
        let has = matches!(target_id, Value::String(s) if self.by_id.contains_key(s.as_str()));
        if !has {
            return Err(format!(
                "Entry {} not found",
                js_semantics::js_value_to_string(target_id)
            ));
        }
        let id = self.state.next_id()?;
        let timestamp = self.state.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("label"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.state.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        entry.insert("targetId".into(), target_id.clone());
        if let Some(l) = label {
            entry.insert("label".into(), l.clone());
        }
        self.state.append_entry(Value::Object(entry));
        self.sync_last_entry();
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn branch_with_summary(
        &mut self,
        branch_from_id: Option<&Value>,
        summary: &Value,
        details: Option<&Value>,
        from_hook: Option<&Value>,
        usage: Option<&Value>,
    ) -> Result<String, String> {
        let is_null = matches!(branch_from_id, Some(Value::Null));
        let has = matches!(branch_from_id, Some(Value::String(s)) if self.by_id.contains_key(s.as_str()));
        if !is_null && !has {
            return Err(format!(
                "Entry {} not found",
                match branch_from_id {
                    None => "undefined".to_string(),
                    Some(v) => js_semantics::js_value_to_string(v),
                }
            ));
        }
        let from_id = match &self.state.leaf_id {
            Value::Null => json!("root"),
            other => other.clone(),
        };
        self.state.leaf_id = branch_from_id.unwrap().clone();
        let id = self.state.next_id()?;
        let timestamp = self.state.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("branch_summary"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), branch_from_id.unwrap().clone());
        entry.insert("timestamp".into(), json!(timestamp));
        entry.insert("fromId".into(), from_id);
        entry.insert("summary".into(), summary.clone());
        if let Some(d) = details {
            entry.insert("details".into(), d.clone());
        }
        if let Some(u) = usage {
            entry.insert("usage".into(), u.clone());
        }
        if let Some(h) = from_hook {
            entry.insert("fromHook".into(), h.clone());
        }
        self.state.append_entry(Value::Object(entry));
        self.sync_last_entry();
        Ok(id)
    }

    pub fn branch_to(&mut self, branch_from_id: Option<&Value>) -> Result<(), String> {
        let has = matches!(branch_from_id, Some(Value::String(s)) if self.by_id.contains_key(s.as_str()));
        if !has {
            return Err(format!(
                "Entry {} not found",
                match branch_from_id {
                    None => "undefined".to_string(),
                    Some(v) => js_semantics::js_value_to_string(v),
                }
            ));
        }
        self.state.leaf_id = branch_from_id.unwrap().clone();
        Ok(())
    }

    /// `resetLeaf()` (1591-1593) — `this.leafId = null`.
    pub fn reset_leaf(&mut self) {
        self.state.leaf_id = Value::Null;
    }

    pub fn get_entries(&self) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for e in &self.state.entries {
            if e.is_null() {
                return Err("null is not an object (evaluating 'e.type')".to_string());
            }
            if e.get("type").and_then(Value::as_str) != Some("session") {
                out.push(e.clone());
            }
        }
        Ok(out)
    }

    pub fn get_entry(&self, id: &Value) -> Option<Value> {
        match id {
            Value::String(s) => self.by_id.get(s).map(|i| self.state.entries[*i].clone()),
            _ => None,
        }
    }

    pub fn build_session_projection(&self) -> Result<Value, String> {
        let entries = self.get_entries()?;
        crate::session_projection::build_session_projection(&entries, self.projection_leaf())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_compaction(
        &mut self,
        summary: Option<&Value>,
        first_kept_entry_id: Option<&Value>,
        tokens_before: Option<&Value>,
        details: Option<&Value>,
        from_hook: Option<&Value>,
        usage: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.state.append_compaction(
            summary,
            first_kept_entry_id,
            tokens_before,
            details,
            from_hook,
            usage,
        )?;
        self.sync_last_entry();
        Ok(id)
    }

    pub fn append_context_edit(
        &mut self,
        target_id: Option<&Value>,
        replacement: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.state.append_context_edit(target_id, replacement)?;
        self.sync_last_entry();
        Ok(id)
    }

    pub fn append_model_change(
        &mut self,
        provider: Option<&Value>,
        model_id: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.state.next_id()?;
        let timestamp = self.state.timestamp_iso()?;
        let mut entry = Map::new();
        entry.insert("type".into(), json!("model_change"));
        entry.insert("id".into(), json!(id));
        entry.insert("parentId".into(), self.state.leaf_id.clone());
        entry.insert("timestamp".into(), json!(timestamp));
        if let Some(p) = provider {
            entry.insert("provider".into(), p.clone());
        }
        if let Some(m) = model_id {
            entry.insert("modelId".into(), m.clone());
        }
        self.state.append_entry(Value::Object(entry));
        self.sync_last_entry();
        Ok(id)
    }

    pub fn append_custom_entry(
        &mut self,
        custom_type: Option<&Value>,
        data: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.state.append_custom_entry(custom_type, data)?;
        self.sync_last_entry();
        Ok(id)
    }

    pub fn append_custom_message_entry(
        &mut self,
        custom_type: Option<&Value>,
        content: Option<&Value>,
        display: Option<&Value>,
        details: Option<&Value>,
    ) -> Result<String, String> {
        let id = self.state.append_custom_message_entry(custom_type, content, display, details)?;
        self.sync_last_entry();
        Ok(id)
    }

    pub fn get_header(&self) -> Result<Option<Value>, String> {
        for e in &self.state.entries {
            if e.is_null() {
                return Err("null is not an object (evaluating 'e.type')".to_string());
            }
            if e.get("type").and_then(Value::as_str) == Some("session") {
                return Ok(Some(e.clone()));
            }
        }
        Ok(None)
    }

    fn sync_last_entry(&mut self) {
        if !self.state.entries.is_empty() {
            let last_idx = self.state.entries.len() - 1;
            let key = crate::session_projection::entry_id_key(&self.state.entries[last_idx]);
            self.by_id.insert(key, last_idx);
            self.entry_msg_slots.push(None);
        }
    }
}

pub(crate) fn find_persisted_message_entry_id_in(
    sm: &CompactSessionManager,
    messages: &[Value],
    entry_ids: &mut Vec<(usize, Option<Value>)>,
    slot: Option<usize>,
    state_messages_is_projection: bool,
) -> Result<Option<Value>, String> {
    // (1) WeakMap.get(message) — `if (mapped) return mapped;` — TRUTHY.
    if let Some(s) = slot {
        if let Some((_, mapped)) = entry_ids.iter().rev().find(|(k, _)| *k == s).cloned() {
            let truthy = mapped
                .as_ref()
                .map(js_semantics::js_truthy)
                .unwrap_or(false);
            if truthy {
                return Ok(mapped);
            }
        }
    }
    // (2) [...this.sessionManager.getBranch()].reverse() — entry.type ===
    // "message" && entry.message === message → return entry.id.
    let branch = sm.get_branch_indexed();
    for (state_idx, entry) in branch.iter().rev() {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let e_slot = sm.entry_msg_slots.get(*state_idx).copied().flatten();
        if e_slot.is_some() && slot == e_slot {
            return Ok(entry.get("id").cloned());
        }
    }
    let message_index: Option<usize> = match slot {
        None => None,
        Some(i) => {
            if state_messages_is_projection {
                let Some(seed) = messages.get(i) else {
                    return Ok(None);
                };
                messages.iter().position(|m| m == seed)
            } else if i < messages.len() {
                Some(i)
            } else {
                None
            }
        }
    };
    let Some(message_index) = message_index else {
        return Ok(None);
    };
    let message_index = message_index as f64;
    let projection = sm.build_session_projection()?;
    let entries = projection
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut projected_index: f64 = 0.0;
    for entry in &entries {
        let messages = match entry {
            Value::Null => {
                return Err(
                    "null is not an object (evaluating 'entry.messages.length')".to_string(),
                )
            }
            v => match v.get("messages") {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'entry.messages.length')"
                            .to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err(
                        "null is not an object (evaluating 'entry.messages.length')".to_string(),
                    )
                }
                Some(m) => m,
            },
        };
        let mlen = match messages {
            Value::Array(a) => a.len() as f64,
            Value::String(s) => js_semantics::utf16_units(s).len() as f64,
            _ => f64::NAN, // .length undefined → `0 < undefined` false
        };
        let mut i: f64 = 0.0;
        while i < mlen {
            if projected_index == message_index {
                let source = match entry.get("sourceEntry") {
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.sourceEntry.id')"
                                .to_string(),
                        )
                    }
                    Some(Value::Null) => {
                        return Err("null is not an object (evaluating 'entry.sourceEntry.id')"
                            .to_string())
                    }
                    Some(s) => s,
                };
                let id = source.get("id").cloned();
                if let Some(s) = slot {
                    entry_ids.push((s, id.clone()));
                }
                return Ok(id);
            }
            projected_index += 1.0;
            i += 1.0;
        }
    }
    Ok(None)
}

struct SessionSummarizeHost<'a, 'h> {
    q: &'a mut AgentSessionQueue,
    host: &'h mut dyn CompactionHost,
    source: Value,
    signal_aborted: bool,
}

impl crate::compaction_core::SummarizeHost for SessionSummarizeHost<'_, '_> {
    fn stream_fn(&mut self, model: &Value, context: &Value, options: &Value) -> Result<Option<Value>, String> {
        self.host.summarization_stream(model, context, options)
    }

    fn now_ms(&mut self) -> f64 {
        self.host.now_ms()
    }

    /// `onRetryScheduled(attempt, maxAttempts, delayMs, errorMessage)` →
    /// `this._emit({ type: "summarization_retry_scheduled", attempt,
    /// maxAttempts, delayMs, errorMessage })`.
    fn on_retry_scheduled(&mut self, attempt: &Value, max_attempts: &Value, delay_ms: &Value, error_message: &Value) {
        let mut obj = Map::new();
        obj.insert("type".into(), json!("summarization_retry_scheduled"));
        obj.insert("attempt".into(), attempt.clone());
        obj.insert("maxAttempts".into(), max_attempts.clone());
        obj.insert("delayMs".into(), delay_ms.clone());
        obj.insert("errorMessage".into(), error_message.clone());
        self.q.emit(self.host, Value::Object(obj));
    }

    fn on_retry_attempt_start(&mut self) {
        let mut obj = Map::new();
        obj.insert("type".into(), json!("summarization_retry_attempt_start"));
        if let Some(map) = self.source.as_object() {
            for (k, v) in map {
                obj.insert(k.clone(), v.clone());
            }
        }
        self.q.emit(self.host, Value::Object(obj));
    }

    fn on_retry_finished(&mut self, _success: bool, _attempt: &Value, _final_error: Option<&Value>) {
        self.q.emit(self.host, json!({"type": "summarization_retry_finished"}));
    }

    fn retry_sleep(&mut self, delay_ms: f64) -> Result<(), String> {
        self.host.summarization_sleep(
            &crate::session_projection::js_num_wire(delay_ms),
            self.signal_aborted,
        )
    }
}

pub struct AgentSessionCompact {
    pub q: AgentSessionQueue,
    pub manual_compaction_active: bool,
    pub manual_compaction_aborted: bool,
    pub auto_compaction_active: bool,
    pub auto_compaction_aborted: bool,
    pub retry_abort_active: bool,
    pub retry_abort_aborted: bool,
    pub branch_summary_aborted: bool,
    pub bug_report_signal_aborted: bool,
    pub failed_response: Option<Value>,
    pub entry_ids: Vec<(usize, Option<Value>)>,
    pub is_before_settle: bool,
    pub abort_during_before_settle: bool,
    pub cancelled_by_extension: bool,
    pub agent_state_tools: Vec<Value>,
    pub request_projection_installed: bool,
    pub prepare_request_prev: Vec<Value>,
    pub messages: Vec<Value>,
    pub sm: CompactSessionManager,
}

impl AgentSessionCompact {
    fn weakmap_get(&self, slot: Option<usize>) -> Option<Option<Value>> {
        slot.and_then(|s| {
            self.entry_ids
                .iter()
                .rev()
                .find(|(k, _)| *k == s)
                .map(|(_, v)| v.clone())
        })
    }

    fn signal_aborted(&self, which: Option<CompactionSignal>) -> bool {
        match which {
            Some(CompactionSignal::Manual) => self.manual_compaction_aborted,
            Some(CompactionSignal::Auto) => self.auto_compaction_aborted,
            Some(CompactionSignal::BranchSummary) => self.branch_summary_aborted,
            Some(CompactionSignal::BugReport) => self.bug_report_signal_aborted,
            None => false,
        }
    }

    fn mark_signal(&mut self, which: Option<CompactionSignal>) {
        match which {
            Some(CompactionSignal::Manual) => self.manual_compaction_aborted = true,
            Some(CompactionSignal::Auto) => self.auto_compaction_aborted = true,
            Some(CompactionSignal::BranchSummary) => self.branch_summary_aborted = true,
            Some(CompactionSignal::BugReport) => self.bug_report_signal_aborted = true,
            None => {}
        }
    }

    fn signal_aborted_ext(
        &self,
        which: Option<CompactionSignal>,
        signal_wire: Option<&Value>,
    ) -> bool {
        if let Some(w) = signal_wire {
            if w.get("aborted").map(js_semantics::js_truthy).unwrap_or(false) {
                return true;
            }
        }
        self.signal_aborted(which)
    }

    pub fn abort_session(&mut self, host: &mut dyn CompactionHost) {
        if self.q.is_streaming {
            self.q.agent_run_abort_requested = true;
        }
        self.abort_retry(host);
        self.abort_compaction(host);
        self.abort_branch_summary(host);
        if self.is_before_settle {
            self.abort_during_before_settle = true;
        }
        host.agent_abort();
        let _ = self.q.wait_for_idle();
    }

    pub fn find_persisted_message_entry_id(
        &mut self,
        slot: Option<usize>,
    ) -> Result<Option<Value>, String> {
        find_persisted_message_entry_id_in(
            &self.sm,
            &self.messages,
            &mut self.entry_ids,
            slot,
            false,
        )
    }

    pub fn omit_recovery_attempt(
        &mut self,
        host: &mut dyn CompactionHost,
        slot: Option<usize>,
        message: Option<&Value>,
    ) -> Result<(), String> {
        let message = match message {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'message.content')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'message.content')".to_string())
            }
            Some(m) => m,
        };
        // const toolCallIds = new Set(message.content.flatMap((block) =>
        //   (block.type === "toolCall" ? [block.id] : [])));
        let content = match message.get("content") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'message.content.flatMap')"
                        .to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'message.content.flatMap')".to_string(),
                )
            }
            Some(Value::Array(a)) => a.clone(),
            Some(_) => {
                return Err(
                    "message.content.flatMap is not a function. (In 'message.content.flatMap((block) => block.type === \"toolCall\" ? [block.id] : [])', 'message.content.flatMap' is undefined)"
                        .to_string(),
                )
            }
        };
        let mut tool_call_ids: Vec<Value> = Vec::new();
        for block in &content {
            let btype = match block {
                Value::Null => {
                    return Err("null is not an object (evaluating 'block.type')".to_string())
                }
                Value::Object(_) => block.get("type"),
                _ => None,
            };
            if btype.and_then(Value::as_str) == Some("toolCall") {
                tool_call_ids.push(block.get("id").cloned().unwrap_or(Value::Null));
            }
        }
        let set_has = |v: Option<&Value>| -> bool {
            match v {
                None | Some(Value::Null) => false,
                Some(x) => tool_call_ids.iter().any(|id| js_strict_eq(Some(id), Some(x))),
            }
        };
        // const entryId = this._findPersistedMessageEntryId(message);
        let entry_id = self.find_persisted_message_entry_id(slot)?;
        // const index = messages.findIndex((m) => m === message ||
        //   (entryId !== undefined && this._entryIdsByMessage.get(m) === entryId));
        let mut index: i64 = -1;
        for i in 0..self.messages.len() {
            let identity = slot == Some(i);
            let by_entry = match &entry_id {
                Some(eid) => {
                    let mv = self.weakmap_get(Some(i));
                    matches!(&mv, Some(v) if js_strict_eq(v.as_ref(), Some(eid)))
                }
                None => false,
            };
            if identity || by_entry {
                index = i as i64;
                break;
            }
        }
        // for (const m of index < 0 ? [] : messages.slice(index + 1))
        let mut tool_results: Vec<(Option<usize>, Value)> = Vec::new();
        if index >= 0 {
            for i in (index as usize + 1)..self.messages.len() {
                let m = &self.messages[i];
                if m.is_null() {
                    return Err("null is not an object (evaluating 'm.role')".to_string());
                }
                let role = m.get("role").and_then(Value::as_str);
                if role == Some("assistant") {
                    break;
                }
                if role == Some("toolResult") && set_has(m.get("toolCallId")) {
                    tool_results.push((Some(i), m.clone()));
                }
            }
        }
        // const targets = [message, ...toolResults];
        let mut targets: Vec<(Option<usize>, Value)> = vec![(slot, message.clone())];
        targets.extend(tool_results);
        // const targetIds = targets.map((target) => this._findPersistedMessageEntryId(target));
        let mut target_ids: Vec<Option<Value>> = Vec::new();
        for (t_slot, _) in &targets {
            target_ids.push(self.find_persisted_message_entry_id(*t_slot)?);
        }
        // const unresolvedProjectedTarget = targets.some((target, index) =>
        //   targetIds[index] === undefined && this.agent.state.messages.includes(target));
        for (i, (_, _target)) in targets.iter().enumerate() {
            if target_ids[i].is_none() {
                let included = match targets[i].0 {
                    Some(s) => s < self.messages.len(),
                    None => false,
                };
                if included {
                    return Err(
                        "Cannot persist recovery omission because a projected message has no source entry"
                            .to_string(),
                    );
                }
            }
        }
        // for (const targetId of targetIds) { if (!targetId) continue;
        //   const editId = this.sessionManager.appendContextEdit(targetId, null);
        //   const entry = this.sessionManager.getEntry(editId);
        //   if (entry) this._emit({ type: "entry_appended", entry }); }
        for target_id in &target_ids {
            let truthy = target_id
                .as_ref()
                .map(js_semantics::js_truthy)
                .unwrap_or(false);
            if !truthy {
                continue;
            }
            let tid = target_id.clone().unwrap();
            let edit_id = self.sm.append_context_edit(Some(&tid), Some(&Value::Null))?;
            let entry = self.sm.get_entry(&json!(edit_id));
            if let Some(entry) = entry {
                self.q.emit(host, json!({"type": "entry_appended", "entry": entry}));
            }
        }
        // this._refreshFinalizedContext();
        host.session_refresh_context();
        Ok(())
    }

    const FIND_LAST_INDEX_NOT_A_FUNCTION: &str = "context.messages.findLastIndex is not a function. (In 'context.messages.findLastIndex((message) => message.role === \"assistant\")', 'context.messages.findLastIndex' is undefined)";

    /// `_installAgentRequestProjection()` — `agent.prepareRequest = closure`.
    pub fn install_request_projection(&mut self) {
        self.request_projection_installed = true;
    }

    /// Body `prepare()` (793-808) — projection + canonicalContext + previous
    /// scripted; return (previous, context ?? canonical, projection).
    fn prepare_once(
        &mut self,
        host: &mut dyn CompactionHost,
        request: &Value,
    ) -> Result<(Option<Value>, Value, Value), String> {
        // const projection = this.sessionManager.buildSessionProjection();
        let projection = self.sm.build_session_projection()?;
        let mut canonical = crate::session_tools::object_spread_value(request.get("context"));
        if let Value::Object(m) = &mut canonical {
            m.insert(
                "messages".into(),
                projection.get("messages").cloned().unwrap_or(Value::Null),
            );
            m.insert("tools".into(), Value::Array(host.agent_state_tools()));
        }
        let mut prev_req = crate::session_tools::object_spread_value(Some(request));
        if let Value::Object(m) = &mut prev_req {
            m.insert("context".into(), canonical.clone());
            if let Some(mo) = host.agent_state_model() {
                m.insert("model".into(), mo);
            }
            if let Some(tl) = host.agent_state_thinking_level() {
                m.insert("thinkingLevel".into(), tl);
            }
        }
        let previous = host.agent_previous_prepare_request(&prev_req)?;
        if let Some(e) = previous.error {
            return Err(e);
        }
        // context = previous?.context ?? canonicalContext (?? null/undefined).
        let context = match previous.value.as_ref().and_then(|p| p.get("context")) {
            None | Some(Value::Null) => canonical,
            Some(c) => c.clone(),
        };
        Ok((previous.value, context, projection))
    }

    pub fn prepare_request(
        &mut self,
        host: &mut dyn CompactionHost,
        request: Option<&Value>,
        signal: Option<&Value>,
    ) -> Result<Value, String> {
        if !self.request_projection_installed {
            return Err("prepareRequest is not installed".to_string());
        }
        let request = match request {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'request.context')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'request.context')".to_string())
            }
            Some(r) => r,
        };
        // const failed = this._failedResponse; this._failedResponse = undefined;
        let failed = self.failed_response.take();
        let (mut previous, mut context, projection) = self.prepare_once(host, request)?;
        // model = previous?.model ?? this.agent.state.model (?? null/undefined).
        let state_model = host.agent_state_model();
        let model = match previous.as_ref().and_then(|p| p.get("model")) {
            None | Some(Value::Null) => state_model,
            Some(m) => Some(m.clone()),
        };
        let state_tl = host.agent_state_thinking_level();
        let thinking_level = match previous.as_ref().and_then(|p| p.get("thinkingLevel")) {
            None | Some(Value::Null) => state_tl,
            Some(t) => Some(t.clone()),
        };
        let is_virtual = match &model {
            None => return Err("undefined is not an object (evaluating 'model.api')".to_string()),
            Some(m) => crate::session_boundary::is_virtual_model_value(m)?,
        };
        if !is_virtual {
            let mut out = crate::session_tools::object_spread_value(previous.as_ref());
            if let Value::Object(m) = &mut out {
                m.insert("context".into(), context);
                if let Some(mo) = model {
                    m.insert("model".into(), mo);
                }
                if let Some(tl) = thinking_level {
                    m.insert("thinkingLevel".into(), tl);
                }
            }
            return Ok(out);
        }
        let model_val = model.clone().unwrap();
        let items = match context.get("messages") {
            None | Some(Value::Null) => {
                return Err(
                    "undefined is not an object (evaluating 'context.messages.findLastIndex')"
                        .to_string(),
                )
            }
            Some(Value::Array(a)) => a.clone(),
            Some(_) => {
                return Err(Self::FIND_LAST_INDEX_NOT_A_FUNCTION.to_string());
            }
        };
        let mut last_response: i64 = -1;
        for (i, m) in items.iter().enumerate().rev() {
            if matches!(m, Value::Null) {
                return Err("null is not an object (evaluating 'message.role')".to_string());
            }
            if m.get("role").and_then(Value::as_str) == Some("assistant") {
                last_response = i as i64;
                break;
            }
        }
        let start = (last_response + 1).max(0) as usize;
        let mut user_turn = false;
        for m in items.iter().skip(start) {
            if matches!(m, Value::Null) {
                return Err("null is not an object (evaluating 'message.role')".to_string());
            }
            if m.get("role").and_then(Value::as_str) == Some("user") {
                user_turn = true;
                break;
            }
        }
        let branch = self.sm.get_branch();
        let provider = model_val.get("provider");
        let model_id = model_val.get("id");
        let state = crate::session_boundary::get_virtual_model_state(&branch, provider, model_id)?;
        let converted = crate::compaction_core::convert_to_llm_value(&items)?;
        let mut opts = Map::new();
        let reason = if failed.as_ref().map(js_semantics::js_truthy).unwrap_or(false) {
            "retry"
        } else if user_turn {
            "user"
        } else {
            "continuation"
        };
        opts.insert("reason".into(), json!(reason));
        if let Some(tl) = &thinking_level {
            opts.insert("thinkingLevel".into(), tl.clone());
        }
        if let Some(sig) = signal {
            opts.insert("signal".into(), sig.clone());
        }
        if failed.is_some() {
            opts.insert("failed".into(), failed.clone().unwrap());
        }
        if let Some(st) = &state {
            opts.insert("state".into(), st.clone());
        }
        let outcome = host.model_runtime_resolve_model(
            &model_val,
            &Value::Array(converted),
            &Value::Object(opts),
        )?;
        let route = outcome.value;
        let route_state = match &route {
            None => return Err("undefined is not an object (evaluating 'route.state')".to_string()),
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'route.state')".to_string())
            }
            Some(r) => r.get("state"),
        };
        if !matches!(route_state, None) {
            let state_changed = !crate::session_boundary::js_strict_eq_some(route_state, state.as_ref());
            if state_changed {
                let mut data = Map::new();
                if let Some(p) = model_val.get("provider") {
                    data.insert("provider".into(), p.clone());
                }
                if let Some(mi) = model_val.get("id") {
                    data.insert("modelId".into(), mi.clone());
                }
                if let Some(st) = route_state {
                    data.insert("state".into(), st.clone());
                }
                let id = self.sm.append_custom_entry(
                    Some(&json!(crate::session_boundary::VIRTUAL_MODEL_STATE_ENTRY)),
                    Some(&Value::Object(data)),
                )?;
                if let Some(entry) = self.sm.get_entry(&json!(id)) {
                    self.q.emit(
                        host,
                        json!({"type": "entry_appended", "entry": entry}),
                    );
                }
            }
        }
        let route_model = route.as_ref().and_then(|r| r.get("model"));
        if self.exceeds_compaction_threshold(host, route_model, Some(&projection))? {
            self.run_auto_compaction(host, Some(&json!("threshold")), Some(&json!(false)))?;
            // ({ previous, context } = await prepare());
            let (prev2, ctx2, _proj2) = self.prepare_once(host, request)?;
            previous = prev2;
            context = ctx2;
        }
        // return {...previous, context, model: route.model, thinkingLevel:
        // route.thinkingLevel} — route.model/thinkingLevel key undefined DROP.
        let mut out = crate::session_tools::object_spread_value(previous.as_ref());
        if let Value::Object(m) = &mut out {
            m.insert("context".into(), context);
            if let Some(r) = &route {
                if let Some(rm) = r.get("model") {
                    m.insert("model".into(), rm.clone());
                }
                if let Some(rt) = r.get("thinkingLevel") {
                    m.insert("thinkingLevel".into(), rt.clone());
                }
            }
        }
        Ok(out)
    }

    /// `_afterToolCall({toolCall, args, result, isError}, parentToolCallId?)`
    /// — hookResult merge + image normalization; undefined → wire null.
    #[allow(clippy::too_many_arguments)]
    pub fn after_tool_call(
        &mut self,
        host: &mut dyn CompactionHost,
        tool_call: Option<&Value>,
        args: Option<&Value>,
        result: Option<&Value>,
        is_error: Option<&Value>,
        parent_tool_call_id: Option<&Value>,
    ) -> Result<Value, String> {
        let tool_call = match tool_call {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'toolCall.name')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'toolCall.name')".to_string())
            }
            Some(t) => t,
        };
        let tool_name = tool_call.get("name");
        let tool_call_id = tool_call.get("id");
        let has_handlers = host.extension_has_handlers("tool_result");
        let hook_result = if has_handlers {
            let mut event = Map::new();
            event.insert("type".into(), json!("tool_result"));
            if let Some(n) = tool_name {
                event.insert("toolName".into(), n.clone());
            }
            if let Some(i) = tool_call_id {
                event.insert("toolCallId".into(), i.clone());
            }
            if let Some(p) = parent_tool_call_id {
                if js_semantics::js_truthy(p) {
                    event.insert("parentToolCallId".into(), p.clone());
                }
            }
            if let Some(a) = args {
                event.insert("input".into(), a.clone());
            }
            // result.content — result null/undefined → TypeError 'result.content'.
            let result = match result {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'result.content')".to_string(),
                    )
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'result.content')".to_string())
                }
                Some(r) => r,
            };
            if let Some(c) = result.get("content") {
                event.insert("content".into(), c.clone());
            }
            if let Some(d) = result.get("details") {
                event.insert("details".into(), d.clone());
            }
            // ...(result.structuredContent === undefined ? {} : {structuredContent})
            if let Some(sc) = result.get("structuredContent") {
                event.insert("structuredContent".into(), sc.clone());
            }
            if let Some(e) = is_error {
                event.insert("isError".into(), e.clone());
            }
            if let Some(u) = result.get("usage") {
                event.insert("usage".into(), u.clone());
            }
            let outcome = host.ext_emit_tool_result(&Value::Object(event))?;
            if let Some(e) = outcome.error {
                return Err(e);
            }
            outcome.value
        } else {
            None
        };
        let result_val = match result {
            None | Some(Value::Null) => match hook_result.as_ref() {
                Some(h) if h.get("content").is_some() => None,
                _ => {
                    return Err(
                        "undefined is not an object (evaluating 'result.content')".to_string(),
                    )
                }
            },
            Some(r) => Some(r),
        };
        let hook_content = hook_result.as_ref().and_then(|h| h.get("content"));
        let result_content = result_val.as_ref().and_then(|r| r.get("content"));
        // content = hookResult?.content ?? result.content ?? [] (?? nullish).
        let content = match hook_content {
            Some(c) if !matches!(c, Value::Null) => c.clone(),
            _ => match result_content {
                Some(c) if !matches!(c, Value::Null) => c.clone(),
                _ => json!([]),
            },
        };
        let resize_options = self
            .limits_model(host)
            .and_then(|m| m.get("inputLimits").cloned())
            .and_then(|il| il.get("images").cloned())
            .and_then(|im| im.get("resize").cloned());
        // normalizeToolResultImages(content, {autoResizeImages: getImageAuto
        // Resize(), ...(resizeOptions ? {resizeOptions} : {})}) — key
        // autoResizeImages undefined → DROP → normalize `?? true`.
        let mut norm_opts = Map::new();
        if let Some(ar) = host.settings_image_auto_resize() {
            norm_opts.insert("autoResizeImages".into(), ar);
        }
        if let Some(ro) = &resize_options {
            norm_opts.insert("resizeOptions".into(), ro.clone());
        }
        let outcome = crate::utils::tool_result_images::normalize_tool_result_images(
            &mut ToolImagesBridge { host },
            Some(&content),
            &Value::Object(norm_opts),
        )?;

        struct ToolImagesBridge<'a> {
            host: &'a mut dyn CompactionHost,
        }

        impl crate::utils::tool_result_images::ToolImagesHost for ToolImagesBridge<'_> {
            fn process_image(
                &mut self,
                bytes_len: usize,
                mime_type: Option<&Value>,
                options: &Value,
            ) -> Result<Option<Value>, String> {
                self.host.tool_images_process(bytes_len, mime_type, options)
            }
        }

        let normalized = match outcome {
            crate::utils::tool_result_images::NormalizeOutcome::Same => None,
            crate::utils::tool_result_images::NormalizeOutcome::Different(v) => Some(v),
        };
        if hook_result.is_none() && normalized.is_none() {
            return Ok(Value::Null);
        }
        let mut out = Map::new();
        out.insert(
            "content".into(),
            normalized.unwrap_or_else(|| content.clone()),
        );
        if let Some(h) = &hook_result {
            if let Some(d) = h.get("details") {
                out.insert("details".into(), d.clone());
            }
            if let Some(sc) = h.get("structuredContent") {
                out.insert("structuredContent".into(), sc.clone());
            }
        } else if let Some(r) = result_val.as_ref() {
            if let Some(sc) = r.get("structuredContent") {
                out.insert("structuredContent".into(), sc.clone());
            }
        }
        let is_err = hook_result
            .as_ref()
            .and_then(|h| h.get("isError"))
            .filter(|v| !matches!(v, Value::Null));
        match is_err.or(is_error) {
            Some(e) => {
                out.insert("isError".into(), e.clone());
            }
            None => {}
        }
        if let Some(h) = &hook_result {
            if let Some(u) = h.get("usage") {
                out.insert("usage".into(), u.clone());
            }
        }
        Ok(Value::Object(out))
    }

    pub fn exceeds_compaction_threshold(
        &mut self,
        host: &mut dyn CompactionHost,
        model: Option<&Value>,
        projection: Option<&Value>,
    ) -> Result<bool, String> {
        let model_val = model.cloned().unwrap_or(Value::Null);
        let cw = match &model_val {
            Value::Null => {
                let kind = if model.is_some() { "null" } else { "undefined" };
                return Err(format!(
                    "{kind} is not an object (evaluating 'model.contextWindow')"
                ));
            }
            v => v.get("contextWindow"),
        };
        let cw_num = cw.map(js_to_number_loose).unwrap_or(f64::NAN);
        if cw_num <= 0.0 {
            return Ok(false);
        }
        let branch = self.sm.get_branch();
        let est = crate::compaction_core::estimate_projected_context_tokens(projection, &branch)?;
        let this_model = host.agent_state_model();
        let settings = host.settings_compaction_settings(this_model.as_ref());
        crate::compaction_core::should_compact(&est.tokens, cw, settings.as_ref())
    }

    pub fn get_summarization_request_auth(
        &mut self,
        host: &mut dyn CompactionHost,
        selected_model: Option<&Value>,
        signal: Option<CompactionSignal>,
    ) -> Result<Value, String> {
        let wire = if signal.is_some() { Some(json!({})) } else { None };
        self.get_summarization_request_auth_raw(host, selected_model, signal, wire.as_ref())
    }

    pub fn get_summarization_request_auth_raw(
        &mut self,
        host: &mut dyn CompactionHost,
        selected_model: Option<&Value>,
        signal: Option<CompactionSignal>,
        signal_wire: Option<&Value>,
    ) -> Result<Value, String> {
        let selected = selected_model.cloned().unwrap_or(Value::Null);
        // const { model, thinkingLevel } = isVirtualModel(selectedModel)
        //   ? await this._modelRuntime.resolveModel(selectedModel,
        //       convertToLlm(this.messages), {...}) : { model: selectedModel,
        //       thinkingLevel: this.thinkingLevel };
        let (model, thinking_level): (Option<Value>, Option<Value>) = if is_virtual_model(&selected)
        {
            let messages = self.messages.clone();
            let converted = crate::compaction_core::convert_to_llm_value(&messages)?;
            let mut options = Map::new();
            options.insert("reason".into(), json!("direct"));
            if let Some(tl) = host.agent_state_thinking_level() {
                options.insert("thinkingLevel".into(), tl);
            }
            if let Some(w) = signal_wire {
                options.insert("signal".into(), w.clone());
            }
            let outcome = host.model_runtime_resolve_model(
                &selected,
                &Value::Array(converted),
                &Value::Object(options),
            )?;
            if outcome.aborted {
                self.mark_signal(signal);
            }
            if let Some(err) = &outcome.error {
                return Err(err.clone());
            }
            match outcome.value {
                None | Some(Value::Null) => {
                    return Err(
                        "Cannot destructure property 'model' from null or undefined value"
                            .to_string(),
                    )
                }
                Some(v) => (v.get("model").cloned(), v.get("thinkingLevel").cloned()),
            }
        } else {
            (selected_model.cloned(), host.agent_state_thinking_level())
        };
        let model_val = model.clone().unwrap_or(Value::Null);
        if host.agent_stream_is_simple() {
            let outcome = host.model_runtime_required_auth(&model_val)?;
            if outcome.aborted {
                self.mark_signal(signal);
            }
            if let Some(err) = &outcome.error {
                return Err(err.clone());
            }
            let mut out = Map::new();
            if let Some(r) = outcome.value {
                if let Some(map) = r.as_object() {
                    for (k, v) in map {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
            if let Some(tl) = &thinking_level {
                out.insert("thinkingLevel".into(), tl.clone());
            }
            return Ok(Value::Object(out));
        }
        let options = match signal_wire {
            Some(w) => json!({"signal": w}),
            None => json!({}),
        };
        let outcome = host.model_runtime_get_auth(&model_val, &options)?;
        if outcome.aborted {
            self.mark_signal(signal);
        }
        if let Some(err) = &outcome.error {
            if self.signal_aborted_ext(signal, signal_wire) {
                return Err(err.clone());
            }
            return Ok(Self::auth_fallback(&model, &thinking_level));
        }
        let result = outcome.value;
        // if (!result) return { model, thinkingLevel }; — TRUTHINESS.
        let result_truthy = result
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if !result_truthy {
            return Ok(Self::auth_fallback(&model, &thinking_level));
        }
        let result_val = result.unwrap();
        let body: Result<Value, String> = (|| -> Result<Value, String> {
            // const requestModel = result.auth.baseUrl
            //   ? { ...model, baseUrl: result.auth.baseUrl } : model;
            let auth = match &result_val {
                v if v.is_object() => v.get("auth").cloned(),
                _ => None,
            };
            let auth = match auth {
                None => Err(
                    "undefined is not an object (evaluating 'result.auth.baseUrl')".to_string(),
                ),
                Some(Value::Null) => Err(
                    "null is not an object (evaluating 'result.auth.baseUrl')".to_string(),
                ),
                Some(a) => Ok(a),
            }?;
            let base_url = auth.get("baseUrl").cloned();
            let request_model = match &base_url {
                Some(b) if js_semantics::js_truthy(b) => {
                    let mut m = match &model_val {
                        Value::Object(map) => map.clone(),
                        _ => Map::new(),
                    };
                    m.insert("baseUrl".into(), b.clone());
                    Value::Object(m)
                }
                _ => model_val.clone(),
            };
            // return { model: requestModel, apiKey: result.auth.apiKey,
            //   headers: withoutDeletedHeaders(result.auth.headers), env: result.env,
            //   thinkingLevel };
            let mut out = Map::new();
            out.insert("model".into(), request_model);
            if let Some(k) = auth.get("apiKey") {
                out.insert("apiKey".into(), k.clone());
            }
            if let Some(h) = auth.get("headers") {
                if js_semantics::js_truthy(h) {
                    let entries: Map<String, Value> = match h {
                        Value::Object(o) => {
                            o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                        }
                        Value::Array(a) => a
                            .iter()
                            .enumerate()
                            .map(|(i, v)| (i.to_string(), v.clone()))
                            .collect(),
                        Value::String(s) => js_semantics::utf16_units(s)
                            .into_iter()
                            .enumerate()
                            .map(|(i, u)| {
                                (i.to_string(), crate::agent_session::js_code_unit_value(u))
                            })
                            .collect(),
                        _ => Map::new(),
                    };
                    if let Some(clean) =
                        crate::agent_session::without_deleted_headers(Some(&entries))
                    {
                        out.insert("headers".into(), Value::Object(clean));
                    }
                }
            }
            if let Some(e) = result_val.get("env") {
                out.insert("env".into(), e.clone());
            }
            if let Some(tl) = &thinking_level {
                out.insert("thinkingLevel".into(), tl.clone());
            }
            Ok(Value::Object(out))
        })();
        match body {
            Ok(v) => Ok(v),
            Err(msg) => {
                if self.signal_aborted_ext(signal, signal_wire) {
                    return Err(msg);
                }
                Ok(Self::auth_fallback(&model, &thinking_level))
            }
        }
    }

    fn auth_fallback(model: &Option<Value>, thinking_level: &Option<Value>) -> Value {
        let mut out = Map::new();
        if let Some(m) = model {
            out.insert("model".into(), m.clone());
        }
        if let Some(tl) = thinking_level {
            out.insert("thinkingLevel".into(), tl.clone());
        }
        Value::Object(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_default_compaction(
        &mut self,
        host: &mut dyn CompactionHost,
        preparation: &Value,
        model: Option<&Value>,
        custom_instructions: Option<&Value>,
        signal: Option<CompactionSignal>,
        reason: &str,
    ) -> Result<Value, String> {
        let request = self.get_summarization_request_auth(host, model, signal)?;
        let retry = host.settings_retry_settings_raw();
        let source = json!({"source": "compaction", "reason": reason});
        let signal_aborted = self.signal_aborted(signal);
        let AgentSessionCompact { q, .. } = self;
        let mut adapter = SessionSummarizeHost { q, host, source, signal_aborted };
        let model_val = request.get("model").cloned().unwrap_or(Value::Null);
        crate::compaction_core::compact(
            &mut adapter,
            preparation,
            &model_val,
            request.get("apiKey"),
            request.get("headers"),
            custom_instructions,
            request.get("thinkingLevel"),
            request.get("env"),
            retry.as_ref(),
            None,
        )
    }

    pub fn run_auto_default(
        &mut self,
        host: &mut dyn CompactionHost,
        preparation: &Value,
        model: &Value,
        reason: Option<&Value>,
    ) -> Result<Value, String> {
        let request = self.get_summarization_request_auth(host, Some(model), Some(CompactionSignal::Auto))?;
        let retry = host.settings_retry_settings_raw();
        let mut source = Map::new();
        source.insert("source".into(), json!("compaction"));
        if let Some(r) = reason {
            source.insert("reason".into(), r.clone());
        }
        let signal_aborted = self.signal_aborted(Some(CompactionSignal::Auto));
        let AgentSessionCompact { q, .. } = self;
        let mut adapter = SessionSummarizeHost {
            q,
            host,
            source: Value::Object(source),
            signal_aborted,
        };
        let model_val = request.get("model").cloned().unwrap_or(Value::Null);
        crate::compaction_core::compact(
            &mut adapter,
            preparation,
            &model_val,
            request.get("apiKey"),
            request.get("headers"),
            None,
            request.get("thinkingLevel"),
            request.get("env"),
            retry.as_ref(),
            None,
        )
    }

    pub fn compact_before_next_assistant_response(
        &mut self,
        host: &mut dyn CompactionHost,
        context: &Value,
    ) -> Result<Value, String> {
        let projection = self.sm.build_session_projection()?;
        let model = host.agent_state_model();
        // if (!model || isVirtualModel(model) || !this._exceedsCompactionThreshold(model, projection))
        let mut need_compact = false;
        match &model {
            None => {}
            Some(m) => {
                if !is_virtual_model(m) {
                    let exceeds = self.exceeds_compaction_threshold(host, Some(m), Some(&projection))?;
                    need_compact = exceeds;
                }
            }
        }
        if !need_compact {
            let messages = projection.get("messages").cloned().unwrap_or(Value::Null);
            return Ok(js_spread_assign(context, "messages", messages));
        }
        self.run_auto_compaction(host, Some(&json!("threshold")), Some(&json!(false)))?;
        let projection = self.sm.build_session_projection()?;
        let messages = projection.get("messages").cloned().unwrap_or(Value::Null);
        Ok(js_spread_assign(context, "messages", messages))
    }

    pub fn check_compaction(
        &mut self,
        host: &mut dyn CompactionHost,
        slot: Option<usize>,
        assistant_message: Option<&Value>,
        skip_aborted_check: &Value,
    ) -> Result<bool, String> {
        let this_model = host.agent_state_model();
        let settings = host.settings_compaction_settings(this_model.as_ref());
        let enabled = match &settings {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'settings.enabled')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'settings.enabled')".to_string())
            }
            Some(s) => s.get("enabled").map(js_semantics::js_truthy).unwrap_or(false),
        };
        if !enabled {
            return Ok(false);
        }
        let assistant_message = match assistant_message {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'assistantMessage.stopReason')"
                        .to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'assistantMessage.stopReason')"
                        .to_string(),
                )
            }
            Some(m) => m,
        };
        let aborted = assistant_message.get("stopReason").and_then(Value::as_str) == Some("aborted");
        if aborted && js_semantics::js_truthy(skip_aborted_check) {
            return Ok(false);
        }
        // const messageModel = this._modelForMessage(assistantMessage);
        let message_model = {
            let h: &mut dyn EventHost = host;
            self.q.model_for_message(h, assistant_message)?
        };
        let same_model = message_model.is_some();
        let context_window = {
            let base = match &message_model {
                Some(m) => Some(m.clone()),
                None => this_model.clone(),
            };
            let raw = match &base {
                None => Value::Null,
                Some(v) if v.is_null() => Value::Null,
                Some(v) => v.get("contextWindow").cloned().unwrap_or(Value::Null),
            };
            match raw {
                Value::Null => json!(0), // undefined/null → ?? 0
                other => other,
            }
        };
        // const compactionEntry = getLatestCompactionEntry(this.sessionManager.getBranch());
        let branch = self.sm.get_branch();
        let compaction_entry =
            crate::session_projection::get_latest_compaction_entry(&branch);
        // const assistantIsFromBeforeCompaction = compactionEntry !== null &&
        //   assistantMessage.timestamp <= new Date(compactionEntry.timestamp).getTime();
        if let Some(ce) = &compaction_entry {
            let ts = match assistant_message {
                Value::Null => {
                    return Err(
                        "null is not an object (evaluating 'assistantMessage.timestamp')"
                            .to_string(),
                    )
                }
                v => v.get("timestamp").cloned().unwrap_or(Value::Null),
            };
            let entry_ts = ce.get("timestamp").cloned();
            let t = js_date_get_time(entry_ts.as_ref());
            if js_to_number_loose(&ts) <= t {
                return Ok(false);
            }
        }
        // Automatic cases 1 and 2: context overflow.
        let current_projection = self.sm.build_session_projection()?;
        // const assistantEntryId = this._findPersistedMessageEntryId(assistantMessage);
        let assistant_entry_id = self.find_persisted_message_entry_id(slot)?;
        // const assistantIsProjected = assistantEntryId === undefined ||
        //   currentProjection.entries.some((entry) => entry.sourceEntry.id ===
        //   assistantEntryId && entry.messages.some((message) => message.role === "assistant"));
        let proj_entries = current_projection
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut assistant_is_projected = assistant_entry_id.is_none();
        if !assistant_is_projected {
            for entry in &proj_entries {
                let source = match entry {
                    Value::Null => {
                        return Err(
                            "null is not an object (evaluating 'entry.sourceEntry.id')"
                                .to_string(),
                        )
                    }
                    v => match v.get("sourceEntry") {
                        None | Some(Value::Null) => {
                            let kind = if v.get("sourceEntry").is_some() { "null" } else { "undefined" };
                            return Err(format!(
                                "{kind} is not an object (evaluating 'entry.sourceEntry.id')"
                            ));
                        }
                        Some(s) => s,
                    },
                };
                if !js_strict_eq(source.get("id"), assistant_entry_id.as_ref()) {
                    continue;
                }
                let msgs = match entry.get("messages") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.messages.some')".to_string(),
                        )
                    }
                    Some(_) => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.messages.some')"
                                .to_string(),
                        )
                    }
                    None => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.messages.some')"
                                .to_string(),
                        )
                    }
                };
                for m in &msgs {
                    if m.is_null() {
                        return Err("null is not an object (evaluating 'message.role')".to_string());
                    }
                    if m.get("role").and_then(Value::as_str) == Some("assistant") {
                        assistant_is_projected = true;
                        break;
                    }
                }
                if assistant_is_projected {
                    break;
                }
            }
        }
        let branch = self.sm.get_branch();
        let entry_id_truthy = assistant_entry_id
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        let mut assistant_index: i64 = -1;
        if entry_id_truthy {
            for (i, entry) in branch.iter().enumerate() {
                if entry.is_null() {
                    return Err("null is not an object (evaluating 'entry.id')".to_string());
                }
                if js_strict_eq(entry.get("id"), assistant_entry_id.as_ref()) {
                    assistant_index = i as i64;
                    break;
                }
            }
        }
        let entries_after: Vec<Value> = if assistant_index >= 0 {
            branch[(assistant_index as usize + 1)..].to_vec()
        } else {
            Vec::new()
        };
        // const hasPostAssistantContextEdit = entriesAfterAssistant.some(
        //   (entry) => entry.type === "context_edit");
        let mut has_post_edit = false;
        for entry in &entries_after {
            if entry.is_null() {
                return Err("null is not an object (evaluating 'entry.type')".to_string());
            }
            if entry.get("type").and_then(Value::as_str) == Some("context_edit") {
                has_post_edit = true;
                break;
            }
        }
        // const latestAssistantEdit = entriesAfterAssistant.filter((entry) =>
        //   entry.type === "context_edit" && entry.targetId === assistantEntryId).at(-1);
        let mut latest_assistant_edit: Option<Value> = None;
        for entry in &entries_after {
            if entry.is_null() {
                return Err("null is not an object (evaluating 'entry.type')".to_string());
            }
            if entry.get("type").and_then(Value::as_str) == Some("context_edit")
                && js_strict_eq(entry.get("targetId"), assistant_entry_id.as_ref())
            {
                latest_assistant_edit = Some(entry.clone());
            }
        }
        // const assistantRetainedForExplicitRecovery = assistantEntryId === undefined ||
        //   (!entriesAfterAssistant.some((entry) => entry.type === "compaction") &&
        //    latestAssistantEdit?.replacement !== null);
        let assistant_retained = match &assistant_entry_id {
            None => true,
            Some(_) => {
                let mut has_compaction_after = false;
                for entry in &entries_after {
                    if entry.is_null() {
                        return Err("null is not an object (evaluating 'entry.type')".to_string());
                    }
                    if entry.get("type").and_then(Value::as_str) == Some("compaction") {
                        has_compaction_after = true;
                        break;
                    }
                }
                let replacement_not_null = match &latest_assistant_edit {
                    None => true, // undefined?.replacement = undefined !== null
                    Some(e) => !js_strict_eq(e.get("replacement"), Some(&Value::Null)),
                };
                !has_compaction_after && replacement_not_null
            }
        };
        let assistant_usage_matches_projection = assistant_is_projected && !has_post_edit;
        // const explicitOverflow = assistantMessage.stopReason === "error" &&
        //   isContextOverflow(assistantMessage); — 1-arg (contextWindow undefined).
        let stop_reason = if assistant_message.is_null() {
            return Err(
                "null is not an object (evaluating 'assistantMessage.stopReason')".to_string(),
            );
        } else {
            assistant_message.get("stopReason").cloned().unwrap_or(Value::Null)
        };
        let explicit_overflow = stop_reason.as_str() == Some("error")
            && is_context_overflow(assistant_message, f64::NAN)?;
        // const contextOverflow = sameModel && ((explicitOverflow &&
        //   assistantRetainedForExplicitRecovery) || (assistantUsageMatchesProjection &&
        //   isContextOverflow(assistantMessage, contextWindow)));
        let context_overflow = same_model
            && ((explicit_overflow && assistant_retained)
                || (assistant_usage_matches_projection
                    && is_context_overflow(
                        assistant_message,
                        js_to_number_loose(&context_window),
                    )?));
        // const recoverableLength = sameModel && assistantIsProjected &&
        //   isRecoverableLength(assistantMessage, messageModel.maxTokens);
        let recoverable_length = if same_model && assistant_is_projected {
            let mm = message_model.as_ref().unwrap();
            if mm.is_null() {
                return Err(
                    "null is not an object (evaluating 'messageModel.maxTokens')".to_string(),
                );
            }
            let desired = mm.get("maxTokens").cloned().unwrap_or(Value::Null);
            crate::compaction_core::is_recoverable_length(assistant_message, &desired)?
        } else {
            false
        };
        if context_overflow || recoverable_length {
            // const willRetry = assistantMessage.stopReason !== "stop";
            let will_retry = stop_reason.as_str() != Some("stop");
            if !will_retry {
                return self
                    .run_auto_compaction(host, Some(&json!("overflow")), Some(&json!(false)));
            }
            if self.q.overflow_recovery_attempted {
                let error_message = if context_overflow {
                    "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model."
                } else {
                    "Truncated response recovery failed after one compact-and-retry attempt."
                };
                let mut obj = Map::new();
                obj.insert("type".into(), json!("compaction_end"));
                obj.insert("reason".into(), json!("overflow"));
                // result: undefined → key DROP; aborted:false; willRetry:false.
                obj.insert("aborted".into(), json!(false));
                obj.insert("willRetry".into(), json!(false));
                obj.insert("errorMessage".into(), json!(error_message));
                self.q.emit(host, Value::Object(obj));
                let mut ev = Map::new();
                ev.insert("reason".into(), json!("overflow"));
                ev.insert("errorMessage".into(), json!(error_message));
                ev.insert("aborted".into(), json!(false));
                ev.insert("willRetry".into(), json!(false));
                ev.insert("fromExtension".into(), json!(false));
                {
                    let h: &mut dyn EventHost = host;
                    self.q.emit_session_compact_failed(h, &Value::Object(ev))?;
                }
                return Ok(false);
            }
            // Persistently omit the selected final attempt before recovery.
            self.q.overflow_recovery_attempted = true;
            self.omit_recovery_attempt(host, slot, Some(assistant_message))?;
            let retry = self.run_auto_compaction(host, Some(&json!("overflow")), Some(&json!(will_retry)))?;
            if retry {
                self.failed_response = Some(assistant_message.clone());
            }
            return Ok(retry);
        }
        // Case 3: threshold compaction without retry.
        // const hasContextEdits = projection.entries.some((entry) =>
        //   entry.sourceEntry.type === "context_edit");
        let mut has_context_edits = false;
        for entry in &proj_entries {
            if entry.is_null() {
                return Err(
                    "null is not an object (evaluating 'entry.sourceEntry.type')".to_string(),
                );
            }
            let source = match entry.get("sourceEntry") {
                None | Some(Value::Null) => {
                    let kind = if entry.get("sourceEntry").is_some() { "null" } else { "undefined" };
                    return Err(format!(
                        "{kind} is not an object (evaluating 'entry.sourceEntry.type')"
                    ));
                }
                Some(s) => s,
            };
            if source.get("type").and_then(Value::as_str) == Some("context_edit") {
                has_context_edits = true;
                break;
            }
        }
        // const directContextTokens = assistantMessage.usage
        //   ? calculateContextTokens(assistantMessage.usage) : 0;
        let direct_context_tokens: Value = {
            let usage = match assistant_message.get("usage") {
                None | Some(Value::Null) => Value::Null, // falsy → 0
                Some(u) if !js_semantics::js_truthy(u) => Value::Null,
                Some(u) => crate::compaction_core::calculate_context_tokens(Some(u))?,
            };
            if usage.is_null() {
                json!(0)
            } else {
                usage
            }
        };
        let context_tokens: Value;
        if has_context_edits {
            context_tokens =
                crate::compaction_core::estimate_projected_context_tokens(
                    Some(&current_projection),
                    &branch,
                )?
                .tokens;
        } else if stop_reason.as_str() == Some("error")
            || js_strict_eq(Some(&direct_context_tokens), Some(&json!(0)))
        {
            // const estimate = estimateContextTokens(this.agent.state.messages);
            let estimate = crate::compaction_core::estimate_context_tokens(&self.messages)?;
            // if (estimate.lastUsageIndex !== null) { … }
            if let Some(last_usage_index) = estimate.last_usage_index {
                let idx_usize = if last_usage_index.fract() == 0.0 && last_usage_index >= 0.0
                    && last_usage_index < self.messages.len() as f64
                {
                    Some(last_usage_index as usize)
                } else {
                    None
                };
                let usage_msg = idx_usize
                    .and_then(|i| self.messages.get(i))
                    .cloned()
                    .unwrap_or(Value::Null);
                if usage_msg.is_null() {
                    return Err("null is not an object (evaluating 'usageMsg.role')".to_string());
                }
                if let Some(ce) = &compaction_entry {
                    if usage_msg.get("role").and_then(Value::as_str) == Some("assistant") {
                        let msg_ts = usage_msg.get("timestamp").cloned().unwrap_or(Value::Null);
                        let entry_ts = ce.get("timestamp").cloned();
                        let t = js_date_get_time(entry_ts.as_ref());
                        if js_to_number_loose(&msg_ts) <= t {
                            return Ok(false);
                        }
                    }
                }
            }
            context_tokens = estimate.tokens;
        } else {
            context_tokens = direct_context_tokens;
        }
        if crate::compaction_core::should_compact(
            &context_tokens,
            Some(&context_window),
            settings.as_ref(),
        )? {
            return self.run_auto_compaction(host, Some(&json!("threshold")), Some(&json!(false)));
        }
        Ok(false)
    }

    pub fn run_auto_compaction(
        &mut self,
        host: &mut dyn CompactionHost,
        reason: Option<&Value>,
        will_retry: Option<&Value>,
    ) -> Result<bool, String> {
        // const model = this.model;
        let model = host.agent_state_model();
        let settings = host.settings_compaction_settings(model.as_ref());
        let mut started = false;
        let mut controller_created = false;
        let mut from_extension = false;
        let mut cancelled_by_extension = false;
        let mut extension_compaction: Option<Value> = None;
        let result = (|| -> Result<Value, String> {
            // if (!model) return false;
            if model.is_none() {
                return Ok(json!(false));
            }
            let model_val = model.clone().unwrap();
            let path_entries = self.sm.get_branch();
            // const preparation = prepareCompaction(pathEntries, settings);
            let preparation =
                crate::compaction_core::prepare_compaction(&path_entries, settings.as_ref())?;
            let Some(preparation) = preparation else {
                return Ok(json!(false));
            };
            // abortController = new AbortController(); started = true;
            controller_created = true;
            self.auto_compaction_active = true;
            self.auto_compaction_aborted = false;
            started = true;
            // this._emit({ type: "compaction_start", reason }); — reason
            // undefined → key DROP.
            let mut start_ev = Map::new();
            start_ev.insert("type".into(), json!("compaction_start"));
            if let Some(r) = reason {
                start_ev.insert("reason".into(), r.clone());
            }
            self.q.emit(host, Value::Object(start_ev));
            if host.extension_has_handlers("session_before_compact") {
                let mut ev = Map::new();
                ev.insert("type".into(), json!("session_before_compact"));
                ev.insert("preparation".into(), preparation_for_event(&preparation));
                ev.insert("branchEntries".into(), Value::Array(path_entries.clone()));
                if let Some(r) = reason {
                    ev.insert("reason".into(), r.clone());
                }
                if let Some(w) = will_retry {
                    ev.insert("willRetry".into(), w.clone());
                }
                ev.insert("signal".into(), json!({}));
                let outcome = host.extension_emit_result(&Value::Object(ev))?;
                if outcome.aborted {
                    self.mark_signal(Some(CompactionSignal::Auto));
                }
                if let Some(err) = &outcome.error {
                    return Err(err.clone());
                }
                if let Some(v) = outcome.value {
                    // result?.cancel — truthiness.
                    let cancel = v.get("cancel").map(js_semantics::js_truthy).unwrap_or(false);
                    if cancel {
                        cancelled_by_extension = true;
                        return Err("Compaction cancelled".to_string());
                    }
                    // result?.compaction — truthiness.
                    let comp = v.get("compaction").map(js_semantics::js_truthy).unwrap_or(false);
                    if comp {
                        extension_compaction = v.get("compaction").cloned();
                        from_extension = true;
                    }
                }
            }
            if self.auto_compaction_aborted {
                return Err("The operation was aborted.".to_string());
            }
            let (summary, first_kept, tokens_before, usage, details) = match &extension_compaction {
                Some(ec) => (
                    ec.get("summary").cloned(),
                    ec.get("firstKeptEntryId").cloned(),
                    ec.get("tokensBefore").cloned(),
                    ec.get("usage").cloned(),
                    ec.get("details").cloned(),
                ),
                None => {
                    let r = self.run_auto_default(host, &preparation, &model_val, reason)?;
                    (
                        r.get("summary").cloned(),
                        r.get("firstKeptEntryId").cloned(),
                        r.get("tokensBefore").cloned(),
                        r.get("usage").cloned(),
                        r.get("details").cloned(),
                    )
                }
            };
            if self.auto_compaction_aborted {
                return Err("The operation was aborted.".to_string());
            }
            // this.sessionManager.appendCompaction(summary, firstKeptEntryId,
            //   tokensBefore, details, fromExtension, usage);
            self.sm.append_compaction(
                summary.as_ref(),
                first_kept.as_ref(),
                tokens_before.as_ref(),
                details.as_ref(),
                Some(&json!(from_extension)),
                usage.as_ref(),
            )?;
            let new_entries = self.sm.get_entries()?;
            host.session_refresh_context();
            let projection = self.sm.build_session_projection()?;
            let estimated_tokens_after =
                estimate_messages_tokens(projection.get("messages"))?;
            // const savedCompactionEntry = newEntries.find((e) =>
            //   e.type === "compaction" && e.summary === summary);
            let mut saved_compaction_entry: Option<Value> = None;
            for e in &new_entries {
                if e.is_null() {
                    return Err("null is not an object (evaluating 'e.type')".to_string());
                }
                if e.get("type").and_then(Value::as_str) == Some("compaction")
                    && js_strict_eq(e.get("summary"), summary.as_ref())
                {
                    saved_compaction_entry = Some(e.clone());
                    break;
                }
            }
            // if (this._extensionRunner && savedCompactionEntry) { … }
            if let Some(ce) = &saved_compaction_entry {
                let mut ev = Map::new();
                ev.insert("type".into(), json!("session_compact"));
                ev.insert("compactionEntry".into(), ce.clone());
                ev.insert("fromExtension".into(), json!(from_extension));
                if let Some(r) = reason {
                    ev.insert("reason".into(), r.clone());
                }
                if let Some(w) = will_retry {
                    ev.insert("willRetry".into(), w.clone());
                }
                let outcome = host.extension_emit_result(&Value::Object(ev))?;
                if outcome.aborted {
                    self.mark_signal(Some(CompactionSignal::Auto));
                }
            }
            // const result = { summary, firstKeptEntryId, tokensBefore,
            //   estimatedTokensAfter, usage, details }; — key undefined DROP.
            let mut result_obj = Map::new();
            if let Some(v) = &summary {
                result_obj.insert("summary".into(), v.clone());
            }
            if let Some(v) = &first_kept {
                result_obj.insert("firstKeptEntryId".into(), v.clone());
            }
            if let Some(v) = &tokens_before {
                result_obj.insert("tokensBefore".into(), v.clone());
            }
            result_obj.insert("estimatedTokensAfter".into(), estimated_tokens_after);
            if let Some(v) = &usage {
                result_obj.insert("usage".into(), v.clone());
            }
            if let Some(v) = &details {
                result_obj.insert("details".into(), v.clone());
            }
            let mut end_ev = Map::new();
            end_ev.insert("type".into(), json!("compaction_end"));
            if let Some(r) = reason {
                end_ev.insert("reason".into(), r.clone());
            }
            end_ev.insert("result".into(), Value::Object(result_obj));
            end_ev.insert("aborted".into(), json!(false));
            if let Some(w) = will_retry {
                end_ev.insert("willRetry".into(), w.clone());
            }
            self.q.emit(host, Value::Object(end_ev));
            // if (willRetry) return true;
            if will_retry.map(js_semantics::js_truthy).unwrap_or(false) {
                return Ok(json!(true));
            }
            // return this.agent.hasQueuedMessages();
            Ok(json!(host.agent_has_queued_messages()))
        })();
        // catch — `const message = error instanceof Error ? error.message : …`
        let outcome = match result {
            Ok(v) => Ok(v.as_bool().unwrap_or(false)),
            Err(message) => {
                let aborted = (controller_created && self.auto_compaction_aborted)
                    || cancelled_by_extension;
                if started {
                    let error_message = if aborted {
                        None
                    } else if reason.and_then(Value::as_str) == Some("overflow") {
                        Some(format!("Context overflow recovery failed: {message}"))
                    } else {
                        Some(format!("Auto-compaction failed: {message}"))
                    };
                    let mut obj = Map::new();
                    obj.insert("type".into(), json!("compaction_end"));
                    if let Some(r) = reason {
                        obj.insert("reason".into(), r.clone());
                    }
                    // result: undefined → key DROP.
                    obj.insert("aborted".into(), json!(aborted));
                    obj.insert("willRetry".into(), json!(false));
                    if let Some(m) = &error_message {
                        obj.insert("errorMessage".into(), json!(m));
                    }
                    self.q.emit(host, Value::Object(obj));
                    let mut ev = Map::new();
                    if let Some(r) = reason {
                        ev.insert("reason".into(), r.clone());
                    }
                    if let Some(m) = &error_message {
                        ev.insert("errorMessage".into(), json!(m));
                    }
                    ev.insert("aborted".into(), json!(aborted));
                    ev.insert("willRetry".into(), json!(false));
                    ev.insert("fromExtension".into(), json!(from_extension));
                    {
                        let h: &mut dyn EventHost = host;
                        self.q.emit_session_compact_failed(h, &Value::Object(ev))?;
                    }
                }
                Ok(false)
            }
        };
        // finally { if (this._autoCompactionAbortController === abortController) … }
        if controller_created {
            self.auto_compaction_active = false;
        }
        self.q.resolve_idle_wait_if_idle();
        outcome
    }

    /// `_clearManualCompactionState()` (2808-2811).
    fn clear_manual_compaction_state(&mut self, _host: &mut dyn CompactionHost) {
        self.manual_compaction_active = false;
        self.q.resolve_idle_wait_if_idle();
    }

    pub fn compact(
        &mut self,
        host: &mut dyn CompactionHost,
        custom_instructions: Option<&Value>,
    ) -> Result<Value, String> {
        self.cancelled_by_extension = false;
        self.abort_session(host);
        // this._compactionAbortController = new AbortController();
        self.manual_compaction_active = true;
        self.manual_compaction_aborted = false;
        self.q.emit(host, json!({"type": "compaction_start", "reason": "manual"}));
        let inner = self.compact_inner(host, custom_instructions);
        let outcome = match inner {
            Ok(r) => Ok(r),
            Err((message, from_extension)) => {
                // const aborted = this._compactionAbortController.signal.aborted
                //   || cancelledByExtension;
                let aborted = self.manual_compaction_aborted || self.cancelled_by_extension;
                let error_message = if aborted {
                    None
                } else {
                    Some(format!("Compaction failed: {message}"))
                };
                self.clear_manual_compaction_state(host);
                let mut obj = Map::new();
                obj.insert("type".into(), json!("compaction_end"));
                obj.insert("reason".into(), json!("manual"));
                // result: undefined → key DROP.
                obj.insert("aborted".into(), json!(aborted));
                obj.insert("willRetry".into(), json!(false));
                if let Some(m) = &error_message {
                    obj.insert("errorMessage".into(), json!(m));
                }
                self.q.emit(host, Value::Object(obj));
                let mut ev = Map::new();
                ev.insert("reason".into(), json!("manual"));
                if let Some(m) = &error_message {
                    ev.insert("errorMessage".into(), json!(m));
                }
                ev.insert("aborted".into(), json!(aborted));
                ev.insert("willRetry".into(), json!(false));
                ev.insert("fromExtension".into(), json!(from_extension));
                {
                    let h: &mut dyn EventHost = host;
                    self.q.emit_session_compact_failed(h, &Value::Object(ev))?;
                }
                self.clear_manual_compaction_state(host);
                Err(message)
            }
        };
        if outcome.is_ok() {
            self.clear_manual_compaction_state(host);
        }
        outcome
    }

    fn compact_inner(
        &mut self,
        host: &mut dyn CompactionHost,
        custom_instructions: Option<&Value>,
    ) -> Result<Value, (String, bool)> {
        let wrap = |r: Result<Option<Value>, String>| r.map_err(|e| (e, false));
        let model = host.agent_state_model();
        // if (!model) throw new Error(formatNoModelSelectedMessage());
        let Some(model_val) = model else {
            let login = host.provider_login_help();
            return Err((
                format!("No model selected.\n\n{login}\n\nThen use /model to select a model."),
                false,
            ));
        };
        let settings = host.settings_compaction_settings(Some(&model_val));
        let path_entries = self.sm.get_branch();
        // const preparation = prepareCompaction(pathEntries, settings);
        let preparation = match wrap(crate::compaction_core::prepare_compaction(
            &path_entries,
            settings.as_ref(),
        ))? {
            Some(p) => p,
            None => {
                // Check why we can't compact
                let last_is_compaction = path_entries
                    .last()
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    == Some("compaction");
                if last_is_compaction {
                    return Err(("Already compacted".to_string(), false));
                }
                return Err(("Nothing to compact (session too small)".to_string(), false));
            }
        };
        // if (this._extensionRunner.hasHandlers("session_before_compact")) { … }
        let mut extension_compaction: Option<Value> = None;
        let mut from_extension = false;
        if host.extension_has_handlers("session_before_compact") {
            let mut ev = Map::new();
            ev.insert("type".into(), json!("session_before_compact"));
            ev.insert("preparation".into(), preparation_for_event(&preparation));
            ev.insert("branchEntries".into(), Value::Array(path_entries.clone()));
            if let Some(ci) = custom_instructions {
                ev.insert("customInstructions".into(), ci.clone());
            }
            ev.insert("reason".into(), json!("manual"));
            ev.insert("willRetry".into(), json!(false));
            ev.insert("signal".into(), json!({}));
            let outcome = host
                .extension_emit_result(&Value::Object(ev))
                .map_err(|e| (e, false))?;
            if outcome.aborted {
                self.mark_signal(Some(CompactionSignal::Manual));
            }
            if let Some(err) = &outcome.error {
                return Err((err.clone(), from_extension));
            }
            if let Some(v) = outcome.value {
                let cancel = v.get("cancel").map(js_semantics::js_truthy).unwrap_or(false);
                if cancel {
                    self.cancelled_by_extension = true;
                    return Err(("Compaction cancelled".to_string(), from_extension));
                }
                let comp = v
                    .get("compaction")
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false);
                if comp {
                    extension_compaction = v.get("compaction").cloned();
                    from_extension = true;
                }
            }
        }
        let (summary, first_kept, tokens_before, usage, details) = match &extension_compaction {
            Some(ec) => (
                ec.get("summary").cloned(),
                ec.get("firstKeptEntryId").cloned(),
                ec.get("tokensBefore").cloned(),
                ec.get("usage").cloned(),
                ec.get("details").cloned(),
            ),
            None => {
                let r = self
                    .run_default_compaction(
                        host,
                        &preparation,
                        Some(&model_val),
                        custom_instructions,
                        Some(CompactionSignal::Manual),
                        "manual",
                    )
                    .map_err(|e| (e, from_extension))?;
                (
                    r.get("summary").cloned(),
                    r.get("firstKeptEntryId").cloned(),
                    r.get("tokensBefore").cloned(),
                    r.get("usage").cloned(),
                    r.get("details").cloned(),
                )
            }
        };
        // if (this._compactionAbortController.signal.aborted)
        //   throw new Error("Compaction cancelled");
        if self.manual_compaction_aborted {
            return Err(("Compaction cancelled".to_string(), from_extension));
        }
        self.sm
            .append_compaction(
                summary.as_ref(),
                first_kept.as_ref(),
                tokens_before.as_ref(),
                details.as_ref(),
                Some(&json!(from_extension)),
                usage.as_ref(),
            )
            .map_err(|e| (e, from_extension))?;
        let new_entries = self.sm.get_entries().map_err(|e| (e, from_extension))?;
        host.session_refresh_context();
        let projection = self
            .sm
            .build_session_projection()
            .map_err(|e| (e, from_extension))?;
        let estimated_tokens_after = estimate_messages_tokens(projection.get("messages"))
            .map_err(|e| (e, from_extension))?;
        // const savedCompactionEntry = newEntries.find((e) =>
        //   e.type === "compaction" && e.summary === summary);
        let mut saved: Option<Value> = None;
        for e in &new_entries {
            if e.is_null() {
                return Err((
                    "null is not an object (evaluating 'e.type')".to_string(),
                    from_extension,
                ));
            }
            if e.get("type").and_then(Value::as_str) == Some("compaction")
                && js_strict_eq(e.get("summary"), summary.as_ref())
            {
                saved = Some(e.clone());
                break;
            }
        }
        // if (this._extensionRunner && savedCompactionEntry) { … }
        if let Some(ce) = &saved {
            let mut ev = Map::new();
            ev.insert("type".into(), json!("session_compact"));
            ev.insert("compactionEntry".into(), ce.clone());
            ev.insert("fromExtension".into(), json!(from_extension));
            ev.insert("reason".into(), json!("manual"));
            ev.insert("willRetry".into(), json!(false));
            let outcome = host
                .extension_emit_result(&Value::Object(ev))
                .map_err(|e| (e, from_extension))?;
            if outcome.aborted {
                self.mark_signal(Some(CompactionSignal::Manual));
            }
        }
        // const compactionResult = { summary, firstKeptEntryId, tokensBefore,
        //   estimatedTokensAfter, usage, details }; — key undefined DROP.
        let mut result_obj = Map::new();
        if let Some(v) = &summary {
            result_obj.insert("summary".into(), v.clone());
        }
        if let Some(v) = &first_kept {
            result_obj.insert("firstKeptEntryId".into(), v.clone());
        }
        if let Some(v) = &tokens_before {
            result_obj.insert("tokensBefore".into(), v.clone());
        }
        result_obj.insert("estimatedTokensAfter".into(), estimated_tokens_after);
        if let Some(v) = &usage {
            result_obj.insert("usage".into(), v.clone());
        }
        if let Some(v) = &details {
            result_obj.insert("details".into(), v.clone());
        }
        self.clear_manual_compaction_state(host);
        self.q.emit(
            host,
            json!({
                "type": "compaction_end",
                "reason": "manual",
                "result": Value::Object(result_obj.clone()),
                "aborted": false,
                "willRetry": false,
            }),
        );
        Ok(Value::Object(result_obj))
    }

    pub fn abort_compaction(&mut self, _host: &mut dyn CompactionHost) {
        if self.manual_compaction_active {
            self.manual_compaction_aborted = true;
        }
        if self.auto_compaction_active {
            self.auto_compaction_aborted = true;
        }
    }

    pub fn abort_branch_summary(&mut self, _host: &mut dyn CompactionHost) {}

    // ── Auto-Retry (3761-3886) ─────────────────────────────────────────────

    #[allow(dead_code)]
    pub(crate) fn is_retryable_error_detail(
        &self,
        host: &mut dyn CompactionHost,
        message: &Value,
    ) -> Result<bool, String> {
        let h: &mut dyn EventHost = host;
        self.q.is_retryable_error(h, message)
    }

    pub fn finish_cancelled_retry(&mut self, host: &mut dyn CompactionHost) {
        if self.q.retry_attempt == 0.0 && !self.q.retry_attempt.is_nan() {
            return;
        }
        let attempt = self.q.retry_attempt;
        self.q.retry_attempt = 0.0;
        let mut obj = Map::new();
        obj.insert("type".into(), json!("auto_retry_end"));
        obj.insert("success".into(), json!(false));
        obj.insert("attempt".into(), crate::session_projection::js_num_wire(attempt));
        obj.insert("finalError".into(), json!("Retry cancelled"));
        self.q.emit(host, Value::Object(obj));
    }

    pub fn prepare_retry(
        &mut self,
        host: &mut dyn CompactionHost,
        slot: Option<usize>,
        message: Option<&Value>,
    ) -> Result<bool, String> {
        let settings = host.settings_retry_settings_raw();
        let enabled = match &settings {
            None => {
                return Err("undefined is not an object (evaluating 'settings.enabled')".to_string())
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'settings.enabled')".to_string())
            }
            Some(s) => s.get("enabled").map(js_semantics::js_truthy).unwrap_or(false),
        };
        if !enabled {
            return Ok(false);
        }
        // this._retryAttempt++;
        self.q.retry_attempt += 1.0;
        let max_retries: Option<Value> = settings
            .as_ref()
            .and_then(|s| s.get("maxRetries"))
            .cloned();
        let exhausted = match max_retries.as_ref().map(js_to_number_loose) {
            None => false,
            Some(n) => self.q.retry_attempt > n,
        };
        if exhausted {
            self.q.retry_attempt -= 1.0;
            return Ok(false);
        }
        // const delayMs = retryDelayMs(settings, this._retryAttempt);
        let delay_ms = crate::compaction_core::retry_delay_ms(
            settings.as_ref().unwrap_or(&Value::Null),
            self.q.retry_attempt,
        );
        let message_ref = match message {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'message.errorMessage')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'message.errorMessage')".to_string())
            }
            Some(m) => m,
        };
        let error_message = match message_ref.get("errorMessage") {
            Some(v) if js_semantics::js_truthy(v) => v.clone(),
            _ => json!("Unknown error"),
        };
        let mut obj = Map::new();
        obj.insert("type".into(), json!("auto_retry_start"));
        obj.insert(
            "attempt".into(),
            crate::session_projection::js_num_wire(self.q.retry_attempt),
        );
        if let Some(v) = max_retries {
            obj.insert("maxAttempts".into(), v);
        }
        obj.insert("delayMs".into(), crate::session_projection::js_num_wire(delay_ms));
        obj.insert("errorMessage".into(), error_message);
        self.q.emit(host, Value::Object(obj));
        self.omit_recovery_attempt(host, slot, message)?;
        // this._retryAbortController = new AbortController();
        // try { await sleep(delayMs, …signal) } catch { … } finally { … = undefined; }
        self.retry_abort_active = true;
        self.retry_abort_aborted = false;
        let sleep_result =
            host.summarization_sleep(&crate::session_projection::js_num_wire(delay_ms), false);
        self.retry_abort_active = false; // finally
        match sleep_result {
            Ok(()) => Ok(true),
            Err(_) => {
                // Aborted during sleep — emit end event so UI can clean up.
                self.finish_cancelled_retry(host);
                Ok(false)
            }
        }
    }

    pub fn abort_retry(&mut self, _host: &mut dyn CompactionHost) {
        if self.retry_abort_active {
            self.retry_abort_aborted = true;
        }
    }

    /// `isRetrying` getter (3872-3874).
    pub fn is_retrying(&self) -> bool {
        self.retry_abort_active
    }

    /// `autoRetryEnabled` getter (3877-3879).
    pub fn auto_retry_enabled(&mut self, host: &mut dyn CompactionHost) -> bool {
        host.settings_get_retry_enabled()
    }

    /// `setAutoRetryEnabled(enabled)` (3884-3886).
    pub fn set_auto_retry_enabled(&mut self, host: &mut dyn CompactionHost, enabled: bool) {
        host.settings_set_retry_enabled(enabled);
    }

    /// `setAutoCompactionEnabled(enabled)` (3309-3311).
    pub fn set_auto_compaction_enabled(&mut self, host: &mut dyn CompactionHost, enabled: bool) {
        host.settings_set_compaction_enabled(enabled);
    }

    /// `autoCompactionEnabled` getter (3314-3316).
    pub fn auto_compaction_enabled(&mut self, host: &mut dyn CompactionHost) -> bool {
        host.settings_get_compaction_enabled()
    }
}

fn preparation_for_event(preparation: &Value) -> Value {
    let mut out = match preparation {
        Value::Object(m) => m.clone(),
        v => return v.clone(),
    };
    if let Some(fo) = out.get_mut("fileOps") {
        if let Some(fo_map) = fo.as_object_mut() {
            for (_, v) in fo_map.iter_mut() {
                *v = json!({});
            }
        }
    }
    Value::Object(out)
}

fn js_spread_assign(base: &Value, key: &str, value: Value) -> Value {
    let mut out = match base {
        Value::Object(map) => map.clone(),
        Value::Array(a) => {
            let mut m = Map::new();
            for (i, v) in a.iter().enumerate() {
                m.insert(i.to_string(), v.clone());
            }
            m
        }
        Value::String(s) => {
            let mut m = Map::new();
            for (i, u) in s.encode_utf16().enumerate() {
                m.insert(i.to_string(), js_code_unit_value(u));
            }
            m
        }
        _ => Map::new(), // {...null/undefined/number/bool} = {}
    };
    out.insert(key.to_string(), value);
    Value::Object(out)
}

fn js_date_get_time(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(v) => js_semantics::date_parse::js_date_parse(&js_semantics::js_value_to_string(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(text: &str) -> Option<ParsedSkillBlock> {
        parse_skill_block(text)
    }

    #[test]
    fn content_text_null_element_join_empty() {
        let content = json!([
            {"type": "text", "text": null},
            {"type": "text", "text": "a"},
        ]);
        assert_eq!(
            content_text_value_opt(Some(&content), "\n").unwrap(),
            "\na"
        );
        let content2 = json!([{"type": "text"}]);
        assert_eq!(content_text_value_opt(Some(&content2), "").unwrap(), "");
    }

    #[test]
    fn skill_block_classes() {
        let b = block("<skill name=\"commit\" location=\"/a/b.md\">\ndo it\n</skill>").unwrap();
        assert_eq!(b.name, "commit");
        assert_eq!(b.location, "/a/b.md");
        assert_eq!(b.content, "do it");
        assert_eq!(b.user_message, None);

        let b = block("<skill name=\"commit\" location=\"/a.md\">\nbody\n</skill>\n\nextra message").unwrap();
        assert_eq!(b.user_message.as_deref(), Some("extra message"));

        assert!(block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n").is_none());
        assert!(block("<skill name=\"a\" location=\"b\">\r\nc\r\n</skill>").is_none());
        let b = block("<skill name=\"a\" location=\"b\">\nx\n</skill> y\n</skill>").unwrap();
        assert_eq!(b.content, "x\n</skill> y");
        let b = block("<skill name=\"a\" location=\"b\">\n\n</skill>").unwrap();
        assert_eq!(b.content, "");
        assert!(block("<skill name=\"a\" location=\"b\"></skill>").is_none());
        assert!(block("<skill name=\"a location=\"b\">\nc\n</skill>").is_none());
        assert!(block("<skill name=\"\" location=\"b\">\nc\n</skill>").is_none());
        assert!(block("").is_none());
        assert!(block("hello world").is_none());
    }

    #[test]
    fn skill_block_user_message_trim_js() {
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\n   ").unwrap();
        assert_eq!(b.user_message, None);
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\n\n\n").unwrap();
        assert_eq!(b.user_message, None);
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\n\u{feff}message").unwrap();
        assert_eq!(b.user_message.as_deref(), Some("message"));
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\n\t tab \t").unwrap();
        assert_eq!(b.user_message.as_deref(), Some("tab"));
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\nline1\nline2").unwrap();
        assert_eq!(b.user_message.as_deref(), Some("line1\nline2"));
        let b = block("<skill name=\"a\nb\" location=\"c\">\nd\n</skill>").unwrap();
        assert_eq!(b.name, "a\nb");
        let b = block("<skill name=\"\u{feff}x\" location=\"b\">\nc\n</skill>").unwrap();
        assert_eq!(b.name, "\u{feff}x");
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\nx\n<skill name=\"c\" location=\"d\">\ne\n</skill>").unwrap();
        assert_eq!(
            b.user_message.as_deref(),
            Some("x\n<skill name=\"c\" location=\"d\">\ne\n</skill>")
        );
    }

    #[test]
    fn skill_block_wire_omits_undefined_user_message() {
        let b = block("<skill name=\"a\" location=\"b\">\ndo it\n</skill>").unwrap();
        let v = serde_json::to_value(&b).unwrap();
        assert_eq!(
            v,
            json!({"name": "a", "location": "b", "content": "do it"}),
            "userMessage undefined = key omitted (JSON.stringify)"
        );
        let b = block("<skill name=\"a\" location=\"b\">\nc\n</skill>\n\nextra").unwrap();
        let v = serde_json::to_value(&b).unwrap();
        assert_eq!(v.get("userMessage"), Some(&json!("extra")));
    }

    #[test]
    fn headers_filter_classes() {
        let empty = Map::new();
        assert!(without_deleted_headers(None).is_none());
        assert_eq!(
            without_deleted_headers(Some(&empty)).unwrap(),
            Map::new()
        );

        let mut headers = Map::new();
        headers.insert("a".to_string(), json!("1"));
        headers.insert("b".to_string(), Value::Null);
        headers.insert("c".to_string(), json!("3"));
        let out = without_deleted_headers(Some(&headers)).unwrap();
        let keys: Vec<&String> = out.keys().collect();
        assert_eq!(keys, ["a", "c"], "null strictly dropped, insertion order preserved");

        let mut headers = Map::new();
        headers.insert("a".to_string(), Value::Null);
        headers.insert("b".to_string(), Value::Null);
        let out = without_deleted_headers(Some(&headers)).unwrap();
        assert!(out.is_empty(), "all-null produces empty object, not undefined");

        let mut headers = Map::new();
        headers.insert("n".to_string(), json!(5));
        headers.insert("t".to_string(), json!(true));
        headers.insert("s".to_string(), json!("x"));
        let out = without_deleted_headers(Some(&headers)).unwrap();
        assert_eq!(out.get("n"), Some(&json!(5)));
        assert_eq!(out.get("t"), Some(&json!(true)));
    }

    #[test]
    fn headers_filter_integer_key_partition() {
        let mut headers = Map::new();
        for (k, v) in [
            ("b", "1"),
            ("0", "2"),
            ("-1", "3"),
            ("01", "4"),
            ("4294967295", "5"),
        ] {
            headers.insert(k.to_string(), json!(v));
        }
        let out = without_deleted_headers(Some(&headers)).unwrap();
        let keys: Vec<&String> = out.keys().collect();
        assert_eq!(keys, ["0", "b", "-1", "01", "4294967295"]);

        let mut headers = Map::new();
        for k in ["4294967295", "4294967296", "4294967294"] {
            headers.insert(k.to_string(), json!("v"));
        }
        let out = without_deleted_headers(Some(&headers)).unwrap();
        let keys: Vec<&String> = out.keys().collect();
        assert_eq!(keys, ["4294967294", "4294967295", "4294967296"]);

        let mut headers = Map::new();
        headers.insert("1.5".to_string(), json!("a"));
        headers.insert("2".to_string(), json!("b"));
        let out = without_deleted_headers(Some(&headers)).unwrap();
        let keys: Vec<&String> = out.keys().collect();
        assert_eq!(keys, ["2", "1.5"]);

        let mut headers = Map::new();
        headers.insert("10".to_string(), json!("a"));
        headers.insert("9".to_string(), json!("b"));
        let out = without_deleted_headers(Some(&headers)).unwrap();
        let keys: Vec<&String> = out.keys().collect();
        assert_eq!(keys, ["9", "10"]);
    }

    #[test]
    fn event_wire_shapes_and_roundtrip() {
        let e = AgentSessionEvent::CompactionEnd {
            reason: CompactionReason::Overflow,
            result: None,
            aborted: true,
            will_retry: false,
            error_message: None,
        };
        let v = e.to_value().unwrap();
        let obj = v.as_object().unwrap();
        let keys: Vec<&String> = obj.keys().collect();
        assert_eq!(keys, ["type", "reason", "aborted", "willRetry"]);
        assert_eq!(v, json!({"type":"compaction_end","reason":"overflow","aborted":true,"willRetry":false}));
        assert_eq!(AgentSessionEvent::from_value(&v).unwrap(), e);

        let e = AgentSessionEvent::CompactionEnd {
            reason: CompactionReason::Manual,
            result: Some(CompactionResultView {
                summary: "s".to_string(),
                first_kept_entry_id: "e1".to_string(),
                tokens_before: 10.0,
                estimated_tokens_after: Some(5.0),
                usage: None,
                details: None,
            }),
            aborted: false,
            will_retry: true,
            error_message: Some("boom".to_string()),
        };
        let v = e.to_value().unwrap();
        let obj = v.as_object().unwrap();
        let keys: Vec<&String> = obj.keys().collect();
        assert_eq!(keys, ["type", "reason", "result", "aborted", "willRetry", "errorMessage"]);
        assert_eq!(AgentSessionEvent::from_value(&v).unwrap(), e);
    }

    #[test]
    fn event_duplicate_tag_pair_and_core() {
        let b = AgentSessionEvent::SummarizationRetryAttemptStartBranchSummary;
        let vb = b.to_value().unwrap();
        assert_eq!(
            vb,
            json!({"type":"summarization_retry_attempt_start","source":"branchSummary"})
        );
        assert_eq!(AgentSessionEvent::from_value(&vb).unwrap(), b);

        let c = AgentSessionEvent::SummarizationRetryAttemptStartCompaction {
            reason: CompactionReason::Threshold,
        };
        let vc = c.to_value().unwrap();
        assert_eq!(
            vc,
            json!({"type":"summarization_retry_attempt_start","source":"compaction","reason":"threshold"})
        );
        assert_eq!(AgentSessionEvent::from_value(&vc).unwrap(), c);

        let e = AgentSessionEvent::Core {
            event: AgentEvent::ToolExecutionStart {
                tool_call_id: "t1".to_string(),
                tool_name: Some(Value::String("bash".to_string())),
                args: json!({"command": "ls"}),
            },
            parent_tool_call_id: Some("p9".to_string()),
        };
        let v = e.to_value().unwrap();
        let obj = v.as_object().unwrap();
        let keys: Vec<&String> = obj.keys().collect();
        assert_eq!(keys, ["type", "toolCallId", "toolName", "args", "parentToolCallId"]);
        assert_eq!(AgentSessionEvent::from_value(&v).unwrap(), e);

        let e = AgentSessionEvent::Core {
            event: AgentEvent::AgentStart,
            parent_tool_call_id: None,
        };
        let v = e.to_value().unwrap();
        assert_eq!(v, json!({"type": "agent_start"}));
        assert_eq!(AgentSessionEvent::from_value(&v).unwrap(), e);
    }

    #[test]
    fn event_agent_end_session_variant_and_exclude() {
        let e = AgentSessionEvent::AgentEnd {
            messages: vec![],
            will_retry: true,
        };
        let v = e.to_value().unwrap();
        assert_eq!(v, json!({"type":"agent_end","messages":[],"willRetry":true}));
        assert_eq!(AgentSessionEvent::from_value(&v).unwrap(), e);

        let core_end = json!({"type":"agent_end","messages":[]});
        assert!(AgentSessionEvent::from_value(&core_end).is_err());

        let bad = AgentSessionEvent::Core {
            event: AgentEvent::AgentEnd { messages: vec![] },
            parent_tool_call_id: None,
        };
        assert!(bad.to_value().is_err());

        let e = AgentSessionEvent::QueueUpdate {
            steering: vec!["s1".to_string()],
            follow_up: vec![],
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(
            v,
            json!({"type":"queue_update","steering":["s1"],"followUp":[]})
        );
        let back: AgentSessionEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);

        let e = AgentSessionEvent::SessionInfoChanged { name: None };
        assert_eq!(e.to_value().unwrap(), json!({"type":"session_info_changed"}));
        let e = AgentSessionEvent::BashExecutionUpdate {
            id: None,
            delta: "x".to_string(),
        };
        assert_eq!(
            e.to_value().unwrap(),
            json!({"type":"bash_execution_update","delta":"x"})
        );
        let e = AgentSessionEvent::BashExecutionUpdate {
            id: Some("b1".to_string()),
            delta: "x".to_string(),
        };
        assert_eq!(
            e.to_value().unwrap(),
            json!({"type":"bash_execution_update","id":"b1","delta":"x"})
        );

        let e = AgentSessionEvent::Core {
            event: AgentEvent::TurnStart,
            parent_tool_call_id: None,
        };
        assert_eq!(e.to_value().unwrap(), json!({"type":"turn_start"}));
    }

    #[test]
    fn options_views_wire() {
        // PromptOptions camelCase + skip absent.
        let o = PromptOptions::default();
        assert_eq!(serde_json::to_value(&o).unwrap(), json!({}));
        let o = PromptOptions {
            expand_prompt_templates: Some(false),
            images: Some(vec![ImageContent {
                data: "ZGF0YQ==".to_string(),
                mime_type: "image/png".to_string(),
            }]),
            streaming_behavior: Some(StreamingBehavior::FollowUp),
            source: Some(InputSource::Rpc),
        };
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(
            v,
            json!({
                "expandPromptTemplates": false,
                "images": [{"data":"ZGF0YQ==","mimeType":"image/png"}],
                "streamingBehavior": "followUp",
                "source": "rpc",
            })
        );
        let back: PromptOptions = serde_json::from_value(v).unwrap();
        assert_eq!(back, o);

        // ModelMutationOptions + ModelCycleResult.
        let m = ModelMutationOptions { persist: Some(true) };
        assert_eq!(serde_json::to_value(&m).unwrap(), json!({"persist": true}));
        let r = ModelCycleResult {
            model: serde_json::from_value(json!({
                "id": "m1", "name": "Model 1", "api": "anthropic-messages",
                "provider": "anthropic", "baseUrl": "https://api.example",
                "input": ["text"], "reasoning": true,
                "contextWindow": 200000, "maxTokens": 8192,
                "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0}
            }))
            .unwrap(),
            thinking_level: ThinkingLevel::Medium,
            is_scoped: true,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v.get("thinkingLevel"), Some(&json!("medium")));
        assert_eq!(v.get("isScoped"), Some(&json!(true)));
        assert!(v.get("model").is_some());

        let stats = SessionStats {
            session_file: None,
            session_id: "s".to_string(),
            user_messages: 1.0,
            assistant_messages: 2.0,
            tool_calls: 3.0,
            tool_results: 4.0,
            total_messages: 7.0,
            tokens: crate::rpc_types::SessionStatsTokens {
                input: 1.0,
                output: 2.0,
                cache_read: 3.0,
                cache_write: 4.0,
                total: 10.0,
            },
            cost: 0.5,
            context_usage: None,
        };
        let v = serde_json::to_value(&stats).unwrap();
        assert_eq!(v.get("sessionFile"), Some(&Value::Null));
        assert_eq!(v.get("totalMessages"), Some(&json!(7.0)));
    }

    use crate::agent_session::{
        AgentSessionQueue, InputHandlerResult, QueueBehavior, QueueHost, SkillEntryView,
    };
    use crate::prompt_templates::PromptTemplate;

    struct TestHost {
        commands: Vec<String>,
        input_handlers: bool,
        emit_input: Option<InputHandlerResult>,
        skills: Vec<SkillEntryView>,
        prompts: Vec<PromptTemplate>,
        files: Vec<(String, String)>,
        read_errors: Vec<(String, String)>,
        settings_steering_mode: String,
        settings_follow_up_mode: String,
        log: Vec<String>,
    }

    impl TestHost {
        fn new() -> Self {
            Self {
                commands: Vec::new(),
                input_handlers: false,
                emit_input: None,
                skills: Vec::new(),
                prompts: Vec::new(),
                files: Vec::new(),
                read_errors: Vec::new(),
                settings_steering_mode: "all".to_string(),
                settings_follow_up_mode: "all".to_string(),
                log: Vec::new(),
            }
        }
    }

    impl QueueHost for TestHost {
        fn agent_steer(&mut self, message: &Value) {
            self.log.push(format!("agent.steer {message}"));
        }
        fn agent_follow_up(&mut self, message: &Value) {
            self.log.push(format!("agent.followUp {message}"));
        }
        fn agent_clear_all_queues(&mut self) {
            self.log.push("agent.clearAllQueues".to_string());
        }
        fn extension_get_command(&mut self, name: &str) -> bool {
            self.commands.iter().any(|c| c == name)
        }
        fn extension_has_input_handlers(&mut self) -> bool {
            self.input_handlers
        }
        fn extension_emit_input(
            &mut self,
            _text: &str,
            _images: Option<&Vec<Value>>,
            _source: &str,
            _streaming_behavior: Option<&str>,
        ) -> Result<InputHandlerResult, String> {
            Ok(self
                .emit_input
                .clone()
                .unwrap_or(InputHandlerResult::Passthrough))
        }
        fn extension_emit(&mut self, event: &Value) {
            self.log.push(format!("extension.emit {event}"));
        }
        fn extension_emit_error(&mut self, payload: &Value) {
            self.log.push(format!("extension.emitError {payload}"));
        }
        fn skills(&mut self) -> Vec<SkillEntryView> {
            self.skills.clone()
        }
        fn prompt_templates(&mut self) -> Vec<PromptTemplate> {
            self.prompts.clone()
        }
        fn fs_read_file(&mut self, path: &str) -> Result<String, String> {
            if let Some((_, msg)) = self.read_errors.iter().find(|(k, _)| k == path) {
                return Err(msg.clone());
            }
            match self.files.iter().find(|(k, _)| k == path) {
                Some((_, c)) => Ok(c.clone()),
                None => Err(format!("ENOENT: no such file or directory, open '{path}'")),
            }
        }
        fn now_ms(&mut self) -> f64 {
            1750000000000.0
        }
        fn settings_get_steering_mode(&mut self) -> String {
            self.settings_steering_mode.clone()
        }
        fn settings_set_steering_mode(&mut self, mode: &str) {
            self.settings_steering_mode = mode.to_string();
            self.log.push(format!("settings.setSteeringMode {mode}"));
        }
        fn settings_get_follow_up_mode(&mut self) -> String {
            self.settings_follow_up_mode.clone()
        }
        fn settings_set_follow_up_mode(&mut self, mode: &str) {
            self.settings_follow_up_mode = mode.to_string();
            self.log.push(format!("settings.setFollowUpMode {mode}"));
        }
        fn listener_emit(&mut self, event: &Value) {
            self.log.push(format!("listener.emit {event}"));
        }
    }

    #[test]
    fn queue_steer_follow_up_and_clear() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        let d = q
            .queue_user_input(&mut host, "hello", None, QueueBehavior::Steer, "interactive")
            .unwrap();
        assert_eq!(d, QueuedInputDisposition::Queued);
        assert_eq!(q.steering_messages, ["hello"]);
        assert_eq!(q.event_log.len(), 1);
        assert_eq!(
            q.event_log[0],
            json!({"type": "queue_update", "steering": ["hello"], "followUp": []})
        );
        assert_eq!(
            host.log[0],
            format!(
                "listener.emit {}",
                json!({"type": "queue_update", "steering": ["hello"], "followUp": []})
            )
        );
        assert_eq!(
            host.log[1],
            format!(
                "agent.steer {}",
                json!({
                    "role": "user",
                    "content": [{"type": "text", "text": "hello"}],
                    "timestamp": 1750000000000i64
                })
            )
        );
        // followUp + images pass-through.
        let images = vec![json!({"type": "image", "data": "Zg==", "mimeType": "image/png"})];
        let d = q
            .queue_user_input(
                &mut host,
                "second",
                Some(images.clone()),
                QueueBehavior::FollowUp,
                "rpc",
            )
            .unwrap();
        assert_eq!(d, QueuedInputDisposition::Queued);
        assert_eq!(q.follow_up_messages, ["second"]);
        assert_eq!(q.pending_message_count(), 2);
        assert!(host.log[3].starts_with("agent.followUp "));
        assert!(host.log[3].contains("\"text\":\"second\""));
        assert!(host.log[3].contains("\"data\":\"Zg==\""));
        assert!(host.log[3].contains("\"mimeType\":\"image/png\""));
        let (steering, follow_up) = q.clear_queue(&mut host);
        assert_eq!(steering, ["hello"]);
        assert_eq!(follow_up, ["second"]);
        assert!(q.steering_messages.is_empty() && q.follow_up_messages.is_empty());
        assert_eq!(host.log[4], "agent.clearAllQueues");
        assert_eq!(q.event_log.last().unwrap()["type"], "queue_update");
    }

    #[test]
    fn queue_extension_command_and_input_handlers() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        host.commands.push("deploy".to_string());
        let err = q
            .queue_user_input(&mut host, "/deploy now", None, QueueBehavior::Steer, "interactive")
            .unwrap_err();
        assert_eq!(
            err,
            "Extension command \"/deploy\" cannot be queued. Use prompt() or execute the command when not streaming."
        );
        assert!(q.steering_messages.is_empty());
        let d = q
            .queue_user_input(&mut host, "/non-existent", None, QueueBehavior::Steer, "interactive")
            .unwrap();
        assert_eq!(d, QueuedInputDisposition::Queued);
        assert_eq!(q.steering_messages, ["/non-existent"]);
        q.steering_messages.clear();
        q.event_log.clear();
        let mut host2 = TestHost::new();
        host2.input_handlers = true;
        host2.emit_input = Some(InputHandlerResult::Handled);
        let d = q
            .queue_user_input(&mut host2, "consumed", None, QueueBehavior::Steer, "extension")
            .unwrap();
        assert_eq!(d, QueuedInputDisposition::Handled);
        assert!(q.steering_messages.is_empty());
        host2.emit_input = Some(InputHandlerResult::Transform {
            text: "new-text".to_string(),
            images: None,
        });
        let d = q
            .queue_user_input(&mut host2, "original", None, QueueBehavior::FollowUp, "extension")
            .unwrap();
        assert_eq!(d, QueuedInputDisposition::Queued);
        assert_eq!(q.follow_up_messages, ["new-text"]);
        // transform images null → original images.
        let images = vec![json!({"type": "image", "data": "QQ==", "mimeType": "image/jpeg"})];
        host2.emit_input = Some(InputHandlerResult::Transform {
            text: "with-img".to_string(),
            images: None,
        });
        q.queue_user_input(&mut host2, "x", Some(images), QueueBehavior::FollowUp, "extension")
            .unwrap();
        assert!(host2.log.last().unwrap().contains("\"data\":\"QQ==\""));
    }

    #[test]
    fn queue_skill_expansion() {
        let q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        host.skills.push(SkillEntryView {
            name: "commit".to_string(),
            file_path: "/skills/commit.md".to_string(),
            base_dir: "/skills".to_string(),
        });
        host.files.push((
            "/skills/commit.md".to_string(),
            "---\ntitle: x\n---\nSkill body".to_string(),
        ));
        let expanded = q.expand_skill_command(&mut host, "/skill:commit arguments").unwrap();
        assert_eq!(
            expanded,
            "<skill name=\"commit\" location=\"/skills/commit.md\">\nReferences are relative to /skills.\n\nSkill body\n</skill>\n\narguments"
        );
        // Unknown skill → pass-through.
        let expanded = q.expand_skill_command(&mut host, "/skill:missing x").unwrap();
        assert_eq!(expanded, "/skill:missing x");
        host.read_errors.push((
            "/skills/commit.md".to_string(),
            "EACCES: permission denied, open '/skills/commit.md'".to_string(),
        ));
        let expanded = q.expand_skill_command(&mut host, "/skill:commit").unwrap();
        assert_eq!(expanded, "/skill:commit");
        assert_eq!(
            host.log.last().unwrap().as_str(),
            &format!(
                "extension.emitError {}",
                json!({
                    "extensionPath": "/skills/commit.md",
                    "event": "skill_expansion",
                    "error": "EACCES: permission denied, open '/skills/commit.md'"
                })
            )
        );
        assert_eq!(q.expand_skill_command(&mut host, "/template a b").unwrap(), "/template a b");
    }

    #[test]
    fn queue_message_start_user_removal_ordering() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        q.steering_messages = vec!["s1".to_string(), "s2".to_string()];
        q.follow_up_messages = vec!["f1".to_string()];
        let message = json!({
            "role": "user",
            "content": [{"type": "text", "text": "s1"}],
            "timestamp": 1.0
        });
        let event = json!({"type": "message_start", "message": message});
        q.handle_message_start_user(&mut host, &event).unwrap();
        assert_eq!(q.steering_messages, ["s2"]);
        assert_eq!(q.event_log.len(), 2);
        assert_eq!(q.event_log[0]["type"], "queue_update");
        assert_eq!(q.event_log[0]["steering"], json!(["s2"]));
        assert_eq!(q.event_log[1]["type"], "message_start");
        assert_eq!(
            host.log[0],
            format!("listener.emit {}", q.event_log[0])
        );
        assert_eq!(host.log[1], format!("extension.emit {}", q.event_log[1]));
        assert_eq!(host.log[2], format!("listener.emit {}", q.event_log[1]));
        let mut q2 = AgentSessionQueue::default();
        let mut host2 = TestHost::new();
        q2.follow_up_messages = vec!["f1".to_string()];
        let msg_f = json!({"role":"user","content":[{"type":"text","text":"f1"}],"timestamp":1.0});
        q2.handle_message_start_user(
            &mut host2,
            &json!({"type": "message_start", "message": msg_f}),
        )
        .unwrap();
        assert!(q2.follow_up_messages.is_empty());
        let mut q3 = AgentSessionQueue::default();
        let mut host3 = TestHost::new();
        q3.steering_messages = vec!["s1".to_string()];
        let msg_x = json!({"role":"user","content":[{"type":"text","text":"other"}],"timestamp":1.0});
        q3.handle_message_start_user(
            &mut host3,
            &json!({"type": "message_start", "message": msg_x}),
        )
        .unwrap();
        assert_eq!(q3.event_log.len(), 1);
        assert_eq!(q3.event_log[0]["type"], "message_start");
        let mut q4 = AgentSessionQueue::default();
        let mut host4 = TestHost::new();
        q4.follow_up_messages = vec!["direct".to_string()];
        let msg_str = json!({"role":"user","content":"direct","timestamp":1.0});
        q4.handle_message_start_user(
            &mut host4,
            &json!({"type": "message_start", "message": msg_str}),
        )
        .unwrap();
        assert!(q4.follow_up_messages.is_empty());
        assert_eq!(q4.event_log.len(), 2);
        let mut q5 = AgentSessionQueue::default();
        let mut host5 = TestHost::new();
        let msg_empty = json!({"role":"user","content":[{"type":"text","text":""}],"timestamp":1.0});
        q5.handle_message_start_user(
            &mut host5,
            &json!({"type": "message_start", "message": msg_empty}),
        )
        .unwrap();
        assert_eq!(q5.event_log.len(), 1);
    }

    #[test]
    fn message_start_removal_steering_first_when_in_both_queues() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        q.steering_messages = vec!["two".to_string()];
        q.follow_up_messages = vec!["two".to_string(), "other".to_string()];
        let message = json!({
            "role": "user",
            "content": [{"type": "text", "text": "two"}],
            "timestamp": 1.0
        });
        let event = json!({"type": "message_start", "message": message});
        q.handle_message_start_user(&mut host, &event).unwrap();
        assert_eq!(q.steering_messages, Vec::<String>::new());
        assert_eq!(q.follow_up_messages, ["two", "other"]);
        assert_eq!(q.event_log.len(), 2);
        assert_eq!(q.event_log[0]["type"], "queue_update");
        assert_eq!(q.event_log[0]["steering"], json!([]));
        assert_eq!(q.event_log[0]["followUp"], json!(["two", "other"]));
        assert_eq!(q.event_log[1]["type"], "message_start");
    }

    #[test]
    fn steering_modes_round_trip_via_settings() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        q.set_steering_mode(&mut host, "one-at-a-time");
        assert_eq!(q.steering_mode, "one-at-a-time");
        assert_eq!(host.settings_steering_mode, "one-at-a-time");
        assert_eq!(host.log[0], "settings.setSteeringMode one-at-a-time");
        q.set_follow_up_mode(&mut host, "one-at-a-time");
        assert_eq!(q.follow_up_mode, "one-at-a-time");
        assert_eq!(host.log[1], "settings.setFollowUpMode one-at-a-time");
        q.steering_mode = "all".to_string();
        q.follow_up_mode = "all".to_string();
        q.sync_queue_modes_from_settings(&mut host);
        assert_eq!(q.steering_mode, "one-at-a-time");
        assert_eq!(q.follow_up_mode, "one-at-a-time");
    }

    #[test]
    fn wait_for_idle_truth_table() {
        let mut q = AgentSessionQueue::default();
        let (immediate, already) = q.wait_for_idle();
        assert!(immediate && !already && !q.idle_wait_pending);
        assert!(!q.resolve_idle_wait_if_idle());
        q.is_streaming = true;
        let (immediate, already) = q.wait_for_idle();
        assert!(!immediate && !already && q.idle_wait_pending);
        let (immediate, already) = q.wait_for_idle();
        assert!(!immediate && already);
        assert!(!q.resolve_idle_wait_if_idle());
        q.is_streaming = false;
        q.manual_compacting = true;
        assert!(!q.is_idle());
        assert!(!q.resolve_idle_wait_if_idle());
        q.manual_compacting = false;
        assert!(q.is_idle());
        assert!(q.resolve_idle_wait_if_idle());
        assert!(!q.idle_wait_pending);
        q.is_streaming = true;
        let (immediate, already) = q.wait_for_idle();
        assert!(!immediate && !already && q.idle_wait_pending);
        q.is_streaming = false;
        let (immediate, already) = q.wait_for_idle();
        assert!(immediate && already && q.idle_wait_pending);
        assert!(q.resolve_idle_wait_if_idle());
        let (immediate, already) = q.wait_for_idle();
        assert!(immediate && !already && !q.idle_wait_pending);
    }

    #[test]
    fn subscribe_fanout_and_unsubscribe_order() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestHost::new();
        let seq_b = q.subscribe("b");
        let seq_c = q.subscribe("c");
        assert_eq!((seq_b, seq_c), (0, 1));
        q.emit_queue_update(&mut host);
        assert_eq!(q.event_log.len(), 1);
        assert_eq!(q.extra_listeners[0].log.len(), 1);
        assert_eq!(q.extra_listeners[1].log.len(), 1);
        assert_eq!(
            q.extra_listeners[1].log[0]["type"],
            json!("queue_update")
        );
        assert!(q.unsubscribe(seq_b));
        q.emit_queue_update(&mut host);
        assert_eq!(q.extra_listeners[0].log.len(), 1);
        assert_eq!(q.extra_listeners[1].log.len(), 2);
        assert!(!q.unsubscribe(99));
        let seq_b1 = q.subscribe("b");
        let seq_b2 = q.subscribe("b");
        assert_ne!(seq_b1, seq_b2);
        assert!(q.unsubscribe(seq_b1));
        q.emit_queue_update(&mut host);
        let b2 = q
            .extra_listeners
            .iter()
            .find(|l| l.seq == seq_b2)
            .unwrap();
        assert_eq!(b2.log.len(), 1);
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;
    use serde_json::json;

    struct TestModelHost {
        auth: Vec<String>,
        available: Vec<Value>,
        enabled: Option<Vec<String>>,
        default_level: Option<String>,
        per_model: Map<String, Value>,
        log: Vec<String>,
    }

    impl TestModelHost {
        fn new() -> Self {
            Self {
                auth: Vec::new(),
                available: Vec::new(),
                enabled: None,
                default_level: None,
                per_model: Map::new(),
                log: Vec::new(),
            }
        }
    }

    impl ModelHost for TestModelHost {
        fn check_auth(&mut self, provider: &str) -> bool {
            self.auth.iter().any(|p| p == provider)
        }
        fn available_snapshot(&mut self) -> Vec<Value> {
            self.available.clone()
        }
        fn append_model_change(&mut self, provider: &str, model_id: &str) {
            self.log.push(format!("appendModelChange {provider}/{model_id}"));
        }
        fn append_thinking_level_change(&mut self, level: &str) {
            self.log.push(format!("appendThinkingLevelChange {level}"));
        }
        fn set_default_model_and_provider(&mut self, provider: &str, model_id: &str) {
            self.log
                .push(format!("setDefaultModelAndProvider {provider}/{model_id}"));
        }
        fn set_default_thinking_level(&mut self, level: Option<&str>) {
            match level {
                Some(level) => self.log.push(format!("setDefaultThinkingLevel {level}")),
                None => self.log.push("setDefaultThinkingLevel".to_string()),
            }
        }
        fn get_default_thinking_level(&mut self) -> Option<String> {
            self.default_level.clone()
        }
        fn get_model_thinking_level(&mut self, provider: &str, model_id: &str) -> Option<String> {
            self.per_model
                .get(&format!("{provider}/{model_id}"))
                .and_then(Value::as_str)
                .map(str::to_string)
        }
        fn get_enabled_models(&mut self) -> Option<Vec<String>> {
            self.enabled.clone()
        }
        fn set_enabled_models(&mut self, models: Vec<String>) {
            self.log.push(format!("setEnabledModels {}", models.join(",")));
        }
        fn listener_emit(&mut self, event: &Value) {
            self.log
                .push(format!("listener {}", event["type"].as_str().unwrap_or("")));
        }
        fn extension_emit(&mut self, event: &Value) {
            self.log.push(format!("emit {}", event["type"].as_str().unwrap_or("")));
        }
    }

    fn model_a() -> Value {
        json!({"id":"a","provider":"p1","reasoning":true})
    }

    #[test]
    fn thinking_levels_value_domain() {
        let a = model_a();
        assert_eq!(
            supported_thinking_levels(&a),
            ["off", "minimal", "low", "medium", "high"]
        );
        assert_eq!(
            supported_thinking_levels(&json!({"id":"c","provider":"p3"})),
            ["off"]
        );
        let b = json!({"id":"b","provider":"p2","reasoning":true,
            "thinkingLevelMap":{"xhigh":"X","minimal":null}});
        assert_eq!(
            supported_thinking_levels(&b),
            ["off", "low", "medium", "high", "xhigh"]
        );
        assert_eq!(clamp_level_for(&a, "xhigh"), "high");
        assert_eq!(clamp_level_for(&a, "banana"), "off");
        assert_eq!(clamp_level_for(&b, "minimal"), "low");
        assert_eq!(clamp_level_for(&a, "minimal"), "minimal");
    }

    #[test]
    fn models_equal_property_semantics() {
        let a = model_a();
        assert!(models_equal(Some(&a), Some(&json!({"id":"a","provider":"p1"}))));
        assert!(!models_equal(Some(&a), Some(&json!({"id":"a","provider":"p2"}))));
        assert!(models_equal(
            Some(&json!({"id":"x","provider":"p","type":"image"})),
            Some(&json!({"id":"x","provider":"p","type":"image"}))
        ));
        assert!(!models_equal(
            Some(&json!({"id":"x","provider":"p"})),
            Some(&json!({"id":"x","provider":"p","type":"image"}))
        ));
        assert!(!models_equal(None, Some(&a)));
        assert!(!models_equal(Some(&Value::Null), Some(&a)));
    }

    #[test]
    fn set_model_and_thinking_sequence() {
        let mut host = TestModelHost::new();
        host.auth = vec!["p1".to_string(), "p2".to_string()];
        host.per_model.insert("p2/b".to_string(), json!("high"));
        let mut s = AgentSessionModel::new(Some(model_a()), "medium".to_string(), Vec::new());
        assert!(s.supports_thinking());
        assert_eq!(s.get_available_thinking_levels(), ["off", "minimal", "low", "medium", "high"]);

        // cycle: medium -> high (event listener + extension), no model append.
        assert_eq!(s.cycle_thinking_level(&mut host, ModelMutationOptions::default()), Some("high".to_string()));
        assert_eq!(s.thinking_level, "high");
        assert_eq!(s.event_log.last().unwrap()["type"], "thinking_level_changed");

        // setModel B: auth ok; per-model default high (no level change);
        // model_select emitted with previousModel A.
        let b = json!({"id":"b","provider":"p2","reasoning":true});
        s.set_model(&mut host, b.clone(), ModelMutationOptions::default()).unwrap();
        assert_eq!(s.model.as_ref().unwrap()["id"], "b");
        assert_eq!(s.thinking_level, "high");
        assert!(host.log.iter().any(|l| l == "emit model_select"));
        assert!(!s.event_log.iter().any(|e| e["type"] == "model_select"));
        assert_eq!(host.log.iter().filter(|l| l.starts_with("appendModelChange")).count(), 1);
    }

    #[test]
    fn set_model_auth_error_is_wire_exact() {
        let mut host = TestModelHost::new();
        host.auth = vec!["p1".to_string()];
        let mut s = AgentSessionModel::new(Some(model_a()), "medium".to_string(), Vec::new());
        let b = json!({"id":"b","provider":"p2"});
        let err = s.set_model(&mut host, b, ModelMutationOptions::default()).unwrap_err();
        assert_eq!(err, "No API key for p2/b");
        assert_eq!(s.model.as_ref().unwrap()["id"], "a");
        assert!(s.event_log.is_empty());
    }

    #[test]
    fn scoped_cycle_filters_by_availability() {
        let a = model_a();
        let c = json!({"id":"c","provider":"p3","reasoning":false});
        let mut host = TestModelHost::new();
        host.auth = vec!["p1".to_string(), "p3".to_string()];
        host.available = vec![a.clone()];
        let mut s = AgentSessionModel::new(
            Some(a.clone()),
            "medium".to_string(),
            vec![json!({"model": a}), json!({"model": c})],
        );
        assert!(s.cycle_model(&mut host, "forward", ModelMutationOptions::default()).is_none());
        assert_eq!(s.thinking_level, "medium");
    }

    #[test]
    fn cycle_model_wraps_at_both_ends() {
        let a = model_a();
        let b = json!({"id":"b","provider":"p1","reasoning":true});
        let c = json!({"id":"c","provider":"p1","reasoning":true});
        let mut host = TestModelHost::new();
        host.auth = vec!["p1".to_string()];
        host.available = vec![a.clone(), b.clone(), c.clone()];

        let mut s = AgentSessionModel::new(Some(c.clone()), "medium".to_string(), Vec::new());
        let out = s
            .cycle_model(&mut host, "forward", ModelMutationOptions::default())
            .unwrap();
        assert_eq!(out.model["id"], "a");
        assert_eq!(out.is_scoped, false);

        let mut s = AgentSessionModel::new(Some(a.clone()), "medium".to_string(), Vec::new());
        let out = s
            .cycle_model(&mut host, "backward", ModelMutationOptions::default())
            .unwrap();
        assert_eq!(out.model["id"], "c");

        let mut s = AgentSessionModel::new(Some(b.clone()), "medium".to_string(), Vec::new());
        let out = s
            .cycle_model(&mut host, "forward", ModelMutationOptions::default())
            .unwrap();
        assert_eq!(out.model["id"], "c");
    }

    #[test]
    fn cycle_thinking_level_empty_levels_matches_upstream_nan_path() {
        let m = json!({"id":"i","provider":"p","reasoning":true,
            "thinkingLevelMap":{"off":null,"minimal":null,"low":null,"medium":null,"high":null}});
        let mut host = TestModelHost::new();
        let mut s = AgentSessionModel::new(Some(m.clone()), "medium".to_string(), Vec::new());
        assert!(s.get_available_thinking_levels().is_empty());
        // JS `(index+1) % 0 = NaN` → `levels[NaN] = undefined` → return undefined.
        assert_eq!(
            s.cycle_thinking_level(&mut host, ModelMutationOptions::default()),
            None
        );
        assert_eq!(s.thinking_level, "off");
        assert_eq!(
            s.event_log,
            vec![json!({"type": "thinking_level_changed", "level": "off"})]
        );
        assert_eq!(
            host.log,
            vec![
                "appendThinkingLevelChange off",
                "listener thinking_level_changed",
                "emit thinking_level_select",
            ]
        );

        let mut host2 = TestModelHost::new();
        let mut s2 = AgentSessionModel::new(Some(m), "medium".to_string(), Vec::new());
        s2.cycle_thinking_level(&mut host2, ModelMutationOptions { persist: Some(true) });
        assert_eq!(host2.log[0], "setDefaultThinkingLevel");
    }

    #[test]
    fn thinking_emits_interleave_listener_before_extension() {
        let mut host = TestModelHost::new();
        let mut s = AgentSessionModel::new(Some(model_a()), "medium".to_string(), Vec::new());
        s.set_thinking_level(&mut host, "high", ModelMutationOptions::default());
        assert_eq!(
            host.log,
            vec![
                "appendThinkingLevelChange high",
                "listener thinking_level_changed",
                "emit thinking_level_select",
            ]
        );
    }

    #[test]
    fn capability_truthiness_classes() {
        // `!!model.reasoning` JS: 0/""/null/false falsy; []/{} truthy.
        let with_reasoning = |reasoning: Value| {
            json!({"id":"i","provider":"p","reasoning":reasoning})
        };
        assert_eq!(supported_thinking_levels(&with_reasoning(json!(0))), ["off"]);
        assert_eq!(supported_thinking_levels(&with_reasoning(json!(""))), ["off"]);
        assert!(
            !AgentSessionModel::new(Some(with_reasoning(json!(0))), "off".to_string(), Vec::new())
                .supports_thinking()
        );
        assert!(
            AgentSessionModel::new(Some(with_reasoning(json!([]))), "off".to_string(), Vec::new())
                .supports_thinking()
        );
        assert_eq!(
            supported_thinking_levels(&with_reasoning(json!([]))),
            ["off", "minimal", "low", "medium", "high"]
        );
        let m = json!({"id":"i","provider":"p","reasoning":true,
            "thinkingLevelMap":{"xhigh":0,"max":false}});
        assert_eq!(
            supported_thinking_levels(&m),
            ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
        let n = json!({"id":"i","provider":"p","reasoning":true,
            "thinkingLevelMap":{"xhigh":null,"max":null}});
        assert_eq!(
            supported_thinking_levels(&n),
            ["off", "minimal", "low", "medium", "high"]
        );
    }

    #[test]
    fn scoped_cycle_performance_60k() {
        let available: Vec<Value> = (0..60_000)
            .map(|i| json!({"id": format!("m{i}"), "provider": "p"}))
            .collect();
        let scoped: Vec<Value> = available.iter().map(|m| json!({"model": m})).collect();
        let mut host = TestModelHost::new();
        host.auth = vec!["p".to_string()];
        host.available = available.clone();
        let mut s =
            AgentSessionModel::new(Some(available[0].clone()), "off".to_string(), scoped);
        let start = std::time::Instant::now();
        let out = s.cycle_model(&mut host, "forward", ModelMutationOptions::default());
        let elapsed = start.elapsed();
        assert_eq!(out.unwrap().model["id"], "m1");
        if !cfg!(debug_assertions) {
            assert!(elapsed < std::time::Duration::from_secs(2), "elapsed {elapsed:?}");
        }
    }

    #[test]
    fn persist_adds_scoped_and_merges_enabled() {
        let a = model_a();
        let b = json!({"id":"b","provider":"p2","reasoning":true});
        let mut host = TestModelHost::new();
        host.auth = vec!["p2".to_string()];
        host.enabled = Some(vec!["p1/a".to_string()]);
        let mut s = AgentSessionModel::new(
            Some(a.clone()),
            "medium".to_string(),
            vec![json!({"model": a})],
        );
        s.set_model(
            &mut host,
            b.clone(),
            ModelMutationOptions { persist: Some(true) },
        )
        .unwrap();
        assert_eq!(s.scoped_models.len(), 2);
        assert_eq!(s.scoped_models[1]["model"]["id"], "b");
        assert!(s.scoped_models[1].get("thinkingLevel").is_none());
        assert!(host.log.contains(&"setEnabledModels p1/a,p2/b".to_string()));
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn forking_skips_empty_text_and_non_user() {
        let entries = vec![
            json!({"type":"message","id":"e1","message":{"role":"user","content":"hello"}}),
            json!({"type":"message","id":"e2","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}),
            json!({"type":"message","id":"e3","message":{"role":"user","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}),
            json!({"type":"message","id":"e4","message":{"role":"user","content":[{"type":"text","text":""}]}}),
            json!({"type":"label","id":"e5"}),
        ];
        let out = get_user_messages_for_forking(&entries).unwrap();
        assert_eq!(
            out,
            vec![
                json!({"entryId":"e1","text":"hello"}),
                json!({"entryId":"e3","text":"ab"}),
            ]
        );
    }

    #[test]
    fn last_assistant_text_skips_aborted_empty_and_trims() {
        let messages = vec![
            json!({"role":"assistant","content":[{"type":"text","text":" first "},{"type":"toolCall","id":"t"}],"stopReason":"stop"}),
            json!({"role":"assistant","content":[],"stopReason":"aborted"}),
            json!({"role":"user","content":"x"}),
        ];
        assert_eq!(
            get_last_assistant_text(&messages).unwrap(),
            Some("first".to_string())
        );
        assert_eq!(
            get_last_assistant_text(&[json!({"role":"assistant","content":[{"type":"text","text":"z"}],"stopReason":"aborted"})])
                .unwrap(),
            Some("z".to_string())
        );
        assert_eq!(
            get_last_assistant_text(&[json!({"role":"assistant","content":[{"type":"text","text":"  \t"}],"stopReason":"stop"})])
                .unwrap(),
            None
        );
        assert_eq!(
            get_last_assistant_text(&[json!({"role":"user","content":"x"})]).unwrap(),
            None
        );
    }

    #[test]
    fn last_assistant_text_js_to_string_semantics() {
        assert_eq!(
            get_last_assistant_text(&[json!({"role":"assistant","content":[{"type":"text","text":5}],"stopReason":"stop"})])
                .unwrap(),
            Some("5".to_string())
        );
        assert_eq!(
            get_last_assistant_text(&[json!({"role":"assistant","content":[{"type":"text"}],"stopReason":"stop"})])
                .unwrap(),
            Some("undefined".to_string())
        );
    }
}

#[cfg(test)]
mod events_tests {
    use super::*;
    use serde_json::json;

    struct TestEventHost {
        retry_settings: Value,
        physical_models: Map<String, Value>,
        state_model: Option<Value>,
        state_messages: Vec<Value>,
        nested: Option<Vec<(String, Value)>>,
        compact_failed_handlers: bool,
        cache_warmer: bool,
        emit_message_end_queue: Vec<Value>,
        append_message_ids: Vec<Value>,
        append_custom_ids: Vec<Value>,
        log: Vec<String>,
        bash_prefix: Option<Value>,
        bash_cwd: Option<Value>,
        bash_chunk_log: Vec<String>,
    }

    impl TestEventHost {
        fn new() -> Self {
            Self {
                retry_settings: json!({}),
                physical_models: Map::new(),
                state_model: None,
                state_messages: Vec::new(),
                nested: None,
                compact_failed_handlers: false,
                cache_warmer: false,
                emit_message_end_queue: Vec::new(),
                append_message_ids: Vec::new(),
                append_custom_ids: Vec::new(),
                log: Vec::new(),
                bash_prefix: None,
                bash_cwd: None,
                bash_chunk_log: Vec::new(),
            }
        }
    }

    impl QueueHost for TestEventHost {
        fn agent_steer(&mut self, _message: &Value) {}
        fn agent_follow_up(&mut self, _message: &Value) {}
        fn agent_clear_all_queues(&mut self) {}
        fn extension_get_command(&mut self, _name: &str) -> bool {
            false
        }
        fn extension_has_input_handlers(&mut self) -> bool {
            false
        }
        fn extension_emit_input(
            &mut self,
            _text: &str,
            _images: Option<&Vec<Value>>,
            _source: &str,
            _streaming_behavior: Option<&str>,
        ) -> Result<InputHandlerResult, String> {
            Ok(InputHandlerResult::Passthrough)
        }
        fn extension_emit(&mut self, event: &Value) {
            self.log.push(format!("extension.emit {event}"));
        }
        fn extension_emit_error(&mut self, _payload: &Value) {}
        fn skills(&mut self) -> Vec<SkillEntryView> {
            Vec::new()
        }
        fn prompt_templates(&mut self) -> Vec<crate::prompt_templates::PromptTemplate> {
            Vec::new()
        }
        fn fs_read_file(&mut self, path: &str) -> Result<String, String> {
            Err(format!("ENOENT: no such file or directory, open '{path}'"))
        }
        fn now_ms(&mut self) -> f64 {
            1750000000000.0
        }
        fn settings_get_steering_mode(&mut self) -> String {
            "all".to_string()
        }
        fn settings_set_steering_mode(&mut self, _mode: &str) {}
        fn settings_get_follow_up_mode(&mut self) -> String {
            "all".to_string()
        }
        fn settings_set_follow_up_mode(&mut self, _mode: &str) {}
        fn listener_emit(&mut self, event: &Value) {
            self.log.push(format!("listener.emit {event}"));
        }
    }

    impl EventHost for TestEventHost {
        fn agent_abort(&mut self) {
            self.log.push("agent.abort".to_string());
        }
        fn nested_is_active(&mut self) -> bool {
            self.nested.is_some()
        }
        fn nested_take_record(&mut self, tool_call_id: Option<&Value>) -> Option<Value> {
            match tool_call_id {
                Some(id) => self.log.push(format!("nested.takeRecord {id}")),
                None => self.log.push("nested.takeRecord".to_string()),
            }
            let id = tool_call_id?.as_str()?;
            let records = self.nested.as_mut()?;
            let index = records.iter().position(|(k, _)| k == id)?;
            Some(records.remove(index).1)
        }
        fn nested_clear(&mut self) {
            self.log.push("nested.clear".to_string());
            if let Some(records) = self.nested.as_mut() {
                records.clear();
            }
        }
        fn extension_has_handlers(&mut self, event_type: &str) -> bool {
            event_type == "session_compact_failed" && self.compact_failed_handlers
        }
        fn extension_emit_message_end(&mut self, event: &Value) -> Result<Option<Value>, String> {
            self.log.push(format!("extension.emitMessageEnd {event}"));
            if self.emit_message_end_queue.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.emit_message_end_queue.remove(0)))
            }
        }
        fn session_append_message(&mut self, message: &Value) -> Option<String> {
            let entry_id = match self.append_message_ids.first() {
                Some(Value::String(_)) => match self.append_message_ids.remove(0) {
                    Value::String(s) => Some(s),
                    _ => None,
                },
                _ => None,
            };
            self.log.push(format!("session.appendMessage {message}"));
            entry_id
        }
        fn session_append_custom_entry(
            &mut self,
            custom_type: Option<&Value>,
            content: Option<&Value>,
            display: Option<&Value>,
            details: Option<&Value>,
        ) -> Option<String> {
            self.log.push(format!(
                "session.appendCustomMessageEntry {:?} {:?} {:?} {:?}",
                custom_type, content, display, details
            ));
            match self.append_custom_ids.first() {
                Some(Value::String(_)) => match self.append_custom_ids.remove(0) {
                    Value::String(s) => Some(s),
                    _ => None,
                },
                _ => None,
            }
        }
        fn session_refresh_context(&mut self) {
            self.log.push("session.refreshContext".to_string());
        }
        fn boundary_dispatch_turn_end(&mut self, message: &Value, tool_results: Option<&Value>) {
            self.log.push(format!(
                "boundary.dispatchTurnEndBoundary {message} {:?}",
                tool_results
            ));
        }
        fn get_physical_model(&mut self, provider: &Value, model: &Value) -> Option<Value> {
            let key = format!(
                "{}/{}",
                js_semantics::js_value_to_string(provider),
                js_semantics::js_value_to_string(model)
            );
            self.physical_models.get(&key).cloned()
        }
        fn retry_settings(&mut self) -> Value {
            self.retry_settings.clone()
        }
        fn cache_warmer_on_agent_settled(&mut self) {
            if self.cache_warmer {
                self.log.push("cacheWarmer.onAgentSettled".to_string());
            }
        }
        fn agent_state_messages(&mut self) -> Vec<Value> {
            self.state_messages.clone()
        }
        fn agent_state_model(&mut self) -> Option<Value> {
            self.state_model.clone()
        }
        fn deferred_action(&mut self, index: usize, action: &Value) {
            self.log
                .push(format!("deferred.action {index} {action}"));
        }
    }

    fn assistant_msg(stop: &str, err: Option<&str>) -> Value {
        let mut m = json!({
            "role": "assistant",
            "provider": "p",
            "model": "m",
            "stopReason": stop,
            "usage": {"input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0,
                      "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
        });
        if let Some(e) = err {
            m["errorMessage"] = json!(e);
        }
        m
    }

    #[test]
    fn event_pipeline_ordering_removal_and_flush() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestEventHost::new();
        q.steering_messages = vec!["s1".to_string()];
        q.handle_agent_event(
            &mut host,
            &json!({"type": "message_start", "message": {"role": "user",
                "content": [{"type": "text", "text": "s1"}]}}),
        )
        .unwrap();
        assert!(q.steering_messages.is_empty());
        assert_eq!(host.log.len(), 3);
        assert!(host.log[0].starts_with("listener.emit {\"type\":\"queue_update\""));
        assert!(host.log[1].starts_with("extension.emit {\"type\":\"message_start\""));
        assert!(host.log[2].starts_with("listener.emit {\"type\":\"message_start\""));
        q.handle_agent_event(
            &mut host,
            &json!({"type": "turn_end", "message": {"role": "assistant"}}),
        )
        .unwrap();
        assert_eq!(q.turn_index, 1.0);
        assert!(host.log[3].starts_with("boundary.dispatchTurnEndBoundary"));
        q.pending_custom_messages
            .push(json!({"role": "custom", "customType": "note", "content": "c1"}));
        q.handle_agent_event(
            &mut host,
            &json!({"type": "turn_end", "message": {"role": "assistant"}}),
        )
        .unwrap();
        assert_eq!(q.turn_index, 2.0);
        assert!(q.pending_custom_messages.is_empty());
        assert!(host.log[5].starts_with("boundary.dispatchTurnEndBoundary"));
        assert!(host.log[6].starts_with("listener.emit {\"type\":\"turn_end\""));
        assert!(host.log[7].starts_with("session.appendCustomMessageEntry"));
        assert_eq!(host.log[8], "session.refreshContext");
        assert!(host.log[9].starts_with("listener.emit {\"type\":\"message_start\""));
        assert!(host.log[10].starts_with("listener.emit {\"type\":\"message_end\""));
        q.handle_agent_event(&mut host, &json!({"type": "agent_start"}))
            .unwrap();
        assert_eq!(q.turn_index, 0.0);
    }

    #[test]
    fn agent_end_will_retry_and_auto_retry_end() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestEventHost::new();
        host.retry_settings = json!({"enabled": true, "maxRetries": 3});
        q.retry_attempt = 2.0;
        q.handle_agent_event(
            &mut host,
            &json!({"type": "message_end", "message": assistant_msg("stop", None)}),
        )
        .unwrap();
        assert_eq!(q.retry_attempt, 0.0);
        assert_eq!(q.last_assistant_message.as_ref().unwrap()["stopReason"], "stop");
        q.handle_agent_event(
            &mut host,
            &json!({"type": "agent_end", "messages": [
                {"role": "user"},
                assistant_msg("error", Some("HTTP 503 Service Unavailable"))
            ]}),
        )
        .unwrap();
        q.handle_agent_event(
            &mut host,
            &json!({"type": "agent_end", "messages": [
                assistant_msg("error", Some("Prompt is too long: 200k tokens"))
            ]}),
        )
        .unwrap();
        // agent_end non-retryable limit → false.
        q.handle_agent_event(
            &mut host,
            &json!({"type": "agent_end", "messages": [
                assistant_msg("error", Some("insufficient_quota billing"))
            ]}),
        )
        .unwrap();
        // abort requested → false short-circuit.
        q.agent_run_abort_requested = true;
        q.handle_agent_event(
            &mut host,
            &json!({"type": "agent_end", "messages": [
                assistant_msg("error", Some("HTTP 503 Service Unavailable"))
            ]}),
        )
        .unwrap();
        let retries: Vec<bool> = host
            .log
            .iter()
            .filter(|l| l.starts_with("listener.emit {\"type\":\"agent_end\""))
            .map(|l| {
                let v: Value = serde_json::from_str(&l["listener.emit ".len()..]).unwrap();
                v.get("willRetry").and_then(Value::as_bool).unwrap_or(false)
            })
            .collect();
        assert_eq!(retries, vec![true, false, false, false]);
        q.agent_run_abort_requested = false;
        q.handle_agent_event(
            &mut host,
            &json!({"type": "agent_end", "messages": [{"role": "user"}]}),
        )
        .unwrap();
        let err = q
            .handle_agent_event(&mut host, &json!({"type": "agent_end", "messages": [null]}))
            .unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'message.role')");
        let err = q
            .handle_agent_event(&mut host, &json!({"type": "agent_end"}))
            .unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'event.messages.length')"
        );
    }

    #[test]
    fn message_end_replacement_persistence_and_auto_retry() {
        let mut q = AgentSessionQueue::default();
        let mut host = TestEventHost::new();
        host.retry_settings = json!({"enabled": true, "maxRetries": 2});
        host.append_message_ids = vec![json!("m1")];
        host.emit_message_end_queue = vec![json!({"role": "assistant", "content": null, "stopReason": "stop"})];
        q.retry_attempt = 1.0;
        q.handle_agent_event(
            &mut host,
            &json!({"type": "message_end", "message": assistant_msg("error", Some("server error 503"))}),
        )
        .unwrap();
        let listener_end = host
            .log
            .iter()
            .find(|l| l.starts_with("listener.emit {\"type\":\"message_end\""))
            .unwrap();
        assert!(listener_end.contains("\"content\":[]"));
        assert_eq!(q.last_assistant_message.as_ref().unwrap()["content"], json!([]));
        assert_eq!(q.entry_ids_writes, vec![(0, "m1".to_string())]);
        assert_eq!(q.retry_attempt, 0.0);
        assert!(host
            .log
            .iter()
            .any(|l| l.starts_with("listener.emit {\"type\":\"auto_retry_end\"")));
        q.overflow_recovery_attempted = true;
        host.append_message_ids = vec![json!("m2")];
        q.handle_agent_event(
            &mut host,
            &json!({"type": "message_end", "message": assistant_msg("length", None)}),
        )
        .unwrap();
        assert!(q.overflow_recovery_attempted);
        host.append_message_ids.clear();
        let before = host.log.len();
        q.handle_agent_event(
            &mut host,
            &json!({"type": "message_end", "message": {"role": "bashExecution"}}),
        )
        .unwrap();
        assert_eq!(host.log.len(), before + 2);
        assert!(!host
            .log
            .iter()
            .any(|l| l.starts_with("session.appendMessage {\"role\":\"bashExecution\"")));
    }

    #[test]
    fn retry_predicate_classes_and_type_errors() {
        // isRetryableAssistantError: retryable vs limit vs boundary 429.
        assert!(is_retryable_assistant_error(&assistant_msg(
            "error",
            Some("HTTP 503 Service Unavailable")
        )));
        assert!(!is_retryable_assistant_error(&assistant_msg(
            "error",
            Some("insufficient_quota billing")
        )));
        assert!(!is_retryable_assistant_error(&assistant_msg(
            "error",
            Some("request id xyz4299 rejected")
        )));
        assert!(is_retryable_assistant_error(&assistant_msg(
            "error",
            Some("HTTP 503")
        )));
        let mut m = assistant_msg("error", Some("prompt is too long: 200k tokens"));
        assert!(is_context_overflow(&m, 0.0).unwrap());
        m = json!({
            "role": "assistant", "stopReason": "stop",
            "usage": {"input": 1500, "cacheRead": 0},
        });
        assert!(is_context_overflow(&m, 1000.0).unwrap());
        assert!(!is_context_overflow(&m, 0.0).unwrap()); // cw falsy → case 2 skip
        m = json!({
            "role": "assistant", "stopReason": "length",
            "usage": {"input": 990, "cacheRead": 10, "output": 0},
        });
        assert!(is_context_overflow(&m, 1000.0).unwrap());
        m = json!({"role": "assistant", "stopReason": "stop"});
        let err = is_context_overflow(&m, 1000.0).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'message.usage.input')"
        );
        let mut q = AgentSessionQueue::default();
        let mut host = TestEventHost::new();
        let err = q
            .handle_agent_event(&mut host, &json!({"type": "message_start"}))
            .unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'event.message.role')"
        );
        let err = q
            .handle_agent_event(
                &mut host,
                &json!({"type": "message_start", "message": null}),
            )
            .unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'event.message.role')");
        let mut q2 = AgentSessionQueue::default();
        let mut host2 = TestEventHost::new();
        host2.nested = Some(vec![(
            "tc1".to_string(),
            json!({"calls": [{"name": "x"}], "usage": {"input": 1, "cacheRead": 0, "cacheWrite": 0,
                "cost": {"input": 0.1, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0.1}}}),
        )]);
        q2.handle_agent_event(
            &mut host2,
            &json!({"type": "message_start", "message": {"role": "toolResult", "toolCallId": "tc1",
                "usage": {"input": 10, "cacheRead": 0, "cacheWrite": 0,
                    "cost": {"input": 1, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 1}}}}),
        )
        .unwrap();
        assert!(host2.log[0].starts_with("nested.takeRecord \"tc1\""));
        assert!(host2.log.iter().any(|l| l.starts_with("extension.emit")
            && l.contains("\"nestedCalls\":[{\"name\":\"x\"}]")
            && l.contains("\"input\":11")));
        assert!(host2
            .log
            .iter()
            .any(|l| l.starts_with("listener.emit") && l.contains("\"input\":11")));
        let mut q3 = AgentSessionQueue::default();
        let mut host3 = TestEventHost::new();
        host3.nested = Some(vec![(
            "tc1".to_string(),
            json!({"usage": {"input": 1, "cacheRead": 0}}),
        )]);
        let err = q3
            .handle_agent_event(
                &mut host3,
                &json!({"type": "message_start", "message": {"role": "toolResult", "toolCallId": "tc1",
                    "usage": {"input": 10, "cacheRead": 0}}}),
            )
            .unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'first.cost.input')");
        q2.handle_agent_event(
            &mut host2,
            &json!({"type": "message_start", "message": {"role": "toolResult", "toolCallId": "tc1"}}),
        )
        .unwrap();
        assert!(host2
            .log
            .last()
            .unwrap()
            .contains("\"toolCallId\":\"tc1\"}"));
        assert!(!host2.log.last().unwrap().contains("nestedCalls"));
        q2.handle_agent_event(&mut host2, &json!({"type": "agent_end", "messages": []}))
            .unwrap();
        assert_eq!(host2.nested.as_ref().unwrap().len(), 0);
    }

    #[test]
    fn message_end_array_extension_guard() {
        let mut target = json!([{"a": 1}]);
        let err = replace_message_in_place(&mut target, &json!({"4294967294": "k"}))
            .unwrap_err();
        assert!(err.contains("exceeds limit"), "err={err}");
        assert_eq!(target, json!([{"a": 1}]));
        let mut t2 = json!([1]);
        replace_message_in_place(&mut t2, &json!({"1000000": "k"})).unwrap();
        let a = t2.as_array().unwrap();
        assert_eq!(a.len(), 1_000_001);
        assert_eq!(a[1_000_000], json!("k"));
        assert!(a[..1_000_000].iter().all(|v| v.is_null()));
        let mut t3 = json!([]);
        let err = replace_message_in_place(&mut t3, &json!({"10000000": "k"})).unwrap_err();
        assert!(err.contains("exceeds limit"), "err={err}");
    }

    struct SessionCommandOps {
        data: Vec<Vec<u8>>,
        exit: crate::tools::bash_executor::BashExitCode,
        error: Option<String>,
        seen_command: Option<Value>,
        seen_cwd: Option<Value>,
    }
    impl crate::tools::bash_executor::BashExecOps for SessionCommandOps {
        fn exec(
            &mut self,
            command: Option<&Value>,
            cwd: Option<&Value>,
            _timeout: Option<&Value>,
            _env: Option<&Value>,
            _signal_aborted: Option<bool>,
            sink: &mut dyn FnMut(&[u8]),
        ) -> Result<crate::tools::bash_executor::BashExitCode, String> {
            self.seen_command = command.cloned();
            self.seen_cwd = cwd.cloned();
            for d in &self.data {
                sink(d);
            }
            if let Some(e) = &self.error {
                return Err(e.clone());
            }
            Ok(self.exit)
        }
    }

    struct SessionFileOps;
    impl crate::tools::bash_executor::TempStreamHost for SessionFileOps {
        fn create_output_file_stream(&mut self, _p: &str, _e: &str) -> (String, usize) {
            ("p.log".into(), 1)
        }
        fn stream_write_text(&mut self, _h: usize, _t: &str) {}
        fn stream_write_bytes(&mut self, _h: usize, _d: &[u8]) {}
        fn stream_end(&mut self, _h: usize) {}
    }

    impl BashSessionHost for TestEventHost {
        fn settings_get_shell_command_prefix(&mut self) -> Option<Value> {
            self.bash_prefix.clone()
        }
        fn settings_get_shell_path(&mut self) -> Option<Value> {
            None
        }
        fn session_get_cwd(&mut self) -> Option<Value> {
            self.bash_cwd.clone()
        }
        fn bash_on_chunk(&mut self, delta: &str) {
            self.bash_chunk_log.push(delta.to_string());
        }
    }

    fn bash_test_state() -> (AgentSessionBash, TestEventHost) {
        let mut host = TestEventHost::new();
        host.bash_cwd = Some(json!("/w"));
        (
            AgentSessionBash {
                q: AgentSessionQueue::default(),
                bash_abort_controllers: Vec::new(),
                pending_bash_messages: Vec::new(),
            },
            host,
        )
    }

    #[test]
    fn bash_execute_records_message_and_updates_event() {
        let (mut bash, mut host) = bash_test_state();
        let mut ops = SessionCommandOps {
            data: vec![b"hello".to_vec()],
            exit: crate::tools::bash_executor::BashExitCode::Code(0.0),
            error: None,
            seen_command: None,
            seen_cwd: None,
        };
        let mut files = SessionFileOps;
        let res = bash.execute_bash(
            &mut host, &mut ops, &mut files, Some(&json!("ls")), false, Some(&json!("t1")), None,
        );
        let wire = res.unwrap();
        assert_eq!(
            wire,
            json!({"output": "hello", "exitCode": 0, "cancelled": false, "truncated": false})
        );
        assert_eq!(ops.seen_command.as_ref().unwrap(), &json!("ls"));
        assert_eq!(ops.seen_cwd.as_ref().unwrap(), &json!("/w"));
        // recordBashResult non-streaming → appendMessage + refreshContext.
        let appended: Vec<&String> = host.log.iter().filter(|l| l.starts_with("session.appendMessage")).collect();
        assert_eq!(appended.len(), 1);
        assert!(appended[0].contains("\"role\":\"bashExecution\""), "msg={}", appended[0]);
        assert!(appended[0].contains("\"command\":\"ls\""), "msg={}", appended[0]);
        assert!(appended[0].contains("\"timestamp\":1750000000000"), "msg={}", appended[0]);
        assert!(!appended[0].contains("excludeFromContext"), "msg={}", appended[0]);
        assert!(host.log.iter().any(|l| l == "session.refreshContext"));
        let ev = bash.q.event_log.last().unwrap();
        assert_eq!(ev, &json!({"type": "bash_execution_update", "id": "t1", "delta": "hello"}));
        assert!(host.bash_chunk_log.is_empty());
        assert!(!bash.is_bash_running());
        assert!(!bash.has_pending_bash_messages());
    }

    #[test]
    fn bash_prefix_resolved_command_and_streaming_defer() {
        let (mut bash, mut host) = bash_test_state();
        host.bash_prefix = Some(json!("set -e"));
        bash.q.is_streaming = true;
        let mut ops = SessionCommandOps {
            data: vec![b"out".to_vec()],
            exit: crate::tools::bash_executor::BashExitCode::Code(0.0),
            error: None,
            seen_command: None,
            seen_cwd: None,
        };
        let mut files = SessionFileOps;
        bash.execute_bash(
            &mut host, &mut ops, &mut files, Some(&json!("ls")), true, None, Some(json!(true)),
        )
        .unwrap();
        // resolvedCommand = `${prefix}\n${command}`.
        assert_eq!(ops.seen_command.as_ref().unwrap(), &json!("set -e\nls"));
        assert_eq!(bash.pending_bash_messages.len(), 1);
        assert!(!host.log.iter().any(|l| l.starts_with("session.appendMessage")));
        assert_eq!(host.bash_chunk_log, vec!["out".to_string()]);
        assert_eq!(
            bash.q.event_log.last().unwrap(),
            &json!({"type": "bash_execution_update", "delta": "out"})
        );
        let msg = &bash.pending_bash_messages[0];
        assert_eq!(msg.get("excludeFromContext").unwrap(), &json!(true));
        assert!(bash.has_pending_bash_messages());
        bash.flush_pending_bash_messages(&mut host);
        assert!(bash.pending_bash_messages.is_empty());
        let appends = host.log.iter().filter(|l| l.starts_with("session.appendMessage")).count();
        let refreshes = host.log.iter().filter(|l| l.as_str() == "session.refreshContext").count();
        assert_eq!(appends, 1);
        assert_eq!(refreshes, 1);
        bash.flush_pending_bash_messages(&mut host);
        let refreshes2 = host.log.iter().filter(|l| l.as_str() == "session.refreshContext").count();
        assert_eq!(refreshes2, 1);
    }

    #[test]
    fn bash_abort_flag_mechanics_and_null_result_typeerror() {
        let (mut bash, mut host) = bash_test_state();
        bash.bash_abort_controllers.push(false);
        assert!(bash.is_bash_running());
        bash.abort_bash();
        assert!(bash.bash_abort_controllers[0]); // abort() = set flag
        bash.bash_abort_controllers.pop();
        assert!(!bash.is_bash_running());
        let err = bash.record_bash_result(&mut host, Some(&json!("ls")), &Value::Null, None).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'result.output')");
        bash.record_bash_result(&mut host, Some(&json!("ls")), &json!(5), None).unwrap();
        let msg = host.log[0].clone();
        assert!(msg.starts_with("session.appendMessage"));
        let m = msg.strip_prefix("session.appendMessage ").unwrap();
        let parsed: Value = serde_json::from_str(m).unwrap();
        assert_eq!(parsed.get("role").unwrap(), &json!("bashExecution"));
        assert!(parsed.get("output").is_none());
        assert!(parsed.get("exitCode").is_none());
        assert!(parsed.get("cancelled").is_none());
        assert!(parsed.get("truncated").is_none());
        assert!(parsed.get("fullOutputPath").is_none());
    }
}

#[cfg(test)]
mod session_lifecycle_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spread_assign_overwrite_keeps_position() {
        let base = json!({"messages": [9], "a": 1.0});
        let out = js_spread_assign(&base, "messages", json!([]));
        let keys: Vec<&String> = out.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["messages", "a"], "old key keeps position");
        assert_eq!(out["messages"], json!([]));
        assert_eq!(out["a"], json!(1.0));
    }

    #[test]
    fn spread_assign_new_key_appends() {
        let base = json!({"a": 1.0, "b": 2.0});
        let out = js_spread_assign(&base, "messages", json!([1.0]));
        let keys: Vec<&String> = out.as_object().unwrap().keys().collect();
        assert_eq!(keys, vec!["a", "b", "messages"], "new key appended at end");
    }

    #[test]
    fn spread_assign_nullish_and_array_base() {
        // {...null} = {}; {...[1,2]} = {"0":1,"1":2}; {..."ab"} = unit UTF-16.
        assert_eq!(js_spread_assign(&Value::Null, "m", json!(1)), json!({"m": 1}));
        let arr = js_spread_assign(&json!([1, 2]), "m", json!(1));
        assert_eq!(arr["0"], json!(1));
        assert_eq!(arr["1"], json!(2));
        let s = js_spread_assign(&json!("ab"), "m", json!(1));
        assert_eq!(s["0"], json!("a"));
        assert_eq!(s["1"], json!("b"));
    }

    #[test]
    fn estimate_messages_tokens_sums() {
        let msgs = json!([
            {"role": "assistant", "content": [{"type": "text", "text": "hello"}]},
            {"role": "user", "content": [{"type": "image", "data": "x"}]},
        ]);
        let t = estimate_messages_tokens(Some(&msgs)).unwrap();
        // "hello" = ceil(5/4)=2; image = ESTIMATED_IMAGE_CHARS 4800/4 = 1200
        assert_eq!(t, json!(1202.0));
    }

    #[test]
    fn estimate_messages_tokens_for_of_raw_errors() {
        assert_eq!(
            estimate_messages_tokens(None).unwrap_err(),
            "undefined is not an object (evaluating 'messages')"
        );
        assert_eq!(
            estimate_messages_tokens(Some(&Value::Null)).unwrap_err(),
            "null is not an object (evaluating 'messages')"
        );
        assert_eq!(
            estimate_messages_tokens(Some(&json!(123))).unwrap_err(),
            "number is not iterable"
        );
        assert_eq!(
            estimate_messages_tokens(Some(&json!(true))).unwrap_err(),
            "true is not iterable"
        );
        assert_eq!(
            estimate_messages_tokens(Some(&json!({}))).unwrap_err(),
            "{} is not iterable"
        );
        let t = estimate_messages_tokens(Some(&json!("ab"))).unwrap();
        assert_eq!(t, json!(0.0));
    }

    struct ZeroHost {
        log: Vec<Value>,
        retry_settings: Option<Value>,
    }
    impl ZeroHost {
        fn new() -> Self {
            Self { log: Vec::new(), retry_settings: None }
        }
        fn with_retry_settings(mut self, v: Value) -> Self {
            self.retry_settings = Some(v);
            self
        }
    }
    impl QueueHost for ZeroHost {
        fn agent_steer(&mut self, _m: &Value) {}
        fn agent_follow_up(&mut self, _m: &Value) {}
        fn agent_clear_all_queues(&mut self) {}
        fn extension_get_command(&mut self, _n: &str) -> bool {
            false
        }
        fn extension_has_input_handlers(&mut self) -> bool {
            false
        }
        fn extension_emit_input(
            &mut self,
            _t: &str,
            _i: Option<&Vec<Value>>,
            _s: &str,
            _b: Option<&str>,
        ) -> Result<InputHandlerResult, String> {
            Ok(InputHandlerResult::Passthrough)
        }
        fn extension_emit(&mut self, _e: &Value) {}
        fn extension_emit_error(&mut self, _p: &Value) {}
        fn skills(&mut self) -> Vec<SkillEntryView> {
            Vec::new()
        }
        fn prompt_templates(&mut self) -> Vec<crate::prompt_templates::PromptTemplate> {
            Vec::new()
        }
        fn fs_read_file(&mut self, _p: &str) -> Result<String, String> {
            Err("ENOENT".into())
        }
        fn now_ms(&mut self) -> f64 {
            0.0
        }
        fn settings_get_steering_mode(&mut self) -> String {
            "all".into()
        }
        fn settings_set_steering_mode(&mut self, _m: &str) {}
        fn settings_get_follow_up_mode(&mut self) -> String {
            "all".into()
        }
        fn settings_set_follow_up_mode(&mut self, _m: &str) {}
        fn listener_emit(&mut self, e: &Value) {
            self.log.push(json!({"call": "listener.emit", "event": e}));
        }
    }
    impl EventHost for ZeroHost {
        fn agent_abort(&mut self) {}
        fn nested_is_active(&mut self) -> bool {
            false
        }
        fn nested_take_record(&mut self, _t: Option<&Value>) -> Option<Value> {
            None
        }
        fn nested_clear(&mut self) {}
        fn extension_has_handlers(&mut self, _t: &str) -> bool {
            false
        }
        fn extension_emit_message_end(&mut self, _e: &Value) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn session_append_message(&mut self, _m: &Value) -> Option<String> {
            None
        }
        fn session_append_custom_entry(
            &mut self,
            _c: Option<&Value>,
            _ct: Option<&Value>,
            _d: Option<&Value>,
            _dt: Option<&Value>,
        ) -> Option<String> {
            None
        }
        fn session_refresh_context(&mut self) {}
        fn boundary_dispatch_turn_end(&mut self, _m: &Value, _t: Option<&Value>) {}
        fn get_physical_model(&mut self, _p: &Value, _m: &Value) -> Option<Value> {
            None
        }
        fn retry_settings(&mut self) -> Value {
            json!({})
        }
        fn cache_warmer_on_agent_settled(&mut self) {}
        fn agent_state_messages(&mut self) -> Vec<Value> {
            Vec::new()
        }
        fn agent_state_model(&mut self) -> Option<Value> {
            None
        }
        fn deferred_action(&mut self, _i: usize, _a: &Value) {}
    }
    impl CompactionHost for ZeroHost {
        fn settings_compaction_settings(&mut self, _m: Option<&Value>) -> Option<Value> {
            None
        }
        fn settings_retry_settings_raw(&mut self) -> Option<Value> {
            self.retry_settings.clone()
        }
        fn settings_get_retry_enabled(&mut self) -> bool {
            false
        }
        fn settings_set_retry_enabled(&mut self, _e: bool) {}
        fn settings_get_compaction_enabled(&mut self) -> bool {
            false
        }
        fn settings_set_compaction_enabled(&mut self, _e: bool) {}
        fn agent_has_queued_messages(&mut self) -> bool {
            false
        }
        fn agent_state_thinking_level(&mut self) -> Option<Value> {
            None
        }
        fn agent_stream_is_simple(&mut self) -> bool {
            false
        }
        fn summarization_stream(
            &mut self,
            _m: &Value,
            _c: &Value,
            _o: &Value,
        ) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn summarization_sleep(&mut self, _d: &Value, _a: bool) -> Result<(), String> {
            Ok(())
        }
        fn model_runtime_resolve_model(
            &mut self,
            _m: &Value,
            _ms: &Value,
            _o: &Value,
        ) -> Result<GetAuthOutcome, String> {
            Ok(GetAuthOutcome { value: None, aborted: false, error: None })
        }
        fn model_runtime_required_auth(&mut self, _m: &Value) -> Result<GetAuthOutcome, String> {
            Ok(GetAuthOutcome { value: None, aborted: false, error: None })
        }
        fn model_runtime_get_auth(
            &mut self,
            _m: &Value,
            _o: &Value,
        ) -> Result<GetAuthOutcome, String> {
            Ok(GetAuthOutcome { value: None, aborted: false, error: None })
        }
        fn extension_emit_result(&mut self, _e: &Value) -> Result<ExtEmitOutcome, String> {
            Ok(ExtEmitOutcome { value: None, aborted: false, error: None })
        }
        fn provider_login_help(&mut self) -> String {
            "[login-help:scripted]".into()
        }
    }

    #[test]
    fn finish_cancelled_retry_strict_zero() {
        let mut host = ZeroHost::new();
        let mut s = session();
        s.finish_cancelled_retry(&mut host);
        assert!(s.q.event_log.is_empty(), "attempt 0 produces no event");

        let mut host = ZeroHost::new();
        let mut s = session();
        s.q.retry_attempt = -1.0;
        s.finish_cancelled_retry(&mut host);
        assert_eq!(s.q.event_log.len(), 1);
        assert_eq!(s.q.event_log[0]["type"], "auto_retry_end");
        assert_eq!(s.q.event_log[0]["attempt"], json!(-1.0));
        assert_eq!(s.q.retry_attempt, 0.0, "counter reset to 0");
    }

    #[test]
    fn is_retryable_error_detail_delegates_to_queue() {
        let mut host = ZeroHost::new();
        let s = session();
        let msg = json!({"role": "assistant", "provider": "p", "stopReason": "error", "errorMessage": "rate limit"});
        assert!(s.is_retryable_error_detail(&mut host, &msg).unwrap());
    }

    #[test]
    fn weakmap_last_write_wins() {
        let mut s = session();
        s.entry_ids.push((0, Some(json!("first"))));
        s.entry_ids.push((0, Some(json!("second"))));
        assert_eq!(
            s.weakmap_get(Some(0)).unwrap().unwrap(),
            json!("second"),
            "WeakMap.set OVERWRITE — last get wins"
        );
    }

    #[test]
    fn prepare_retry_absent_message_throws_undefined_typeerror() {
        let mut host = ZeroHost::new().with_retry_settings(json!({
            "enabled": true, "maxRetries": 5, "retryDelayMs": 10
        }));
        let mut s = session();
        let err = s.prepare_retry(&mut host, None, None).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'message.errorMessage')"
        );
        assert!(s.q.event_log.is_empty());
        assert_eq!(s.q.retry_attempt, 1.0);
    }

    #[test]
    fn prepare_retry_null_message_throws_null_typeerror() {
        let mut host = ZeroHost::new().with_retry_settings(json!({
            "enabled": true, "maxRetries": 5, "retryDelayMs": 10
        }));
        let mut s = session();
        let err = s
            .prepare_retry(&mut host, None, Some(&Value::Null))
            .unwrap_err();
        assert_eq!(
            err,
            "null is not an object (evaluating 'message.errorMessage')"
        );
    }

    #[test]
    fn prepare_retry_settings_gate_precedes_message_read() {
        let mut host = ZeroHost::new();
        let mut s = session();
        let err = s.prepare_retry(&mut host, None, None).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'settings.enabled')"
        );
    }

    #[test]
    fn prepare_retry_absent_max_retries_proceeds_then_throws_message() {
        let mut host = ZeroHost::new().with_retry_settings(json!({
            "enabled": true, "retryDelayMs": 10
        }));
        let mut s = session();
        let err = s.prepare_retry(&mut host, None, None).unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'message.errorMessage')"
        );
        assert_eq!(s.q.retry_attempt, 1.0, "counter advances without going backward");
        assert!(s.q.event_log.is_empty());
    }

    #[test]
    fn prepare_retry_absent_max_retries_emits_event_drops_max_attempts() {
        let mut host = ZeroHost::new().with_retry_settings(json!({
            "enabled": true, "retryDelayMs": 10
        }));
        let mut s = session();
        let msg = json!({"role": "assistant", "content": [], "errorMessage": "boom", "stopReason": "error"});
        let r = s
            .prepare_retry(&mut host, None, Some(&msg))
            .expect("retry continues");
        assert!(r);
        assert_eq!(s.q.event_log.len(), 1);
        let ev = &s.q.event_log[0];
        assert_eq!(ev["type"], "auto_retry_start");
        assert!(ev.get("maxAttempts").is_none(), "absent maxAttempts dropped");
        assert_eq!(ev["attempt"], json!(1.0));
        assert_eq!(ev["delayMs"], json!(60000.0));
        assert_eq!(ev["errorMessage"], "boom");
        assert_eq!(s.q.retry_attempt, 1.0);
    }

    #[test]
    fn prepare_retry_null_max_retries_returns_false_exhausted() {
        let mut host = ZeroHost::new().with_retry_settings(json!({
            "enabled": true, "maxRetries": Value::Null, "retryDelayMs": 10
        }));
        let mut s = session();
        let msg = json!({"role": "assistant", "content": [], "errorMessage": "boom", "stopReason": "error"});
        let r = s
            .prepare_retry(&mut host, None, Some(&msg))
            .expect("gate maxRetries");
        assert!(!r);
        assert_eq!(s.q.retry_attempt, 0.0, "counter rolled back");
        assert!(s.q.event_log.is_empty(), "message not read");
    }

    #[test]
    fn exceeds_threshold_absent_projection_throws_undefined_typeerror() {
        let mut host = ZeroHost::new();
        let mut s = session();
        let model = json!({"provider": "p", "id": "m", "contextWindow": 100, "maxTokens": 50});
        let err = s
            .exceeds_compaction_threshold(&mut host, Some(&model), None)
            .unwrap_err();
        assert_eq!(
            err,
            "undefined is not an object (evaluating 'projection.messages')"
        );
    }

    #[test]
    fn exceeds_threshold_null_projection_throws_null_typeerror() {
        let mut host = ZeroHost::new();
        let mut s = session();
        let model = json!({"provider": "p", "id": "m", "contextWindow": 100, "maxTokens": 50});
        let err = s
            .exceeds_compaction_threshold(&mut host, Some(&model), Some(&Value::Null))
            .unwrap_err();
        assert_eq!(
            err,
            "null is not an object (evaluating 'projection.messages')"
        );
    }

    #[test]
    fn sm_stub_get_branch_walk() {
        let entries = vec![
            json!({"type": "message", "id": "m1", "parentId": null, "timestamp": 1.0}),
            json!({"type": "message", "id": "m2", "parentId": "m1", "timestamp": 2.0}),
            json!({"type": "message", "id": "m3", "parentId": "m2", "timestamp": 3.0}),
        ];
        let sm = CompactSessionManager::new(
            entries,
            vec![None, None, None],
            json!("m3"),
            vec!["x".into()],
            0.0,
            None,
            None,
        );
        let branch = sm.get_branch();
        let ids: Vec<&str> = branch.iter().map(|e| e["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["m1", "m2", "m3"], "leaf-to-root reversed");

        let sm2 = CompactSessionManager::new(
            vec![json!({"type": "message", "id": "m1", "parentId": null})],
            vec![None],
            json!(123),
            vec!["x".into()],
            0.0,
            None,
            None,
        );
        assert!(sm2.get_branch().is_empty());

        let sm3 = CompactSessionManager::new(
            vec![
                json!({"type": "message", "id": "m1", "parentId": null}),
                json!({"type": "message", "id": "m2", "parentId": ""}),
            ],
            vec![None, None],
            json!("m2"),
            vec!["x".into()],
            0.0,
            None,
            None,
        );
        assert_eq!(sm3.get_branch().len(), 1);
    }

    #[test]
    fn sm_stub_get_entries_null_entry_typeerror() {
        let sm = CompactSessionManager::new(
            vec![Value::Null],
            vec![None],
            Value::Null,
            vec![],
            0.0,
            None,
            None,
        );
        assert_eq!(
            sm.get_entries().unwrap_err(),
            "null is not an object (evaluating 'e.type')"
        );
    }

    fn session() -> AgentSessionCompact {
        AgentSessionCompact {
            q: AgentSessionQueue::default(),
            manual_compaction_active: false,
            manual_compaction_aborted: false,
            auto_compaction_active: false,
            auto_compaction_aborted: false,
            retry_abort_active: false,
            retry_abort_aborted: false,
            branch_summary_aborted: false,
            bug_report_signal_aborted: false,
            failed_response: None,
            entry_ids: Vec::new(),
            is_before_settle: false,
            abort_during_before_settle: false,
            cancelled_by_extension: false,
            agent_state_tools: Vec::new(),
            request_projection_installed: false,
            prepare_request_prev: Vec::new(),
            messages: Vec::new(),
            sm: CompactSessionManager::new(
                Vec::new(),
                Vec::new(),
                Value::Null,
                Vec::new(),
                0.0,
                None,
                None,
            ),
        }
    }

    #[test]
    fn find_persisted_branch_scan_identity() {
        let mut s = session();
        s.messages = vec![json!({"role": "user"}), json!({"role": "assistant"})];
        s.sm = CompactSessionManager::new(
            vec![
                json!({"type": "message", "id": "m1", "parentId": null, "message": {"__msgRef": 0}}),
                json!({"type": "message", "id": "m2", "parentId": "m1", "message": {"__msgRef": 1}}),
            ],
            vec![Some(0), Some(1)],
            json!("m2"),
            vec![],
            0.0,
            None,
            None,
        );
        assert_eq!(
            s.find_persisted_message_entry_id(Some(1)).unwrap().unwrap(),
            json!("m2")
        );
        assert_eq!(s.find_persisted_message_entry_id(None).unwrap(), None);
    }

    #[test]
    fn find_persisted_projection_fallback_sets_weakmap() {
        let mut s = session();
        s.messages = vec![json!({"role": "user", "content": [{"type": "text", "text": "u"}]})];
        s.sm = CompactSessionManager::new(
            vec![json!({
                "type": "compaction", "id": "c1", "parentId": null, "timestamp": 1.0,
                "summary": "s", "tokensBefore": 1, "firstKeptEntryId": "c1",
                "compactionSummaryMessage": {"role": "compactionSummary", "summary": "s", "timestamp": 1.0},
                "systemMessage": null,
                "keptEntryIds": []
            })],
            vec![None],
            json!("c1"),
            vec![],
            0.0,
            None,
            None,
        );
        let first = s.find_persisted_message_entry_id(Some(0)).unwrap();
        let _ = first;
        let _ = s.find_persisted_message_entry_id(Some(0)).unwrap();
        assert!(
            !s.entry_ids.is_empty(),
            "fallback WeakMap.set message (last-wins)"
        );
    }
}

impl AgentSessionCompact {
    pub(crate) fn routed_model(&mut self, host: &mut dyn CompactionHost) -> Option<Value> {
        let model = host.agent_state_model()?;
        if !is_virtual_model(&model) {
            return None;
        }
        let mut latest: Option<Value> = None;
        for m in self.messages.iter().rev() {
            if m.is_null() {
                return None;
            }
            if m.get("role").and_then(Value::as_str) == Some("assistant")
                && m.get("stopReason").and_then(Value::as_str) != Some("error")
                && m.get("stopReason").and_then(Value::as_str) != Some("aborted")
            {
                latest = Some(m.clone());
                break;
            }
        }
        let latest = latest?;
        let physical = host.get_physical_model(
            latest.get("provider").unwrap_or(&Value::Null),
            latest.get("model").unwrap_or(&Value::Null),
        );
        match physical {
            Some(m) if js_semantics::js_truthy(&m) => {
                let mut out = Map::new();
                out.insert("model".into(), m);
                if let Some(tl) = latest.get("thinkingLevel") {
                    out.insert("thinkingLevel".into(), tl.clone());
                }
                Some(Value::Object(out))
            }
            _ => Some(json!(false)),
        }
    }

    pub fn limits_model(&mut self, host: &mut dyn CompactionHost) -> Option<Value> {
        let routed = self.routed_model(host);
        let routed_model = match &routed {
            Some(v) if v.is_object() => v.get("model").cloned(),
            _ => None, // false/undefined → undefined
        };
        routed_model.or_else(|| host.agent_state_model())
    }

    pub fn get_session_stats(&mut self, host: &mut dyn CompactionHost) -> Result<Value, String> {
        let mut user_messages = 0.0_f64;
        let mut assistant_messages = 0.0_f64;
        let mut tool_results = 0.0_f64;
        let mut total_messages = 0.0_f64;
        let mut tool_calls = 0.0_f64;
        enum AccVal {
            Num(f64),
            Str(String),
        }
        fn acc_to_string(a: &AccVal) -> String {
            match a {
                AccVal::Num(n) => js_semantics::js_number_to_string(*n),
                AccVal::Str(s) => s.clone(),
            }
        }
        fn acc_prim_str(v: Option<&Value>) -> Option<String> {
            match v {
                Some(Value::String(s)) => Some(s.clone()),
                Some(o @ (Value::Object(_) | Value::Array(_))) => {
                    Some(js_semantics::js_value_to_string(o))
                }
                _ => None,
            }
        }
        fn acc_add(acc: &AccVal, v: Option<&Value>) -> AccVal {
            if let Some(x) = acc_prim_str(v) {
                return AccVal::Str(format!("{}{x}", acc_to_string(acc)));
            }
            match (acc, v) {
                (AccVal::Str(s), _) => {
                    let x = match v {
                        None => "undefined".to_string(),
                        Some(Value::Null) => "null".to_string(),
                        Some(Value::Bool(true)) => "true".to_string(),
                        Some(Value::Bool(false)) => "false".to_string(),
                        Some(Value::Number(n)) => {
                            js_semantics::js_number_to_string(n.as_f64().unwrap_or(f64::NAN))
                        }
                        _ => unreachable!("acc_prim_str captures string/object/array"),
                    };
                    AccVal::Str(format!("{s}{x}"))
                }
                (AccVal::Num(n), _) => {
                    let rhs = match v {
                        None => f64::NAN,
                        Some(Value::Null) => 0.0,
                        Some(Value::Bool(true)) => 1.0,
                        Some(Value::Bool(false)) => 0.0,
                        Some(Value::Number(num)) => num.as_f64().unwrap_or(f64::NAN),
                        _ => unreachable!("acc_prim_str captures string/object/array"),
                    };
                    AccVal::Num(n + rhs)
                }
            }
        }
        let acc_wire = |a: &AccVal| -> Value {
            match a {
                AccVal::Str(s) => Value::String(s.clone()),
                AccVal::Num(n) => js_num_value(*n),
            }
        };
        let mut totals = std::array::from_fn(|_| AccVal::Num(0.0));
        let add_usage = |totals: &mut [AccVal; 5], usage: Option<&Value>| -> Result<(), String> {
            let usage = match usage {
                None => {
                    return Err(
                        "undefined is not an object (evaluating 'usage.input')".to_string()
                    )
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'usage.input')".to_string())
                }
                Some(u) => u,
            };
            let input = usage.get("input");
            let output = usage.get("output");
            let cache_read = usage.get("cacheRead");
            let cache_write = usage.get("cacheWrite");
            let cost = usage.get("cost");
            let cost_total = match cost {
                None | Some(Value::Null) => {
                    let kind = match cost {
                        Some(_) => "null",
                        _ => "undefined",
                    };
                    return Err(format!(
                        "{kind} is not an object (evaluating 'usage.cost.total')"
                    ));
                }
                Some(c) => c.get("total"),
            };
            totals[0] = acc_add(&totals[0], input);
            totals[1] = acc_add(&totals[1], output);
            totals[2] = acc_add(&totals[2], cache_read);
            totals[3] = acc_add(&totals[3], cache_write);
            totals[4] = acc_add(&totals[4], cost_total);
            Ok(())
        };
        for entry in self.sm.get_entries()? {
            if entry.is_null() {
                return Err("null is not an object (evaluating 'entry.type')".to_string());
            }
            let etype = entry.get("type").and_then(Value::as_str);
            if etype == Some("usage") {
                add_usage(&mut totals, entry.get("usage"))?;
            } else if (etype == Some("branch_summary") || etype == Some("compaction"))
                && entry
                    .get("usage")
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false)
            {
                add_usage(&mut totals, entry.get("usage"))?;
            }
            if etype != Some("message") {
                continue;
            }
            total_messages += 1.0;
            let message = entry.get("message").cloned().unwrap_or(Value::Null);
            if message.is_null() {
                return Err("null is not an object (evaluating 'message.role')".to_string());
            }
            match message.get("role").and_then(Value::as_str) {
                Some("user") => user_messages += 1.0,
                Some("toolResult") => {
                    tool_results += 1.0;
                    if message
                        .get("usage")
                        .map(js_semantics::js_truthy)
                        .unwrap_or(false)
                    {
                        add_usage(&mut totals, message.get("usage"))?;
                    }
                }
                Some("assistant") => {
                    assistant_messages += 1.0;
                    // if (Array.isArray(assistantMsg.content)) — toolCalls filter.
                    if let Some(Value::Array(content)) = message.get("content") {
                        for c in content {
                            if c.is_null() {
                                return Err(
                                    "null is not an object (evaluating 'c.type')".to_string()
                                );
                            }
                            if c.get("type").and_then(Value::as_str) == Some("toolCall") {
                                tool_calls += 1.0;
                            }
                        }
                    }
                    add_usage(&mut totals, message.get("usage"))?;
                }
                _ => {}
            }
        }
        // contextUsage: this.getContextUsage() — undefined → key DROP.
        let context_usage = self.get_context_usage(host)?;
        let mut out = Map::new();
        if let Some(sf) = &self.sm.session_file {
            out.insert("sessionFile".into(), sf.clone());
        }
        if let Some(si) = &self.sm.session_id {
            out.insert("sessionId".into(), si.clone());
        }
        out.insert("userMessages".into(), json!(user_messages));
        out.insert("assistantMessages".into(), json!(assistant_messages));
        out.insert("toolCalls".into(), json!(tool_calls));
        out.insert("toolResults".into(), json!(tool_results));
        out.insert("totalMessages".into(), json!(total_messages));
        fn acc_add_acc(a: &AccVal, b: &AccVal) -> AccVal {
            match (a, b) {
                (AccVal::Str(x), _) => AccVal::Str(format!("{x}{}", acc_to_string(b))),
                (_, AccVal::Str(y)) => AccVal::Str(format!("{}{y}", acc_to_string(a))),
                (AccVal::Num(x), AccVal::Num(y)) => AccVal::Num(x + y),
            }
        }
        let total_tokens = acc_add_acc(
            &acc_add_acc(&acc_add_acc(&totals[0], &totals[1]), &totals[2]),
            &totals[3],
        );
        out.insert(
            "tokens".into(),
            json!({
                "input": acc_wire(&totals[0]),
                "output": acc_wire(&totals[1]),
                "cacheRead": acc_wire(&totals[2]),
                "cacheWrite": acc_wire(&totals[3]),
                "total": acc_wire(&total_tokens),
            }),
        );
        out.insert("cost".into(), acc_wire(&totals[4]));
        if let Some(cu) = context_usage {
            out.insert("contextUsage".into(), cu);
        }
        Ok(Value::Object(out))
    }

    pub fn get_context_usage(
        &mut self,
        host: &mut dyn CompactionHost,
    ) -> Result<Option<Value>, String> {
        // const model = this._limitsModel();
        let Some(model) = self.limits_model(host) else {
            return Ok(None);
        };
        // const contextWindow = model.contextWindow ?? 0;
        let context_window = match model.get("contextWindow") {
            None | Some(Value::Null) => json!(0),
            Some(v) => v.clone(),
        };
        // if (contextWindow <= 0) return undefined;
        if js_to_number_loose(&context_window) <= 0.0 {
            return Ok(None);
        }
        let projection = self.sm.build_session_projection()?;
        let branch = self.sm.get_branch();
        let latest_compaction = crate::session_projection::get_latest_compaction_entry(&branch);
        if let Some(lc) = &latest_compaction {
            // const projectedAssistants = new Set(projection.entries.flatMap(...));
            let proj_entries = projection
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut projected_assistants: Vec<Value> = Vec::new();
            for entry in &proj_entries {
                if entry.is_null() {
                    return Err(
                        "null is not an object (evaluating 'entry.messages.some')".to_string()
                    );
                }
                let msgs = match entry.get("messages") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(Value::Null) => {
                        return Err(
                            "null is not an object (evaluating 'entry.messages.some')"
                                .to_string(),
                        )
                    }
                    _ => {
                        return Err(
                            "undefined is not an object (evaluating 'entry.messages.some')"
                                .to_string(),
                        )
                    }
                };
                let mut hit = false;
                for message in &msgs {
                    if message.is_null() {
                        return Err(
                            "null is not an object (evaluating 'message.role')".to_string()
                        );
                    }
                    let stop = message.get("stopReason").and_then(Value::as_str);
                    if message.get("role").and_then(Value::as_str) == Some("assistant")
                        && stop != Some("aborted")
                        && stop != Some("error")
                    {
                        let tokens = crate::compaction_core::calculate_context_tokens(
                            message.get("usage"),
                        )?;
                        if js_to_number_loose(&tokens) > 0.0 {
                            hit = true;
                            break;
                        }
                    }
                }
                if hit {
                    projected_assistants.push(entry.get("sourceEntry").cloned().unwrap_or(Value::Null).get("id").cloned().unwrap_or(Value::Null));
                }
            }
            // const compactionIndex = branch.findIndex((entry) => entry.id === latestCompaction.id);
            let mut compaction_index: i64 = -1;
            for (i, entry) in branch.iter().enumerate() {
                if entry.is_null() {
                    return Err("null is not an object (evaluating 'entry.id')".to_string());
                }
                if js_strict_eq(
                    entry.get("id"),
                    lc.get("id"),
                ) {
                    compaction_index = i as i64;
                    break;
                }
            }
            // const hasPostCompactionUsage = branch.slice(+1).some(
            //   (entry) => projectedAssistants.has(entry.id));
            let mut has_post = false;
            if compaction_index >= 0 {
                for entry in &branch[(compaction_index as usize + 1)..] {
                    if entry.is_null() {
                        return Err("null is not an object (evaluating 'entry.id')".to_string());
                    }
                    let id = entry.get("id").cloned().unwrap_or(Value::Null);
                    let in_set = projected_assistants
                        .iter()
                        .any(|sid| js_strict_eq(Some(sid), Some(&id)));
                    if in_set {
                        has_post = true;
                        break;
                    }
                }
            }
            if !has_post {
                return Ok(Some(json!({
                    "tokens": Value::Null,
                    "contextWindow": context_window,
                    "percent": Value::Null,
                })));
            }
        }
        // const estimate = estimateProjectedContextTokens(projection, branch);
        let estimate =
            crate::compaction_core::estimate_projected_context_tokens(Some(&projection), &branch)?;
        let tokens_num = js_to_number_loose(&estimate.tokens);
        let window_num = js_to_number_loose(&context_window);
        let percent = (tokens_num / window_num) * 100.0;
        Ok(Some(json!({
            "tokens": estimate.tokens,
            "contextWindow": context_window,
            "percent": crate::session_projection::js_num_wire(percent),
        })))
    }
}

pub trait BashSessionHost: EventHost {
    /// `settingsManager.getShellCommandPrefix()` — string|undefined.
    fn settings_get_shell_command_prefix(&mut self) -> Option<Value> {
        None
    }
    fn settings_get_shell_path(&mut self) -> Option<Value> {
        None
    }
    /// `sessionManager.getCwd()`.
    fn session_get_cwd(&mut self) -> Option<Value> {
        None
    }
    fn bash_on_chunk(&mut self, _delta: &str) {}
}

pub struct AgentSessionBash {
    pub q: AgentSessionQueue,
    pub bash_abort_controllers: Vec<bool>,
    pub pending_bash_messages: Vec<Value>,
}

impl AgentSessionBash {
    pub fn execute_bash(
        &mut self,
        host: &mut dyn BashSessionHost,
        ops: &mut dyn crate::tools::bash_executor::BashExecOps,
        files: &mut dyn crate::tools::bash_executor::TempStreamHost,
        command: Option<&Value>,
        on_chunk: bool,
        id: Option<&Value>,
        exclude_from_context: Option<Value>,
    ) -> Result<Value, String> {
        // const abortController = new AbortController(); add — flag false.
        self.bash_abort_controllers.push(false);

        let prefix = host.settings_get_shell_command_prefix();
        let _shell_path = host.settings_get_shell_path();
        // const resolvedCommand = prefix ? `${prefix}\n${command}` : command
        let resolved_command: Option<Value> = match prefix {
            Some(p) if js_semantics::js_truthy(&p) => {
                let command_text = command
                    .map(crate::tools::bash_tool::value_to_string_js)
                    .unwrap_or_else(|| "undefined".to_string());
                Some(Value::String(format!(
                    "{}\n{}",
                    crate::tools::bash_tool::value_to_string_js(&p),
                    command_text
                )))
            }
            _ => command.cloned(),
        };

        let result = {
            let q = &mut self.q;
            let cwd = host.session_get_cwd();
            let mut emit_delta = |delta: &str| {
                if on_chunk {
                    host.bash_on_chunk(delta);
                }
                // this._emit({type: "bash_execution_update", id: options?.id, delta})
                let mut event = Map::new();
                event.insert("type".into(), json!("bash_execution_update"));
                if let Some(id) = id {
                    event.insert("id".into(), id.clone());
                }
                event.insert("delta".into(), json!(delta));
                q.emit(host, Value::Object(event));
            };
            let opts = crate::tools::bash_executor::BashExecutorOptions {
                signal_aborted: Some(false),
                on_chunk: true,
            };
            crate::tools::bash_executor::execute_bash_with_operations(
                resolved_command.as_ref(),
                cwd.as_ref(),
                ops,
                opts,
                files,
                &mut emit_delta,
            )
        };

        // finally { this._bashAbortControllers.delete(abortController); }
        self.bash_abort_controllers.pop();

        match result {
            Ok(result) => {
                let wire = bash_result_to_value(&result);
                self.record_bash_result(host, command, &wire, exclude_from_context.as_ref())?;
                Ok(wire)
            }
            Err(err) => Err(err),
        }
    }

    pub fn record_bash_result(
        &mut self,
        host: &mut dyn BashSessionHost,
        command: Option<&Value>,
        result: &Value,
        exclude_from_context: Option<&Value>,
    ) -> Result<(), String> {
        let prop = |key: &str| -> Result<Option<Value>, String> {
            match result {
                Value::Null => Err(format!("null is not an object (evaluating 'result.{}')", key)),
                Value::Object(_) => Ok(result.get(key).cloned()),
                _ => Ok(None),
            }
        };
        let output = prop("output")?;
        let exit_code = prop("exitCode")?;
        let cancelled = prop("cancelled")?;
        let truncated = prop("truncated")?;
        let full_output_path = prop("fullOutputPath")?;

        let mut msg = Map::new();
        msg.insert("role".into(), json!("bashExecution"));
        if let Some(c) = command {
            msg.insert("command".into(), c.clone());
        }
        if let Some(v) = output {
            msg.insert("output".into(), v);
        }
        if let Some(v) = exit_code {
            msg.insert("exitCode".into(), v);
        }
        if let Some(v) = cancelled {
            msg.insert("cancelled".into(), v);
        }
        if let Some(v) = truncated {
            msg.insert("truncated".into(), v);
        }
        if let Some(v) = full_output_path {
            msg.insert("fullOutputPath".into(), v);
        }
        msg.insert("timestamp".into(), crate::js_wire::js_number_value_f64(host.now_ms()));
        if let Some(v) = exclude_from_context {
            msg.insert("excludeFromContext".into(), v.clone());
        }
        let bash_message = Value::Object(msg);

        // If agent is streaming, defer (queue); else append + refresh.
        if self.q.is_streaming {
            self.pending_bash_messages.push(bash_message);
        } else {
            host.session_append_message(&bash_message);
            host.session_refresh_context();
        }
        Ok(())
    }

    pub fn abort_bash(&mut self) {
        for controller in self.bash_abort_controllers.iter_mut() {
            *controller = true;
        }
    }

    /// `get isBashRunning()` (3969-3971).
    pub fn is_bash_running(&self) -> bool {
        !self.bash_abort_controllers.is_empty()
    }

    /// `get hasPendingBashMessages()` (3974-3976).
    pub fn has_pending_bash_messages(&self) -> bool {
        !self.pending_bash_messages.is_empty()
    }

    pub fn flush_pending_bash_messages(&mut self, host: &mut dyn BashSessionHost) {
        if self.pending_bash_messages.is_empty() {
            return;
        }
        for bash_message in std::mem::take(&mut self.pending_bash_messages) {
            host.session_append_message(&bash_message);
        }
        host.session_refresh_context();
    }
}

pub fn bash_result_to_value(r: &crate::tools::bash_executor::BashResult) -> Value {
    let mut m = Map::new();
    m.insert("output".into(), json!(r.output));
    if let Some(ec) = r.exit_code {
        m.insert("exitCode".into(), crate::js_wire::js_number_value_f64(ec));
    }
    m.insert("cancelled".into(), json!(r.cancelled));
    m.insert("truncated".into(), json!(r.truncated));
    if let Some(p) = &r.full_output_path {
        m.insert("fullOutputPath".into(), json!(p));
    }
    Value::Object(m)
}

pub trait TreeHost: CompactionHost {
    fn settings_get_theme(&mut self) -> Option<Value>;
    fn settings_get_branch_summary_settings(&mut self) -> Option<Value>;
    fn theme_exists(&mut self, candidate: &Value) -> bool;
    fn extension_has_handlers_raw(&mut self, event_type: Option<&Value>) -> bool;
    fn extension_create_command_context(&mut self) -> Result<Option<Value>, String>;
    fn restore_tools_from_transcript(&mut self);
    fn create_tool_html_renderer(&mut self, cwd: &Value) -> Result<(), String>;
    fn export_session_to_html(
        &mut self,
        cwd: &Value,
        state: &Value,
        options: &Value,
    ) -> Result<Option<Value>, String>;
    /// `existsSync(dir)` (session-export fs host).
    fn export_fs_exists(&mut self, path: &str) -> bool;
    fn export_fs_mkdir(&mut self, path: &str) -> Result<(), String>;
    fn export_fs_write(&mut self, path: &str, content: &str) -> Result<(), String>;
    fn bug_report_summary(&mut self, options: &Value) -> Result<Option<Value>, String>;
    fn process_cwd(&mut self) -> String;
}

impl AgentSessionCompact {
    pub fn set_session_name(
        &mut self,
        host: &mut dyn TreeHost,
        name: Option<&Value>,
    ) -> Result<(), String> {
        self.sm.append_session_info(name)?;
        let session_name = self.sm.get_session_name()?;
        let mut event = Map::new();
        event.insert("type".into(), json!("session_info_changed"));
        if let Some(n) = session_name {
            event.insert("name".into(), n);
        }
        let event = Value::Object(event);
        self.q.emit(host, event.clone());
        let _ = host.extension_emit_result(&event)?;
        Ok(())
    }

    pub fn navigate_tree(
        &mut self,
        host: &mut dyn TreeHost,
        target_id: Option<&Value>,
        options: &Value,
    ) -> Result<Value, String> {
        // if (this.isStreaming) throw … — byte-exact.
        if self.q.is_streaming {
            return Err("Wait for the current response to finish before navigating the session tree."
                .to_string());
        }
        if self.q.auto_compacting || self.q.manual_compacting || self.q.branch_summarizing {
            return Err("Wait for the current compaction or tree navigation to finish before navigating the session tree."
                .to_string());
        }
        let old_leaf_id = self.sm.get_leaf_id().clone();
        if crate::session_projection::js_eq_value(target_id, Some(&old_leaf_id)) {
            return Ok(json!({"cancelled": false}));
        }
        // Model required for summarization — `options.summarize && !this.model`
        // (truthiness; model falsy 0/""/null/undefined → throw).
        let summarize_truthy = options
            .get("summarize")
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        let model = host.agent_state_model();
        if summarize_truthy && !model.as_ref().map(js_semantics::js_truthy).unwrap_or(false) {
            return Err("No model available for summarization".to_string());
        }
        let target_lookup = match target_id {
            Some(v) => self.sm.get_entry(v),
            None => None,
        };
        let target_entry = match target_lookup {
            Some(e) if js_semantics::js_truthy(&e) => e,
            _ => {
                return Err(format!(
                    "Entry {} not found",
                    match target_id {
                        None => "undefined".to_string(),
                        Some(v) => js_semantics::js_value_to_string(v),
                    }
                ))
            }
        };
        // Collect entries to summarize (from old leaf to common ancestor).
        let (entries_to_summarize, common_ancestor_id) =
            crate::branch_summarization::collect_entries_for_branch_summary(
                &self.sm,
                &old_leaf_id,
                target_id,
            );
        let mut custom_instructions = options.get("customInstructions").cloned();
        let mut replace_instructions = options.get("replaceInstructions").cloned();
        let mut label = options.get("label").cloned();
        let user_wants_summary = match options.get("summarize") {
            None | Some(Value::Null) => json!(false),
            Some(v) => v.clone(),
        };
        let mut preparation = Map::new();
        if let Some(v) = target_id {
            preparation.insert("targetId".into(), v.clone());
        }
        preparation.insert("oldLeafId".into(), old_leaf_id.clone());
        preparation.insert("commonAncestorId".into(), common_ancestor_id.clone());
        preparation.insert("entriesToSummarize".into(), Value::Array(entries_to_summarize.clone()));
        preparation.insert("userWantsSummary".into(), user_wants_summary);
        if let Some(ci) = &custom_instructions {
            preparation.insert("customInstructions".into(), ci.clone());
        }
        if let Some(ri) = &replace_instructions {
            preparation.insert("replaceInstructions".into(), ri.clone());
        }
        if let Some(l) = &label {
            preparation.insert("label".into(), l.clone());
        }
        let preparation = Value::Object(preparation);

        // this._branchSummaryAbortController = new AbortController();
        self.q.branch_summarizing = true;
        self.branch_summary_aborted = false;

        let result = self.navigate_tree_try(
            host,
            target_id,
            &target_entry,
            &preparation,
            summarize_truthy,
            &model,
            &old_leaf_id,
            &mut custom_instructions,
            &mut replace_instructions,
            &mut label,
        );

        // finally { this._branchSummaryAbortController = undefined;
        //   this._resolveIdleWaitIfIdle(); }
        self.q.branch_summarizing = false;
        self.q.resolve_idle_wait_if_idle();
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn navigate_tree_try(
        &mut self,
        host: &mut dyn TreeHost,
        target_id: Option<&Value>,
        target_entry: &Value,
        preparation: &Value,
        summarize: bool,
        model: &Option<Value>,
        old_leaf_id: &Value,
        custom_instructions: &mut Option<Value>,
        replace_instructions: &mut Option<Value>,
        label: &mut Option<Value>,
    ) -> Result<Value, String> {
        let mut extension_summary: Option<Value> = None;
        let mut from_extension = false;

        // Emit session_before_tree event — hasHandlers("session_before_tree").
        if host.extension_has_handlers_raw(Some(&json!("session_before_tree"))) {
            let mut event = Map::new();
            event.insert("type".into(), json!("session_before_tree"));
            event.insert("preparation".into(), preparation.clone());
            event.insert("signal".into(), json!({}));
            let event = Value::Object(event);
            let outcome = host.extension_emit_result(&event)?;
            if outcome.aborted {
                self.mark_signal(Some(CompactionSignal::BranchSummary));
            }
            if let Some(err) = &outcome.error {
                return Err(err.clone());
            }
            if let Some(Value::Object(result)) = &outcome.value {
                let cancel = result.get("cancel");
                if cancel.map(js_semantics::js_truthy).unwrap_or(false) {
                    return Ok(json!({"cancelled": true}));
                }
                // `if (result?.summary && options.summarize)` — truthiness.
                if result
                    .get("summary")
                    .map(js_semantics::js_truthy)
                    .unwrap_or(false)
                    && summarize
                {
                    extension_summary = Some(result.get("summary").cloned().unwrap_or(Value::Null));
                    from_extension = true;
                }
                if result.get("customInstructions").is_some() {
                    *custom_instructions = result.get("customInstructions").cloned();
                }
                if result.get("replaceInstructions").is_some() {
                    *replace_instructions = result.get("replaceInstructions").cloned();
                }
                if result.get("label").is_some() {
                    *label = result.get("label").cloned();
                }
            }
        }

        // Run default summarizer if needed.
        let mut summary_text: Option<Value> = None;
        let mut summary_details: Option<Value> = None;
        let mut summary_usage: Option<Value> = None;
        let entries_to_summarize: Vec<Value> = preparation
            .get("entriesToSummarize")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if summarize && !entries_to_summarize.is_empty() && extension_summary.is_none() {
            let branch_settings = host.settings_get_branch_summary_settings();
            let selected = model.clone().unwrap_or(Value::Null);
            let request = self.get_summarization_request_auth(
                host,
                Some(&selected),
                Some(CompactionSignal::BranchSummary),
            )?;
            let reserve_tokens = match &branch_settings {
                None => {
                    return Err("undefined is not an object (evaluating 'branchSummarySettings.reserveTokens')".to_string())
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'branchSummarySettings.reserveTokens')".to_string())
                }
                Some(s) => s.get("reserveTokens").cloned(),
            };
            let retry = host.settings_retry_settings_raw();
            let api_key = request.get("apiKey").cloned();
            let headers = request.get("headers").cloned();
            let env = request.get("env").cloned();
            let model_from_auth = request.get("model").cloned().unwrap_or(Value::Null);
            let signal_marker = json!({});
            let signal_aborted = self.signal_aborted(Some(CompactionSignal::BranchSummary));
            let source = json!({"source": "branchSummary"});
            let AgentSessionCompact { q, .. } = self;
            let host_c: &mut dyn CompactionHost = host;
            let mut adapter = SessionSummarizeHost {
                q,
                host: host_c,
                source,
                signal_aborted,
            };
            let result = crate::branch_summarization::generate_branch_summary(
                &mut adapter,
                &entries_to_summarize,
                &model_from_auth,
                api_key.as_ref(),
                headers.as_ref(),
                env.as_ref(),
                Some(&signal_marker),
                custom_instructions.as_ref(),
                replace_instructions.as_ref(),
                reserve_tokens.as_ref(),
                retry.as_ref(),
            )?;
            // if (result.aborted) return { cancelled: true, aborted: true };
            if result
                .get("aborted")
                .map(js_semantics::js_truthy)
                .unwrap_or(false)
            {
                return Ok(json!({"cancelled": true, "aborted": true}));
            }
            if let Some(err) = result.get("error") {
                if js_semantics::js_truthy(err) {
                    return Err(js_semantics::js_value_to_string(err));
                }
            }
            summary_text = result.get("summary").cloned();
            summary_usage = result.get("usage").cloned();
            summary_details = Some(json!({
                "readFiles": or_empty_array(result.get("readFiles")),
                "modifiedFiles": or_empty_array(result.get("modifiedFiles")),
            }));
        } else if extension_summary
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false)
        {
            let ext = extension_summary.as_ref().unwrap();
            summary_text = ext.get("summary").cloned();
            summary_details = ext.get("details").cloned();
            summary_usage = ext.get("usage").cloned();
        }

        // Determine the new leaf position based on target type.
        let mut editor_text: Option<Value> = None;
        let new_leaf_id: Option<Value>;
        let ty = target_entry.get("type").and_then(Value::as_str).unwrap_or("");
        if ty == "message" {
            let message = match target_entry.get("message") {
                None => {
                    return Err("undefined is not an object (evaluating 'targetEntry.message.role')".to_string())
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'targetEntry.message.role')".to_string())
                }
                Some(m) => m,
            };
            let role = match message.get("role") {
                None => {
                    return Err("undefined is not an object (evaluating 'targetEntry.message.role')".to_string())
                }
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'targetEntry.message.role')".to_string())
                }
                Some(r) => r,
            };
            if crate::session_projection::js_eq_value(Some(role), Some(&json!("user"))) {
                // User message: leaf = parent (null if root), text → editor.
                new_leaf_id = target_entry.get("parentId").cloned();
                let content = message.get("content");
                editor_text = Some(json!(
                    crate::compaction_core::content_text_value(content, "")?
                ));
            } else {
                new_leaf_id = target_id.cloned();
            }
        } else if ty == "custom_message" {
            // Custom message: leaf = parent (null if root), text → editor.
            new_leaf_id = target_entry.get("parentId").cloned();
            let content = target_entry.get("content");
            editor_text = Some(json!(crate::compaction_core::content_text_value(content, "")?));
        } else {
            // Non-user message: leaf = selected node.
            new_leaf_id = target_id.cloned();
        }

        // Switch leaf (with or without summary) — summary attached at the
        // navigation target position (newLeafId), not the old branch.
        let mut summary_entry: Option<Value> = None;
        let has_summary_text = summary_text
            .as_ref()
            .map(js_semantics::js_truthy)
            .unwrap_or(false);
        if has_summary_text {
            let st = summary_text.as_ref().unwrap();
            let summary_id = self.sm.branch_with_summary(
                new_leaf_id.as_ref(),
                st,
                summary_details.as_ref(),
                Some(&json!(from_extension)),
                summary_usage.as_ref(),
            )?;
            // summaryEntry = this.sessionManager.getEntry(summaryId) as …
            summary_entry = self.sm.get_entry(&json!(summary_id));
            // if (label) — truthiness.
            if label.as_ref().map(js_semantics::js_truthy).unwrap_or(false) {
                self.sm
                    .append_label_change(&json!(summary_id), label.as_ref())?;
            }
        } else if matches!(new_leaf_id, Some(Value::Null)) {
            self.sm.reset_leaf();
        } else {
            // No summary, navigating to non-root — `this.sessionManager.
            // branch(newLeafId)` — guard byId.has → throw ToString
            // (undefined → "Entry undefined not found").
            self.sm.branch_to(new_leaf_id.as_ref())?;
        }

        // Attach label to target entry when not summarizing.
        if label.as_ref().map(js_semantics::js_truthy).unwrap_or(false) && !has_summary_text {
            match target_id {
                Some(tid) => self.sm.append_label_change(tid, label.as_ref())?,
                None => return Err("Entry undefined not found".to_string()),
            };
        }

        // Update finalized context from the canonical session projection.
        host.session_refresh_context();
        host.restore_tools_from_transcript();

        // Emit session_tree event — { type, newLeafId: getLeafId(), oldLeafId,
        // summaryEntry, fromExtension: summaryText ? fromExtension : undefined }
        let leaf_now = self.sm.get_leaf_id().clone();
        let mut event = Map::new();
        event.insert("type".into(), json!("session_tree"));
        event.insert("newLeafId".into(), leaf_now);
        event.insert("oldLeafId".into(), old_leaf_id.clone());
        if let Some(se) = &summary_entry {
            event.insert("summaryEntry".into(), se.clone());
        }
        if has_summary_text {
            event.insert("fromExtension".into(), json!(from_extension));
        }
        let event = Value::Object(event);
        let outcome = host.extension_emit_result(&event)?;
        if outcome.aborted {
            self.mark_signal(Some(CompactionSignal::BranchSummary));
        }
        if let Some(err) = &outcome.error {
            return Err(err.clone());
        }
        let _ = outcome;

        // return { editorText, cancelled: false, summaryEntry };
        let mut out = Map::new();
        if let Some(et) = &editor_text {
            out.insert("editorText".into(), et.clone());
        }
        out.insert("cancelled".into(), json!(false));
        if let Some(se) = &summary_entry {
            out.insert("summaryEntry".into(), se.clone());
        }
        Ok(Value::Object(out))
    }
}

struct TreeHostFsAdapter<'a> {
    host: &'a mut dyn TreeHost,
}

impl crate::session_export::ExportFsHost for TreeHostFsAdapter<'_> {
    fn exists_sync(&mut self, path: &str) -> bool {
        self.host.export_fs_exists(path)
    }
    fn mkdir_sync(&mut self, path: &str) -> Result<(), String> {
        self.host.export_fs_mkdir(path)
    }
    fn write_file_sync(&mut self, path: &str, content: &str) -> Result<(), String> {
        self.host.export_fs_write(path, content)
    }
}

fn or_empty_array(v: Option<&Value>) -> Value {
    match v {
        Some(x) if js_semantics::js_truthy(x) => x.clone(),
        _ => json!([]),
    }
}

impl AgentSessionCompact {
    pub fn export_to_html(
        &mut self,
        host: &mut dyn TreeHost,
        output_path: Option<&Value>,
        theme_name_opt: Option<&Value>,
    ) -> Result<Value, String> {
        let theme_opt = host.settings_get_theme();
        let mut theme_name: Option<Value> = None;
        for candidate in [theme_name_opt.cloned(), theme_opt] {
            if let Some(c) = candidate {
                // candidate !== undefined → getThemeByName(candidate).
                if host.theme_exists(&c) {
                    theme_name = Some(c);
                    break;
                }
            }
        }
        let cwd = self.sm.cwd.clone().unwrap_or(Value::Null);
        host.create_tool_html_renderer(&cwd)?;
        // return await exportSessionToHtml(this.sessionManager, this.state,
        //   { outputPath, themeName, toolRenderer }); — state = agent.state
        // (model/thinkingLevel/messages — undefined → key DROP).
        let mut state = Map::new();
        if let Some(m) = host.agent_state_model() {
            state.insert("model".into(), m);
        }
        if let Some(tl) = host.agent_state_thinking_level() {
            state.insert("thinkingLevel".into(), tl);
        }
        state.insert("messages".into(), Value::Array(self.messages.clone()));
        let mut options = Map::new();
        if let Some(p) = output_path {
            options.insert("outputPath".into(), p.clone());
        }
        if let Some(t) = &theme_name {
            options.insert("themeName".into(), t.clone());
        }
        options.insert("toolRenderer".into(), json!("[toolRenderer:scripted]"));
        let outcome = host.export_session_to_html(&cwd, &Value::Object(state), &Value::Object(options))?;
        match outcome {
            Some(v) => Ok(v),
            None => Ok(Value::Null),
        }
    }

    pub fn export_to_jsonl(
        &mut self,
        host: &mut dyn TreeHost,
        output_path: Option<&Value>,
    ) -> Result<Value, String> {
        let now = host.now_ms();
        let timestamp = crate::session_projection::js_to_iso_string(now)?;
        let base_dir = host.process_cwd();
        crate::session_export::export_session_to_jsonl(
            &self.sm,
            output_path,
            &timestamp,
            &base_dir,
            &mut TreeHostFsAdapter { host },
        )
    }

    pub fn summarize_for_bug_report(
        &mut self,
        host: &mut dyn TreeHost,
        hint: Option<&Value>,
        signal: Option<&Value>,
    ) -> Result<Value, String> {
        let model = host.agent_state_model();
        if !model.as_ref().map(js_semantics::js_truthy).unwrap_or(false) {
            return Err("No model selected".to_string());
        }
        let model_val = model.unwrap();
        let signal_kind = if signal.is_some() {
            Some(CompactionSignal::BugReport)
        } else {
            None
        };
        let request = self.get_summarization_request_auth_raw(
            host,
            Some(&model_val),
            signal_kind,
            signal,
        )?;
        let retry = host.settings_retry_settings_raw();
        // options literal — key order: …auth (model/apiKey?/headers?/env?/
        // thinkingLevel?), messages, hint, signal, streamFn, retry, sessionId.
        let mut options = Map::new();
        if let Some(m) = request.get("model") {
            options.insert("model".into(), m.clone());
        }
        if let Some(k) = request.get("apiKey") {
            options.insert("apiKey".into(), k.clone());
        }
        if let Some(h) = request.get("headers") {
            options.insert("headers".into(), h.clone());
        }
        if let Some(e) = request.get("env") {
            options.insert("env".into(), e.clone());
        }
        if let Some(tl) = request.get("thinkingLevel") {
            options.insert("thinkingLevel".into(), tl.clone());
        }
        options.insert("messages".into(), Value::Array(self.messages.clone()));
        if let Some(h) = hint {
            options.insert("hint".into(), h.clone());
        }
        if let Some(sg) = signal {
            options.insert("signal".into(), sg.clone());
        }
        if let Some(r) = &retry {
            options.insert("retry".into(), r.clone());
        }
        if let Some(sid) = &self.sm.session_id {
            options.insert("sessionId".into(), sid.clone());
        }
        let outcome = host.bug_report_summary(&Value::Object(options))?;
        Ok(outcome.unwrap_or(Value::Null))
    }

    pub fn create_replaced_session_context(
        &mut self,
        host: &mut dyn TreeHost,
    ) -> Result<Value, String> {
        let command_context = host.extension_create_command_context()?;
        let descriptors: Map<String, Value> = match &command_context {
            None => {
                return Err("undefined is not an object (evaluating 'Object.getOwnPropertyDescriptors(this._extensionRunner.createCommandContext())')".to_string())
            }
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'Object.getOwnPropertyDescriptors(this._extensionRunner.createCommandContext())')".to_string())
            }
            Some(Value::Object(m)) => m.clone(),
            Some(Value::Array(items)) => {
                let mut m = Map::new();
                for (i, v) in items.iter().enumerate() {
                    m.insert(i.to_string(), v.clone());
                }
                m
            }
            Some(_) => Map::new(),
        };
        let mut out = Map::new();
        for (k, v) in descriptors {
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }

    pub fn has_extension_handlers(
        &mut self,
        host: &mut dyn TreeHost,
        event_type: Option<&Value>,
    ) -> bool {
        host.extension_has_handlers_raw(event_type)
    }
}
