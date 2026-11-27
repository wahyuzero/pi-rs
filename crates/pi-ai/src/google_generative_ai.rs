use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{json, Map, Value};

use crate::error_body::{format_provider_error, normalize_provider_error, SdkError};
use crate::event_stream::AssistantMessageEventStream;
use crate::google_shared::{
    convert_messages, convert_tools, get_disabled_google_thinking_config,
    resolve_google_function_calling_mode, resolve_google_thinking_level,
    supports_google_strict_tool_sampling, to_google_sdk_thinking_level, uses_google_thinking_level,
};

fn to_google_level_value(level: &str) -> Value {
    crate::google_shared::to_google_thinking_level(&json!(level))
}
use crate::identity::{get_identity_headers, ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_number_to_string, js_truthy, js_value_to_string};
use crate::openai_completions::{calculate_cost_from_tokens, js_add, js_sub, JsNum};
use crate::sanitize_unicode::sanitize_surrogates;
use crate::text::get_system_message_text;
use crate::transcript::{collapse_system_messages, get_current_tools, get_initial_system_message};
use crate::types::{AnyModel, Message, Model, ModelThinkingLevel};

/// Error SDK stub `@google/genai` (`ApiError {message, status}`).
#[derive(Debug, Clone)]
pub struct GoogleApiError {
    pub message: String,
    pub status: Option<Value>,
}

impl GoogleApiError {
    pub fn to_sdk_error(&self) -> SdkError {
        let mut descriptor = Map::new();
        descriptor.insert("message".to_string(), json!(self.message));
        if let Some(status) = &self.status {
            descriptor.insert("status".to_string(), status.clone());
        }
        SdkError::from_descriptor(&Value::Object(descriptor))
    }
}

pub fn plain_error(message: impl Into<String>) -> GoogleApiError {
    GoogleApiError { message: message.into(), status: None }
}

pub(crate) fn retry_google_request(
    options: Option<&Value>,
    mut request: impl FnMut() -> Result<Vec<Value>, GoogleApiError>,
) -> Result<Vec<Value>, GoogleApiError> {
    let max_retries = match options.and_then(|o| o.get("maxRetries")) {
        None | Some(Value::Null) => JsNum::Num(0.0),
        Some(v) => JsNum::from_value(v),
    };
    let retries_remaining = max_retries.to_number();
    loop {
        match request() {
            Ok(chunks) => return Ok(chunks),
            Err(error) => {
                let is_provider_error = match &error.status {
                    None | Some(Value::Number(_)) => true,
                    Some(_) => false,
                };
                if !is_provider_error {
                    return Err(error);
                }
                if retries_remaining <= 0.0 {
                    return Err(error);
                }
                let is_retryable = match &error.status {
                    None => true,
                    Some(Value::Number(n)) => {
                        let status = n.as_f64().unwrap_or(f64::NAN);
                        status == 408.0 || status == 409.0 || status == 429.0 || status >= 500.0
                    }
                    Some(_) => false,
                };
                if !is_retryable {
                    return Err(error);
                }
                let _retry_index = max_retries.to_number() - retries_remaining;
                return Err(GoogleApiError {
                    message: "provider retry backoff requires an async timer runtime".to_string(),
                    status: None,
                });
            }
        }
    }
}

pub trait GoogleGenAiHttp {
    fn generate_content_stream(&self, params: &Value) -> Result<Vec<Value>, GoogleApiError>;
}

pub struct GoogleStreamResult {
    pub events: Vec<Value>,
    pub client_config: Option<Value>,
}

pub static TOOL_CALL_COUNTER: AtomicI64 = AtomicI64::new(0);

pub(crate) const START_TICK_CONST: i64 = 4;
pub(crate) const CHUNK_STRIDE_CONST: i64 = 3;

pub(crate) enum PendingEv {
    Start,
    TextStart { content_index: usize },
    TextDelta { content_index: usize, delta: Value },
    TextEnd { content_index: usize, content: String },
    ThinkingStart { content_index: usize },
    ThinkingDelta { content_index: usize, delta: Value },
    ThinkingEnd { content_index: usize, content: String },
    ToolcallStart { content_index: usize },
    ToolcallDelta { content_index: usize, delta: String },
    ToolcallEnd { content_index: usize },
    Done { reason: String },
    Error { reason: String },
}

impl PendingEv {
    fn build(self, output: &Value) -> Value {
        let content_at = |index: usize| -> Value {
            output
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| c.get(index))
                .cloned()
                .unwrap_or(Value::Null)
        };
        match self {
            PendingEv::Start => json!({ "type": "start", "partial": output }),
            PendingEv::TextStart { content_index } => json!({
                "type": "text_start", "contentIndex": content_index, "partial": output,
            }),
            PendingEv::TextDelta { content_index, delta } => json!({
                "type": "text_delta", "contentIndex": content_index, "delta": delta, "partial": output,
            }),
            PendingEv::TextEnd { content_index, content } => json!({
                "type": "text_end", "contentIndex": content_index, "content": content, "partial": output,
            }),
            PendingEv::ThinkingStart { content_index } => json!({
                "type": "thinking_start", "contentIndex": content_index, "partial": output,
            }),
            PendingEv::ThinkingDelta { content_index, delta } => json!({
                "type": "thinking_delta", "contentIndex": content_index, "delta": delta, "partial": output,
            }),
            PendingEv::ThinkingEnd { content_index, content } => json!({
                "type": "thinking_end", "contentIndex": content_index, "content": content, "partial": output,
            }),
            PendingEv::ToolcallStart { content_index } => json!({
                "type": "toolcall_start", "contentIndex": content_index, "partial": output,
            }),
            PendingEv::ToolcallDelta { content_index, delta } => json!({
                "type": "toolcall_delta", "contentIndex": content_index, "delta": delta, "partial": output,
            }),
            PendingEv::ToolcallEnd { content_index } => json!({
                "type": "toolcall_end", "contentIndex": content_index,
                "toolCall": content_at(content_index), "partial": output,
            }),
            PendingEv::Done { reason } => json!({ "type": "done", "reason": reason, "message": output }),
            PendingEv::Error { reason } => json!({ "type": "error", "reason": reason, "error": output }),
        }
    }
}

pub(crate) struct GooglePump {
    pub(crate) es: AssistantMessageEventStream,
    pending: Vec<(PendingEv, i64, i64)>, // (ev, push_tick, read_tick)
    last_read: i64,
}

impl GooglePump {
    pub(crate) fn new(clock_ms: f64) -> GooglePump {
        GooglePump {
            es: AssistantMessageEventStream::new(clock_ms, 0.0),
            pending: Vec::new(),
            last_read: 0,
        }
    }

    pub(crate) fn push(&mut self, ev: PendingEv, push_tick: i64) {
        let read_tick = std::cmp::max(self.last_read + 2, push_tick + 3);
        self.last_read = read_tick;
        self.pending.push((ev, push_tick, read_tick));
    }

    pub(crate) fn advance(&mut self, limit: i64, output: &Value) {
        while self.pending.first().is_some_and(|(_, _, read)| *read <= limit) {
            let (ev, _, _) = self.pending.remove(0);
            let built = ev.build(output);
            self.es.push(built);
        }
    }

    pub(crate) fn finish(&mut self, output: &Value) {
        while !self.pending.is_empty() {
            let (ev, _, _) = self.pending.remove(0);
            let built = ev.build(output);
            self.es.push(built);
        }
    }
}

pub(crate) fn create_client_config(
    model: &Model,
    api_key: &Value,
    options_headers: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Value {
    let mut http_options = Map::new();
    if js_truthy(&json!(model.base_url.as_str())) {
        http_options.insert("baseUrl".to_string(), json!(model.base_url));
        http_options.insert("apiVersion".to_string(), json!(""));
    }
    let identity_headers = get_identity_headers(&model.provider, &model.base_url, identity, runtime);
    let mut identity_map = Map::new();
    for (k, v) in identity_headers {
        identity_map.insert(k, Value::String(v));
    }
    if let Some(headers) = crate::headers::provider_headers_to_record(&[
        Some(&identity_map),
        model.headers.as_ref(),
        options_headers,
    ]) {
        http_options.insert("headers".to_string(), Value::Object(headers));
    }
    let mut config = Map::new();
    if !api_key.is_null() {
        config.insert("apiKey".to_string(), api_key.clone());
    }
    if !http_options.is_empty() {
        config.insert("httpOptions".to_string(), Value::Object(http_options));
    }
    Value::Object(config)
}

/// `buildParams` (google-generative-ai.ts:364-424) — params
/// `generateContentStream`: `{model, contents, config}`.
pub fn build_params(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    clock_ms: f64,
) -> Result<Value, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let contents = convert_messages(model, context_messages, clock_ms)?;
    let initial_system_message = get_initial_system_message(context_messages);
    let current_tools = get_current_tools(context_messages);

    let mut generation_config = Map::new();
    if let Some(temperature) = get("temperature") {
        generation_config.insert("temperature".to_string(), temperature.clone());
    }
    if let Some(max_tokens) = get("maxTokens") {
        generation_config.insert("maxOutputTokens".to_string(), max_tokens.clone());
    }

    let supports_strict_mode = supports_google_strict_tool_sampling(&model.id);
    let function_calling_mode = if !current_tools.is_empty() {
        resolve_google_function_calling_mode(
            &current_tools,
            get("toolChoice").unwrap_or(&Value::Null),
            supports_strict_mode,
        )?
    } else {
        None
    };
    let system_instruction = initial_system_message
        .map(get_system_message_text)
        .unwrap_or_default();

    let mut config = Map::new();
    // ...(Object.keys(generationConfig).length > 0 && generationConfig)
    for (k, v) in &generation_config {
        config.insert(k.clone(), v.clone());
    }
    // ...(systemInstruction && { systemInstruction: sanitizeSurrogates(...) })
    if js_truthy(&json!(system_instruction.as_str())) {
        config.insert(
            "systemInstruction".to_string(),
            json!(sanitize_surrogates(&system_instruction)),
        );
    }
    // ...(currentTools.length > 0 && { tools: convertTools(...) })
    if !current_tools.is_empty() {
        let tools = convert_tools(&current_tools, false, supports_strict_mode)?;
        config.insert("tools".to_string(), tools.unwrap_or(Value::Null));
    }
    // ...(functionCallingMode !== undefined && { toolConfig })
    if let Some(mode) = function_calling_mode {
        config.insert(
            "toolConfig".to_string(),
            json!({ "functionCallingConfig": { "mode": mode } }),
        );
    }

    // thinking: enabled && model.reasoning → includeThoughts; else
    // model.reasoning && thinking && !enabled → getDisabled...Config.
    let thinking = get("thinking").filter(|v| !v.is_null());
    let enabled_truthy = thinking
        .and_then(|t| t.get("enabled"))
        .map(js_truthy)
        .unwrap_or(false);
    if enabled_truthy && model.reasoning {
        let mut thinking_config = Map::new();
        thinking_config.insert("includeThoughts".to_string(), Value::Bool(true));
        match thinking.and_then(|t| t.get("level")) {
            Some(level_value) => {
                let sdk = to_google_sdk_thinking_level(level_value);
                if !sdk.is_null() {
                    thinking_config.insert("thinkingLevel".to_string(), sdk);
                }
            }
            None => {
                if let Some(budget) = thinking.and_then(|t| t.get("budgetTokens")) {
                    // budgetTokens !== undefined — null → key null.
                    thinking_config.insert("thinkingBudget".to_string(), budget.clone());
                }
            }
        }
        config.insert("thinkingConfig".to_string(), Value::Object(thinking_config));
    } else if model.reasoning && thinking.is_some() && !enabled_truthy {
        let disabled = get_disabled_google_thinking_config(model)?;
        config.insert("thinkingConfig".to_string(), disabled);
    }

    let mut params = Map::new();
    params.insert("model".to_string(), json!(model.id));
    params.insert("contents".to_string(), contents);
    params.insert("config".to_string(), Value::Object(config));
    Ok(Value::Object(params))
}

pub fn get_google_budget(model: &Model, level: &str, custom_budgets: Option<&Map<String, Value>>) -> Value {
    get_google_budget_opt(model, level, custom_budgets).unwrap_or(Value::Null)
}

pub(crate) fn get_google_budget_opt(
    model: &Model,
    level: &str,
    custom_budgets: Option<&Map<String, Value>>,
) -> Option<Value> {
    if let Some(budgets) = custom_budgets {
        if let Some(value) = budgets.get(level) {
            return Some(value.clone());
        }
    }
    if model.id.contains("2.5-pro") {
        return match level {
            "minimal" => Some(json!(128)),
            "low" => Some(json!(2048)),
            "medium" => Some(json!(8192)),
            "high" => Some(json!(32768)),
            _ => None, // budgets[level] undefined
        };
    }
    if model.id.contains("2.5-flash-lite") {
        return match level {
            "minimal" => Some(json!(512)),
            "low" => Some(json!(2048)),
            "medium" => Some(json!(8192)),
            "high" => Some(json!(24576)),
            _ => None, // budgets[level] undefined
        };
    }
    if model.id.contains("2.5-flash") {
        return match level {
            "minimal" => Some(json!(128)),
            "low" => Some(json!(2048)),
            "medium" => Some(json!(8192)),
            "high" => Some(json!(24576)),
            _ => None, // budgets[level] undefined
        };
    }
    Some(json!(-1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Text,
    Thinking,
}

fn append_block_string(output: &mut Value, index: usize, key: &str, appendix: &str) {
    if let Some(block) = block_mut(output, index) {
        let existing = match block.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(other) => js_value_to_string(other),
            None => String::new(),
        };
        block.insert(key.to_string(), Value::String(format!("{existing}{appendix}")));
    }
}

fn set_block_signature(output: &mut Value, index: usize, key: &str, value: Option<String>) {
    if let Some(block) = block_mut(output, index) {
        match value {
            Some(v) => {
                block.insert(key.to_string(), Value::String(v));
            }
            None => {
                block.remove(key);
            }
        }
    }
}

fn block_mut(output: &mut Value, index: usize) -> Option<&mut Map<String, Value>> {
    output
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|blocks| blocks.get_mut(index))
        .and_then(Value::as_object_mut)
}

fn block_string_field(output: &Value, index: usize, key: &str) -> Option<String> {
    output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.get(index))
        .and_then(|b| b.get(key))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => js_value_to_string(other),
        })
}

pub(crate) fn push_block_end(pump: &mut GooglePump, output: &Value, state: (usize, BlockKind), tick: i64) {
    let (index, kind) = state;
    let content = match kind {
        BlockKind::Text => block_string_field(output, index, "text").unwrap_or_default(),
        BlockKind::Thinking => block_string_field(output, index, "thinking").unwrap_or_default(),
    };
    pump.push(
        match kind {
            BlockKind::Text => PendingEv::TextEnd { content_index: index, content },
            BlockKind::Thinking => PendingEv::ThinkingEnd { content_index: index, content },
        },
        tick,
    );
}

fn block_id_matches(block: &Value, provided: &Value) -> bool {
    match block.get("id") {
        Some(id) => id == provided,
        None => false,
    }
}

pub(crate) fn process_chunk(
    chunk: &Value,
    output: &mut Value,
    pump: &mut GooglePump,
    model: &Model,
    current_block: &mut Option<(usize, BlockKind)>,
    burst_tick: i64,
    clock_ms: f64,
    counter: &AtomicI64,
) -> Result<(), GoogleApiError> {
    if let Some(response_id) = chunk.get("responseId") {
        let current_truthy = output.get("responseId").map(js_truthy).unwrap_or(false);
        if !current_truthy {
            if response_id.is_null() {
                if chunk.as_object().is_some_and(|c| c.contains_key("responseId")) {
                    output
                        .as_object_mut()
                        .unwrap()
                        .insert("responseId".to_string(), Value::Null);
                } else {
                    output.as_object_mut().unwrap().remove("responseId");
                }
            } else {
                output
                    .as_object_mut()
                    .unwrap()
                    .insert("responseId".to_string(), response_id.clone());
            }
        }
    }

    let candidate = chunk.get("candidates").and_then(Value::as_array).and_then(|c| c.first());
    let parts = candidate
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array);
    if let Some(parts) = parts {
        for part in parts {
            if let Some(text_value) = part.get("text") {
                let is_thinking = crate::google_shared::is_thinking_part(part);
                let needs_new_block = match current_block {
                    None => true,
                    Some((_, kind)) => {
                        (is_thinking && *kind != BlockKind::Thinking)
                            || (!is_thinking && *kind != BlockKind::Text)
                    }
                };
                if needs_new_block {
                    if let Some(state) = *current_block {
                        push_block_end(pump, output, state, burst_tick);
                    }
                    let block = if is_thinking {
                        json!({ "type": "thinking", "thinking": "" })
                    } else {
                        json!({ "type": "text", "text": "" })
                    };
                    output
                        .as_object_mut()
                        .unwrap()
                        .get_mut("content")
                        .and_then(Value::as_array_mut)
                        .unwrap()
                        .push(block);
                    let index = output["content"].as_array().unwrap().len() - 1;
                    let kind = if is_thinking { BlockKind::Thinking } else { BlockKind::Text };
                    *current_block = Some((index, kind));
                    pump.push(
                        if is_thinking {
                            PendingEv::ThinkingStart { content_index: index }
                        } else {
                            PendingEv::TextStart { content_index: index }
                        },
                        burst_tick,
                    );
                }
                let (index, kind) = current_block.unwrap();
                let text_appendix = match text_value {
                    Value::String(s) => s.clone(),
                    other => js_value_to_string(other),
                };
                let signature_key = if kind == BlockKind::Thinking { "thinkingSignature" } else { "textSignature" };
                let existing = block_string_field(output, index, signature_key);
                let retained = crate::google_shared::retain_thought_signature(
                    existing,
                    &part.get("thoughtSignature").cloned().unwrap_or(Value::Null),
                );
                if kind == BlockKind::Thinking {
                    append_block_string(output, index, "thinking", &text_appendix);
                } else {
                    append_block_string(output, index, "text", &text_appendix);
                }
                set_block_signature(output, index, signature_key, retained);
                pump.push(
                    if kind == BlockKind::Thinking {
                        PendingEv::ThinkingDelta { content_index: index, delta: text_value.clone() }
                    } else {
                        PendingEv::TextDelta { content_index: index, delta: text_value.clone() }
                    },
                    burst_tick,
                );
            }

            let function_call = part.get("functionCall");
            if function_call.map(js_truthy).unwrap_or(false) {
                let fc = function_call.unwrap();
                if let Some(state) = *current_block {
                    push_block_end(pump, output, state, burst_tick);
                    *current_block = None;
                }
                let provided_id = fc.get("id");
                let provided_truthy = provided_id.map(js_truthy).unwrap_or(false);
                let duplicate = if provided_truthy {
                    let provided = provided_id.unwrap();
                    output["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|b| {
                            b.get("type").and_then(Value::as_str) == Some("toolCall")
                                && block_id_matches(b, provided)
                        })
                } else {
                    false
                };
                let tool_call_id: Option<Value> = if !provided_truthy || duplicate {
                    let raw_name = match fc.get("name") {
                        Some(v) => js_value_to_string(v),
                        None => "undefined".to_string(),
                    };
                    let counter = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    Some(Value::String(format!(
                        "{}_{}_{}",
                        raw_name,
                        js_number_to_string(clock_ms),
                        counter
                    )))
                } else {
                    provided_id.cloned()
                };

                let name = match fc.get("name") {
                    Some(v) if js_truthy(v) => v.clone(),
                    _ => json!(""),
                };
                let mut tool_call = Map::new();
                tool_call.insert("type".to_string(), json!("toolCall"));
                if let Some(id) = &tool_call_id {
                    tool_call.insert("id".to_string(), id.clone());
                }
                tool_call.insert("name".to_string(), name);
                tool_call.insert(
                    "arguments".to_string(),
                    match fc.get("args") {
                        None | Some(Value::Null) => json!({}),
                        Some(v) => v.clone(),
                    },
                );
                // ...(part.thoughtSignature && { thoughtSignature }) — RAW.
                if let Some(sig) = part.get("thoughtSignature") {
                    if js_truthy(sig) {
                        tool_call.insert("thoughtSignature".to_string(), sig.clone());
                    }
                }
                let arguments_json = crate::utf16_json::js_json_stringify_utf16(&tool_call["arguments"]);
                output
                    .as_object_mut()
                    .unwrap()
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .unwrap()
                    .push(Value::Object(tool_call));
                let index = output["content"].as_array().unwrap().len() - 1;
                pump.push(PendingEv::ToolcallStart { content_index: index }, burst_tick);
                pump.push(
                    PendingEv::ToolcallDelta { content_index: index, delta: arguments_json },
                    burst_tick,
                );
                pump.push(PendingEv::ToolcallEnd { content_index: index }, burst_tick);
            }
        }
    }

    let finish_reason = candidate.and_then(|c| c.get("finishReason"));
    if finish_reason.map(js_truthy).unwrap_or(false) {
        let reason = finish_reason.unwrap();
        let stop_reason =
            crate::google_shared::map_stop_reason(reason).map_err(plain_error)?;
        output
            .as_object_mut()
            .unwrap()
            .insert("rawStopReason".to_string(), reason.clone());
        output
            .as_object_mut()
            .unwrap()
            .insert("stopReason".to_string(), json!(stop_reason));
        let has_tool_call = output["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"));
        if has_tool_call && stop_reason == "stop" {
            output
                .as_object_mut()
                .unwrap()
                .insert("stopReason".to_string(), json!("toolUse"));
        }
    }

    if chunk.get("usageMetadata").map(js_truthy).unwrap_or(false) {
        let usage_metadata = chunk.get("usageMetadata").unwrap();
        let prompt = JsNum::from_truthy_or_zero(usage_metadata.get("promptTokenCount"));
        let cached = JsNum::from_truthy_or_zero(usage_metadata.get("cachedContentTokenCount"));
        let candidates_n = JsNum::from_truthy_or_zero(usage_metadata.get("candidatesTokenCount"));
        let thoughts = JsNum::from_truthy_or_zero(usage_metadata.get("thoughtsTokenCount"));
        let input_tokens = js_sub(&prompt, &cached);
        let output_tokens = js_add(&candidates_n, &thoughts);
        let usage = json!({
            "input": input_tokens.to_value(),
            "output": output_tokens.to_value(),
            "cacheRead": cached.to_value(),
            "cacheWrite": 0,
            "reasoning": thoughts.to_value(),
            "totalTokens": JsNum::from_truthy_or_zero(usage_metadata.get("totalTokenCount")).to_value(),
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
        });
        output.as_object_mut().unwrap().insert("usage".to_string(), usage);
        let cost = calculate_cost_from_tokens(
            &AnyModel::Chat(Box::new(model.clone())),
            &input_tokens,
            &output_tokens,
            &cached,
            &JsNum::Num(0.0),
        );
        if let Some(usage_obj) = output
            .as_object_mut()
            .unwrap()
            .get_mut("usage")
            .and_then(Value::as_object_mut)
        {
            usage_obj.insert("cost".to_string(), cost);
        }
    }
    Ok(())
}

pub fn stream(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn GoogleGenAiHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> GoogleStreamResult {
    let mut pump = GooglePump::new(clock_ms);
    let collapsed = collapse_system_messages(context_messages);

    let mut output = json!({
        "role": "assistant",
        "content": [],
        "api": "google-generative-ai",
        "provider": model.provider,
        "model": model.id,
        "usage": {
            "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
        },
        "stopReason": "pending",
        "timestamp": clock_ms,
    });

    let mut client_config_slot: Option<Value> = None;
    const START_TICK: i64 = START_TICK_CONST;
    const CHUNK_STRIDE: i64 = CHUNK_STRIDE_CONST;
    let mut current_block: Option<(usize, BlockKind)> = None;

    let mut run_inner = || -> Result<(), GoogleApiError> {
        let get = |key: &str| options.and_then(|o| o.get(key));
        if get("fetch").map(js_truthy).unwrap_or(false) {
            return Err(plain_error(
                "Custom fetch is not supported by the Google Generative AI adapter",
            ));
        }
        let api_key = get("apiKey").cloned().unwrap_or(Value::Null);
        if !js_truthy(&api_key) {
            return Err(plain_error(format!("No API key for provider: {}", model.provider)));
        }
        let identity = get("identity").and_then(crate::identity::identity_from_value);
        let client_config = create_client_config(
            model,
            &api_key,
            get("headers").and_then(Value::as_object),
            identity.as_ref(),
            runtime,
        );
        client_config_slot = Some(client_config);
        let params = build_params(model, &collapsed, options, clock_ms).map_err(plain_error)?;

        let chunks = retry_google_request(options, || transport.generate_content_stream(&params))?;

        // stream.push({ type: "start", partial: output }) — tick 4.
        pump.advance(START_TICK, &output);
        pump.push(PendingEv::Start, START_TICK);

        for (index, chunk) in chunks.iter().enumerate() {
            let burst_tick = START_TICK + CHUNK_STRIDE * (index as i64 + 1);
            pump.advance(burst_tick, &output);
            process_chunk(chunk, &mut output, &mut pump, model, &mut current_block, burst_tick, clock_ms, &TOOL_CALL_COUNTER)?;
        }

        let tail_tick = START_TICK + CHUNK_STRIDE * chunks.len() as i64 + 1;
        pump.advance(tail_tick, &output);
        if let Some(state) = current_block {
            push_block_end(&mut pump, &output, state, tail_tick);
        }
        if output.get("stopReason").and_then(Value::as_str) == Some("pending") {
            return Err(plain_error("Google stream ended without a finish reason"));
        }
        let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("");
        if stop_reason == "aborted" || stop_reason == "error" {
            let message = match output.get("rawStopReason") {
                Some(raw) if js_truthy(raw) => {
                    format!("Provider stopped with: {}", js_value_to_string(raw))
                }
                _ => "An unknown error occurred".to_string(),
            };
            return Err(plain_error(message));
        }
        pump.push(PendingEv::Done { reason: stop_reason.to_string() }, tail_tick);
        Ok(())
    };

    match run_inner() {
        Ok(()) => {}
        Err(error) => {
            output
                .as_object_mut()
                .unwrap()
                .insert("stopReason".to_string(), json!("error"));
            let norm = normalize_provider_error(&error.to_sdk_error());
            let error_message = format_provider_error(&norm, None);
            output
                .as_object_mut()
                .unwrap()
                .insert("errorMessage".to_string(), json!(error_message));
            let reason = output
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            pump.push(PendingEv::Error { reason }, START_TICK);
        }
    }
    pump.finish(&output);
    pump.es.end(None);
    GoogleStreamResult { events: pump.es.drain(), client_config: client_config_slot }
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn GoogleGenAiHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<GoogleStreamResult, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let api_key_value = get("apiKey").cloned().unwrap_or(Value::Null);
    if !js_truthy(&api_key_value) {
        return Err(format!("No API key for provider: {}", model.provider));
    }
    let api_key_str = api_key_value.as_str();
    let mut base: Map<String, Value> = crate::simple_options::build_base_options(
        model,
        context_messages,
        options,
        api_key_str,
    )?
    .as_object()
    .cloned()
    .unwrap_or_default();
    if api_key_str.is_none() {
        base.insert("apiKey".to_string(), api_key_value.clone());
    }
    if let Some(tool_choice) = get("toolChoice") {
        base.insert("toolChoice".to_string(), tool_choice.clone());
    }

    let thinking_value = if get("reasoning").map(js_truthy).unwrap_or(false) {
        let reasoning = get("reasoning").unwrap();
        let name = match reasoning {
            Value::String(s) => s.clone(),
            other => js_value_to_string(other),
        };
        let clamped = match ModelThinkingLevel::from_name(&name) {
            Some(level) => crate::models::clamp_thinking_level(model, level),
            None => {
                let supported = crate::models::get_supported_thinking_levels(model);
                supported.first().copied().unwrap_or(ModelThinkingLevel::Off)
            }
        };
        if clamped == ModelThinkingLevel::Off {
            json!({ "enabled": false })
        } else {
            let resolved_level = resolve_google_thinking_level(model, &json!(clamped.as_str()))?;
            if uses_google_thinking_level(model) {
                json!({ "enabled": true, "level": to_google_level_value(&resolved_level) })
            } else {
                let budgets = get("thinkingBudgets").and_then(Value::as_object);
                let mut thinking_budget = Map::new();
                thinking_budget.insert("enabled".to_string(), Value::Bool(true));
                if let Some(budget) = get_google_budget_opt(model, &resolved_level, budgets) {
                    thinking_budget.insert("budgetTokens".to_string(), budget);
                }
                Value::Object(thinking_budget)
            }
        }
    } else {
        json!({ "enabled": false })
    };
    base.insert("thinking".to_string(), thinking_value);

    Ok(stream(
        model,
        context_messages,
        Some(&Value::Object(base)),
        transport,
        clock_ms,
        runtime,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_json(mid: &str) -> Value {
        json!({
            "id": mid, "name": "M", "api": "google-generative-ai", "provider": "google",
            "baseUrl": "", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        })
    }

    fn model_of(mid: &str) -> Model {
        serde_json::from_value(model_json(mid)).unwrap()
    }

    #[test]
    fn get_google_budget_table() {
        assert_eq!(get_google_budget(&model_of("gemini-2.5-pro"), "high", None), json!(32768));
        assert_eq!(get_google_budget(&model_of("gemini-2.5-flash-lite"), "minimal", None), json!(512));
        assert_eq!(get_google_budget(&model_of("gemini-2.5-flash"), "high", None), json!(24576));
        assert_eq!(get_google_budget(&model_of("gemini-x"), "low", None), json!(-1));
        assert_eq!(get_google_budget(&model_of("GEMINI-2.5-PRO"), "low", None), json!(-1));
        let budgets = serde_json::from_str::<Map<String, Value>>(r#"{"low": null}"#).unwrap();
        assert_eq!(get_google_budget(&model_of("gemini-x"), "low", Some(&budgets)), Value::Null);
        let budgets2 = serde_json::from_str::<Map<String, Value>>(r#"{"high": 5}"#).unwrap();
        assert_eq!(get_google_budget(&model_of("gemini-x"), "low", Some(&budgets2)), json!(-1));
        for level in ["off", "banana", "HIGH", "5"] {
            assert_eq!(get_google_budget(&model_of("gemini-2.5-pro"), level, None), Value::Null);
            assert_eq!(get_google_budget(&model_of("gemini-2.5-flash"), level, None), Value::Null);
            assert_eq!(get_google_budget(&model_of("gemini-2.5-flash-lite"), level, None), Value::Null);
            assert_eq!(get_google_budget_opt(&model_of("gemini-2.5-pro"), level, None), None);
        }
        let bn = serde_json::from_str::<Map<String, Value>>(r#"{"high": null}"#).unwrap();
        assert_eq!(get_google_budget_opt(&model_of("gemini-2.5-pro"), "high", Some(&bn)), Some(Value::Null));
        assert_eq!(get_google_budget_opt(&model_of("gemini-x"), "off", None), Some(json!(-1)));
    }

    #[test]
    fn build_params_thinking_variants() {
        let m = model_of("gemini-2.5-flash");
        let messages: Vec<Message> = serde_json::from_value(json!([{ "role": "user", "content": "hi", "timestamp": 1 }])).unwrap();
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": true, "budgetTokens": 100}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"includeThoughts": true, "thinkingBudget": 100}));
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": true, "level": "LOW"}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"includeThoughts": true, "thinkingLevel": "LOW"}));
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": true, "level": Value::Null, "budgetTokens": 5}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"includeThoughts": true}));
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": true, "budgetTokens": Value::Null}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"includeThoughts": true, "thinkingBudget": null}));
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": true}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"includeThoughts": true}));
        let p = build_params(&m, &messages, Some(&json!({"thinking": {"enabled": false}})), 0.0).unwrap();
        assert_eq!(p["config"]["thinkingConfig"], json!({"thinkingBudget": 0}));
        let p = build_params(&m, &messages, Some(&json!({"temperature": Value::Null})), 0.0).unwrap();
        assert_eq!(p["config"]["temperature"], Value::Null);
        assert!(p["config"].get("maxOutputTokens").is_none());
    }

    #[test]
    fn pump_metronome_schedule() {
        let mut pump = GooglePump::new(0.0);
        pump.push(PendingEv::Start, 4);
        pump.push(PendingEv::TextStart { content_index: 0 }, 7);
        pump.push(PendingEv::TextDelta { content_index: 0, delta: json!("a") }, 7);
        pump.push(PendingEv::TextDelta { content_index: 0, delta: json!("b") }, 10);
        pump.push(PendingEv::Done { reason: "stop".into() }, 11);
        let reads: Vec<i64> = pump.pending.iter().map(|(_, _, r)| *r).collect();
        assert_eq!(reads, vec![7, 10, 12, 14, 16]);
    }

    const TIMER_OOD: &str = "provider retry backoff requires an async timer runtime";

    fn retry_outcome(options: Option<Value>, script: &[Option<i64>]) -> Result<Vec<Value>, GoogleApiError> {
        let mut steps: std::collections::VecDeque<Option<i64>> = script.iter().cloned().collect();
        retry_google_request(options.as_ref(), move || match steps.pop_front() {
            Some(status) => Err(GoogleApiError {
                message: "boom".to_string(),
                status: status.map(|s| json!(s)),
            }),
            None => Ok(vec![json!({"candidates": [{"finishReason": "STOP"}]})]),
        })
    }

    #[test]
    fn retry_google_max_retries_passive() {
        for options in [
            None,
            Some(json!({})),
            Some(json!({"maxRetries": Value::Null})),
            Some(json!({"maxRetries": 0})),
            Some(json!({"maxRetries": "0"})),
            Some(json!({"maxRetries": false})),
            Some(json!({"maxRetries": []})),
        ] {
            let error = retry_outcome(options, &[Some(429)]).err().expect("boom");
            assert_eq!(error.message, "boom");
            assert_eq!(error.status, Some(json!(429)));
        }
    }

    #[test]
    fn retry_google_max_retries_active_timer_out_of_domain() {
        for options in [
            Some(json!({"maxRetries": 1})),
            Some(json!({"maxRetries": "1"})),
            Some(json!({"maxRetries": 1.5})),
            Some(json!({"maxRetries": true})),
            Some(json!({"maxRetries": 100})),
            Some(json!({"maxRetries": "banana"})),
            Some(json!({"maxRetries": {}})),
        ] {
            for status in [429i64, 500, 503, 408, 409] {
                let error = retry_outcome(options.clone(), &[Some(status)]).err().expect("guard");
                assert_eq!(error.message, TIMER_OOD);
                assert_eq!(error.status, None);
            }
            let error = retry_outcome(options.clone(), &[None]).err().expect("guard");
            assert_eq!(error.message, TIMER_OOD);
        }
    }

    #[test]
    fn retry_google_non_retryable_error_original() {
        for status in [400i64, 399, 418] {
            let error = retry_outcome(Some(json!({"maxRetries": 1})), &[Some(status)])
                .err()
                .expect("boom");
            assert_eq!(error.message, "boom");
            assert_eq!(error.status, Some(json!(status)));
        }
        for raw_status in [json!("429"), json!(true), json!({"s": 1}), json!([429])] {
            let options = json!({"maxRetries": 1});
            let mut steps = std::collections::VecDeque::from(vec![Some(raw_status.clone())]);
            let error = retry_google_request(Some(&options), move || match steps.pop_front() {
                Some(status) => Err(GoogleApiError { message: "boom".to_string(), status }),
                None => Ok(vec![]),
            })
            .err()
            .expect("boom");
            assert_eq!(error.message, "boom");
            assert_eq!(error.status, Some(raw_status));
        }
    }

    #[test]
    fn retry_google_success_attempt_first() {
        let chunks = retry_outcome(Some(json!({"maxRetries": 1})), &[]).expect("ok");
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0]["candidates"][0]["finishReason"], json!("STOP"));
    }

    #[test]
    fn create_client_config_api_key_null_absent_dropped() {
        let model = model_of("gemini-2.5-flash");
        let runtime = crate::identity::RuntimeInfo::default();
        let config = create_client_config(&model, &Value::Null, None, None, &runtime);
        assert!(config.get("apiKey").is_none(), "null → key drop");
        for raw in [
            json!("g-k"),
            json!(""),
            json!(false),
            json!(0),
            json!({"a": 1}),
        ] {
            let config = create_client_config(&model, &raw, None, None, &runtime);
            assert_eq!(config.get("apiKey"), Some(&raw), "raw {raw} shape");
        }
    }
}
