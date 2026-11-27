//! Core agent loop, steering, and proxy stream traits for pi-rs.

#![forbid(unsafe_code)]

pub mod agent;
pub mod agent_loop;
pub mod proxy;
pub mod stream_fn;
pub mod types;

pub use crate::agent::{
    default_convert_to_llm, default_model, Agent, AgentInitialState, AgentOptions, AgentStateSnapshot,
    PendingMessageQueue, PromptInput,
};
//   export * from "./agent-loop.ts";
pub use crate::agent_loop::{
    agent_loop, agent_loop_continue, create_error_tool_result, default_agent_identity,
    run_agent_loop, run_agent_loop_continue, run_tool_call, AgentEventSink, AgentLoopStream, Clock,
    RunToolCallOptions, ToolCallHooks,
};
//   export * from "./proxy.ts";
pub use crate::proxy::{
    stream_proxy, ProxyAssistantMessageEvent, ProxyFetch, ProxyFetchRequest,
    ProxyFetchResponse, ProxySerializableOptions, ProxyStreamOptions, ProxyStreamResult,
};
pub use crate::stream_fn::{get_default_stream_fn, set_default_stream_fn};
//   export * from "./types.ts";
pub use crate::types::{
    AbortSignal, AfterToolCallContext, AfterToolCallResult, AgentContext, AgentError, AgentEvent,
    AgentLoopConfig, AgentLoopTurnUpdate, AgentMessage, AgentRequestUpdate, AgentTool,
    AgentToolCallOutcome, AgentToolResult, AgentTurnContext, AgentTurnDecision, AssistantResponseSource,
    BeforeToolCallContext, BeforeToolCallResult, PrepareNextTurnContext, PrepareRequestContext,
    QueueMode, SimpleStreamOptions, StreamFn, ThinkingLevel, ToolExecutionMode, TranscriptContext,
};
