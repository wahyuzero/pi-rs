use serde::{Deserialize, Serialize};
use serde_json::Value;

use pi_agent_core::types::{QueueMode, ThinkingLevel};
use pi_ai::types::{ImageContent, Model, TextOrImage, Usage};

use crate::source_info::SourceInfo;

// ─── RPC Commands (stdin) ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RpcCommand {
    #[serde(rename = "prompt")]
    Prompt {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
        #[serde(rename = "streamingBehavior", skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<RpcStreamingBehavior>,
    },
    #[serde(rename = "steer")]
    Steer {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    #[serde(rename = "follow_up")]
    FollowUp {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    #[serde(rename = "abort")]
    Abort {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "clear_queue")]
    ClearQueue {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "new_session")]
    NewSession {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "parentSession", skip_serializing_if = "Option::is_none")]
        parent_session: Option<String>,
    },
    #[serde(rename = "get_state")]
    GetState {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "set_model")]
    SetModel {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        provider: String,
        #[serde(rename = "modelId")]
        model_id: String,
    },
    #[serde(rename = "cycle_model")]
    CycleModel {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_available_models")]
    GetAvailableModels {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "set_thinking_level")]
    SetThinkingLevel {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        level: ThinkingLevel,
    },
    #[serde(rename = "cycle_thinking_level")]
    CycleThinkingLevel {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_available_thinking_levels")]
    GetAvailableThinkingLevels {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "set_steering_mode")]
    SetSteeringMode {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        mode: QueueMode,
    },
    #[serde(rename = "set_follow_up_mode")]
    SetFollowUpMode {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        mode: QueueMode,
    },
    #[serde(rename = "compact")]
    Compact {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "customInstructions", skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    #[serde(rename = "set_auto_compaction")]
    SetAutoCompaction {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        enabled: bool,
    },
    #[serde(rename = "set_auto_retry")]
    SetAutoRetry {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        enabled: bool,
    },
    #[serde(rename = "abort_retry")]
    AbortRetry {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "bash")]
    Bash {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        command: String,
        #[serde(
            rename = "excludeFromContext",
            skip_serializing_if = "Option::is_none"
        )]
        exclude_from_context: Option<bool>,
    },
    #[serde(rename = "abort_bash")]
    AbortBash {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_session_stats")]
    GetSessionStats {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "export_html")]
    ExportHtml {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "outputPath", skip_serializing_if = "Option::is_none")]
        output_path: Option<String>,
    },
    #[serde(rename = "switch_session")]
    SwitchSession {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "sessionPath")]
        session_path: String,
    },
    #[serde(rename = "fork")]
    Fork {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(rename = "entryId")]
        entry_id: String,
    },
    #[serde(rename = "clone")]
    Clone {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_fork_messages")]
    GetForkMessages {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_entries")]
    GetEntries {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    #[serde(rename = "get_tree")]
    GetTree {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_last_assistant_text")]
    GetLastAssistantText {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "set_session_name")]
    SetSessionName {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        name: String,
    },
    #[serde(rename = "get_messages")]
    GetMessages {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    #[serde(rename = "get_commands")]
    GetCommands {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
}

/// `"steer" | "followUp"` (rpc-types.ts:22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpcStreamingBehavior {
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "followUp")]
    FollowUp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcSlashCommand {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Command source: extension | prompt | skill.
    pub source: RpcCommandSource,
    #[serde(rename = "sourceInfo")]
    pub source_info: SourceInfo,
}

/// `"extension" | "prompt" | "skill"` (rpc-types.ts:87).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpcCommandSource {
    #[serde(rename = "extension")]
    Extension,
    #[serde(rename = "prompt")]
    Prompt,
    #[serde(rename = "skill")]
    Skill,
}

// ─── RPC State ───────────────────────────────────────────────────────────────

/// `RpcSessionState` (rpc-types.ts:96-109).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcSessionState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    #[serde(rename = "thinkingLevel")]
    pub thinking_level: ThinkingLevel,
    #[serde(rename = "isStreaming")]
    pub is_streaming: bool,
    #[serde(rename = "isCompacting")]
    pub is_compacting: bool,
    #[serde(rename = "steeringMode")]
    pub steering_mode: QueueMode,
    #[serde(rename = "followUpMode")]
    pub follow_up_mode: QueueMode,
    #[serde(rename = "sessionFile", skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "sessionName", skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(rename = "autoCompactionEnabled")]
    pub auto_compaction_enabled: bool,
    #[serde(rename = "messageCount")]
    pub message_count: f64,
    #[serde(rename = "pendingMessageCount")]
    pub pending_message_count: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub command: String,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `data` prompt: `{ disposition: PromptDisposition }` (rpc-types.ts:118).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponsePromptData {
    pub disposition: PromptDisposition,
}

/// `data` steer/follow_up: `{ disposition: QueuedInputDisposition }`
/// (rpc-types.ts:119-126).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseQueuedDispositionData {
    pub disposition: QueuedInputDisposition,
}

/// `data` clear_queue: `{ steering, followUp }` (rpc-types.ts:133).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseClearQueueData {
    pub steering: Vec<String>,
    #[serde(rename = "followUp")]
    pub follow_up: Vec<String>,
}

/// `data` new_session/switch_session/clone: `{ cancelled }`
/// (rpc-types.ts:135,199,201).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseCancelledData {
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseCycleModelData {
    pub model: Model,
    #[serde(rename = "thinkingLevel")]
    pub thinking_level: ThinkingLevel,
    #[serde(rename = "isScoped")]
    pub is_scoped: bool,
}

/// `data` get_available_models: `{ models: Model[] }` (rpc-types.ts:160).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseAvailableModelsData {
    pub models: Vec<Model>,
}

/// `data` cycle_thinking_level: `{ level: ThinkingLevel } | null`
/// (rpc-types.ts:170).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseCycleThinkingLevelData {
    pub level: ThinkingLevel,
}

/// `data` get_available_thinking_levels: `{ levels: ThinkingLevel[] }`
/// (rpc-types.ts:177).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseThinkingLevelsData {
    pub levels: Vec<ThinkingLevel>,
}

/// `data` fork: `{ text, cancelled }` (rpc-types.ts:200).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseForkData {
    pub text: String,
    pub cancelled: bool,
}

/// `data` export_html: `{ path }` (rpc-types.ts:198).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseExportHtmlData {
    pub path: String,
}

/// `data` get_fork_messages: `{ messages: Array<{entryId, text}> }`
/// (rpc-types.ts:207).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseForkMessagesData {
    pub messages: Vec<RpcForkMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcForkMessage {
    #[serde(rename = "entryId")]
    pub entry_id: String,
    pub text: String,
}

/// `data` get_entries/get_tree: `{ entries|tree, leafId: string | null }`
/// (rpc-types.ts:214,221).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseEntriesData {
    pub entries: Vec<SessionEntryView>,
    #[serde(rename = "leafId")]
    pub leaf_id: Option<String>,
}

/// `data` get_tree (rpc-types.ts:221).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseTreeData {
    pub tree: Vec<SessionTreeNodeView>,
    #[serde(rename = "leafId")]
    pub leaf_id: Option<String>,
}

/// `data` get_last_assistant_text: `{ text: string | null }`
/// (rpc-types.ts:228).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseLastAssistantTextData {
    pub text: Option<String>,
}

/// `data` get_messages: `{ messages: AgentMessage[] }` (rpc-types.ts:233).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseMessagesData {
    pub messages: Vec<pi_agent_core::types::AgentMessage>,
}

/// `data` get_commands: `{ commands: RpcSlashCommand[] }` (rpc-types.ts:241).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponseCommandsData {
    pub commands: Vec<RpcSlashCommand>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptDisposition {
    #[serde(rename = "handled")]
    Handled,
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "started")]
    Started,
}

/// `QueuedInputDisposition` (agent-session.ts:311) = `"handled" | "queued"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueuedInputDisposition {
    #[serde(rename = "handled")]
    Handled,
    #[serde(rename = "queued")]
    Queued,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatsView {
    #[serde(rename = "sessionFile")]
    pub session_file: Option<String>,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "userMessages")]
    pub user_messages: f64,
    #[serde(rename = "assistantMessages")]
    pub assistant_messages: f64,
    #[serde(rename = "toolCalls")]
    pub tool_calls: f64,
    #[serde(rename = "toolResults")]
    pub tool_results: f64,
    #[serde(rename = "totalMessages")]
    pub total_messages: f64,
    pub tokens: SessionStatsTokens,
    pub cost: f64,
    #[serde(rename = "contextUsage", skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsageView>,
}

/// `SessionStats.tokens` (agent-session.ts:351-357).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatsTokens {
    pub input: f64,
    pub output: f64,
    #[serde(rename = "cacheRead")]
    pub cache_read: f64,
    #[serde(rename = "cacheWrite")]
    pub cache_write: f64,
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextUsageView {
    pub tokens: Option<f64>,
    #[serde(rename = "contextWindow")]
    pub context_window: f64,
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BashResultView {
    pub output: String,
    #[serde(rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<f64>,
    pub cancelled: bool,
    pub truncated: bool,
    #[serde(rename = "fullOutputPath", skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionResultView {
    pub summary: String,
    #[serde(rename = "firstKeptEntryId")]
    pub first_kept_entry_id: String,
    #[serde(rename = "tokensBefore")]
    pub tokens_before: f64,
    #[serde(
        rename = "estimatedTokensAfter",
        skip_serializing_if = "Option::is_none"
    )]
    pub estimated_tokens_after: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SessionEntryView {
    #[serde(rename = "message")]
    Message { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, message: pi_agent_core::types::AgentMessage },
    #[serde(rename = "thinking_level_change")]
    ThinkingLevelChange { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "thinkingLevel")] thinking_level: String },
    #[serde(rename = "model_change")]
    ModelChange { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, provider: String, #[serde(rename = "modelId")] model_id: String },
    #[serde(rename = "usage")]
    Usage { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, kind: String, provider: String, model: String, usage: Usage, #[serde(skip_serializing_if = "Option::is_none")] note: Option<String> },
    #[serde(rename = "compaction")]
    Compaction { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, summary: String, #[serde(rename = "firstKeptEntryId")] first_kept_entry_id: String, #[serde(rename = "tokensBefore")] tokens_before: f64, #[serde(skip_serializing_if = "Option::is_none")] details: Option<Value>, #[serde(skip_serializing_if = "Option::is_none")] usage: Option<Usage>, #[serde(rename = "fromHook", skip_serializing_if = "Option::is_none")] from_hook: Option<bool>, #[serde(skip_serializing_if = "Option::is_none")] system_message: Option<pi_ai::types::SystemMessage> },
    #[serde(rename = "branch_summary")]
    BranchSummary { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "fromId")] from_id: String, summary: String, #[serde(skip_serializing_if = "Option::is_none")] details: Option<Value>, #[serde(skip_serializing_if = "Option::is_none")] usage: Option<Usage>, #[serde(rename = "fromHook", skip_serializing_if = "Option::is_none")] from_hook: Option<bool> },
    #[serde(rename = "custom")]
    Custom { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "customType")] custom_type: String, #[serde(skip_serializing_if = "Option::is_none")] data: Option<Value> },
    #[serde(rename = "custom_message")]
    CustomMessage { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "customType")] custom_type: String, content: CustomMessageContent, #[serde(skip_serializing_if = "Option::is_none")] details: Option<Value>, display: bool },
    #[serde(rename = "context_edit")]
    ContextEdit { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "targetId")] target_id: String, replacement: Option<ContextEditReplacement> },
    #[serde(rename = "label")]
    Label { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(rename = "targetId")] target_id: String, label: Option<String> },
    #[serde(rename = "session_info")]
    SessionInfo { id: String, #[serde(rename = "parentId")] parent_id: Option<String>, timestamp: String, #[serde(skip_serializing_if = "Option::is_none")] name: Option<String> },
}

/// `CustomMessageEntry.content` (session-manager.ts:172) — `string |
/// (TextContent | ImageContent)[]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CustomMessageContent {
    Text(String),
    Blocks(Vec<TextOrImage>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextEditReplacement {
    pub content: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTreeNodeView {
    pub entry: SessionEntryView,
    pub children: Vec<SessionTreeNodeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "labelTimestamp", skip_serializing_if = "Option::is_none")]
    pub label_timestamp: Option<String>,
}

// ─── Extension UI Events/Commands (rpc-types.ts:252-297) ─────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum RpcExtensionUiRequest {
    #[serde(rename = "select")]
    Select { id: String, title: String, options: Vec<String>, #[serde(skip_serializing_if = "Option::is_none")] timeout: Option<f64> },
    #[serde(rename = "confirm")]
    Confirm { id: String, title: String, message: String, #[serde(skip_serializing_if = "Option::is_none")] timeout: Option<f64> },
    #[serde(rename = "input")]
    Input { id: String, title: String, #[serde(skip_serializing_if = "Option::is_none")] placeholder: Option<String>, #[serde(skip_serializing_if = "Option::is_none")] timeout: Option<f64> },
    #[serde(rename = "editor")]
    Editor { id: String, title: String, #[serde(skip_serializing_if = "Option::is_none")] prefill: Option<String> },
    #[serde(rename = "notify")]
    Notify { id: String, message: String, #[serde(rename = "notifyType", skip_serializing_if = "Option::is_none")] notify_type: Option<RpcNotifyType> },
    #[serde(rename = "setStatus")]
    SetStatus { id: String, #[serde(rename = "statusKey")] status_key: String, #[serde(rename = "statusText")] status_text: Option<String> },
    #[serde(rename = "setWidget")]
    SetWidget { id: String, #[serde(rename = "widgetKey")] widget_key: String, #[serde(rename = "widgetLines")] widget_lines: Option<Vec<String>>, #[serde(rename = "widgetPlacement", skip_serializing_if = "Option::is_none")] widget_placement: Option<RpcWidgetPlacement> },
    #[serde(rename = "setTitle")]
    SetTitle { id: String, title: String },
    #[serde(rename = "set_editor_text")]
    SetEditorText { id: String, text: String },
}

/// `"info" | "warning" | "error"` (rpc-types.ts:269).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpcNotifyType {
    #[serde(rename = "info")]
    Info,
    #[serde(rename = "warning")]
    Warning,
    #[serde(rename = "error")]
    Error,
}

/// `"aboveEditor" | "belowEditor"` (rpc-types.ts:284).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpcWidgetPlacement {
    #[serde(rename = "aboveEditor")]
    AboveEditor,
    #[serde(rename = "belowEditor")]
    BelowEditor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcExtensionUiRequestEnvelope {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(flatten)]
    pub request: RpcExtensionUiRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcExtensionUiResponse {
    Value { id: String, value: String },
    Confirmed { id: String, confirmed: bool },
    Cancelled { id: String, cancelled: bool },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcExtensionUiResponseEnvelope {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(flatten)]
    pub response: RpcExtensionUiResponse,
}

pub const RPC_COMMAND_TYPES: [&str; 33] = [
    "prompt",
    "steer",
    "follow_up",
    "abort",
    "clear_queue",
    "new_session",
    "get_state",
    "set_model",
    "cycle_model",
    "get_available_models",
    "set_thinking_level",
    "cycle_thinking_level",
    "get_available_thinking_levels",
    "set_steering_mode",
    "set_follow_up_mode",
    "compact",
    "set_auto_compaction",
    "set_auto_retry",
    "abort_retry",
    "bash",
    "abort_bash",
    "get_session_stats",
    "export_html",
    "switch_session",
    "fork",
    "clone",
    "get_fork_messages",
    "get_entries",
    "get_tree",
    "get_last_assistant_text",
    "set_session_name",
    "get_messages",
    "get_commands",
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn command_wire_names() {
        let cmd: RpcCommand = serde_json::from_value(json!({
            "type": "prompt", "id": "c1", "message": "hai",
            "streamingBehavior": "followUp"
        }))
        .unwrap();
        match &cmd {
            RpcCommand::Prompt { id, message, streaming_behavior, .. } => {
                assert_eq!(id.as_deref(), Some("c1"));
                assert_eq!(message, "hai");
                assert_eq!(*streaming_behavior, Some(RpcStreamingBehavior::FollowUp));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
        let wire = serde_json::to_value(&cmd).unwrap();
        assert_eq!(wire["type"], "prompt");
        assert_eq!(wire["streamingBehavior"], "followUp");
        assert!(wire.get("images").is_none());
    }

    #[test]
    fn rpc_command_types_round_trip_all_33() {
        assert_eq!(RPC_COMMAND_TYPES.len(), 33);
        let mut seen = std::collections::BTreeSet::new();
        for &name in RPC_COMMAND_TYPES.iter() {
            assert!(seen.insert(name), "duplicate wire name: {name}");
        }
        for &name in RPC_COMMAND_TYPES.iter() {
            let payload = match name {
                "prompt" | "steer" | "follow_up" => json!({"type": name, "message": "hai"}),
                "set_model" => json!({"type": name, "provider": "p", "modelId": "m"}),
                "set_thinking_level" => json!({"type": name, "level": "medium"}),
                "set_steering_mode" | "set_follow_up_mode" => {
                    json!({"type": name, "mode": "all"})
                }
                "set_auto_compaction" | "set_auto_retry" => {
                    json!({"type": name, "enabled": true})
                }
                "bash" => json!({"type": name, "command": "ls"}),
                "switch_session" => json!({"type": name, "sessionPath": "/tmp/s"}),
                "fork" => json!({"type": name, "entryId": "e1"}),
                "set_session_name" => json!({"type": name, "name": "n"}),
                "abort" | "clear_queue" | "new_session" | "get_state" | "cycle_model"
                | "get_available_models" | "cycle_thinking_level"
                | "get_available_thinking_levels" | "compact" | "abort_retry" | "abort_bash"
                | "get_session_stats" | "export_html" | "clone" | "get_fork_messages"
                | "get_entries" | "get_tree" | "get_last_assistant_text" | "get_messages"
                | "get_commands" => json!({"type": name}),
                other => panic!("RPC_COMMAND_TYPES wire name missing test payload: {other}"),
            };
            let cmd: RpcCommand = serde_json::from_value(payload)
                .unwrap_or_else(|e| panic!("parse failed for {name}: {e}"));
            let wire = serde_json::to_value(&cmd)
                .unwrap_or_else(|e| panic!("serialize failed for {name}: {e}"));
            assert_eq!(wire["type"], name, "round-trip type mismatch for {name}");
        }
    }

    #[test]
    fn response_envelope_error_variant() {
        let r: RpcResponse = serde_json::from_value(json!({
            "id": "c2", "type": "response", "command": "bash",
            "success": false, "error": "boom"
        }))
        .unwrap();
        assert_eq!(r.command, "bash");
        assert!(!r.success);
        assert_eq!(r.error.as_deref(), Some("boom"));
        assert!(r.data.is_none());
        let r2: RpcResponse = serde_json::from_value(json!({
            "type": "response", "command": "get_state", "success": true,
            "data": {"sessionId": "s", "thinkingLevel": "medium",
                     "isStreaming": false, "isCompacting": false,
                     "steeringMode": "all", "followUpMode": "one-at-a-time",
                     "autoCompactionEnabled": true, "messageCount": 3,
                     "pendingMessageCount": 0}
        }))
        .unwrap();
        assert_eq!(r2.data.as_ref().unwrap()["steeringMode"], "all");
    }

    #[test]
    fn session_entry_view_variants() {
        let e: SessionEntryView = serde_json::from_value(json!({
            "type": "usage", "id": "e1", "parentId": null, "timestamp": "t",
            "kind": "cache_warm", "provider": "p", "model": "m",
            "usage": {"input": 1, "output": 2, "cacheRead": 0,
                      "cacheWrite": 0, "totalTokens": 3,
                      "cost": {"input": 0.1, "output": 0.2, "cacheRead": 0,
                               "cacheWrite": 0, "total": 0.3}}
        }))
        .unwrap();
        assert!(matches!(e, SessionEntryView::Usage { provider, .. } if provider == "p"));
        let label: SessionEntryView = serde_json::from_value(json!({
            "type": "label", "id": "e2", "parentId": "e1", "timestamp": "t",
            "targetId": "e1", "label": "bookmark"
        }))
        .unwrap();
        match &label {
            SessionEntryView::Label { target_id, label, .. } => {
                assert_eq!(target_id, "e1");
                assert_eq!(label.as_deref(), Some("bookmark"));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn extension_ui_request_tag_method() {
        let req: RpcExtensionUiRequestEnvelope = serde_json::from_value(json!({
            "type": "extension_ui_request", "id": "u1", "method": "select",
            "title": "choose", "options": ["a", "b"], "timeout": 5
        }))
        .unwrap();
        assert_eq!(req.kind, "extension_ui_request");
        match req.request {
            RpcExtensionUiRequest::Select { timeout, .. } => assert_eq!(timeout, Some(5.0)),
            other => panic!("unexpected variant: {other:?}"),
        }
        let res: RpcExtensionUiResponseEnvelope = serde_json::from_value(json!({
            "type": "extension_ui_response", "id": "u1", "cancelled": true
        }))
        .unwrap();
        assert!(matches!(res.response, RpcExtensionUiResponse::Cancelled { .. }));
    }
}
