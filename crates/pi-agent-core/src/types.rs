use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::rc::Rc;

pub use pi_ai::identity::ClientIdentity;
pub use pi_ai::types::{
    AssistantMessage, AssistantMessageEvent, ImageContent, Message, Model, StopReason, TextOrImage,
    Tool, ToolCall, ToolResultMessage, Usage,
};
use pi_ai::types::ModelThinkingLevel;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentError(pub String);

impl AgentError {
    pub fn message(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThinkingLevel {
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "minimal")]
    Minimal,
    #[serde(rename = "low")]
    Low,
    #[serde(rename = "medium")]
    Medium,
    #[serde(rename = "high")]
    High,
    #[serde(rename = "xhigh")]
    Xhigh,
    #[serde(rename = "max")]
    Max,
}

impl ThinkingLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThinkingLevel::Off => "off",
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Xhigh => "xhigh",
            ThinkingLevel::Max => "max",
        }
    }

    pub fn from_name(name: &str) -> Option<ThinkingLevel> {
        Some(match name {
            "off" => ThinkingLevel::Off,
            "minimal" => ThinkingLevel::Minimal,
            "low" => ThinkingLevel::Low,
            "medium" => ThinkingLevel::Medium,
            "high" => ThinkingLevel::High,
            "xhigh" => ThinkingLevel::Xhigh,
            "max" => ThinkingLevel::Max,
            _ => return None,
        })
    }
}

impl From<ModelThinkingLevel> for ThinkingLevel {
    fn from(level: ModelThinkingLevel) -> ThinkingLevel {
        ThinkingLevel::from_name(level.as_str()).expect("ModelThinkingLevel ⊆ ThinkingLevel")
    }
}

pub fn strip_off(level: ThinkingLevel) -> Option<pi_ai::types::ThinkingLevel> {
    match level {
        ThinkingLevel::Off => None,
        ThinkingLevel::Minimal => Some(pi_ai::types::ThinkingLevel::Minimal),
        ThinkingLevel::Low => Some(pi_ai::types::ThinkingLevel::Low),
        ThinkingLevel::Medium => Some(pi_ai::types::ThinkingLevel::Medium),
        ThinkingLevel::High => Some(pi_ai::types::ThinkingLevel::High),
        ThinkingLevel::Xhigh => Some(pi_ai::types::ThinkingLevel::Xhigh),
        ThinkingLevel::Max => Some(pi_ai::types::ThinkingLevel::Max),
    }
}

pub type AgentMessage = Message;

/// `ToolExecutionMode` (types.ts:47).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolExecutionMode {
    #[serde(rename = "sequential")]
    Sequential,
    #[serde(rename = "parallel")]
    Parallel,
}

/// `QueueMode` (types.ts:55).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueMode {
    #[serde(rename = "all")]
    All,
    #[serde(rename = "one-at-a-time")]
    OneAtATime,
}

pub type AgentToolCall = ToolCall;

#[derive(Debug, Default)]
pub struct AbortSignal {
    aborted: std::sync::atomic::AtomicBool,
}

impl AbortSignal {
    pub fn new() -> AbortSignal {
        AbortSignal::default()
    }

    pub fn pre_aborted() -> AbortSignal {
        let signal = AbortSignal::default();
        signal.abort();
        signal
    }

    /// `AbortController.abort()`.
    pub fn abort(&self) {
        self.aborted.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// `BeforeToolCallResult` (types.ts:66-74).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeforeToolCallResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminate: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterToolCallResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<TextOrImage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminate: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct AgentContext {
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<AgentTool>,
}

/// `AgentToolResult<T>` (types.ts:424-446) — `details` = `Value` (T any).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolResult {
    pub content: Vec<TextOrImage>,
    pub details: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminate: Option<bool>,
}

/// `AgentToolCallOutcome` (types.ts:449-455).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolCallOutcome {
    pub tool_call: AgentToolCall,
    pub result: AgentToolResult,
    pub is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
}

pub type AgentToolUpdateCallback<'a> = &'a mut (dyn FnMut(&AgentToolResult) + 'a);
pub type ToolExecuteFn = Rc<
    dyn Fn(
        &str,
        &Value,
        Option<&AbortSignal>,
        &mut dyn FnMut(&AgentToolResult),
    ) -> Result<AgentToolResult, AgentError>,
>;

/// `prepareArguments?: (args: unknown) => Static<TParameters>` (types.ts:473).
pub type PrepareArgumentsFn = Rc<dyn Fn(&Value) -> Value>;

#[derive(Clone)]
pub struct AgentTool {
    pub tool: Tool,
    pub label: String,
    pub prepare_arguments: Option<PrepareArgumentsFn>,
    pub output_schema: Option<Value>,
    pub execute: ToolExecuteFn,
    pub replay: Option<String>,
    pub execution_mode: Option<ToolExecutionMode>,
}

impl std::fmt::Debug for AgentTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentTool")
            .field("name", &self.tool.name)
            .field("label", &self.label)
            .field("execution_mode", &self.execution_mode)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct BeforeToolCallContext {
    pub assistant_message: AssistantMessage,
    pub tool_call: AgentToolCall,
    pub args: Value,
    pub context: AgentContext,
}

/// `AfterToolCallContext` (types.ts:119-132).
#[derive(Debug, Clone)]
pub struct AfterToolCallContext {
    pub assistant_message: AssistantMessage,
    pub tool_call: AgentToolCall,
    pub args: Value,
    pub result: AgentToolResult,
    pub is_error: bool,
    pub context: AgentContext,
}

/// `AgentTurnContext` (types.ts:135-144).
#[derive(Debug, Clone)]
pub struct AgentTurnContext {
    pub message: AssistantMessage,
    pub tool_results: Vec<ToolResultMessage>,
    pub context: AgentContext,
    pub new_messages: Vec<AgentMessage>,
}

/// `AgentTurnDecision` (types.ts:147) — undefined = scheduling normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum AgentTurnDecision {
    Continue,
    End,
}

/// `AgentLoopTurnUpdate` (types.ts:161-170).
#[derive(Debug, Clone, Default)]
pub struct AgentLoopTurnUpdate {
    pub context: Option<AgentContext>,
    pub messages: Option<Vec<AgentMessage>>,
    pub model: Option<Model>,
    pub thinking_level: Option<ModelThinkingLevel>,
}

pub type AgentRequestUpdate = AgentLoopTurnUpdate;

/// `PrepareRequestContext` (types.ts:173-177).
#[derive(Debug, Clone)]
pub struct PrepareRequestContext {
    pub context: AgentContext,
    pub model: Model,
    pub thinking_level: ModelThinkingLevel,
}

/// `PrepareNextTurnContext` = AgentTurnContext (types.ts:191).
pub type PrepareNextTurnContext = AgentTurnContext;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimpleStreamOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<pi_ai::types::ThinkingLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_retention: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// `"sse" | "websocket" | "websocket-cached" | "auto"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_budgets: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retry_delay_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<ClientIdentity>,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptContext {
    pub messages: Vec<Message>,
}

pub trait AssistantResponseSource {
    fn next_event(&mut self) -> Option<AssistantMessageEvent>;
    fn result(&mut self) -> AssistantMessage;
}

#[derive(Clone)]
pub struct StreamFn(std::sync::Arc<std::sync::Mutex<StreamFnBox>>);

pub type StreamFnBox = Box<
    dyn FnMut(&Model, &TranscriptContext, &SimpleStreamOptions) -> Box<dyn AssistantResponseSource>,
>;

impl StreamFn {
    pub fn new(stream_fn: StreamFnBox) -> StreamFn {
        StreamFn(std::sync::Arc::new(std::sync::Mutex::new(stream_fn)))
    }

    pub fn call(
        &self,
        model: &Model,
        context: &TranscriptContext,
        options: &SimpleStreamOptions,
    ) -> Box<dyn AssistantResponseSource> {
        let mut guard = match self.0.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        (guard)(model, context, options)
    }
}

pub type FinishTurnFn = Rc<
    dyn Fn(&AgentTurnContext, Option<&AbortSignal>) -> Result<Option<AgentTurnDecision>, AgentError>,
>;

/// `PrepareRequest` (types.ts:186-189).
pub type PrepareRequestFn = Rc<
    dyn Fn(&PrepareRequestContext, Option<&AbortSignal>) -> Result<Option<AgentRequestUpdate>, AgentError>,
>;

pub type PrepareNextTurnFn = Box<
    dyn Fn(&PrepareNextTurnContext, Option<&AbortSignal>) -> Result<Option<AgentLoopTurnUpdate>, AgentError>,
>;

pub type ConvertToLlmFn = Rc<dyn Fn(&[AgentMessage]) -> Result<Vec<Message>, AgentError>>;

/// `transformContext` (types.ts:244).
pub type TransformContextFn =
    Rc<dyn Fn(&[AgentMessage], Option<&AbortSignal>) -> Result<Vec<AgentMessage>, AgentError>>;

/// `getApiKey` (types.ts:254).
pub type GetApiKeyFn = Rc<dyn Fn(&str) -> Option<String>>;

/// `getSteeringMessages` / `getFollowUpMessages` (types.ts:293, 306).
pub type GetMessagesFn = Rc<dyn Fn() -> Result<Vec<AgentMessage>, AgentError>>;

/// `beforeToolCall` (types.ts:326).
pub type BeforeToolCallFn = Rc<
    dyn Fn(&BeforeToolCallContext, Option<&AbortSignal>) -> Result<Option<BeforeToolCallResult>, AgentError>,
>;

/// `afterToolCall` (types.ts:341).
pub type AfterToolCallFn = Rc<
    dyn Fn(&AfterToolCallContext, Option<&AbortSignal>) -> Result<Option<AfterToolCallResult>, AgentError>,
>;

pub struct AgentLoopConfig {
    pub model: Model,
    pub options: SimpleStreamOptions,
    pub tool_execution: Option<ToolExecutionMode>,
    pub convert_to_llm: ConvertToLlmFn,
    pub transform_context: Option<TransformContextFn>,
    pub get_api_key: Option<GetApiKeyFn>,
    pub finish_turn: Option<FinishTurnFn>,
    pub prepare_request: Option<PrepareRequestFn>,
    pub prepare_next_turn: Option<PrepareNextTurnFn>,
    pub get_steering_messages: Option<GetMessagesFn>,
    pub get_follow_up_messages: Option<GetMessagesFn>,
    pub before_tool_call: Option<BeforeToolCallFn>,
    pub after_tool_call: Option<AfterToolCallFn>,
}

impl std::fmt::Debug for AgentLoopConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLoopConfig")
            .field("model", &self.model)
            .field("options", &self.options)
            .field("tool_execution", &self.tool_execution)
            .finish_non_exhaustive()
    }
}

pub(crate) fn deserialize_some<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentEvent {
    #[serde(rename = "agent_start")]
    AgentStart,
    #[serde(rename = "agent_end")]
    AgentEnd { messages: Vec<AgentMessage> },
    #[serde(rename = "turn_start")]
    TurnStart,
    #[serde(rename = "turn_end")]
    TurnEnd {
        message: AgentMessage,
        #[serde(rename = "toolResults")]
        tool_results: Vec<ToolResultMessage>,
    },
    #[serde(rename = "message_start")]
    MessageStart { message: AgentMessage },
    #[serde(rename = "message_update")]
    MessageUpdate {
        message: AgentMessage,
        #[serde(rename = "assistantMessageEvent")]
        assistant_message_event: AssistantMessageEvent,
    },
    #[serde(rename = "message_end")]
    MessageEnd { message: AgentMessage },
    #[serde(rename = "tool_execution_start")]
    ToolExecutionStart {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(
            default,
            deserialize_with = "deserialize_some",
            skip_serializing_if = "Option::is_none",
            rename = "toolName"
        )]
        tool_name: Option<Value>,
        args: Value,
    },
    #[serde(rename = "tool_execution_update")]
    ToolExecutionUpdate {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(
            default,
            deserialize_with = "deserialize_some",
            skip_serializing_if = "Option::is_none",
            rename = "toolName"
        )]
        tool_name: Option<Value>,
        args: Value,
        #[serde(rename = "partialResult")]
        partial_result: Value,
    },
    #[serde(rename = "tool_execution_end")]
    ToolExecutionEnd {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(
            default,
            deserialize_with = "deserialize_some",
            skip_serializing_if = "Option::is_none",
            rename = "toolName"
        )]
        tool_name: Option<Value>,
        result: Value,
        #[serde(rename = "isError")]
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none", rename = "durationMs")]
        duration_ms: Option<f64>,
    },
}
