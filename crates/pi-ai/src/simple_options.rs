use serde_json::{Map, Value};

use crate::types::Message;

use crate::models::clamp_thinking_level;
use crate::types::{Model, ModelThinkingLevel, ThinkingLevel};

const CONTEXT_SAFETY_TOKENS: f64 = 4096.0;
const MIN_MAX_TOKENS: f64 = 1.0;

/// `clampMaxTokensToContext` (simple-options.ts:18-22).
pub fn clamp_max_tokens_to_context(model: &Model, context_tokens: f64, max_tokens: f64) -> f64 {
    if model.context_window <= 0.0 {
        return MIN_MAX_TOKENS.max(max_tokens);
    }
    let available = model.context_window - context_tokens - CONTEXT_SAFETY_TOKENS;
    max_tokens.min(MIN_MAX_TOKENS.max(available))
}

pub fn resolve_sampling_params(
    model: &Model,
    thinking_level: ModelThinkingLevel,
    request_params: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let effective = clamp_thinking_level(model, thinking_level);
    let thinking_level_params: Option<&Map<String, Value>> = model
        .sampling_params_by_thinking_level
        .as_ref()
        .and_then(|m| m.get(effective.as_str()))
        .and_then(Value::as_object);
    let has_any = model.sampling_params.is_some()
        || thinking_level_params.is_some()
        || request_params.is_some();
    if !has_any {
        return None;
    }
    let mut merged = Map::new();
    for layer in [model.sampling_params.as_ref(), thinking_level_params, request_params] {
        if let Some(layer) = layer {
            for (key, value) in layer {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Some(merged)
}

/// `MIN_ANSWER_TOKENS` (simple-options.ts:69).
pub const MIN_ANSWER_TOKENS: f64 = 1024.0;

/// `DEFAULT_THINKING_BUDGETS` (simple-options.ts:71-76).
pub const DEFAULT_THINKING_BUDGETS: &[(&str, f64)] = &[
    ("minimal", 1024.0),
    ("low", 2048.0),
    ("medium", 8192.0),
    ("high", 16384.0),
];

/// `clampReasoning` — xhigh/max → "high" (simple-options.ts:78-80).
pub fn clamp_reasoning(effort: Option<ThinkingLevel>) -> Option<ThinkingLevel> {
    match effort {
        Some(ThinkingLevel::Xhigh) | Some(ThinkingLevel::Max) => Some(ThinkingLevel::High),
        other => other,
    }
}

pub fn thinking_budget_for_level(reasoning_level: ThinkingLevel, custom_budgets: Option<&Map<String, Value>>) -> f64 {
    let level = clamp_reasoning(Some(reasoning_level)).unwrap_or(reasoning_level);
    let name = level.as_str();
    let default = DEFAULT_THINKING_BUDGETS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| *value);
    match custom_budgets.and_then(|m| m.get(name)).and_then(Value::as_f64) {
        Some(value) => value,
        None => default.unwrap_or(0.0),
    }
}

pub fn clamp_thinking_budget_to_answer_room(thinking_budget: f64, ceiling: f64) -> f64 {
    thinking_budget.min((ceiling - MIN_ANSWER_TOKENS).max(0.0))
}

pub fn adjust_max_tokens_for_thinking(
    base_max_tokens: Option<f64>,
    model_max_tokens: f64,
    reasoning_level: ThinkingLevel,
    custom_budgets: Option<&Map<String, Value>>,
) -> (f64, f64) {
    let mut thinking_budget = thinking_budget_for_level(reasoning_level, custom_budgets);
    let max_tokens = match base_max_tokens {
        None => model_max_tokens,
        Some(base) => (base + thinking_budget).min(model_max_tokens),
    };

    if max_tokens <= thinking_budget {
        thinking_budget = clamp_thinking_budget_to_answer_room(thinking_budget, max_tokens);
    }

    (max_tokens, thinking_budget)
}

pub fn build_base_options(model: &Model, messages: &[Message], options: Option<&Value>, api_key: Option<&str>) -> Result<Value, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let reasoning = match get("reasoning") {
        None | Some(Value::Null) => "off".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => crate::jssemantics::js_value_to_string(other),
    };
    let level = match ModelThinkingLevel::from_name(&reasoning) {
        Some(level) => level,
        None => {
            // indexOf -1 → availableLevels[0] ?? "off" (clampThinkingLevel).
            let supported = crate::models::get_supported_thinking_levels(model);
            supported.first().copied().unwrap_or(ModelThinkingLevel::Off)
        }
    };
    let sampling_params = resolve_sampling_params(model, level, get("samplingParams").and_then(Value::as_object));
    let max_tokens_raw = get("maxTokens").filter(|v| !v.is_null());
    let max_tokens = match max_tokens_raw {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => model.max_tokens,
    };
    let context_tokens = crate::estimate::estimate_context_tokens(messages)?.tokens;
    let max_tokens = clamp_max_tokens_to_context(model, context_tokens, max_tokens);
    let mut out = Map::new();
    if let Some(temperature) = get("temperature") {
        out.insert("temperature".to_string(), temperature.clone());
    }
    if let Some(sampling_params) = sampling_params {
        out.insert("samplingParams".to_string(), Value::Object(sampling_params));
    }
    out.insert("maxTokens".to_string(), Value::from(max_tokens));
    let resolved_api_key = api_key
        .filter(|k| !k.is_empty())
        .or_else(|| get("apiKey").and_then(Value::as_str).filter(|k| !k.is_empty()));
    if let Some(api_key) = resolved_api_key {
        out.insert("apiKey".to_string(), Value::from(api_key));
    }
    if let Some(cache_retention) = get("cacheRetention") {
        out.insert("cacheRetention".to_string(), cache_retention.clone());
    }
    if let Some(session_id) = get("sessionId") {
        out.insert("sessionId".to_string(), session_id.clone());
    }
    if let Some(headers) = get("headers") {
        out.insert("headers".to_string(), headers.clone());
    }
    if let Some(identity) = get("identity") {
        out.insert("identity".to_string(), identity.clone());
    }
    if let Some(timeout_ms) = get("timeoutMs") {
        out.insert("timeoutMs".to_string(), timeout_ms.clone());
    }
    if let Some(transport) = get("transport") {
        out.insert("transport".to_string(), transport.clone());
    }
    if let Some(ws_timeout) = get("websocketConnectTimeoutMs") {
        out.insert("websocketConnectTimeoutMs".to_string(), ws_timeout.clone());
    }
    if let Some(max_retries) = get("maxRetries") {
        out.insert("maxRetries".to_string(), max_retries.clone());
    }
    if let Some(max_retry_delay_ms) = get("maxRetryDelayMs") {
        out.insert("maxRetryDelayMs".to_string(), max_retry_delay_ms.clone());
    }
    if let Some(metadata) = get("metadata") {
        out.insert("metadata".to_string(), metadata.clone());
    }
    if let Some(env) = get("env") {
        out.insert("env".to_string(), env.clone());
    }
    Ok(Value::Object(out))
}
