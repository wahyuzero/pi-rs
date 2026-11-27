use serde_json::Value;

use pi_ai::identity::{merge_client_identity, pi_attribution};
use pi_ai::transcript::{
    get_current_tools, get_tool_state_changes, normalize_context, to_tool_declaration,
};
use pi_ai::transcript::ToolStateChanges;
use pi_ai::types::{
    AssistantBlock, AssistantMessage, AssistantMessageEvent, Message, ModelThinkingLevel, StopReason,
    SystemMessage, Tool, ToolCall, ToolResultContent, ToolResultMessage,
};

use crate::types::{
    AfterToolCallContext, AgentContext, AgentError, AgentEvent, AgentLoopConfig,
    AgentMessage, AgentTool, AgentToolCallOutcome, AgentToolResult, AgentTurnContext,
    AgentTurnDecision, BeforeToolCallContext, BeforeToolCallResult, PrepareRequestContext,
    SimpleStreamOptions, StreamFn, TranscriptContext,
};

/// `AgentEventSink` (agent-loop.ts:35).
pub type AgentEventSink<'a> = &'a mut dyn FnMut(AgentEvent) -> Result<(), AgentError>;

pub type Clock<'a> = &'a dyn Fn() -> f64;

pub fn default_agent_identity() -> pi_ai::identity::ClientIdentity {
    pi_ai::identity::ClientIdentity {
        attribution: Some(Some(pi_attribution())),
        ..Default::default()
    }
}

#[derive(Debug, Clone)]
pub struct AgentLoopStream {
    pub events: Vec<AgentEvent>,
    pub result: Vec<AgentMessage>,
}

#[allow(clippy::too_many_arguments)]
pub fn agent_loop(
    prompts: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<AgentLoopStream, AgentError> {
    let mut events: Vec<AgentEvent> = Vec::new();
    let result = {
        let mut sink = |event: AgentEvent| -> Result<(), AgentError> {
            events.push(event);
            Ok(())
        };
        run_agent_loop(prompts, context, config, &mut sink, signal, stream_fn, now)?
    };
    Ok(AgentLoopStream { events, result })
}

#[allow(clippy::too_many_arguments)]
pub fn agent_loop_continue(
    context: AgentContext,
    config: AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<AgentLoopStream, AgentError> {
    if context.messages.is_empty() {
        return Err(AgentError("Cannot continue: no messages in context".to_string()));
    }
    let last_role = context.messages.last().map(Message::role).unwrap_or("");
    if last_role == "assistant" {
        return Err(AgentError("Cannot continue from message role: assistant".to_string()));
    }
    let mut events: Vec<AgentEvent> = Vec::new();
    let result = {
        let mut sink = |event: AgentEvent| -> Result<(), AgentError> {
            events.push(event);
            Ok(())
        };
        run_agent_loop_continue(context, config, &mut sink, signal, stream_fn, now)?
    };
    Ok(AgentLoopStream { events, result })
}

/// `runAgentLoop` (agent-loop.ts:111-135).
#[allow(clippy::too_many_arguments)]
pub fn run_agent_loop(
    prompts: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<Vec<AgentMessage>, AgentError> {
    run_agent_loop_with_context(prompts, context, config, emit, signal, stream_fn, now)
        .map(|(messages, _context)| messages)
}

#[allow(clippy::too_many_arguments)]
fn run_agent_loop_with_context(
    prompts: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<(Vec<AgentMessage>, AgentContext), AgentError> {
    let initial_messages = declare_tool_changes(&context, prompts, now);
    let mut new_messages: Vec<AgentMessage> = initial_messages.clone();
    let mut current_context = AgentContext {
        messages: {
            let mut messages = context.messages.clone();
            messages.extend(initial_messages.iter().cloned());
            messages
        },
        tools: context.tools.clone(),
    };

    emit(AgentEvent::AgentStart)?;
    emit(AgentEvent::TurnStart)?;
    for message in &initial_messages {
        emit(AgentEvent::MessageStart { message: message.clone() })?;
        emit(AgentEvent::MessageEnd { message: message.clone() })?;
    }

    run_loop(
        &mut current_context,
        &mut new_messages,
        config,
        signal,
        emit,
        stream_fn,
        now,
    )?;
    Ok((new_messages, current_context))
}

/// `runAgentLoopContinue` (agent-loop.ts:137-160).
#[allow(clippy::too_many_arguments)]
pub fn run_agent_loop_continue(
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<Vec<AgentMessage>, AgentError> {
    run_agent_loop_continue_with_context(context, config, emit, signal, stream_fn, now)
        .map(|(messages, _context)| messages)
}

#[allow(clippy::too_many_arguments)]
fn run_agent_loop_continue_with_context(
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<&crate::types::AbortSignal>,
    stream_fn: &StreamFn,
    now: Clock,
) -> Result<(Vec<AgentMessage>, AgentContext), AgentError> {
    if context.messages.is_empty() {
        return Err(AgentError("Cannot continue: no messages in context".to_string()));
    }
    let last_role = context.messages.last().map(Message::role).unwrap_or("");
    if last_role == "assistant" {
        return Err(AgentError("Cannot continue from message role: assistant".to_string()));
    }

    let mut new_messages: Vec<AgentMessage> = Vec::new();
    let mut current_context = context;

    emit(AgentEvent::AgentStart)?;
    emit(AgentEvent::TurnStart)?;

    run_loop(
        &mut current_context,
        &mut new_messages,
        config,
        signal,
        emit,
        stream_fn,
        now,
    )?;
    Ok((new_messages, current_context))
}

struct LastCompletedTurn {
    message: AssistantMessage,
    tool_results: Vec<ToolResultMessage>,
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    current_context: &mut AgentContext,
    new_messages: &mut Vec<AgentMessage>,
    mut config: AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    emit: AgentEventSink,
    stream_function: &StreamFn,
    now: Clock,
) -> Result<(), AgentError> {
    let mut last_completed_turn: Option<LastCompletedTurn> = None;
    let mut explicit_continuation = false;
    let mut pending_messages: Vec<AgentMessage> = poll_messages(&config.get_steering_messages)?;

    loop {
        let mut has_more_tool_calls = true;

        while has_more_tool_calls || !pending_messages.is_empty() {
            let mut prepared_messages: Vec<AgentMessage> = Vec::new();
            if last_completed_turn.is_some() {
                let turn = last_completed_turn.as_ref().expect("just checked");
                if let Some(prepare_next_turn) = config.prepare_next_turn.as_ref() {
                    let turn_context = AgentTurnContext {
                        message: turn.message.clone(),
                        tool_results: turn.tool_results.clone(),
                        context: current_context.clone(),
                        new_messages: new_messages.clone(),
                    };
                    let next_turn_snapshot = prepare_next_turn(&turn_context, signal)?;
                    if let Some(snapshot) = next_turn_snapshot {
                        if let Some(next_context) = snapshot.context {
                            *current_context = next_context;
                        }
                        prepared_messages = snapshot.messages.unwrap_or_default();
                        if let Some(model) = snapshot.model {
                            config.model = model;
                        }
                        config.options.reasoning = merge_reasoning(config.options.reasoning, snapshot.thinking_level);
                    }
                }
                if pending_messages.is_empty() {
                    pending_messages = poll_messages(&config.get_steering_messages)?;
                }
                emit(AgentEvent::TurnStart)?;
            }

            let declared = declare_tool_changes(
                current_context,
                concat(prepared_messages, std::mem::take(&mut pending_messages)),
                now,
            );
            for message in declared {
                emit(AgentEvent::MessageStart { message: message.clone() })?;
                emit(AgentEvent::MessageEnd { message: message.clone() })?;
                current_context.messages.push(message.clone());
                new_messages.push(message);
            }

            if let Some(prepare_request) = config.prepare_request.as_ref() {
                let request = PrepareRequestContext {
                    context: current_context.clone(),
                    model: config.model.clone(),
                    thinking_level: reasoning_or_off(config.options.reasoning),
                };
                let request_update = prepare_request(&request, signal)?;
                if let Some(update) = request_update {
                    if let Some(next_context) = update.context {
                        *current_context = next_context;
                    }
                    if let Some(model) = update.model {
                        config.model = model;
                    }
                    config.options.reasoning = merge_reasoning(config.options.reasoning, update.thinking_level);
                }
            }

            let message = stream_assistant_response(current_context, &config, signal, emit, stream_function, now)?;
            new_messages.push(Message::Assistant(message.clone()));

            if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
                if let Some(finish_turn) = config.finish_turn.as_ref() {
                    let turn_context = AgentTurnContext {
                        message: message.clone(),
                        tool_results: Vec::new(),
                        context: current_context.clone(),
                        new_messages: new_messages.clone(),
                    };
                    finish_turn(&turn_context, signal)?;
                }
                emit(AgentEvent::TurnEnd {
                    message: Message::Assistant(message.clone()),
                    tool_results: Vec::new(),
                })?;
                emit(AgentEvent::AgentEnd {
                    messages: new_messages.clone(),
                })?;
                return Ok(());
            }

            let tool_calls: Vec<ToolCall> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    AssistantBlock::ToolCall(call) => Some(call.clone()),
                    _ => None,
                })
                .collect();

            let mut tool_results: Vec<ToolResultMessage> = Vec::new();
            has_more_tool_calls = false;
            if !tool_calls.is_empty() {
                let executed_tool_batch = if message.stop_reason == StopReason::Length {
                    fail_tool_calls_from_truncated_message(&tool_calls, emit, now)?
                } else {
                    execute_tool_calls(current_context, &message, &tool_calls, &config, signal, emit, now)?
                };
                tool_results.extend(executed_tool_batch.messages);
                has_more_tool_calls = !executed_tool_batch.terminate;

                for result in &tool_results {
                    current_context.messages.push(Message::ToolResult(result.clone()));
                    new_messages.push(Message::ToolResult(result.clone()));
                }
            }

            last_completed_turn = Some(LastCompletedTurn {
                message: message.clone(),
                tool_results: tool_results.clone(),
            });
            let decision = match config.finish_turn.as_ref() {
                Some(finish_turn) => {
                    let turn_context = AgentTurnContext {
                        message: message.clone(),
                        tool_results: tool_results.clone(),
                        context: current_context.clone(),
                        new_messages: new_messages.clone(),
                    };
                    finish_turn(&turn_context, signal)?
                }
                None => None,
            };
            emit(AgentEvent::TurnEnd {
                message: Message::Assistant(message.clone()),
                tool_results,
            })?;

            if decision == Some(AgentTurnDecision::End) {
                emit(AgentEvent::AgentEnd {
                    messages: new_messages.clone(),
                })?;
                return Ok(());
            }

            explicit_continuation = decision == Some(AgentTurnDecision::Continue);
            pending_messages = poll_messages(&config.get_steering_messages)?;
            if has_more_tool_calls || !pending_messages.is_empty() {
                explicit_continuation = false;
            }
        }

        let follow_up_messages = poll_messages(&config.get_follow_up_messages)?;
        if !follow_up_messages.is_empty() {
            explicit_continuation = false;
            pending_messages = follow_up_messages;
            continue;
        }

        if explicit_continuation {
            explicit_continuation = false;
            continue;
        }

        break;
    }

    emit(AgentEvent::AgentEnd {
        messages: new_messages.clone(),
    })?;
    Ok(())
}

fn merge_reasoning(
    current: Option<pi_ai::types::ThinkingLevel>,
    next: Option<ModelThinkingLevel>,
) -> Option<pi_ai::types::ThinkingLevel> {
    match next {
        None => current,
        Some(ModelThinkingLevel::Off) => None,
        Some(level) => pi_ai::types::ThinkingLevel::from_name(level.as_str()),
    }
}

fn reasoning_or_off(reasoning: Option<pi_ai::types::ThinkingLevel>) -> ModelThinkingLevel {
    match reasoning {
        Some(level) => ModelThinkingLevel::from_name(level.as_str())
            .expect("ThinkingLevel ⊆ ModelThinkingLevel"),
        None => ModelThinkingLevel::Off,
    }
}

fn concat(mut a: Vec<AgentMessage>, b: Vec<AgentMessage>) -> Vec<AgentMessage> {
    a.extend(b);
    a
}

fn poll_messages(hook: &Option<crate::types::GetMessagesFn>) -> Result<Vec<AgentMessage>, AgentError> {
    match hook {
        Some(f) => f(),
        None => Ok(Vec::new()),
    }
}

// ─── declareToolChanges (agent-loop.ts:332-384) ─────────────────────────────

const NO_CHANGES: ToolStateChanges = ToolStateChanges {
    tools_added: Vec::new(),
    tools_removed: Vec::new(),
};

fn declare_tool_changes(
    context: &AgentContext,
    pending_messages: Vec<AgentMessage>,
    now: Clock,
) -> Vec<AgentMessage> {
    let mut system_index: isize = -1;
    for i in (0..pending_messages.len()).rev() {
        if pending_messages[i].role() == "system" {
            system_index = i as isize;
            break;
        }
    }
    let pending: Option<SystemMessage> = match system_index {
        -1 => None,
        i => match &pending_messages[i as usize] {
            Message::System(system) => Some(system.clone()),
            _ => None,
        },
    };
    let baseline: Vec<AgentMessage> = match &pending {
        Some(pending) => pending_messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                if index as isize == system_index {
                    Message::System(with_tool_changes(pending, &NO_CHANGES))
                } else {
                    message.clone()
                }
            })
            .collect(),
        None => pending_messages.clone(),
    };
    let mut transcript_plus_baseline = context.messages.clone();
    transcript_plus_baseline.extend(baseline.iter().cloned());
    let changes = get_tool_state_changes(
        &get_current_tools(&transcript_plus_baseline),
        &context.tools.iter().map(tool_declaration).collect::<Vec<_>>(),
    );
    let unchanged = changes.tools_added.is_empty() && changes.tools_removed.is_empty();

    if let Some(pending) = &pending {
        if unchanged
            && pending.tools_added.as_ref().map_or(true, |t| t.is_empty())
            && pending.tools_removed.as_ref().map_or(true, |t| t.is_empty())
        {
            return pending_messages;
        }
        return baseline
            .into_iter()
            .enumerate()
            .map(|(index, message)| {
                if index as isize == system_index {
                    Message::System(with_tool_changes(pending, &changes))
                } else {
                    message
                }
            })
            .collect();
    }
    if unchanged {
        return pending_messages;
    }
    let update = with_tool_changes(
        &SystemMessage {
            role: "system".to_string(),
            content: pi_ai::types::SystemContent::Str(String::new()),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: now(),
        },
        &changes,
    );
    let insert_index = pending_messages
        .iter()
        .position(|message| message.role() != "system");
    let index = insert_index.unwrap_or(pending_messages.len());
    let mut out = pending_messages;
    out.insert(index, Message::System(update));
    out
}

fn with_tool_changes(message: &SystemMessage, changes: &ToolStateChanges) -> SystemMessage {
    let mut next = message.clone();
    next.tools_added = if changes.tools_added.is_empty() {
        None
    } else {
        Some(
            changes
                .tools_added
                .iter()
                .map(|value| serde_json::from_value(value.clone()).unwrap_or(Tool {
                    name: String::new(),
                    description: String::new(),
                    parameters: Value::Null,
                    constrained_sampling: None,
                }))
                .collect(),
        )
    };
    next.tools_removed = if changes.tools_removed.is_empty() {
        None
    } else {
        Some(changes.tools_removed.clone())
    };
    next
}

fn tool_declaration(tool: &AgentTool) -> pi_ai::types::Tool {
    serde_json::from_value(to_tool_declaration(&tool.tool)).unwrap_or(pi_ai::types::Tool {
        name: tool.tool.name.clone(),
        description: String::new(),
        parameters: Value::Null,
        constrained_sampling: None,
    })
}

// ─── streamAssistantResponse (agent-loop.ts:390-479) ────────────────────────

#[allow(clippy::too_many_arguments)]
fn stream_assistant_response(
    context: &mut AgentContext,
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    emit: AgentEventSink,
    stream_function: &StreamFn,
    _now: Clock,
) -> Result<AssistantMessage, AgentError> {
    let mut messages: Vec<AgentMessage> = context.messages.clone();
    if let Some(transform_context) = config.transform_context.as_ref() {
        messages = transform_context(&messages, signal)?;
    }

    let llm_messages = (config.convert_to_llm)(&messages)?;

    let llm_context = normalize_context(None, None, &llm_messages);

    let from_hook = match config.get_api_key.as_ref() {
        Some(get_api_key) => get_api_key(&config.model.provider),
        None => None,
    };
    let resolved_api_key = match from_hook {
        Some(key) if !key.is_empty() => Some(key),
        _ => config.options.api_key.clone(),
    };

    let options = SimpleStreamOptions {
        api_key: resolved_api_key,
        identity: merge_client_identity(&[
            Some(&default_agent_identity()),
            config.options.identity.as_ref(),
        ]),
        ..config.options.clone()
    };
    let transcript = TranscriptContext {
        messages: llm_context,
    };
    let mut response = stream_function.call(&config.model, &transcript, &options);

    let stamp_thinking_level = |mut message: AssistantMessage| -> AssistantMessage {
        message.thinking_level = Some(reasoning_or_off(config.options.reasoning));
        message
    };

    let mut added_partial = false;

    while let Some(event) = response.next_event() {
        match event {
            AssistantMessageEvent::Start { partial } => {
                context.messages.push(Message::Assistant(partial.clone()));
                added_partial = true;
                emit(AgentEvent::MessageStart {
                    message: Message::Assistant(partial),
                })?;
            }
            AssistantMessageEvent::TextStart { .. }
            | AssistantMessageEvent::TextDelta { .. }
            | AssistantMessageEvent::TextEnd { .. }
            | AssistantMessageEvent::ThinkingStart { .. }
            | AssistantMessageEvent::ThinkingDelta { .. }
            | AssistantMessageEvent::ThinkingEnd { .. }
            | AssistantMessageEvent::ToolcallStart { .. }
            | AssistantMessageEvent::ToolcallDelta { .. }
            | AssistantMessageEvent::ToolcallEnd { .. } => {
                if added_partial {
                    let new_partial = event_partial(&event);
                    if let Some(slot) = context.messages.last_mut() {
                        *slot = Message::Assistant(new_partial.clone());
                    }
                    emit(AgentEvent::MessageUpdate {
                        assistant_message_event: event,
                        message: Message::Assistant(new_partial),
                    })?;
                }
            }
            AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. } => {
                let final_message = stamp_thinking_level(response.result());
                if added_partial {
                    if let Some(slot) = context.messages.last_mut() {
                        *slot = Message::Assistant(final_message.clone());
                    }
                } else {
                    context
                        .messages
                        .push(Message::Assistant(final_message.clone()));
                }
                if !added_partial {
                    emit(AgentEvent::MessageStart {
                        message: Message::Assistant(final_message.clone()),
                    })?;
                }
                emit(AgentEvent::MessageEnd {
                    message: Message::Assistant(final_message.clone()),
                })?;
                return Ok(final_message);
            }
        }
    }

    let final_message = stamp_thinking_level(response.result());
    if added_partial {
        if let Some(slot) = context.messages.last_mut() {
            *slot = Message::Assistant(final_message.clone());
        }
    } else {
        context
            .messages
            .push(Message::Assistant(final_message.clone()));
        emit(AgentEvent::MessageStart {
            message: Message::Assistant(final_message.clone()),
        })?;
    }
    emit(AgentEvent::MessageEnd {
        message: Message::Assistant(final_message.clone()),
    })?;
    Ok(final_message)
}

fn event_partial(event: &AssistantMessageEvent) -> AssistantMessage {
    match event {
        AssistantMessageEvent::Start { partial } => partial.clone(),
        AssistantMessageEvent::TextStart { partial, .. }
        | AssistantMessageEvent::TextDelta { partial, .. }
        | AssistantMessageEvent::TextEnd { partial, .. }
        | AssistantMessageEvent::ThinkingStart { partial, .. }
        | AssistantMessageEvent::ThinkingDelta { partial, .. }
        | AssistantMessageEvent::ThinkingEnd { partial, .. }
        | AssistantMessageEvent::ToolcallStart { partial, .. }
        | AssistantMessageEvent::ToolcallDelta { partial, .. }
        | AssistantMessageEvent::ToolcallEnd { partial, .. } => partial.clone(),
        AssistantMessageEvent::Done { message, .. } => message.clone(),
        AssistantMessageEvent::Error { error, .. } => error.clone(),
    }
}

// ─── Tool calls (agent-loop.ts:481-959) ─────────────────────────────────────

fn js_tool_call_name_display(tool_call: &ToolCall) -> std::borrow::Cow<'_, str> {
    match &tool_call.name {
        Some(value) => std::borrow::Cow::Owned(pi_ai::jssemantics::js_value_to_string(value)),
        None => std::borrow::Cow::Borrowed("undefined"),
    }
}

/// `failToolCallsFromTruncatedMessage` (agent-loop.ts:488-513).
fn fail_tool_calls_from_truncated_message(
    tool_calls: &[ToolCall],
    emit: AgentEventSink,
    now: Clock,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut messages: Vec<ToolResultMessage> = Vec::new();
    for tool_call in tool_calls {
        emit(AgentEvent::ToolExecutionStart {
            tool_call_id: tool_call.id.clone(),
            tool_name: tool_call.name.clone(),
            args: tool_call.arguments.clone(),
        })?;
        let finalized = AgentToolCallOutcome {
            tool_call: tool_call.clone(),
            result: create_error_tool_result(&format!(
                "Tool call \"{}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.",
                js_tool_call_name_display(tool_call)
            )),
            is_error: true,
            duration_ms: None,
        };
        emit_tool_execution_end(&finalized, emit)?;
        let tool_result_message = create_tool_result_message(&finalized, now);
        emit_tool_result_message(&tool_result_message, emit)?;
        messages.push(tool_result_message);
    }
    Ok(ExecutedToolCallBatch {
        messages,
        terminate: false,
    })
}

/// `executeToolCalls` (agent-loop.ts:518-533).
#[allow(clippy::too_many_arguments)]
fn execute_tool_calls(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    emit: AgentEventSink,
    now: Clock,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let has_sequential_tool_call = tool_calls.iter().any(|tc| {
        let tc_name = tc.name.as_ref().and_then(Value::as_str);
        current_context
            .tools
            .iter()
            .find(|t| Some(t.tool.name.as_str()) == tc_name)
            .and_then(|t| t.execution_mode)
            == Some(crate::types::ToolExecutionMode::Sequential)
    });
    let sequential = config.tool_execution == Some(crate::types::ToolExecutionMode::Sequential)
        || has_sequential_tool_call;
    if sequential {
        execute_tool_calls_sequential(current_context, assistant_message, tool_calls, config, signal, emit, now)
    } else {
        execute_tool_calls_parallel(current_context, assistant_message, tool_calls, config, signal, emit, now)
    }
}

struct ExecutedToolCallBatch {
    messages: Vec<ToolResultMessage>,
    terminate: bool,
}

#[allow(clippy::too_many_arguments)]
fn execute_tool_calls_sequential(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    emit: AgentEventSink,
    now: Clock,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut finalized_calls: Vec<AgentToolCallOutcome> = Vec::new();
    let mut messages: Vec<ToolResultMessage> = Vec::new();

    for tool_call in tool_calls {
        emit(AgentEvent::ToolExecutionStart {
            tool_call_id: tool_call.id.clone(),
            tool_name: tool_call.name.clone(),
            args: tool_call.arguments.clone(),
        })?;

        let preparation = prepare_tool_call(
            current_context,
            assistant_message,
            tool_call,
            config,
            signal,
            &current_context.tools,
        );
        let finalized = match preparation {
            PreparedToolCallOrImmediate::Immediate { result, is_error } => AgentToolCallOutcome {
                tool_call: tool_call.clone(),
                result,
                is_error,
                duration_ms: None,
            },
            PreparedToolCallOrImmediate::Prepared(prepared) => {
                let executed = {
                    let tool = &current_context.tools[prepared.tool_index];
                    let mut update_sink = emit_tool_execution_update(tool_call, emit);
                    execute_prepared_tool_call(&prepared, tool, signal, &mut update_sink, now)?
                };
                finalize_executed_tool_call(current_context, assistant_message, prepared, executed, config, signal, now)?
            }
        };

        emit_tool_execution_end(&finalized, emit)?;
        let tool_result_message = create_tool_result_message(&finalized, now);
        emit_tool_result_message(&tool_result_message, emit)?;
        finalized_calls.push(finalized);
        messages.push(tool_result_message);

        if signal.map(|s| s.is_aborted()).unwrap_or(false) {
            break;
        }
    }

    Ok(ExecutedToolCallBatch {
        messages,
        terminate: should_terminate_tool_batch(&finalized_calls),
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_tool_calls_parallel(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    emit: AgentEventSink,
    now: Clock,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut finalized_calls: Vec<FinalizedToolCallEntry> = Vec::new();

    for tool_call in tool_calls {
        emit(AgentEvent::ToolExecutionStart {
            tool_call_id: tool_call.id.clone(),
            tool_name: tool_call.name.clone(),
            args: tool_call.arguments.clone(),
        })?;

        let preparation = prepare_tool_call(
            current_context,
            assistant_message,
            tool_call,
            config,
            signal,
            &current_context.tools,
        );
        match preparation {
            PreparedToolCallOrImmediate::Immediate { result, is_error } => {
                let finalized = AgentToolCallOutcome {
                    tool_call: tool_call.clone(),
                    result,
                    is_error,
                    duration_ms: None,
                };
                emit_tool_execution_end(&finalized, emit)?;
                finalized_calls.push(FinalizedToolCallEntry::Ready(finalized));
                if signal.map(|s| s.is_aborted()).unwrap_or(false) {
                    break;
                }
                continue;
            }
            PreparedToolCallOrImmediate::Prepared(prepared) => {
                finalized_calls.push(FinalizedToolCallEntry::Pending {
                    tool_call: tool_call.clone(),
                    prepared,
                });
                if signal.map(|s| s.is_aborted()).unwrap_or(false) {
                    break;
                }
            }
        }
    }

    let mut ordered_finalized_calls: Vec<AgentToolCallOutcome> = Vec::new();
    for entry in finalized_calls {
        match entry {
            FinalizedToolCallEntry::Ready(finalized) => ordered_finalized_calls.push(finalized),
            FinalizedToolCallEntry::Pending { tool_call, prepared } => {
                let aborted = signal.map(|s| s.is_aborted()).unwrap_or(false);
                let finalized = if aborted {
                    let finalized = AgentToolCallOutcome {
                        tool_call: tool_call.clone(),
                        result: create_error_tool_result("Operation aborted"),
                        is_error: true,
                        duration_ms: None,
                    };
                    emit_tool_execution_end(&finalized, emit)?;
                    finalized
                } else {
                    let executed = {
                        let tool = &current_context.tools[prepared.tool_index];
                        let mut update_sink = emit_tool_execution_update(&tool_call, emit);
                        execute_prepared_tool_call(&prepared, tool, signal, &mut update_sink, now)?
                    };
                    let finalized = finalize_executed_tool_call(current_context, assistant_message, prepared, executed, config, signal, now)?;
                    emit_tool_execution_end(&finalized, emit)?;
                    finalized
                };
                ordered_finalized_calls.push(finalized);
            }
        }
    }

    let mut messages: Vec<ToolResultMessage> = Vec::new();
    for finalized in &ordered_finalized_calls {
        let tool_result_message = create_tool_result_message(finalized, now);
        emit_tool_result_message(&tool_result_message, emit)?;
        messages.push(tool_result_message);
    }

    Ok(ExecutedToolCallBatch {
        messages,
        terminate: should_terminate_tool_batch(&ordered_finalized_calls),
    })
}

enum FinalizedToolCallEntry {
    Ready(AgentToolCallOutcome),
    Pending {
        tool_call: ToolCall,
        prepared: PreparedToolCall,
    },
}

struct PreparedToolCall {
    tool_call: ToolCall,
    tool_index: usize,
    args: Value,
}

/// `ImmediateToolCallOutcome` (agent-loop.ts:679-683).
enum PreparedToolCallOrImmediate {
    Prepared(PreparedToolCall),
    Immediate { result: AgentToolResult, is_error: bool },
}

fn should_terminate_tool_batch(finalized_calls: &[AgentToolCallOutcome]) -> bool {
    !finalized_calls.is_empty()
        && finalized_calls
            .iter()
            .all(|finalized| finalized.result.terminate == Some(true))
}

fn prepare_tool_call_arguments(tool: &AgentTool, tool_call: &ToolCall) -> ToolCall {
    let Some(prepare_arguments) = &tool.prepare_arguments else {
        return tool_call.clone();
    };
    let prepared_arguments = prepare_arguments(&tool_call.arguments);
    if prepared_arguments == tool_call.arguments {
        return tool_call.clone();
    }
    let mut next = tool_call.clone();
    next.arguments = prepared_arguments;
    next
}

#[allow(clippy::too_many_arguments)]
fn prepare_tool_call(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_call: &ToolCall,
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    tools: &[AgentTool],
) -> PreparedToolCallOrImmediate {
    let tool_call_name = tool_call.name.as_ref().and_then(Value::as_str);
    let Some((tool_index, tool)) = tools.iter().enumerate().find(|(_, t)| Some(t.tool.name.as_str()) == tool_call_name) else {
        return PreparedToolCallOrImmediate::Immediate {
            result: create_error_tool_result(&format!("Tool {} not found", js_tool_call_name_display(tool_call))),
            is_error: true,
        };
    };

    let aborted = || signal.map(|s| s.is_aborted()).unwrap_or(false);

    // try { ... } catch (error) { immediate(error.message) }
    let inner = || -> Result<PreparedToolCallOrImmediate, AgentError> {
        let prepared_tool_call = prepare_tool_call_arguments(tool, tool_call);
        let validated_args = pi_ai::validation::validate_tool_arguments(&tool.tool, &prepared_tool_call)
            .map_err(|e| AgentError(e.message().to_string()))?;
        if let Some(before_tool_call) = config.before_tool_call.as_ref() {
            let before_context = BeforeToolCallContext {
                assistant_message: assistant_message.clone(),
                tool_call: tool_call.clone(),
                args: validated_args.clone(),
                context: current_context.clone(),
            };
            let before_result: Option<BeforeToolCallResult> = before_tool_call(&before_context, signal)?;
            if aborted() {
                return Ok(PreparedToolCallOrImmediate::Immediate {
                    result: create_error_tool_result("Operation aborted"),
                    is_error: true,
                });
            }
            if before_result.as_ref().and_then(|r| r.block) == Some(true) {
                let reason = match before_result.as_ref().and_then(|r| r.reason.as_deref()) {
                    Some(reason) if !reason.is_empty() => reason.to_string(),
                    _ => "Tool execution was blocked".to_string(),
                };
                let mut result = create_error_tool_result(&reason);
                if before_result.as_ref().and_then(|r| r.terminate) == Some(true) {
                    result.terminate = Some(true);
                }
                return Ok(PreparedToolCallOrImmediate::Immediate {
                    result,
                    is_error: true,
                });
            }
        }
        if aborted() {
            return Ok(PreparedToolCallOrImmediate::Immediate {
                result: create_error_tool_result("Operation aborted"),
                is_error: true,
            });
        }
        Ok(PreparedToolCallOrImmediate::Prepared(PreparedToolCall {
            tool_call: tool_call.clone(),
            tool_index,
            args: validated_args,
        }))
    };

    match inner() {
        Ok(outcome) => outcome,
        Err(error) => PreparedToolCallOrImmediate::Immediate {
            result: create_error_tool_result(error.message()),
            is_error: true,
        },
    }
}

fn emit_tool_execution_update<'a>(
    tool_call: &'a ToolCall,
    emit: AgentEventSink<'a>,
) -> impl FnMut(&AgentToolResult) + 'a {
    move |partial_result: &AgentToolResult| {
        let _ = emit(AgentEvent::ToolExecutionUpdate {
            tool_call_id: tool_call.id.clone(),
            tool_name: tool_call.name.clone(),
            args: tool_call.arguments.clone(),
            partial_result: serde_json::to_value(partial_result).unwrap_or(Value::Null),
        });
    }
}

/// `executePreparedToolCall` (agent-loop.ts:831-867).
fn execute_prepared_tool_call(
    prepared: &PreparedToolCall,
    tool: &AgentTool,
    signal: Option<&crate::types::AbortSignal>,
    on_update: &mut dyn FnMut(&AgentToolResult),
    now: Clock,
) -> Result<ExecutedToolCallOutcome, AgentError> {
    let started_at = now();
    let elapsed = |started_at: f64| -> f64 {
        // Math.round(performance.now() - startedAt).
        (now() - started_at).round()
    };

    match (tool.execute)(&prepared.tool_call.id, &prepared.args, signal, on_update) {
        Ok(result) => {
            let is_error = result.is_error == Some(true);
            let duration_ms = elapsed(started_at);
            Ok(ExecutedToolCallOutcome {
                result,
                is_error,
                duration_ms,
            })
        }
        Err(error) => {
            let duration_ms = elapsed(started_at);
            Ok(ExecutedToolCallOutcome {
                result: create_error_tool_result(error.message()),
                is_error: true,
                duration_ms,
            })
        }
    }
}

struct ExecutedToolCallOutcome {
    result: AgentToolResult,
    is_error: bool,
    duration_ms: f64,
}

/// `finalizeExecutedToolCall` (agent-loop.ts:869-920).
#[allow(clippy::too_many_arguments)]
fn finalize_executed_tool_call(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    prepared: PreparedToolCall,
    executed: ExecutedToolCallOutcome,
    config: &AgentLoopConfig,
    signal: Option<&crate::types::AbortSignal>,
    _now: Clock,
) -> Result<AgentToolCallOutcome, AgentError> {
    let mut result = executed.result;
    let mut is_error = executed.is_error;

    if let Some(after_tool_call) = config.after_tool_call.as_ref() {
        let after_context = AfterToolCallContext {
            assistant_message: assistant_message.clone(),
            tool_call: prepared.tool_call.clone(),
            args: prepared.args.clone(),
            result: result.clone(),
            is_error,
            context: current_context.clone(),
        };
        match after_tool_call(&after_context, signal) {
            Err(error) => {
                result = create_error_tool_result(error.message());
                is_error = true;
            }
            Ok(Some(after)) => {
                let after_structured = after.structured_content.filter(|v| !v.is_null());
                let structured_content = match after_structured {
                    Some(value) => Some(value),
                    None => {
                        if after.content.is_some() {
                            None
                        } else {
                            result.structured_content.clone()
                        }
                    }
                };
                if let Some(content) = after.content {
                    result.content = content;
                }
                if let Some(details) = after.details.filter(|v| !v.is_null()) {
                    result.details = details;
                }
                if after.usage.is_some() {
                    result.usage = after.usage;
                }
                if after.terminate.is_some() {
                    result.terminate = after.terminate;
                }
                result.structured_content = structured_content;
                if after.is_error.is_some() {
                    is_error = after.is_error.expect("just checked");
                }
            }
            Ok(None) => {}
        }
    }

    Ok(AgentToolCallOutcome {
        tool_call: prepared.tool_call,
        result,
        is_error,
        duration_ms: Some(executed.duration_ms),
    })
}

/// `createErrorToolResult` (agent-loop.ts:922-927).
pub fn create_error_tool_result(message: &str) -> AgentToolResult {
    AgentToolResult {
        content: vec![pi_ai::types::TextOrImage::Text(pi_ai::types::TextContent {
            text: message.to_string(),
            text_signature: None,
        })],
        details: serde_json::json!({}),
        structured_content: None,
        usage: None,
        is_error: None,
        terminate: None,
    }
}

/// `emitToolExecutionEnd` (agent-loop.ts:929-938).
fn emit_tool_execution_end(finalized: &AgentToolCallOutcome, emit: AgentEventSink) -> Result<(), AgentError> {
    emit(AgentEvent::ToolExecutionEnd {
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        result: serde_json::to_value(&finalized.result).unwrap_or(Value::Null),
        is_error: finalized.is_error,
        duration_ms: finalized.duration_ms,
    })
}

/// `createToolResultMessage` (agent-loop.ts:940-954).
fn create_tool_result_message(finalized: &AgentToolCallOutcome, now: Clock) -> ToolResultMessage {
    ToolResultMessage {
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        content: ToolResultContent::Blocks(finalized.result.content.clone()),
        details: if finalized.result.details.is_null() {
            None
        } else {
            Some(finalized.result.details.clone())
        },
        usage: finalized.result.usage.clone(),
        nested_calls: None,
        is_error: finalized.is_error,
        duration_ms: finalized.duration_ms,
        timestamp: now(),
    }
}

/// `emitToolResultMessage` (agent-loop.ts:956-959).
fn emit_tool_result_message(tool_result_message: &ToolResultMessage, emit: AgentEventSink) -> Result<(), AgentError> {
    emit(AgentEvent::MessageStart {
        message: Message::ToolResult(tool_result_message.clone()),
    })?;
    emit(AgentEvent::MessageEnd {
        message: Message::ToolResult(tool_result_message.clone()),
    })
}

// ─── runToolCall (agent-loop.ts:693-829) ────────────────────────────────────

/// `ToolCallHooks` (agent-loop.ts:694) — beforeToolCall + afterToolCall.
pub struct ToolCallHooks {
    pub before_tool_call: Option<crate::types::BeforeToolCallFn>,
    pub after_tool_call: Option<crate::types::AfterToolCallFn>,
}

/// `RunToolCallOptions` (agent-loop.ts:801-810).
pub struct RunToolCallOptions<'a> {
    pub tools: &'a [AgentTool],
    pub assistant_message: AssistantMessage,
    pub context: AgentContext,
    pub config: ToolCallHooks,
    pub signal: Option<&'a crate::types::AbortSignal>,
    pub now: Clock<'a>,
}

pub fn run_tool_call(
    tool_call: &ToolCall,
    options: RunToolCallOptions,
) -> Result<AgentToolCallOutcome, AgentError> {
    let RunToolCallOptions {
        tools,
        assistant_message,
        context,
        config,
        signal,
        now,
    } = options;
    let loop_config = AgentLoopConfig {
        model: minimal_model(),
        options: SimpleStreamOptions::default(),
        tool_execution: None,
        convert_to_llm: std::rc::Rc::new(|messages: &[AgentMessage]| Ok(messages.to_vec())),
        transform_context: None,
        get_api_key: None,
        finish_turn: None,
        prepare_request: None,
        prepare_next_turn: None,
        get_steering_messages: None,
        get_follow_up_messages: None,
        before_tool_call: config.before_tool_call,
        after_tool_call: config.after_tool_call,
    };
    let prepared = prepare_tool_call(&context, &assistant_message, tool_call, &loop_config, signal, tools);
    match prepared {
        PreparedToolCallOrImmediate::Immediate { result, is_error } => Ok(AgentToolCallOutcome {
            tool_call: tool_call.clone(),
            result,
            is_error,
            duration_ms: None,
        }),
        PreparedToolCallOrImmediate::Prepared(prepared) => {
            let executed = {
                let tool = &tools[prepared.tool_index];
                let mut no_update = |_: &AgentToolResult| {};
                execute_prepared_tool_call(&prepared, tool, signal, &mut no_update, now)?
            };
            let outcome = finalize_executed_tool_call(
                &context,
                &assistant_message,
                prepared,
                executed,
                &loop_config,
                signal,
                now,
            )?;
            Ok(outcome)
        }
    }
}

fn minimal_model() -> pi_ai::types::Model {
    pi_ai::types::Model {
        id: String::new(),
        name: String::new(),
        api: String::new(),
        provider: String::new(),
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
