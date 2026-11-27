use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use pi_ai::transcript::{
    create_initial_system_message, get_current_system_message, get_current_system_prompt,
};
use pi_ai::types::{AssistantBlock, AssistantMessage, Message, StopReason, Usage};

use crate::agent_loop::{run_agent_loop, run_agent_loop_continue, Clock};
use crate::stream_fn::get_default_stream_fn;
use crate::types::{
    AgentContext, AgentError, AgentEvent, AgentLoopConfig, AgentLoopTurnUpdate, AgentMessage,
    AgentTool, ConvertToLlmFn, PrepareNextTurnContext, QueueMode, SimpleStreamOptions, StreamFn,
    ThinkingLevel, ToolExecutionMode,
};

/// `EMPTY_USAGE` (agent.ts:49-56).
fn empty_usage() -> Usage {
    Usage {
        input: 0.0,
        output: 0.0,
        cache_read: 0.0,
        cache_write: 0.0,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: 0.0,
        cost: pi_ai::types::UsageCost {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            total: 0.0,
            total_from_provider: None,
        },
    }
}

/// `DEFAULT_MODEL` (agent.ts:58-69) — `satisfies Model<any>`.
pub fn default_model() -> pi_ai::types::Model {
    pi_ai::types::Model {
        id: "unknown".to_string(),
        name: "unknown".to_string(),
        api: "unknown".to_string(),
        provider: "unknown".to_string(),
        base_url: String::new(),
        input: Vec::new(),
        input_limits: None,
        cost: pi_ai::types::ModelCost {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            tiers: None,
        },
        headers: None,
        kind: None,
        reasoning: false,
        thinking_level_map: None,
        prompt_cache: None,
        context_window: 0.0,
        max_tokens: 0.0,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        compat: None,
    }
}

/// `defaultConvertToLlm` (agent.ts:39-47).
pub fn default_convert_to_llm(messages: &[AgentMessage]) -> Result<Vec<Message>, AgentError> {
    Ok(messages
        .iter()
        .filter(|message| {
            matches!(message.role(), "system" | "user" | "assistant" | "toolResult")
        })
        .cloned()
        .collect())
}

#[derive(Default)]
pub struct AgentOptions {
    pub initial_state: Option<AgentInitialState>,
    pub convert_to_llm: Option<ConvertToLlmFn>,
    pub transform_context: Option<crate::types::TransformContextFn>,
    pub stream_fn: Option<StreamFn>,
    pub get_api_key: Option<crate::types::GetApiKeyFn>,
    pub before_tool_call: Option<crate::types::BeforeToolCallFn>,
    pub after_tool_call: Option<crate::types::AfterToolCallFn>,
    pub finish_turn: Option<crate::types::FinishTurnFn>,
    pub prepare_request: Option<crate::types::PrepareRequestFn>,
    pub prepare_next_turn: Option<
        Rc<dyn Fn(Option<&crate::types::AbortSignal>) -> Result<Option<AgentLoopTurnUpdate>, AgentError>>,
    >,
    /// `prepareNextTurnWithContext(context, signal?)` (agent.ts:131-134).
    pub prepare_next_turn_with_context: Option<
        Rc<
            dyn Fn(
                &PrepareNextTurnContext,
                Option<&crate::types::AbortSignal>,
            ) -> Result<Option<AgentLoopTurnUpdate>, AgentError>,
        >,
    >,
    pub steering_mode: Option<QueueMode>,
    pub follow_up_mode: Option<QueueMode>,
    pub session_id: Option<String>,
    pub thinking_budgets: Option<Value>,
    pub transport: Option<String>,
    pub max_retry_delay_ms: Option<f64>,
    pub tool_execution: Option<ToolExecutionMode>,
    pub identity: Option<crate::types::ClientIdentity>,
}

#[derive(Debug, Clone, Default)]
pub struct AgentInitialState {
    pub system_prompt: Option<String>,
    pub model: Option<pi_ai::types::Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub tools: Option<Vec<AgentTool>>,
    pub messages: Option<Vec<AgentMessage>>,
}

struct MutableAgentState {
    model: pi_ai::types::Model,
    thinking_level: ThinkingLevel,
    tools: Vec<AgentTool>,
    messages: Vec<AgentMessage>,
    is_streaming: bool,
    streaming_message: Option<AgentMessage>,
    pending_tool_calls: Vec<String>,
    error_message: Option<String>,
}

impl MutableAgentState {
    fn system_prompt(&self) -> String {
        get_current_system_prompt(&self.messages)
    }
}

pub struct PendingMessageQueue {
    messages: Rc<RefCell<Vec<AgentMessage>>>,
    pub mode: QueueMode,
}

impl Clone for PendingMessageQueue {
    fn clone(&self) -> PendingMessageQueue {
        PendingMessageQueue {
            messages: Rc::clone(&self.messages),
            mode: self.mode,
        }
    }
}

impl PendingMessageQueue {
    pub fn new(mode: QueueMode) -> PendingMessageQueue {
        PendingMessageQueue {
            messages: Rc::new(RefCell::new(Vec::new())),
            mode,
        }
    }

    pub fn enqueue(&self, message: AgentMessage) {
        self.messages.borrow_mut().push(message);
    }

    pub fn has_items(&self) -> bool {
        !self.messages.borrow().is_empty()
    }

    pub fn peek(&self) -> Vec<AgentMessage> {
        let messages = self.messages.borrow();
        if self.mode == QueueMode::All {
            return messages.clone();
        }
        match messages.first() {
            Some(first) => vec![first.clone()],
            None => Vec::new(),
        }
    }

    /// `drain` (agent.ts:171-175).
    pub fn drain(&self) -> Vec<AgentMessage> {
        let drained = self.peek();
        self.messages.borrow_mut().drain(0..drained.len());
        drained
    }

    /// `clear` (agent.ts:177-179).
    pub fn clear(&self) {
        self.messages.borrow_mut().clear();
    }
}

type ListenerFn = Rc<dyn Fn(&AgentEvent, &crate::types::AbortSignal) -> Result<(), AgentError>>;

struct ActiveRun {
    abort_controller: Arc<crate::types::AbortSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStateSnapshot {
    pub system_prompt: String,
    pub model: Value,
    pub thinking_level: String,
    pub tools: Vec<String>,
    pub messages: Vec<AgentMessage>,
    pub is_streaming: bool,
    pub streaming_message: Option<AgentMessage>,
    pub pending_tool_calls: Vec<String>,
    pub error_message: Option<String>,
}

/// `Agent` (agent.ts:194-623).
pub struct Agent {
    state: MutableAgentState,
    listeners: Vec<(u64, ListenerFn)>,
    next_listener_id: u64,
    steering_queue: PendingMessageQueue,
    follow_up_queue: PendingMessageQueue,

    // Public fields TS (agent.ts:200-236).
    pub convert_to_llm: ConvertToLlmFn,
    pub transform_context: Option<crate::types::TransformContextFn>,
    pub stream_function: StreamFn,
    pub get_api_key: Option<crate::types::GetApiKeyFn>,
    pub before_tool_call: Option<crate::types::BeforeToolCallFn>,
    pub after_tool_call: Option<crate::types::AfterToolCallFn>,
    pub finish_turn: Option<crate::types::FinishTurnFn>,
    pub prepare_request: Option<crate::types::PrepareRequestFn>,
    pub prepare_next_turn_plain: Option<
        Rc<dyn Fn(Option<&crate::types::AbortSignal>) -> Result<Option<AgentLoopTurnUpdate>, AgentError>>,
    >,
    pub prepare_next_turn_with_context: Option<
        Rc<
            dyn Fn(
                &PrepareNextTurnContext,
                Option<&crate::types::AbortSignal>,
            ) -> Result<Option<AgentLoopTurnUpdate>, AgentError>,
        >,
    >,
    active_run: Option<ActiveRun>,
    pub session_id: Option<String>,
    pub thinking_budgets: Option<Value>,
    pub transport: String,
    pub max_retry_delay_ms: Option<f64>,
    pub tool_execution: ToolExecutionMode,
    pub identity: Option<crate::types::ClientIdentity>,
}

impl Agent {
    /// `new Agent(options)` (agent.ts:238-263).
    pub fn new(options: AgentOptions) -> Result<Agent, AgentError> {
        let stream_function = match options.stream_fn {
            Some(stream_fn) => stream_fn,
            None => get_default_stream_fn()?,
        };
        let initial = options.initial_state.unwrap_or_default();
        let state = create_mutable_agent_state(&initial);
        let steering_queue =
            PendingMessageQueue::new(options.steering_mode.unwrap_or(QueueMode::OneAtATime));
        let follow_up_queue =
            PendingMessageQueue::new(options.follow_up_mode.unwrap_or(QueueMode::OneAtATime));
        Ok(Agent {
            convert_to_llm: options
                .convert_to_llm
                .unwrap_or_else(|| Rc::new(default_convert_to_llm)),
            transform_context: options.transform_context,
            stream_function,
            get_api_key: options.get_api_key,
            before_tool_call: options.before_tool_call,
            after_tool_call: options.after_tool_call,
            finish_turn: options.finish_turn,
            prepare_request: options.prepare_request,
            prepare_next_turn_plain: options.prepare_next_turn,
            prepare_next_turn_with_context: options.prepare_next_turn_with_context,
            state,
            listeners: Vec::new(),
            next_listener_id: 0,
            steering_queue,
            follow_up_queue,
            active_run: None,
            session_id: options.session_id,
            thinking_budgets: options.thinking_budgets,
            transport: options.transport.unwrap_or_else(|| "auto".to_string()),
            max_retry_delay_ms: options.max_retry_delay_ms,
            tool_execution: options.tool_execution.unwrap_or(ToolExecutionMode::Parallel),
            identity: options.identity,
        })
    }

    pub fn subscribe(
        &mut self,
        listener: impl Fn(&AgentEvent, &crate::types::AbortSignal) -> Result<(), AgentError> + 'static,
    ) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id += 1;
        self.listeners.push((id, Rc::new(listener)));
        id
    }

    /// Unsubscribe.
    pub fn unsubscribe(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|(listener_id, _)| listener_id != &id);
        self.listeners.len() != before
    }

    /// `steeringMode` setter/getter (agent.ts:290-296).
    pub fn set_steering_mode(&mut self, mode: QueueMode) {
        self.steering_queue.mode = mode;
    }

    pub fn steering_mode(&self) -> QueueMode {
        self.steering_queue.mode
    }

    /// `followUpMode` setter/getter (agent.ts:298-305).
    pub fn set_follow_up_mode(&mut self, mode: QueueMode) {
        self.follow_up_queue.mode = mode;
    }

    pub fn follow_up_mode(&self) -> QueueMode {
        self.follow_up_queue.mode
    }

    /// `steer` (agent.ts:308-310).
    pub fn steer(&self, message: AgentMessage) {
        self.steering_queue.enqueue(message);
    }

    /// `followUp` (agent.ts:313-315).
    pub fn follow_up(&self, message: AgentMessage) {
        self.follow_up_queue.enqueue(message);
    }

    /// `clearSteeringQueue` (agent.ts:318-320).
    pub fn clear_steering_queue(&self) {
        self.steering_queue.clear();
    }

    /// `clearFollowUpQueue` (agent.ts:323-325).
    pub fn clear_follow_up_queue(&self) {
        self.follow_up_queue.clear();
    }

    /// `clearAllQueues` (agent.ts:328-331).
    pub fn clear_all_queues(&self) {
        self.clear_steering_queue();
        self.clear_follow_up_queue();
    }

    /// `hasQueuedMessages` (agent.ts:334-336).
    pub fn has_queued_messages(&self) -> bool {
        self.steering_queue.has_items() || self.follow_up_queue.has_items()
    }

    /// `peekQueuedMessages` (agent.ts:339-342).
    pub fn peek_queued_messages(&self) -> Vec<AgentMessage> {
        let steering = self.steering_queue.peek();
        if !steering.is_empty() {
            steering
        } else {
            self.follow_up_queue.peek()
        }
    }

    /// `signal` (agent.ts:345-347).
    pub fn signal(&self) -> Option<Arc<crate::types::AbortSignal>> {
        self.active_run.as_ref().map(|run| run.abort_controller.clone())
    }

    /// `abort` (agent.ts:350-352).
    pub fn abort(&self) {
        if let Some(run) = &self.active_run {
            run.abort_controller.abort();
        }
    }

    pub fn wait_for_idle(&self) {}

    pub fn state_snapshot(&self) -> AgentStateSnapshot {
        AgentStateSnapshot {
            system_prompt: self.state.system_prompt(),
            model: serde_json::to_value(&self.state.model).unwrap_or(Value::Null),
            thinking_level: self.state.thinking_level.as_str().to_string(),
            tools: self.state.tools.iter().map(|t| t.tool.name.clone()).collect(),
            messages: self.state.messages.clone(),
            is_streaming: self.state.is_streaming,
            streaming_message: self.state.streaming_message.clone(),
            pending_tool_calls: self.state.pending_tool_calls.clone(),
            error_message: self.state.error_message.clone(),
        }
    }

    pub fn set_tools(&mut self, tools: Vec<AgentTool>) {
        self.state.tools = tools;
    }

    pub fn set_messages(&mut self, messages: Vec<AgentMessage>) {
        self.state.messages = messages;
    }

    pub fn set_model(&mut self, model: pi_ai::types::Model) {
        self.state.model = model;
    }

    pub fn set_thinking_level(&mut self, level: ThinkingLevel) {
        self.state.thinking_level = level;
    }

    pub fn reset(&mut self) -> Result<(), AgentError> {
        if self.active_run.is_some() {
            return Err(AgentError(
                "Agent is already processing. Wait for completion before resetting.".to_string(),
            ));
        }
        let baseline = get_current_system_message(&self.state.messages);
        self.state.messages = match baseline {
            Some(baseline) => vec![Message::System(baseline)],
            None => Vec::new(),
        };
        self.state.is_streaming = false;
        self.state.streaming_message = None;
        self.state.pending_tool_calls = Vec::new();
        self.state.error_message = None;
        self.clear_follow_up_queue();
        self.clear_steering_queue();
        Ok(())
    }

    pub fn prompt(
        &mut self,
        input: PromptInput,
        images: &[pi_ai::types::ImageContent],
        now: Clock,
    ) -> Result<(), AgentError> {
        if self.active_run.is_some() {
            return Err(AgentError(
                "Agent is already processing a prompt. Use steer() or followUp() to queue messages, or wait for completion."
                    .to_string(),
            ));
        }
        let messages = normalize_prompt_input(input, images, now);
        self.run_prompt_messages(messages, false, now)
    }

    /// `continue` (agent.ts:393-420).
    pub fn continue_run(&mut self, now: Clock) -> Result<(), AgentError> {
        if self.active_run.is_some() {
            return Err(AgentError(
                "Agent is already processing. Wait for completion before continuing.".to_string(),
            ));
        }
        let all_system = self
            .state
            .messages
            .iter()
            .all(|message| message.role() == "system");
        let last_message = if all_system {
            None
        } else {
            self.state.messages.last().cloned()
        };
        let Some(last_message) = last_message else {
            return Err(AgentError("No messages to continue from".to_string()));
        };

        if last_message.role() == "assistant" {
            let queued_steering = self.steering_queue.drain();
            if !queued_steering.is_empty() {
                return self.run_prompt_messages(queued_steering, true, now);
            }
            let queued_follow_ups = self.follow_up_queue.drain();
            if !queued_follow_ups.is_empty() {
                return self.run_prompt_messages(queued_follow_ups, false, now);
            }
            return Err(AgentError("Cannot continue from message role: assistant".to_string()));
        }

        self.run_continuation(now)
    }

    /// `runPromptMessages` (agent.ts:441-455).
    fn run_prompt_messages(
        &mut self,
        messages: Vec<AgentMessage>,
        skip_initial_steering_poll: bool,
        now: Clock,
    ) -> Result<(), AgentError> {
        self.run_with_lifecycle(|agent, signal, now| {
            let context = agent.create_context_snapshot();
            let config = agent.create_loop_config(skip_initial_steering_poll);
            let stream_function = agent.stream_function.clone();
            run_agent_loop(
                messages,
                context,
                config,
                &mut |event: AgentEvent| agent.process_events(event),
                signal,
                &stream_function,
                now,
            )?;
            Ok(())
        }, now)
    }

    /// `runContinuation` (agent.ts:457-467).
    fn run_continuation(&mut self, now: Clock) -> Result<(), AgentError> {
        self.run_with_lifecycle(|agent, signal, now| {
            let context = agent.create_context_snapshot();
            let config = agent.create_loop_config(false);
            let stream_function = agent.stream_function.clone();
            run_agent_loop_continue(
                context,
                config,
                &mut |event: AgentEvent| agent.process_events(event),
                signal,
                &stream_function,
                now,
            )?;
            Ok(())
        }, now)
    }

    /// `createContextSnapshot` (agent.ts:469-474).
    fn create_context_snapshot(&self) -> AgentContext {
        AgentContext {
            messages: self.state.messages.clone(),
            tools: self.state.tools.clone(),
        }
    }

    fn create_loop_config(&self, skip_initial_steering_poll: bool) -> AgentLoopConfig {
        let skip_initial = Rc::new(RefCell::new(skip_initial_steering_poll));
        let steering_queue = self.steering_queue.clone();
        let get_steering_messages: crate::types::GetMessagesFn = {
            let skip_initial = Rc::clone(&skip_initial);
            let queue = steering_queue.clone();
            Rc::new(move || {
                if *skip_initial.borrow() {
                    *skip_initial.borrow_mut() = false;
                    return Ok(Vec::new());
                }
                Ok(queue.drain())
            })
        };
        let follow_up_queue = self.follow_up_queue.clone();
        let get_follow_up_messages: crate::types::GetMessagesFn = {
            let queue = follow_up_queue.clone();
            Rc::new(move || Ok(queue.drain()))
        };

        let plain = self.prepare_next_turn_plain.clone();
        let with_context = self.prepare_next_turn_with_context.clone();
        let prepare_next_turn: Option<crate::types::PrepareNextTurnFn> =
            if with_context.is_some() || plain.is_some() {
                Some(Box::new(
                    move |context: &PrepareNextTurnContext,
                          signal: Option<&crate::types::AbortSignal>| {
                        if let Some(with_context) = with_context.as_ref() {
                            return with_context(context, signal);
                        }
                        match plain.as_ref() {
                            Some(plain) => plain(signal),
                            None => Ok(None),
                        }
                    },
                ))
            } else {
                None
            };

        let options = SimpleStreamOptions {
            reasoning: match self.state.thinking_level {
                ThinkingLevel::Off => None,
                level => pi_ai::types::ThinkingLevel::from_name(level.as_str()),
            },
            session_id: self.session_id.clone(),
            transport: Some(self.transport.clone()),
            thinking_budgets: self.thinking_budgets.clone(),
            max_retry_delay_ms: self.max_retry_delay_ms,
            identity: self.identity.clone(),
            ..SimpleStreamOptions::default()
        };

        AgentLoopConfig {
            model: self.state.model.clone(),
            options,
            tool_execution: Some(self.tool_execution),
            convert_to_llm: Rc::clone(&self.convert_to_llm),
            transform_context: self.transform_context.clone(),
            get_api_key: self.get_api_key.clone(),
            finish_turn: self.finish_turn.clone(),
            prepare_request: self.prepare_request.clone(),
            prepare_next_turn,
            get_steering_messages: Some(get_steering_messages),
            get_follow_up_messages: Some(get_follow_up_messages),
            before_tool_call: self.before_tool_call.clone(),
            after_tool_call: self.after_tool_call.clone(),
        }
    }

    fn run_with_lifecycle(
        &mut self,
        executor: impl FnOnce(&mut Agent, Option<&crate::types::AbortSignal>, Clock) -> Result<(), AgentError>,
        now: Clock,
    ) -> Result<(), AgentError> {
        if self.active_run.is_some() {
            return Err(AgentError("Agent is already processing.".to_string()));
        }
        let abort_controller = Arc::new(crate::types::AbortSignal::new());
        self.active_run = Some(ActiveRun {
            abort_controller: abort_controller.clone(),
        });

        self.state.is_streaming = true;
        self.state.streaming_message = None;
        self.state.error_message = None;

        let result = executor(self, Some(&abort_controller), now);

        if let Err(error) = result {
            let aborted = abort_controller.is_aborted();
            self.handle_run_failure(&error, aborted, now)?;
        }

        // finally { finishRun() }.
        self.finish_run();
        Ok(())
    }

    /// `handleRunFailure` (agent.ts:542-558).
    fn handle_run_failure(&mut self, error: &AgentError, aborted: bool, now: Clock) -> Result<(), AgentError> {
        let failure_message = AssistantMessage {
            role: None,
            content: vec![AssistantBlock::Text(pi_ai::types::TextContent {
                text: String::new(),
                text_signature: None,
            })],
            api: self.state.model.api.clone(),
            provider: self.state.model.provider.clone(),
            model: self.state.model.id.clone(),
            response_model: None,
            response_id: None,
            provider_thinking_level: None,
            thinking_level: None,
            diagnostics: None,
            usage: empty_usage(),
            stop_reason: if aborted { StopReason::Aborted } else { StopReason::Error },
            deferred: None,
            error_message: Some(error.message().to_string()),
            raw_stop_reason: None,
            end_turn: None,
            timestamp: now(),
            duration_ms: None,
        };
        self.process_events(AgentEvent::MessageStart {
            message: Message::Assistant(failure_message.clone()),
        })?;
        self.process_events(AgentEvent::MessageEnd {
            message: Message::Assistant(failure_message.clone()),
        })?;
        self.process_events(AgentEvent::TurnEnd {
            message: Message::Assistant(failure_message.clone()),
            tool_results: Vec::new(),
        })?;
        self.process_events(AgentEvent::AgentEnd {
            messages: vec![Message::Assistant(failure_message)],
        })
    }

    /// `finishRun` (agent.ts:560-566).
    fn finish_run(&mut self) {
        self.state.is_streaming = false;
        self.state.streaming_message = None;
        self.state.pending_tool_calls = Vec::new();
        self.active_run = None;
    }

    pub fn process_events(&mut self, event: AgentEvent) -> Result<(), AgentError> {
        match &event {
            AgentEvent::MessageStart { message } | AgentEvent::MessageUpdate { message, .. } => {
                self.state.streaming_message = Some(message.clone());
            }
            AgentEvent::MessageEnd { message } => {
                self.state.streaming_message = None;
                self.state.messages.push(message.clone());
            }
            AgentEvent::ToolExecutionStart { tool_call_id, .. } => {
                // Set<string> add — dedupe.
                if !self.state.pending_tool_calls.contains(tool_call_id) {
                    self.state.pending_tool_calls.push(tool_call_id.clone());
                }
            }
            AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
                self.state.pending_tool_calls.retain(|id| id != tool_call_id);
            }
            AgentEvent::TurnEnd { message, .. } => {
                if let Message::Assistant(assistant) = message {
                    if let Some(error_message) = &assistant.error_message {
                        self.state.error_message = Some(error_message.clone());
                    }
                }
            }
            AgentEvent::AgentEnd { .. } => {
                self.state.streaming_message = None;
            }
            AgentEvent::ToolExecutionUpdate { .. } => {}
            AgentEvent::AgentStart | AgentEvent::TurnStart => {}
        }

        let Some(run) = &self.active_run else {
            return Err(AgentError("Agent listener invoked outside active run".to_string()));
        };
        let signal = run.abort_controller.clone();
        for (_, listener) in &self.listeners {
            listener(&event, &signal)?;
        }
        Ok(())
    }
}

/// `PromptInput` — overload prompt TS (string | AgentMessage |
/// AgentMessage[]) + images.
pub enum PromptInput {
    Text(String),
    Message(AgentMessage),
    Messages(Vec<AgentMessage>),
}

/// `normalizePromptInput` (agent.ts:422-439).
fn normalize_prompt_input(
    input: PromptInput,
    images: &[pi_ai::types::ImageContent],
    now: Clock,
) -> Vec<AgentMessage> {
    match input {
        PromptInput::Messages(messages) => messages,
        PromptInput::Message(message) => vec![message],
        PromptInput::Text(text) => {
            let mut content = vec![pi_ai::types::TextOrImage::Text(pi_ai::types::TextContent {
                text,
                text_signature: None,
            })];
            if !images.is_empty() {
                content.extend(images.iter().map(|image| pi_ai::types::TextOrImage::Image(image.clone())));
            }
            vec![Message::User(pi_ai::types::UserMessage {
                content: pi_ai::types::UserContent::Blocks(content),
                timestamp: now(),
            })]
        }
    }
}

fn create_mutable_agent_state(initial: &AgentInitialState) -> MutableAgentState {
    let tools: Vec<AgentTool> = initial.tools.clone().unwrap_or_default();
    let mut messages: Vec<AgentMessage> = initial.messages.clone().unwrap_or_default();
    let declarations: Vec<pi_ai::types::Tool> = tools
        .iter()
        .map(|tool| {
            serde_json::from_value(pi_ai::transcript::to_tool_declaration(&tool.tool)).unwrap_or(
                pi_ai::types::Tool {
                    name: tool.tool.name.clone(),
                    description: String::new(),
                    parameters: Value::Null,
                    constrained_sampling: None,
                },
            )
        })
        .collect();
    let initial_message =
        create_initial_system_message(initial.system_prompt.as_deref(), Some(&declarations));
    // `messages[0]?.role !== "system" && initialMessage` → unshift.
    let first_is_system = messages
        .first()
        .map(|message| message.role() == "system")
        .unwrap_or(false);
    if !first_is_system {
        if let Some(initial_message) = initial_message {
            messages.insert(0, Message::System(initial_message));
        }
    }

    MutableAgentState {
        model: initial.model.clone().unwrap_or_else(default_model),
        thinking_level: initial.thinking_level.unwrap_or(ThinkingLevel::Off),
        tools,
        messages,
        is_streaming: false,
        streaming_message: None,
        pending_tool_calls: Vec::new(),
        error_message: None,
    }
}
