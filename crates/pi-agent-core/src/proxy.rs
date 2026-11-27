use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use pi_ai::jssemantics::{js_number_to_string, js_trim};
use pi_ai::jssemantics::{js_truthy, js_value_to_string};
use pi_ai::streaming_json::ToolCallArgumentsStream;
use pi_ai::types::{AssistantBlock, AssistantMessage, AssistantMessageEvent, StopReason, ToolCall, Usage};

use crate::types::{AgentError, TranscriptContext};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ProxyAssistantMessageEvent {
    #[serde(rename = "start")]
    Start,
    #[serde(rename = "text_start")]
    TextStart {
        #[serde(rename = "contentIndex")]
        content_index: f64,
    },
    #[serde(rename = "text_delta")]
    TextDelta {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        delta: String,
    },
    #[serde(rename = "text_end")]
    TextEnd {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        #[serde(rename = "contentSignature", skip_serializing_if = "Option::is_none")]
        content_signature: Option<String>,
    },
    #[serde(rename = "thinking_start")]
    ThinkingStart {
        #[serde(rename = "contentIndex")]
        content_index: f64,
    },
    #[serde(rename = "thinking_delta")]
    ThinkingDelta {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        delta: String,
    },
    #[serde(rename = "thinking_end")]
    ThinkingEnd {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        #[serde(rename = "contentSignature", skip_serializing_if = "Option::is_none")]
        content_signature: Option<String>,
    },
    #[serde(rename = "toolcall_start")]
    ToolcallStart {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        id: String,
        #[serde(
            default,
            deserialize_with = "crate::types::deserialize_some",
            skip_serializing_if = "Option::is_none",
            rename = "toolName"
        )]
        tool_name: Option<Value>,
    },
    #[serde(rename = "toolcall_delta")]
    ToolcallDelta {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        delta: String,
    },
    #[serde(rename = "toolcall_end")]
    ToolcallEnd {
        #[serde(rename = "contentIndex")]
        content_index: f64,
        #[serde(rename = "toolCall")]
        tool_call: ToolCall,
    },
    #[serde(rename = "done")]
    Done {
        reason: StopReason,
        usage: Usage,
        #[serde(rename = "providerThinkingLevel", skip_serializing_if = "Option::is_none")]
        provider_thinking_level: Option<String>,
    },
    #[serde(rename = "error")]
    Error {
        reason: StopReason,
        #[serde(rename = "errorMessage", skip_serializing_if = "Option::is_none")]
        error_message: Option<String>,
        usage: Usage,
        #[serde(rename = "providerThinkingLevel", skip_serializing_if = "Option::is_none")]
        provider_thinking_level: Option<String>,
    },
}

/// `ProxyStreamOptions` (proxy.ts:62-69) — data field serializable + auth.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyStreamOptions {
    // ProxySerializableStreamOptions (proxy.ts:47-60).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<pi_ai::types::ThinkingLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_retention: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_budgets: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retry_delay_ms: Option<f64>,
    #[serde(rename = "authToken")]
    pub auth_token: String,
    #[serde(rename = "proxyUrl")]
    pub proxy_url: String,
}

#[derive(Debug, Clone)]
pub struct ProxyFetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct ProxyFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub body_chunks: Vec<String>,
    pub json_body: Option<Value>,
}

pub trait ProxyFetch {
    fn fetch(&mut self, request: &ProxyFetchRequest) -> Result<ProxyFetchResponse, AgentError>;
}

#[derive(Debug, Clone)]
pub struct ProxyStreamResult {
    pub events: Vec<AssistantMessageEvent>,
    pub result: AssistantMessage,
}

fn build_proxy_request_options(options: &ProxyStreamOptions) -> ProxySerializableOptions {
    ProxySerializableOptions {
        temperature: options.temperature,
        sampling_params: options.sampling_params.clone(),
        max_tokens: options.max_tokens,
        reasoning: options.reasoning,
        cache_retention: options.cache_retention.clone(),
        session_id: options.session_id.clone(),
        headers: options.headers.clone(),
        metadata: options.metadata.clone(),
        transport: options.transport.clone(),
        thinking_budgets: options.thinking_budgets.clone(),
        max_retry_delay_ms: options.max_retry_delay_ms,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySerializableOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<pi_ai::types::ThinkingLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_retention: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_budgets: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retry_delay_ms: Option<f64>,
}

pub fn stream_proxy(
    model: &pi_ai::types::Model,
    context: &TranscriptContext,
    options: &ProxyStreamOptions,
    fetch: &mut dyn ProxyFetch,
    signal: Option<&crate::types::AbortSignal>,
    now: crate::agent_loop::Clock,
    perf_now: crate::agent_loop::Clock,
) -> ProxyStreamResult {
    let started_at = now();
    let started_at_monotonic = perf_now();
    let mut done = false;
    let mut push_event = |events: &mut Vec<AssistantMessageEvent>,
                          event: AssistantMessageEvent| {
        if done {
            return;
        }
        let terminal = match &event {
            AssistantMessageEvent::Done { message, .. } => Some(message.clone()),
            AssistantMessageEvent::Error { error, .. } => Some(error.clone()),
            _ => None,
        };
        if let Some(mut message) = terminal {
            if message.duration_ms.is_none() && message.timestamp >= started_at {
                message.duration_ms = Some((perf_now() - started_at_monotonic).round().max(0.0));
                let event = match event {
                    AssistantMessageEvent::Done { .. } => AssistantMessageEvent::Done {
                        reason: message.stop_reason,
                        message,
                    },
                    AssistantMessageEvent::Error { .. } => AssistantMessageEvent::Error {
                        reason: message.stop_reason,
                        error: message,
                    },
                    other => other,
                };
                events.push(event);
                done = true;
                return;
            }
            events.push(event);
            done = true;
            return;
        }
        events.push(event);
    };
    let mut events: Vec<AssistantMessageEvent> = Vec::new();
    let mut sparse = SparseContentState::default();
    // Initialize the partial message that we'll build up from events.
    let mut partial = AssistantMessage {
        role: None,
        content: Vec::new(),
        api: model.api.clone(),
        provider: model.provider.clone(),
        model: model.id.clone(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: zero_usage(),
        stop_reason: StopReason::Pending,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: now(),
        duration_ms: None,
    };

    let aborted = || signal.map(|s| s.is_aborted()).unwrap_or(false);

    let mut run = || -> Result<(), AgentError> {
        let request_options = build_proxy_request_options(options);
        let request = ProxyFetchRequest {
            url: format!("{}/api/stream", options.proxy_url),
            method: "POST".to_string(),
            headers: vec![
                ("Authorization".to_string(), format!("Bearer {}", options.auth_token)),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            body: serde_json::json!({
                "model": serde_json::to_value(model).unwrap_or(Value::Null),
                "context": { "messages": serde_json::to_value(&context.messages).unwrap_or(Value::Null) },
                "options": serde_json::to_value(&request_options).unwrap_or(Value::Null),
            }),
        };

        let response = fetch.fetch(&request)?;

        if response.status < 200 || response.status >= 300 {
            let mut error_message = format!("Proxy error: {} {}", response.status, response.status_text);
            if let Some(json_body) = &response.json_body {
                if let Some(error) = json_body.get("error") {
                    if js_truthy(error) {
                        error_message = format!("Proxy error: {}", js_value_to_string(error));
                    }
                }
            }
            return Err(AgentError(error_message));
        }

        let mut saw_terminal_event = false;
        let mut tool_arguments: HashMap<String, ToolCallArgumentsStream> = HashMap::new();

        let mut buffer = String::new();
        for chunk in &response.body_chunks {
            if aborted() {
                return Err(AgentError("Request aborted by user".to_string()));
            }
            buffer.push_str(chunk);
            let mut lines: Vec<String> = buffer.split('\n').map(str::to_string).collect();
            buffer = lines.pop().unwrap_or_default();
            for line in &lines {
                if let Some(event) = process_line(line, &mut partial, &mut tool_arguments, &mut sparse)? {
                    if matches!(event, AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }) {
                        saw_terminal_event = true;
                    }
                    push_event(&mut events, event);
                }
            }
        }
        if aborted() {
            return Err(AgentError("Request aborted by user".to_string()));
        }

        if !buffer.is_empty() {
            if let Some(event) = process_line(&buffer, &mut partial, &mut tool_arguments, &mut sparse)? {
                if matches!(event, AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }) {
                    saw_terminal_event = true;
                }
                push_event(&mut events, event);
            }
        }

        if !saw_terminal_event {
            partial.stop_reason = StopReason::Error;
            partial.error_message =
                Some("Connection closed by proxy server before the response completed".to_string());
            push_event(
                &mut events,
                AssistantMessageEvent::Error {
                    reason: StopReason::Error,
                    error: partial.clone(),
                },
            );
        }
        Ok(())
    };

    // try { ... } catch (error) { push error event; end } — finally only
    // removes the abort listener (runtime).
    if let Err(error) = run() {
        let reason = if aborted() { StopReason::Aborted } else { StopReason::Error };
        partial.stop_reason = reason;
        partial.error_message = Some(error.message().to_string());
        push_event(
            &mut events,
            AssistantMessageEvent::Error {
                reason,
                error: partial.clone(),
            },
        );
    }

    let result = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AssistantMessageEvent::Done { message, .. } => Some(message.clone()),
            AssistantMessageEvent::Error { error, .. } => Some(error.clone()),
            _ => None,
        })
        .unwrap_or(partial.clone());
    ProxyStreamResult { events, result }
}

fn zero_usage() -> Usage {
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

/// `processLine` (proxy.ts:180-190) — throw TS → Err.
fn process_line(
    line: &str,
    partial: &mut AssistantMessage,
    tool_arguments: &mut HashMap<String, ToolCallArgumentsStream>,
    sparse: &mut SparseContentState,
) -> Result<Option<AssistantMessageEvent>, AgentError> {
    let Some(data) = line.strip_prefix("data: ") else {
        return Ok(None);
    };
    let data = js_trim(data);
    if data.is_empty() {
        return Ok(None);
    }
    if let Some(detail) = js_json_parse_error(data) {
        return Err(AgentError(format!("JSON Parse error: {}", detail)));
    }
    let Ok(proxy_event) = serde_json::from_str::<ProxyAssistantMessageEvent>(data) else {
        return Ok(None);
    };
    process_proxy_event(proxy_event, partial, tool_arguments, sparse)
}

pub(crate) fn process_proxy_event(
    proxy_event: ProxyAssistantMessageEvent,
    partial: &mut AssistantMessage,
    tool_arguments: &mut HashMap<String, ToolCallArgumentsStream>,
    sparse: &mut SparseContentState,
) -> Result<Option<AssistantMessageEvent>, AgentError> {
    match proxy_event {
        ProxyAssistantMessageEvent::Start => Ok(Some(AssistantMessageEvent::Start {
            partial: partial.clone(),
        })),

        ProxyAssistantMessageEvent::TextStart { content_index } => {
            set_block(
                partial,
                content_index,
                AssistantBlock::Text(pi_ai::types::TextContent {
                    text: String::new(),
                    text_signature: None,
                }),
                sparse,
            );
            Ok(Some(AssistantMessageEvent::TextStart {
                content_index,
                partial: partial.clone(),
            }))
        }

        ProxyAssistantMessageEvent::TextDelta { content_index, delta } => {
            let block = block_at(partial, content_index, sparse);
            match block {
                Some(AssistantBlock::Text(text)) => {
                    let updated = pi_ai::types::TextContent {
                        text: format!("{}{}", text.text, delta),
                        text_signature: text.text_signature,
                    };
                    set_block(partial, content_index, AssistantBlock::Text(updated), sparse);
                    Ok(Some(AssistantMessageEvent::TextDelta {
                        content_index,
                        delta,
                        partial: partial.clone(),
                    }))
                }
                _ => {
                    // throw new Error("Received text_delta for non-text content")
                    Err(AgentError("Received text_delta for non-text content".to_string()))
                }
            }
        }

        ProxyAssistantMessageEvent::TextEnd { content_index, content_signature } => {
            let block = block_at(partial, content_index, sparse);
            match block {
                Some(AssistantBlock::Text(text)) => {
                    let updated = pi_ai::types::TextContent {
                        text: text.text.clone(),
                        text_signature: content_signature,
                    };
                    let text_value = updated.text.clone();
                    set_block(partial, content_index, AssistantBlock::Text(updated), sparse);
                    Ok(Some(AssistantMessageEvent::TextEnd {
                        content_index,
                        content: text_value,
                        partial: partial.clone(),
                    }))
                }
                _ => Err(AgentError("Received text_end for non-text content".to_string())),
            }
        }

        ProxyAssistantMessageEvent::ThinkingStart { content_index } => {
            set_block(
                partial,
                content_index,
                AssistantBlock::Thinking(pi_ai::types::ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                }),
                sparse,
            );
            Ok(Some(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: partial.clone(),
            }))
        }

        ProxyAssistantMessageEvent::ThinkingDelta { content_index, delta } => {
            let block = block_at(partial, content_index, sparse);
            match block {
                Some(AssistantBlock::Thinking(thinking)) => {
                    let updated = pi_ai::types::ThinkingContent {
                        thinking: format!("{}{}", thinking.thinking, delta),
                        thinking_signature: thinking.thinking_signature,
                        redacted: thinking.redacted,
                    };
                    set_block(partial, content_index, AssistantBlock::Thinking(updated), sparse);
                    Ok(Some(AssistantMessageEvent::ThinkingDelta {
                        content_index,
                        delta,
                        partial: partial.clone(),
                    }))
                }
                _ => Err(AgentError("Received thinking_delta for non-thinking content".to_string())),
            }
        }

        ProxyAssistantMessageEvent::ThinkingEnd { content_index, content_signature } => {
            let block = block_at(partial, content_index, sparse);
            match block {
                Some(AssistantBlock::Thinking(thinking)) => {
                    let thinking_value = thinking.thinking.clone();
                    let updated = pi_ai::types::ThinkingContent {
                        thinking: thinking_value.clone(),
                        thinking_signature: content_signature,
                        redacted: thinking.redacted,
                    };
                    set_block(partial, content_index, AssistantBlock::Thinking(updated), sparse);
                    Ok(Some(AssistantMessageEvent::ThinkingEnd {
                        content_index,
                        content: thinking_value,
                        partial: partial.clone(),
                    }))
                }
                _ => Err(AgentError("Received thinking_end for non-thinking content".to_string())),
            }
        }

        ProxyAssistantMessageEvent::ToolcallStart { content_index, id, tool_name } => {
            set_block(
                partial,
                content_index,
                AssistantBlock::ToolCall(ToolCall {
                    id,
                    name: tool_name,
                    arguments: serde_json::json!({}),
                    thought_signature: None,
                    namespace: None,
                    arguments_error: None,
                }),
                sparse,
            );
            tool_arguments.insert(js_property_key(content_index), ToolCallArgumentsStream::new());
            Ok(Some(AssistantMessageEvent::ToolcallStart {
                content_index,
                partial: partial.clone(),
            }))
        }

        ProxyAssistantMessageEvent::ToolcallDelta { content_index, delta } => {
            let block = block_at(partial, content_index, sparse);
            let args = tool_arguments.get_mut(&js_property_key(content_index));
            match (block, args) {
                (Some(AssistantBlock::ToolCall(content)), Some(args)) => {
                    let arguments = args.append(&delta);
                    let updated = ToolCall {
                        id: content.id.clone(),
                        name: content.name.clone(),
                        arguments,
                        thought_signature: content.thought_signature.clone(),
                        namespace: content.namespace.clone(),
                        arguments_error: content.arguments_error.clone(),
                    };
                    set_block(partial, content_index, AssistantBlock::ToolCall(updated), sparse);
                    Ok(Some(AssistantMessageEvent::ToolcallDelta {
                        content_index,
                        delta,
                        partial: partial.clone(),
                    }))
                }
                _ => Err(AgentError("Received toolcall_delta for non-toolCall content".to_string())),
            }
        }

        ProxyAssistantMessageEvent::ToolcallEnd { content_index, tool_call } => {
            let block = block_at(partial, content_index, sparse);
            match block {
                Some(AssistantBlock::ToolCall(content)) => {
                    let merged = ToolCall {
                        id: tool_call.id.clone(),
                        name: tool_call.name.clone(),
                        arguments: tool_call.arguments.clone(),
                        thought_signature: tool_call
                            .thought_signature
                            .clone()
                            .or(content.thought_signature.clone()),
                        namespace: tool_call.namespace.clone().or(content.namespace.clone()),
                        arguments_error: tool_call
                            .arguments_error
                            .clone()
                            .or(content.arguments_error.clone()),
                    };
                    tool_arguments.remove(&js_property_key(content_index));
                    set_block(partial, content_index, AssistantBlock::ToolCall(merged.clone()), sparse);
                    Ok(Some(AssistantMessageEvent::ToolcallEnd {
                        content_index,
                        tool_call: merged,
                        partial: partial.clone(),
                    }))
                }
                _ => Ok(None),
            }
        }

        ProxyAssistantMessageEvent::Done { reason, usage, provider_thinking_level } => {
            partial.stop_reason = reason;
            partial.usage = usage;
            if let Some(provider_thinking_level) = provider_thinking_level {
                partial.provider_thinking_level = Some(provider_thinking_level);
            }
            Ok(Some(AssistantMessageEvent::Done {
                reason: partial.stop_reason,
                message: partial.clone(),
            }))
        }

        ProxyAssistantMessageEvent::Error { reason, error_message, usage, provider_thinking_level } => {
            partial.stop_reason = reason;
            partial.error_message = error_message;
            partial.usage = usage;
            if let Some(provider_thinking_level) = provider_thinking_level {
                partial.provider_thinking_level = Some(provider_thinking_level);
            }
            Ok(Some(AssistantMessageEvent::Error {
                reason: partial.stop_reason,
                error: partial.clone(),
            }))
        }
    }
}

const MAX_DENSE_SLOTS: u64 = 1 << 20;

#[derive(Debug, Clone, Default)]
pub(crate) struct SparseContentState {
    holes: std::collections::BTreeSet<u64>,
    extreme: std::collections::BTreeMap<u64, AssistantBlock>,
    props: std::collections::BTreeMap<String, AssistantBlock>,
}

fn js_array_index(content_index: f64) -> Option<u64> {
    if !content_index.is_finite() || content_index < 0.0 || content_index.fract() != 0.0 {
        return None;
    }
    if content_index >= 4_294_967_295.0 {
        return None;
    }
    Some(content_index as u64)
}

fn js_property_key(content_index: f64) -> String {
    js_number_to_string(content_index)
}

fn block_at(
    partial: &AssistantMessage,
    content_index: f64,
    sparse: &SparseContentState,
) -> Option<AssistantBlock> {
    match js_array_index(content_index) {
        Some(slot) => {
            if let Some(block) = sparse.extreme.get(&slot) {
                return Some(block.clone());
            }
            let slot = slot as usize;
            if slot >= partial.content.len() || sparse.holes.contains(&(slot as u64)) {
                return None;
            }
            Some(partial.content[slot].clone())
        }
        None => sparse.props.get(&js_property_key(content_index)).cloned(),
    }
}

fn set_block(
    partial: &mut AssistantMessage,
    content_index: f64,
    block: AssistantBlock,
    sparse: &mut SparseContentState,
) {
    match js_array_index(content_index) {
        Some(slot) => {
            if slot >= MAX_DENSE_SLOTS {
                sparse.extreme.insert(slot, block);
                return;
            }
            let slot = slot as usize;
            while partial.content.len() <= slot {
                sparse.holes.insert(partial.content.len() as u64);
                partial.content.push(AssistantBlock::Text(pi_ai::types::TextContent {
                    text: String::new(),
                    text_signature: None,
                }));
            }
            sparse.holes.remove(&(slot as u64));
            partial.content[slot] = block;
        }
        None => {
            sparse.props.insert(js_property_key(content_index), block);
        }
    }
}

fn js_json_parse_error(input: &str) -> Option<String> {
    let mut lexer = JsonLexer { chars: input.chars().collect(), pos: 0, error: None };
    let result: Option<Result<(), String>> = (|| {
        let first = lexer.next_token()?;
        if matches!(first, JsonToken::End) {
            return Some(Err("Unexpected EOF".to_string()));
        }
        if let Err(detail) = check_json_value(&mut lexer, &first)? {
            return Some(Err(detail));
        }
        match lexer.next_token()? {
            JsonToken::End => Some(Ok(())),
            _ => Some(Err("Unable to parse JSON string".to_string())),
        }
    })();();
    match result {
        Some(Ok(())) => None,
        Some(Err(detail)) => Some(detail),
        None => Some(lexer.error.clone().unwrap_or_else(|| "Unexpected token".to_string())),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum JsonToken {
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Colon,
    Comma,
    Str,
    Number,
    Literal,
    Ident(String),
    Dot,
    End,
}

struct JsonLexer {
    chars: Vec<char>,
    pos: usize,
    error: Option<String>,
}

impl JsonLexer {
    fn next_token(&mut self) -> Option<JsonToken> {
        while self.pos < self.chars.len() && is_json_ws(self.chars[self.pos]) {
            self.pos += 1;
        }
        let Some(&c) = self.chars.get(self.pos) else {
            return Some(JsonToken::End);
        };
        match c {
            '{' => {
                self.pos += 1;
                Some(JsonToken::LeftBrace)
            }
            '}' => {
                self.pos += 1;
                Some(JsonToken::RightBrace)
            }
            '[' => {
                self.pos += 1;
                Some(JsonToken::LeftBracket)
            }
            ']' => {
                self.pos += 1;
                Some(JsonToken::RightBracket)
            }
            ':' => {
                self.pos += 1;
                Some(JsonToken::Colon)
            }
            ',' => {
                self.pos += 1;
                Some(JsonToken::Comma)
            }
            '.' => {
                self.pos += 1;
                Some(JsonToken::Dot)
            }
            '"' => {
                self.lex_string()?;
                Some(JsonToken::Str)
            }
            '\'' => {
                self.error = Some("Single quotes (') are not allowed in JSON".to_string());
                None
            }
            _ => self.lex_other(),
        }
    }

    fn lex_string(&mut self) -> Option<()> {
        self.pos += 1;
        while let Some(&c) = self.chars.get(self.pos) {
            match c {
                '"' => {
                    self.pos += 1;
                    return Some(());
                }
                '\\' => {
                    let Some(&esc) = self.chars.get(self.pos + 1) else {
                        self.pos += 1;
                        self.error = Some("Unterminated string".to_string());
                        return None;
                    };
                    match esc {
                        '"' | '/' | 'b' | 'f' | 'n' | 'r' | 't' => self.pos += 2,
                        'u' => {
                            if self.chars.len() >= self.pos + 6
                                && self.chars[self.pos + 2..self.pos + 6]
                                    .iter()
                                    .all(|h| h.is_ascii_hexdigit())
                            {
                                self.pos += 6;
                            } else {
                                self.error = Some("Invalid Unicode escape".to_string());
                                return None;
                            }
                        }
                        other => {
                            self.error = Some(format!("Invalid escape character {}", other));
                            return None;
                        }
                    }
                }
                _ => self.pos += 1,
            }
        }
        self.error = Some("Unterminated string".to_string());
        None
    }

    fn lex_other(&mut self) -> Option<JsonToken> {
        let c = self.chars[self.pos];
        if c == '-' || c.is_ascii_digit() {
            return self.lex_number();
        }
        if is_ident_start(c) {
            let start = self.pos;
            self.pos += 1;
            while self.pos < self.chars.len() && is_ident_part(self.chars[self.pos]) {
                self.pos += 1;
            }
            let ident: String = self.chars[start..self.pos].iter().collect();
            for keyword in ["true", "false", "null"] {
                if ident.starts_with(keyword) {
                    self.pos = start + keyword.len();
                    return Some(JsonToken::Literal);
                }
            }
            return Some(JsonToken::Ident(ident));
        }
        self.pos += 1;
        self.error = Some(format!("Unrecognized token '{}'", c));
        None
    }

    fn lex_number(&mut self) -> Option<JsonToken> {
        if self.chars[self.pos] == '-' {
            self.pos += 1;
            if !matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.error = Some("Invalid number".to_string());
                return None;
            }
        }
        if self.chars[self.pos] == '0' {
            self.pos += 1;
        } else {
            while matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.chars.get(self.pos) == Some(&'.') {
            self.pos += 1;
            if !matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.error = Some("Invalid digits after decimal point".to_string());
                return None;
            }
            while matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.chars.get(self.pos), Some('e') | Some('E')) {
            self.pos += 1;
            if matches!(self.chars.get(self.pos), Some('+') | Some('-')) {
                self.pos += 1;
            }
            if !matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.error = Some("Invalid number".to_string());
                return None;
            }
            while matches!(self.chars.get(self.pos), Some(d) if d.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        Some(JsonToken::Number)
    }
}

/// Whitespace JSON (JSON.stringify/parse domain — subset is_js_ws).
fn is_json_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_part(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

fn check_json_value(lexer: &mut JsonLexer, token: &JsonToken) -> Option<Result<(), String>> {
    match token {
        JsonToken::Str | JsonToken::Number | JsonToken::Literal => Some(Ok(())),
        JsonToken::Ident(name) => Some(Err(format!("Unexpected identifier \"{}\"", name))),
        JsonToken::Dot => Some(Err("Unexpected token '.'".to_string())),
        JsonToken::LeftBrace => check_json_object(lexer),
        JsonToken::LeftBracket => check_json_array(lexer),
        JsonToken::RightBrace => Some(Err("Unexpected token '}'".to_string())),
        JsonToken::Comma => Some(Err("Unexpected token ','".to_string())),
        JsonToken::End => Some(Err("Unexpected EOF".to_string())),
        JsonToken::Colon => Some(Err("Unexpected token ':'".to_string())),
        JsonToken::RightBracket => Some(Err("Unexpected token ']'".to_string())),
    }
}

fn check_json_object(lexer: &mut JsonLexer) -> Option<Result<(), String>> {
    let mut tok = lexer.next_token()?;
    if matches!(tok, JsonToken::RightBrace) {
        return Some(Ok(()));
    }
    let mut first = true;
    loop {
        if !matches!(tok, JsonToken::Str) {
            return if first {
                Some(Err("Expected '}'".to_string()))
            } else {
                Some(Err("Property name must be a string literal".to_string()))
            };
        }
        first = false;
        let colon = lexer.next_token()?;
        if !matches!(colon, JsonToken::Colon) {
            return Some(Err(
                "Expected ':' before value in object property definition".to_string(),
            ));
        }
        let value_tok = lexer.next_token()?;
        if let Err(detail) = check_json_value(lexer, &value_tok)? {
            return Some(Err(detail));
        }
        tok = lexer.next_token()?;
        match tok {
            JsonToken::Comma => tok = lexer.next_token()?,
            JsonToken::RightBrace => return Some(Ok(())),
            _ => return Some(Err("Expected '}'".to_string())),
        }
    }
}

fn check_json_array(lexer: &mut JsonLexer) -> Option<Result<(), String>> {
    let mut tok = lexer.next_token()?;
    if matches!(tok, JsonToken::RightBracket) {
        return Some(Ok(()));
    }
    loop {
        if let Err(detail) = check_json_value(lexer, &tok)? {
            return Some(Err(detail));
        }
        tok = lexer.next_token()?;
        match tok {
            JsonToken::Comma => {
                tok = lexer.next_token()?;
                if matches!(tok, JsonToken::RightBracket) {
                    return Some(Err(
                        "Unexpected comma at the end of array expression".to_string(),
                    ));
                }
            }
            JsonToken::RightBracket => return Some(Ok(())),
            _ => return Some(Err("Expected ']'".to_string())),
        }
    }
}
