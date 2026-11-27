use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::constrained_sampling::create_grammar_tool_input_properties;
use crate::error_body::{format_provider_error, normalize_provider_error};
use crate::event_stream::AssistantMessageEventStream;
use crate::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::identity::{get_identity_headers, ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_truthy, js_value_to_string};
use crate::openai_completions::{
    get_client_api_key, resolve_cache_retention, EventScheduler, JsNum, OpenAiApiError, OpenAiStreamResponse,
    PendingEv, StreamError,
};
use crate::openai_prompt_cache::clamp_openai_prompt_cache_key;
use crate::openai_responses_shared::{
    convert_responses_messages, convert_responses_tools, get_responses_tool_support, run_responses_events,
    ConvertResponsesMessagesOptions, ConvertResponsesToolsOptions, PumpEvents, ResponsesStreamOptions,
};
use crate::simple_options::{build_base_options, resolve_sampling_params};
use crate::transcript::{get_declared_tools, resolve_transcript, resolve_transcript_tools};
use crate::types::{Message, Model};

pub const OPENAI_TOOL_CALL_PROVIDERS: &[&str] = &["openai", "openai-codex", "opencode"];
/// OpenAI Responses rejects max_output_tokens below 16.
pub const OPENAI_RESPONSES_MIN_OUTPUT_TOKENS: f64 = 16.0;
pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/settings/usage";
pub const CHATGPT_WORKSPACE_LIMIT_HINT: &str = "You've reached your ChatGPT workspace's usage limit. Ask your workspace admin to increase it at admin.openai.com → Workspace → Usage limits.";
/// Fixed reasoning.effort while configuration_update items carry the level.
pub const CONFIGURATION_UPDATE_REQUEST_EFFORT: &str = "medium";

pub fn is_chat_gpt_sign_in(model: &Model, api_key: Option<&str>) -> bool {
    model.provider == "openai"
        && model.base_url == "https://api.openai.com/v1"
        && api_key.is_some()
        && !api_key.unwrap().starts_with("sk-")
}

/// `detectSessionAffinityFormat(model)`.
pub fn detect_session_affinity_format(model: &Model) -> String {
    if model.provider == "openrouter" || model.base_url.contains("openrouter.ai") {
        "openrouter".to_string()
    } else {
        "openai".to_string()
    }
}

/// `getCompat(model)` — `Required<OpenAIResponsesCompat>` (11 field).
#[derive(Debug, Clone, PartialEq)]
pub struct ResponsesCompat {
    pub supports_developer_role: Value,
    pub supports_mid_convo_system_messages: Value,
    pub session_affinity_format: Value,
    pub supports_long_cache_retention: Value,
    pub supports_strict_mode: Value,
    pub supports_openai_grammar_tools: Value,
    pub supports_additional_tools: Value,
    pub supports_tool_search: Value,
    pub supports_explicit_prompt_cache_mode: Value,
    pub supports_max_output_tokens: Value,
    pub supports_mid_convo_effort: Value,
}

impl ResponsesCompat {
    pub(crate) fn field(model: &Model, key: &str, default: bool) -> Value {
        match model.compat.as_ref().and_then(|c| c.get(key)) {
            None | Some(Value::Null) => Value::Bool(default),
            Some(v) => v.clone(),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "supportsDeveloperRole": self.supports_developer_role,
            "supportsMidConvoSystemMessages": self.supports_mid_convo_system_messages,
            "sessionAffinityFormat": self.session_affinity_format,
            "supportsLongCacheRetention": self.supports_long_cache_retention,
            "supportsStrictMode": self.supports_strict_mode,
            "supportsOpenAIGrammarTools": self.supports_openai_grammar_tools,
            "supportsAdditionalTools": self.supports_additional_tools,
            "supportsToolSearch": self.supports_tool_search,
            "supportsExplicitPromptCacheMode": self.supports_explicit_prompt_cache_mode,
            "supportsMaxOutputTokens": self.supports_max_output_tokens,
            "supportsMidConvoEffort": self.supports_mid_convo_effort,
        })
    }
}

/// `getCompat(model)`.
pub fn get_compat(model: &Model) -> ResponsesCompat {
    ResponsesCompat {
        supports_developer_role: ResponsesCompat::field(model, "supportsDeveloperRole", true),
        supports_mid_convo_system_messages: ResponsesCompat::field(model, "supportsMidConvoSystemMessages", false),
        session_affinity_format: match model.compat.as_ref().and_then(|c| c.get("sessionAffinityFormat")) {
            None | Some(Value::Null) => Value::String(detect_session_affinity_format(model)),
            Some(v) => v.clone(),
        },
        supports_long_cache_retention: ResponsesCompat::field(model, "supportsLongCacheRetention", true),
        supports_strict_mode: ResponsesCompat::field(model, "supportsStrictMode", false),
        supports_openai_grammar_tools: ResponsesCompat::field(model, "supportsOpenAIGrammarTools", false),
        supports_additional_tools: ResponsesCompat::field(model, "supportsAdditionalTools", false),
        supports_tool_search: ResponsesCompat::field(model, "supportsToolSearch", false),
        supports_explicit_prompt_cache_mode: ResponsesCompat::field(model, "supportsExplicitPromptCacheMode", false),
        supports_max_output_tokens: ResponsesCompat::field(model, "supportsMaxOutputTokens", true),
        supports_mid_convo_effort: ResponsesCompat::field(model, "supportsMidConvoEffort", false),
    }
}

pub fn get_configuration_update_effort(
    model: &Model,
    options: Option<&Value>,
    compat: &ResponsesCompat,
) -> Option<String> {
    let reasoning_effort = options.and_then(|o| o.get("reasoningEffort"));
    // !compat.supportsMidConvoEffort || !options?.reasoningEffort ||
    // isChatGPTSignIn(model, options.apiKey)
    if !js_truthy(&compat.supports_mid_convo_effort)
        || reasoning_effort.map(js_truthy).unwrap_or(false) == false
        || is_chat_gpt_sign_in(model, options.and_then(|o| o.get("apiKey")).and_then(Value::as_str))
    {
        return None;
    }
    let effort_name = match reasoning_effort {
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_value_to_string(other),
        None => return None,
    };
    // model.thinkingLevelMap?.[effort] ?? effort
    match model
        .thinking_level_map
        .as_ref()
        .and_then(|m| m.get(&effort_name))
    {
        None | Some(Value::Null) => Some(effort_name),
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(js_value_to_string(other)),
    }
}

/// `getPromptCacheRetention(compat, cacheRetention)` — "24h" | undefined.
pub fn get_prompt_cache_retention(compat: &ResponsesCompat, cache_retention: &str) -> Option<&'static str> {
    if cache_retention == "long"
        && js_truthy(&compat.supports_long_cache_retention)
        && !js_truthy(&compat.supports_explicit_prompt_cache_mode)
    {
        Some("24h")
    } else {
        None
    }
}

/// `getPromptCacheOptions(compat, cacheRetention)`.
pub fn get_prompt_cache_options(compat: &ResponsesCompat, cache_retention: &str) -> Option<Value> {
    if !js_truthy(&compat.supports_explicit_prompt_cache_mode) {
        return None;
    }
    if cache_retention == "none" {
        return Some(json!({ "mode": "explicit" }));
    }
    if cache_retention == "long" && js_truthy(&compat.supports_long_cache_retention) {
        return Some(json!({ "ttl": "30m" }));
    }
    None
}

// ─── createClient (openai-responses.ts:294-337) ──────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn create_client(
    model: &Model,
    context_messages: &[Message],
    api_key: &Value,
    options_headers: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    session_id: Option<&str>,
    runtime: &RuntimeInfo,
) -> Value {
    let compat = get_compat(model);
    // { ...getIdentityHeaders(model, identity), ...model.headers }
    let mut headers: Map<String, Value> = Map::new();
    for (key, value) in get_identity_headers(&model.provider, &model.base_url, identity, runtime) {
        headers.insert(key, Value::String(value));
    }
    if let Some(model_headers) = &model.headers {
        for (key, value) in model_headers {
            headers.insert(key.clone(), value.clone());
        }
    }
    if model.provider == "github-copilot" {
        let has_images = has_copilot_vision_input(context_messages);
        for (key, value) in build_copilot_dynamic_headers(context_messages, has_images) {
            headers.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    if let Some(session_id) = session_id {
        if !session_id.is_empty() {
            if compat.session_affinity_format == "openrouter" {
                headers.insert("x-session-id".to_string(), json!(session_id));
            } else {
                if compat.session_affinity_format == "openai" {
                    headers.insert("session_id".to_string(), json!(session_id));
                }
                headers.insert("x-client-request-id".to_string(), json!(session_id));
            }
        }
    }
    if let Some(options_headers) = options_headers {
        for (key, value) in options_headers {
            headers.insert(key.clone(), value.clone());
        }
    }
    let mut config = Map::new();
    if !api_key.is_null() {
        config.insert("apiKey".to_string(), api_key.clone());
    }
    config.insert("baseURL".to_string(), Value::String(model.base_url.clone()));
    config.insert("dangerouslyAllowBrowser".to_string(), Value::Bool(true));
    config.insert("defaultHeaders".to_string(), Value::Object(headers));
    Value::Object(config)
}

// ─── buildParams (openai-responses.ts:339-423) ───────────────────────────────

/// `buildParams(model, context, options, compat, grammarToolInputProperties,
/// configurationUpdateEffort)`.
#[allow(clippy::too_many_arguments)]
pub fn build_params(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    compat: &ResponsesCompat,
    grammar_tool_input_properties: &[(String, String)],
    configuration_update_effort: Option<&str>,
    now: f64,
) -> Result<Value, String> {
    let support = get_responses_tool_support(
        Some(&compat.supports_mid_convo_system_messages),
        Some(&compat.supports_additional_tools),
        Some(&compat.supports_tool_search),
    );
    let transcript_tools = resolve_transcript_tools(context_messages, support);
    let messages = convert_responses_messages(
        model,
        context_messages,
        &OPENAI_TOOL_CALL_PROVIDERS.iter().map(|s| s.to_string()).collect(),
        Some(&ConvertResponsesMessagesOptions {
            grammar_tool_input_properties: Some(grammar_tool_input_properties.to_vec()),
            supports_mid_convo_system_messages: Some(compat.supports_mid_convo_system_messages.clone()),
            supports_additional_tools: Some(compat.supports_additional_tools.clone()),
            supports_tool_search: Some(compat.supports_tool_search.clone()),
            tool_options: Some(ConvertResponsesToolsOptions {
                strict: None,
                supports_strict_mode: Some(compat.supports_strict_mode.clone()),
                supports_openai_grammar_tools: Some(compat.supports_openai_grammar_tools.clone()),
                tool_search_result: None,
            }),
            configuration_update_effort: configuration_update_effort.map(str::to_string),
            include_system_prompt: None,
        }),
        now,
    )?;

    let get = |key: &str| options.and_then(|o| o.get(key));
    let cache_retention = resolve_cache_retention(get("cacheRetention").and_then(Value::as_str), get("env").and_then(Value::as_object));
    // Sign in with ChatGPT rejects these request fields.
    let omit_unsupported_fields = is_chat_gpt_sign_in(model, get("apiKey").and_then(Value::as_str));

    let mut params: Map<String, Value> = Map::new();
    params.insert("model".to_string(), json!(model.id));
    params.insert("input".to_string(), Value::Array(messages));
    params.insert("stream".to_string(), json!(true));
    // prompt_cache_key: cacheRetention === "none" ? undefined : clamp(sessionId)
    if cache_retention != "none" {
        if let Some(clamped) = clamp_openai_prompt_cache_key(get("sessionId").and_then(Value::as_str)) {
            params.insert("prompt_cache_key".to_string(), json!(clamped));
        }
    }
    if !omit_unsupported_fields {
        if let Some(retention) = get_prompt_cache_retention(compat, &cache_retention) {
            params.insert("prompt_cache_retention".to_string(), json!(retention));
        }
        if let Some(options_value) = get_prompt_cache_options(compat, &cache_retention) {
            params.insert("prompt_cache_options".to_string(), options_value);
        }
    }
    params.insert("store".to_string(), json!(false));

    if get("maxTokens").map(js_truthy).unwrap_or(false)
        && js_truthy(&compat.supports_max_output_tokens)
        && !omit_unsupported_fields
    {
        let raw = get("maxTokens").cloned().unwrap_or(Value::Null);
        let value = match &raw {
            Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            Value::Null => 0.0,
            other => JsNum::from_value(other).to_number(),
        };
        let max_output_tokens = if value.is_nan() {
            f64::NAN
        } else {
            value.max(OPENAI_RESPONSES_MIN_OUTPUT_TOKENS)
        };
        params.insert("max_output_tokens".to_string(), json!(max_output_tokens));
    }
    if let Some(temperature) = get("temperature") {
        if !omit_unsupported_fields {
            params.insert("temperature".to_string(), temperature.clone());
        }
    }
    if let Some(service_tier) = get("serviceTier") {
        params.insert("service_tier".to_string(), service_tier.clone());
    }

    if !transcript_tools.request_tools.is_empty() {
        let tools: Vec<crate::types::Tool> = serde_json::from_value(Value::Array(transcript_tools.request_tools.clone()))
            .map_err(|e| format!("invalid transcript tools: {e}"))?;
        let converted = convert_responses_tools(
            &tools,
            Some(&ConvertResponsesToolsOptions {
                strict: None,
                supports_strict_mode: Some(compat.supports_strict_mode.clone()),
                supports_openai_grammar_tools: Some(compat.supports_openai_grammar_tools.clone()),
                tool_search_result: None,
            }),
        )?;
        params.insert("tools".to_string(), Value::Array(converted));
    }

    if let Some(tool_choice) = get("toolChoice") {
        params.insert("tool_choice".to_string(), tool_choice.clone());
    }

    // reasoningEffort = options?.reasoningEffort ?? (options?.reasoningSummary ? "medium" : undefined)
    let reasoning_effort: Option<String> = match get("reasoningEffort") {
        None | Some(Value::Null) => match get("reasoningSummary") {
            Some(v) if js_truthy(v) => Some("medium".to_string()),
            _ => None,
        },
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(js_value_to_string(other)),
    };
    if model.reasoning {
        if reasoning_effort.as_ref().map(|s| !s.is_empty()).unwrap_or(false) {
            let effort_name = reasoning_effort.clone().unwrap();
            // requestedEffort = options?.reasoningEffort
            //   ? (thinkingLevelMap?.[effort] ?? effort) : reasoningEffort
            let requested_effort = match get("reasoningEffort") {
                None | Some(Value::Null) => effort_name.clone(),
                _ => match model.thinking_level_map.as_ref().and_then(|m| m.get(&effort_name)) {
                    None | Some(Value::Null) => effort_name.clone(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => js_value_to_string(other),
                },
            };
            let effort = match configuration_update_effort {
                None => requested_effort,
                Some(_) => CONFIGURATION_UPDATE_REQUEST_EFFORT.to_string(),
            };
            params.insert(
                "reasoning".to_string(),
                json!({
                    "effort": effort,
                    "summary": match get("reasoningSummary") {
                        Some(v) if js_truthy(v) => v.clone(),
                        _ => json!("auto"),
                    },
                }),
            );
            params.insert("include".to_string(), json!(["reasoning.encrypted_content"]));
        } else if model.provider != "github-copilot"
            && model
                .thinking_level_map
                .as_ref()
                .and_then(|m| m.get("off"))
                .map(|v| !v.is_null())
                .unwrap_or(true)
        {
            let effort = match model.thinking_level_map.as_ref().and_then(|m| m.get("off")) {
                Some(Value::String(s)) => s.clone(),
                Some(other) => js_value_to_string(other),
                None => "none".to_string(),
            };
            params.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        if model.provider == "xai" {
            params.insert("include".to_string(), json!(["reasoning.encrypted_content"]));
        }
    }

    // Last so model and request sampling parameters override named fields.
    let level_for_sampling = match &reasoning_effort {
        Some(name) => match crate::types::ModelThinkingLevel::from_name(name) {
            Some(level) => level,
            None => {
                let supported = crate::models::get_supported_thinking_levels(model);
                supported.first().copied().unwrap_or(crate::types::ModelThinkingLevel::Off)
            }
        },
        None => crate::types::ModelThinkingLevel::Off,
    };
    if let Some(sampling_params) =
        resolve_sampling_params(model, level_for_sampling, get("samplingParams").and_then(Value::as_object))
    {
        for (key, value) in sampling_params {
            params.insert(key, value);
        }
    }

    Ok(Value::Object(params))
}

// ─── Service tier (openai-responses.ts:425-453) ──────────────────────────────

/// `getServiceTierCostMultiplier(model.id, serviceTier)`.
pub fn get_service_tier_cost_multiplier(model_id: &str, service_tier: Option<&str>) -> f64 {
    match service_tier {
        Some("flex") => 0.5,
        Some("priority") | Some("fast") => {
            if model_id == "gpt-5.5" {
                2.5
            } else {
                2.0
            }
        }
        _ => 1.0,
    }
}

pub fn apply_service_tier_pricing(usage: &mut Value, service_tier: Option<&Value>, model: &Model) {
    let tier = service_tier.and_then(Value::as_str);
    let multiplier = get_service_tier_cost_multiplier(&model.id, tier);
    if multiplier == 1.0 {
        return;
    }
    if let Some(cost) = usage.get_mut("cost").and_then(Value::as_object_mut) {
        let mut multiplied = [f64::NAN; 4];
        for (slot, key) in multiplied.iter_mut().zip(["input", "output", "cacheRead", "cacheWrite"]) {
            *slot = match cost.get(key) {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN) * multiplier,
                Some(Value::Null) => 0.0,
                Some(other) => JsNum::from_value(other).to_number() * multiplier,
                None => f64::NAN,
            };
            cost.insert(key.to_string(), crate::error_body::js_num_to_value(*slot));
        }
        let total = multiplied.iter().fold(0.0, |acc, v| acc + v);
        cost.insert("total".to_string(), crate::error_body::js_num_to_value(total));
    }
}

pub trait OpenAiResponsesHttp {
    /// `client.responses.create(params, requestOptions).withResponse()`.
    fn responses_create_with_response(
        &self,
        params: &Value,
        request_options: &Value,
    ) -> Result<OpenAiStreamResponse, OpenAiApiError>;
}

pub(crate) fn retry_provider_request(
    transport: &dyn OpenAiResponsesHttp,
    params: &Value,
    request_options: &Value,
    options: Option<&Value>,
) -> Result<OpenAiStreamResponse, StreamError> {
    let max_retries = match options.and_then(|o| o.get("maxRetries")) {
        None | Some(Value::Null) => 0.0,
        Some(v) => JsNum::from_value(v).to_number(),
    };
    let max_retry_delay_ms = options
        .and_then(|o| o.get("maxRetryDelayMs"))
        .filter(|v| !v.is_null())
        .map(|v| JsNum::from_value(v).to_number());
    let mut retries_remaining = max_retries;
    loop {
        match transport.responses_create_with_response(params, request_options) {
            Ok(response) => return Ok(response),
            Err(error) => {
                if retries_remaining <= 0.0 {
                    return Err(StreamError::Api(error));
                }
                if !crate::openai_completions::is_retryable_provider_error(&error) {
                    return Err(StreamError::Api(error));
                }
                let retry_index = max_retries - retries_remaining;
                retries_remaining -= 1.0;
                match crate::openai_completions::get_retry_delay_ms(&error, retry_index, max_retry_delay_ms) {
                    Err(throw) => return Err(StreamError::Message(throw)),
                    Ok(_delay_ms) => {
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ResponsesApiStreamResult {
    pub events: Vec<Value>,
    pub client_config: Option<Value>,
}

pub fn stream(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn OpenAiResponsesHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> ResponsesApiStreamResult {
    let mut es = AssistantMessageEventStream::new(clock_ms, 0.0);

    let compat = get_compat(model);
    let normalized_context =
        resolve_transcript(context_messages, js_truthy(&compat.supports_mid_convo_system_messages));
    let configuration_update_effort = get_configuration_update_effort(model, options, &compat);

    let mut output = json!({
        "role": "assistant",
        "content": [],
        "api": model.api,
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
    // ...(configurationUpdateEffort === undefined ? {} : { providerThinkingLevel })
    if let Some(effort) = &configuration_update_effort {
        output
            .as_object_mut()
            .unwrap()
            .insert("providerThinkingLevel".to_string(), json!(effort));
    }

    let mut sched = EventScheduler::new();
    sched.schedule_generator(0);
    let mut tail_tick: i64 = 0;

    // ── try ──
    let mut client_config_slot: Option<Value> = None;
    let mut run_inner = || -> Result<(), StreamError> {
        let get = |key: &str| options.and_then(|o| o.get(key));
        let api_key = get_client_api_key(
            &model.provider,
            get("apiKey").and_then(Value::as_str),
            get("headers").and_then(Value::as_object),
        )
        .map_err(StreamError::Message)?;
        let cache_retention = resolve_cache_retention(get("cacheRetention").and_then(Value::as_str), get("env").and_then(Value::as_object));
        let cache_session_id = if cache_retention == "none" { None } else { get("sessionId").and_then(Value::as_str) };
        let declared_tools = get_declared_tools(&normalized_context);
        let grammar_tool_input_properties = create_grammar_tool_input_properties(
            Some(&declared_tools),
            js_truthy(&compat.supports_openai_grammar_tools),
        )
        .map_err(StreamError::Message)?;
        let identity_opt = get("identity").and_then(crate::identity::identity_from_value);
        let client_config = create_client(
            model,
            &normalized_context,
            &Value::String(api_key.clone()),
            get("headers").and_then(Value::as_object),
            identity_opt.as_ref(),
            cache_session_id,
            runtime,
        );
        client_config_slot = Some(client_config.clone());
        let params = build_params(
            model,
            &normalized_context,
            options,
            &compat,
            &grammar_tool_input_properties,
            configuration_update_effort.as_deref(),
            clock_ms,
        )
        .map_err(StreamError::Message)?;

        let mut request_options = Map::new();
        if let Some(timeout) = get("timeoutMs") {
            request_options.insert("timeout".to_string(), timeout.clone());
        }
        request_options.insert("maxRetries".to_string(), json!(0));

        let response = retry_provider_request(
            transport,
            &params,
            &Value::Object(request_options.clone()),
            options,
        )?;

        sched.advance(3, &output, &mut es);
        sched.push(PendingEv::Start, 3);

        let stream_options = ResponsesStreamOptions {
            service_tier: get("serviceTier").cloned().filter(|v| !v.is_null()),
            grammar_tool_input_properties: grammar_tool_input_properties.clone(),
            resolve_service_tier: None,
            apply_service_tier_pricing: {
                let model_owned = model.clone();
                Some(Arc::new(move |usage: &mut Value, tier: Option<&Value>| {
                    apply_service_tier_pricing(usage, tier, &model_owned);
                }))
            },
        };
        let loop_result =
            run_responses_events(PumpEvents::Ready(&response.chunks), &mut output, &mut es, model, Some(&stream_options), &mut sched, 6, 3, None)
                .map_err(StreamError::Message);
        tail_tick = 3 + 3 * response.chunks.len() as i64 + 1;
        loop_result?;

        if output.get("stopReason").and_then(Value::as_str) == Some("pending") {
            return Err(StreamError::Message(
                "OpenAI Responses stream ended without a stop reason".to_string(),
            ));
        }
        let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("");
        if stop_reason == "aborted" || stop_reason == "error" {
            return Err(StreamError::Message(
                output
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "An unknown error occurred".to_string()),
            ));
        }

        sched.push(PendingEv::Done { reason: stop_reason.to_string() }, tail_tick);
        Ok(())
    };

    match run_inner() {
        Ok(()) => {}
        Err(error) => {
            // catch: stopReason error + formatProviderError + ChatGPT hints.
            output.as_object_mut().unwrap().insert("stopReason".to_string(), json!("error"));
            let prefix = format!(
                "{} API error",
                if model.provider == "openai" { "OpenAI" } else { &model.provider }
            );
            let norm = match &error {
                StreamError::Message(message) => {
                    normalize_provider_error(&crate::error_body::SdkError::from_descriptor(&json!({
                        "message": message,
                    })))
                }
                StreamError::Api(api_error) => normalize_provider_error(&api_error.to_sdk_error()),
            };
            let mut error_message = format_provider_error(&norm, Some(&prefix));
            if error_message.contains("subscription_sharing_usage_limit_exceeded") {
                error_message = format!("{error_message}\nCheck your ChatGPT usage: {CHATGPT_USAGE_URL}");
            } else if error_message.contains("subscription_sharing_workplace_individual_usage_limit_exceeded") {
                error_message = format!("{error_message}\n{CHATGPT_WORKSPACE_LIMIT_HINT}");
            }
            output
                .as_object_mut()
                .unwrap()
                .insert("errorMessage".to_string(), json!(error_message));
            let reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("").to_string();
            sched.push(PendingEv::Error { reason }, tail_tick);
        }
    }
    sched.finish(&output, &mut es);
    es.end(None);
    ResponsesApiStreamResult { events: es.drain(), client_config: client_config_slot }
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn OpenAiResponsesHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<ResponsesApiStreamResult, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    get_client_api_key(
        &model.provider,
        get("apiKey").and_then(Value::as_str),
        get("headers").and_then(Value::as_object),
    )?;
    let mut base: Map<String, Value> =
        build_base_options(model, context_messages, options, get("apiKey").and_then(Value::as_str))?
            .as_object()
            .cloned()
            .unwrap_or_default();
    if let Some(tool_choice) = get("toolChoice") {
        base.insert("toolChoice".to_string(), tool_choice.clone());
    }
    // clampedReasoning = options?.reasoning ? clampThinkingLevel(model, options.reasoning) : undefined
    let clamped_reasoning: Option<crate::types::ModelThinkingLevel> = match get("reasoning") {
        Some(v) if js_truthy(v) => {
            let name = match v {
                Value::String(s) => s.clone(),
                other => js_value_to_string(other),
            };
            Some(match crate::types::ModelThinkingLevel::from_name(&name) {
                Some(level) => crate::models::clamp_thinking_level(model, level),
                None => {
                    // clampThinkingLevel: indexOf -1 → available[0] ?? "off".
                    let supported = crate::models::get_supported_thinking_levels(model);
                    supported.first().copied().unwrap_or(crate::types::ModelThinkingLevel::Off)
                }
            })
        }
        _ => None,
    };
    let reasoning_effort = match clamped_reasoning {
        Some(crate::types::ModelThinkingLevel::Off) => None,
        Some(level) => Some(level.as_str().to_string()),
        None => None,
    };
    if let Some(effort) = &reasoning_effort {
        base.insert("reasoningEffort".to_string(), json!(effort));
    }
    Ok(stream(model, context_messages, Some(&Value::Object(base)), transport, clock_ms, runtime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn retry_provider_request_max_retries_coercion() {
        struct MockHttp(Cell<usize>);
        impl OpenAiResponsesHttp for MockHttp {
            fn responses_create_with_response(
                &self,
                _params: &Value,
                _request_options: &Value,
            ) -> Result<OpenAiStreamResponse, OpenAiApiError> {
                let n = self.0.get();
                self.0.set(n + 1);
                if n == 0 {
                    Err(OpenAiApiError {
                        status: Some(429.0),
                        headers: Vec::new(),
                        error: None,
                        message: "rl".to_string(),
                    })
                } else {
                    Ok(OpenAiStreamResponse { status: 200, chunks: Vec::new() })
                }
            }
        }
        for val in [json!("1"), json!(true)] {
            let http = MockHttp(Cell::new(0));
            let opts = json!({ "maxRetries": val });
            assert!(retry_provider_request(&http, &json!({}), &json!({}), Some(&opts)).is_ok());
            assert_eq!(http.0.get(), 2);
        }
        for val in [json!("0"), json!(false), json!(null)] {
            let http = MockHttp(Cell::new(0));
            let opts = json!({ "maxRetries": val });
            assert!(retry_provider_request(&http, &json!({}), &json!({}), Some(&opts)).is_err());
            assert_eq!(http.0.get(), 1);
        }
    }
}
