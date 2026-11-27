use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::constrained_sampling::create_grammar_tool_input_properties;
use crate::error_body::{format_provider_error, normalize_provider_error};
use crate::event_stream::AssistantMessageEventStream;
use crate::identity::{get_identity_headers, RuntimeInfo};
use crate::jssemantics::{js_number_to_string, js_string_to_number, js_trim, js_truthy, js_value_to_string};
use crate::openai_completions::{js_max_with_zero, template_value, EventScheduler, JsNum, PendingEv, StreamError};
use crate::openai_prompt_cache::clamp_openai_prompt_cache_key_value;
use crate::openai_responses_shared::{
    convert_responses_messages, convert_responses_tools, get_responses_tool_support, run_responses_events,
    ConvertResponsesMessagesOptions, ConvertResponsesToolsOptions, PumpEvents, ResponsesStreamOptions,
};
use crate::simple_options::build_base_options;
use crate::transcript::{get_declared_tools, get_initial_system_message, resolve_transcript, resolve_transcript_tools};
use crate::types::{Message, Model};

pub const DEFAULT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";
pub const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
pub const DEFAULT_MAX_RETRIES: f64 = 0.0;
pub const BASE_DELAY_MS: f64 = 1000.0;
pub const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;
pub const DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS: f64 = 15_000.0;
pub const REQUEST_COMPRESSION_ZSTD_LEVEL: f64 = 3.0;
pub const CODEX_TOOL_CALL_PROVIDERS: &[&str] = &["openai", "openai-codex", "opencode"];
pub const WEBSOCKET_MESSAGE_TOO_BIG_CLOSE_CODE: f64 = 1009.0;
pub const WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE: &str = "websocket_connection_limit_reached";
pub const PREVIOUS_RESPONSE_NOT_FOUND_CODE: &str = "previous_response_not_found";
pub const OPENAI_BETA_RESPONSES_WEBSOCKETS: &str = "responses_websockets=2026-02-06";

/// `CODEX_RESPONSE_STATUSES` (set string).
pub const CODEX_RESPONSE_STATUSES: &[&str] =
    &["completed", "incomplete", "failed", "cancelled", "queued", "in_progress"];

// ─── assertSuccessfulOutput (openai-codex-responses.ts:114-121) ──────────────

pub fn assert_successful_output(output: &Value) -> Result<(), String> {
    if output.get("stopReason").and_then(Value::as_str) == Some("pending") {
        return Err("Codex stream ended without a stop reason".to_string());
    }
    let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("");
    if stop_reason == "error" || stop_reason == "aborted" {
        return Err(output
            .get("errorMessage")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "An unknown error occurred".to_string()));
    }
    Ok(())
}

// ─── Retry helpers (openai-codex-responses.ts:127-202) ───────────────────────

fn regex_i_test(haystack: &str, alternatives: &[(&str, Option<&str>)]) -> bool {
    let hay: Vec<char> = haystack.chars().map(|c| c.to_ascii_lowercase()).collect();
    for (head, tail_opt) in alternatives {
        let head: Vec<char> = head.chars().map(|c| c.to_ascii_lowercase()).collect();
        let tail = tail_opt.map(|t| t.chars().map(|c| c.to_ascii_lowercase()).collect::<Vec<_>>());
        for start in 0..hay.len() {
            if hay[start..].starts_with(&head) {
                match &tail {
                    None => return true,
                    Some(tail) => {
                        let after = start + head.len();
                        if hay[after..].starts_with(tail) {
                            return true;
                        }
                        if after < hay.len() && hay[after + 1..].starts_with(tail) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

pub fn is_terminal_rate_limit_error(error_text: &str) -> bool {
    regex_i_test(
        error_text,
        &[
            ("GoUsageLimitError", None),
            ("FreeUsageLimitError", None),
            ("Monthly usage limit reached", None),
            ("available balance", None),
            ("insufficient_quota", None),
            ("out of budget", None),
            ("quota exceeded", None),
            ("billing", None),
        ],
    )
}

/// `isRetryableError(status, errorText)`.
pub fn is_retryable_error(status: f64, error_text: &str) -> bool {
    if status == 429.0 && is_terminal_rate_limit_error(error_text) {
        return false;
    }
    if status == 429.0 || status == 500.0 || status == 502.0 || status == 503.0 || status == 504.0 {
        return true;
    }
    regex_i_test(
        error_text,
        &[
            ("rate", Some("limit")), // rate.?limit
            ("overloaded", None),
            ("service", Some("unavailable")), // service.?unavailable
            ("upstream", Some("connect")),
            ("connection", Some("refused")),  // connection.?refused
        ],
    )
}

pub fn get_retry_after_delay_ms(headers: &[(String, String)], now_ms: f64) -> Option<f64> {
    let get = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    if let Some(retry_after_ms) = get("retry-after-ms") {
        let millis = js_string_to_number(&retry_after_ms);
        if millis.is_finite() {
            return Some(js_max_with_zero(millis).max(0.0));
        }
    }
    let retry_after = get("retry-after")?;
    if retry_after.is_empty() {
        return None;
    }
    let seconds = js_string_to_number(&retry_after);
    if seconds.is_finite() {
        return Some(js_max_with_zero(seconds * 1000.0).max(0.0));
    }
    let parsed = parse_http_date_ietf(&retry_after)?;
    Some(js_max_with_zero(parsed - now_ms).max(0.0))
}

fn parse_http_date_ietf(input: &str) -> Option<f64> {
    let s = crate::jssemantics::js_trim(input);
    let mut tokens = s.split_whitespace();
    let mut first = tokens.next()?;
    if first.ends_with(',') {
        first = tokens.next()?;
    }
    let day: u32 = {
        let t = first;
        if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse().ok()?
    };
    let month: u32 = {
        let t = tokens.next()?.to_ascii_lowercase();
        match t.as_str() {
            "jan" => 1, "feb" => 2, "mar" => 3, "apr" => 4, "may" => 5, "jun" => 6,
            "jul" => 7, "aug" => 8, "sep" => 9, "oct" => 10, "nov" => 11, "dec" => 12,
            _ => return None,
        }
    };
    let year: i64 = {
        let t = tokens.next()?;
        if !(t.len() == 2 || t.len() == 4) || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let raw: i64 = t.parse().ok()?;
        if t.len() == 2 {
            if raw < 50 { 2000 + raw } else { 1900 + raw }
        } else {
            raw
        }
    };
    let time = tokens.next()?;
    let mut time_parts = time.split(':');
    let hour: i64 = {
        let t = time_parts.next()?;
        if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse().ok()?
    };
    let minute: i64 = {
        let t = time_parts.next()?;
        if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse().ok()?
    };
    let second: i64 = match time_parts.next() {
        Some(t) => {
            if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            t.parse().ok()?
        }
        None => 0,
    };
    if time_parts.next().is_some() {
        return None;
    }
    if !(1..=31).contains(&day) || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    let zone = tokens.next()?;
    if tokens.next().is_some() {
        return None;
    }
    let offset_minutes: i64 = match zone.to_ascii_uppercase().as_str() {
        "GMT" | "UTC" | "Z" => 0,
        z => {
            let bytes = z.as_bytes();
            let (sign, rest) = match bytes.first() {
                Some(b'+') => (1i64, &z[1..]),
                Some(b'-') => (-1i64, &z[1..]),
                _ => return None,
            };
            if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let hh: i64 = rest[..2].parse().ok()?;
            let mm: i64 = rest[2..].parse().ok()?;
            sign * (hh * 60 + mm)
        }
    };
    let years = year - if month <= 2 { 1 } else { 0 };
    let era = if years >= 0 { years } else { years - 399 } / 400;
    let yoe = years - era * 400;
    let mp = (month + 9) % 12;
    let doy: i64 = (153 * mp as i64 + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let epoch_secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    Some(epoch_secs as f64 * 1000.0)
}

/// `validateRetryDelayMs(delayMs, options)` — RetryDelayExceededError.
pub fn validate_retry_delay_ms(delay_ms: f64, options: Option<&Value>) -> Result<f64, String> {
    let max_retry_delay_ms = match options.and_then(|o| o.get("maxRetryDelayMs")) {
        None | Some(Value::Null) => DEFAULT_MAX_RETRY_DELAY_MS,
        Some(v) => JsNum::from_value(v).to_number(),
    };
    if max_retry_delay_ms > 0.0 && delay_ms > max_retry_delay_ms {
        return Err(format!(
            "Server requested {}s retry delay (max: {}s)",
            js_number_to_string((delay_ms / 1000.0).ceil()),
            js_number_to_string((max_retry_delay_ms / 1000.0).ceil())
        ));
    }
    Ok(delay_ms)
}

pub fn normalize_timeout_ms(value: Option<&Value>) -> Result<Option<f64>, String> {
    let Some(v) = value else {
        return Ok(None);
    };
    let n = match v {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if !n.is_finite() || n < 0.0 {
        return Err(format!("Invalid timeoutMs: {}", template_value(v)));
    }
    Ok(Some(n.floor()))
}

// ─── Request compression (openai-codex-responses.ts:212-236) ─────────────────

pub fn compress_request_body_zstd(_body_json: &str, runtime: &RuntimeInfo) -> Option<()> {
    if runtime.node_zlib_zstd {
        Some(())
    } else {
        None
    }
}

#[derive(Default, Clone, Debug)]
pub struct WhatWgHeaders {
    entries: Vec<(String, String)>,
}

impl WhatWgHeaders {
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, Value)>) -> Result<Self, String> {
        let mut headers = WhatWgHeaders::default();
        for (name, value) in pairs {
            headers.set(&name, &value)?;
        }
        Ok(headers)
    }

    fn canonical_name(name: &str) -> Result<String, String> {
        let lower = name.to_ascii_lowercase();
        let valid = !lower.is_empty()
            && lower
                .bytes()
                .all(|b| matches!(b, b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z'));
        if valid {
            Ok(lower)
        } else {
            Err(format!("Invalid header name: '{name}'"))
        }
    }

    fn normalize_value(name: &str, value: &str) -> Result<String, String> {
        let trimmed = value.trim_matches(|c| matches!(c, '\t' | '\n' | '\r' | ' '));
        if trimmed.chars().any(|c| matches!(c, '\n' | '\r' | '\u{0000}') || (c as u32) > 0xFF) {
            return Err(format!("Header '{name}' has invalid value: '{trimmed}'"));
        }
        Ok(trimmed.to_string())
    }

    pub fn set(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let canonical = Self::canonical_name(name)?;
        let raw = js_value_to_string(value);
        let value = Self::normalize_value(name, &raw)?;
        match self.entries.iter_mut().find(|(k, _)| *k == canonical) {
            Some(entry) => entry.1 = value,
            None => {
                self.entries.push((canonical, value));
                self.entries.sort_by(|a, b| a.0.cmp(&b.0));
            }
        }
        Ok(())
    }

    pub fn set_str(&mut self, name: &str, value: &str) -> Result<(), String> {
        self.set(name, &Value::String(value.to_string()))
    }

    /// `headers.delete(name)` — case-insensitive.
    pub fn delete(&mut self, name: &str) {
        let Ok(name) = Self::canonical_name(name) else {
            return;
        };
        self.entries.retain(|(k, _)| *k != name);
    }

    /// `headers.get(name)` — case-insensitive.
    pub fn get(&self, name: &str) -> Option<String> {
        let name = Self::canonical_name(name).ok()?;
        self.entries.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone())
    }

    pub fn entries_sorted(&self) -> Vec<(String, String)> {
        self.entries.clone()
    }
}

// ─── URL resolvers (openai-codex-responses.ts:658-671) ───────────────────────

/// `resolveCodexUrl(baseUrl?)`.
pub fn resolve_codex_url(base_url: Option<&str>) -> String {
    let raw = match base_url {
        Some(b) if !js_trim(b).is_empty() => b.to_string(),
        _ => DEFAULT_CODEX_BASE_URL.to_string(),
    };
    // raw.replace(/\/+$/, "") — strip trailing slashes (regex /\/+$/).
    let normalized = raw.trim_end_matches('/');
    if normalized.ends_with("/codex/responses") {
        return normalized.to_string();
    }
    if normalized.ends_with("/codex") {
        return format!("{normalized}/responses");
    }
    format!("{normalized}/codex/responses")
}

pub fn resolve_codex_web_socket_url(base_url: Option<&str>) -> Result<String, String> {
    let url = resolve_codex_url(base_url);
    // subset mini-URL: scheme://host[:port]/path?query#fragment
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        "TypeError: Failed to parse URL (unsupported URL form)".to_string()
    })?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("TypeError: Failed to parse URL (unsupported scheme)".to_string());
    }
    let new_scheme = if scheme == "https" { "wss" } else { "ws" };
    let (authority, path_query) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let authority = authority.to_ascii_lowercase();
    let path_query = if path_query.is_empty() { "/" } else { path_query };
    Ok(format!("{new_scheme}://{authority}{path_query}"))
}

// ─── buildRequestBody (openai-codex-responses.ts:537-617) ────────────────────

#[allow(clippy::too_many_arguments)]
pub fn build_request_body(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    cache_session_id: Option<&Value>,
    grammar_tool_input_properties: &[(String, String)],
    now: f64,
) -> Result<Value, String> {
    let compat_flag = |key: &str, default: bool| {
        crate::openai_responses::ResponsesCompat::field(model, key, default)
    };
    let supports_strict_mode = compat_flag("supportsStrictMode", true);
    let supports_openai_grammar_tools = compat_flag("supportsOpenAIGrammarTools", false);
    let supports_additional_tools = compat_flag("supportsAdditionalTools", false);
    let supports_tool_search = compat_flag("supportsToolSearch", false);
    let transcript_tools = resolve_transcript_tools(
        context_messages,
        get_responses_tool_support(
            Some(&compat_flag("supportsMidConvoSystemMessages", false)),
            Some(&supports_additional_tools),
            Some(&supports_tool_search),
        ),
    );
    let messages = convert_responses_messages(
        model,
        context_messages,
        &CODEX_TOOL_CALL_PROVIDERS.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(json!(false)),
            grammar_tool_input_properties: Some(grammar_tool_input_properties.to_vec()),
            supports_mid_convo_system_messages: Some(compat_flag("supportsMidConvoSystemMessages", false)),
            supports_additional_tools: Some(supports_additional_tools),
            supports_tool_search: Some(supports_tool_search),
            tool_options: Some(ConvertResponsesToolsOptions {
                strict: Some(Value::Null),
                supports_strict_mode: Some(supports_strict_mode.clone()),
                supports_openai_grammar_tools: Some(supports_openai_grammar_tools.clone()),
                tool_search_result: None,
            }),
            configuration_update_effort: None,
        }),
        now,
    )?;

    let get = |key: &str| options.and_then(|o| o.get(key));
    let initial_system_message = get_initial_system_message(context_messages);
    let instructions = match &initial_system_message {
        Some(msg) => crate::text::get_system_message_text(msg),
        None => String::new(),
    };

    let mut body = Map::new();
    body.insert("model".to_string(), json!(model.id));
    body.insert("store".to_string(), json!(false));
    body.insert("stream".to_string(), json!(true));
    // instructions || "You are a helpful assistant." — falsy chain.
    body.insert(
        "instructions".to_string(),
        if instructions.is_empty() {
            json!("You are a helpful assistant.")
        } else {
            json!(instructions)
        },
    );
    body.insert("input".to_string(), Value::Array(messages));
    let verbosity = match get("textVerbosity") {
        Some(v) if js_truthy(v) => v.clone(),
        _ => json!("low"),
    };
    body.insert("text".to_string(), json!({ "verbosity": verbosity }));
    body.insert("include".to_string(), json!(["reasoning.encrypted_content"]));
    if let Some(session) = cache_session_id {
        body.insert("prompt_cache_key".to_string(), session.clone());
    }
    // tool_choice: options?.toolChoice ?? "auto" — nullish (null → "auto").
    body.insert(
        "tool_choice".to_string(),
        match get("toolChoice") {
            None | Some(Value::Null) => json!("auto"),
            Some(v) => v.clone(),
        },
    );
    body.insert("parallel_tool_calls".to_string(), json!(true));

    if let Some(temperature) = get("temperature") {
        body.insert("temperature".to_string(), temperature.clone());
    }
    if let Some(service_tier) = get("serviceTier") {
        body.insert("service_tier".to_string(), service_tier.clone());
    }

    if !transcript_tools.request_tools.is_empty() {
        let tools: Vec<crate::types::Tool> = serde_json::from_value(Value::Array(transcript_tools.request_tools.clone()))
            .map_err(|e| format!("invalid transcript tools: {e}"))?;
        let converted = convert_responses_tools(
            &tools,
            Some(&ConvertResponsesToolsOptions {
                strict: Some(Value::Null),
                supports_strict_mode: Some(supports_strict_mode),
                supports_openai_grammar_tools: Some(supports_openai_grammar_tools),
                tool_search_result: None,
            }),
        )?;
        body.insert("tools".to_string(), Value::Array(converted));
    }

    if let Some(reasoning_effort) = get("reasoningEffort") {
        // const effort = reasoningEffort === "none"
        //   ? (thinkingLevelMap?.off === undefined ? "none" : thinkingLevelMap.off)
        //   : (thinkingLevelMap?.[reasoningEffort] ?? reasoningEffort);
        let effort: Value = if reasoning_effort.as_str() == Some("none") {
            match model.thinking_level_map.as_ref().and_then(|m| m.get("off")) {
                None => json!("none"),
                Some(v) => v.clone(),
            }
        } else {
            let key = template_value(reasoning_effort);
            match model.thinking_level_map.as_ref().and_then(|m| m.get(&key)) {
                None | Some(Value::Null) => reasoning_effort.clone(), // ?? X
                Some(v) => v.clone(),
            }
        };
        // if (effort !== null) — strict.
        if !effort.is_null() {
            let summary = match get("reasoningSummary") {
                None | Some(Value::Null) => json!("auto"),
                Some(v) => v.clone(),
            };
            body.insert("reasoning".to_string(), json!({ "effort": effort, "summary": summary }));
        }
    } else if model.reasoning
        && model
            .thinking_level_map
            .as_ref()
            .and_then(|m| m.get("off"))
            .map(|v| !v.is_null())
            .unwrap_or(true)
    {
        let effort = match model.thinking_level_map.as_ref().and_then(|m| m.get("off")) {
            Some(v) if !v.is_null() => v.clone(),
            _ => json!("none"),
        };
        body.insert("reasoning".to_string(), json!({ "effort": effort }));
    }

    Ok(Value::Object(body))
}

// ─── Service tier (openai-codex-responses.ts:619-656) ────────────────────────

pub fn get_service_tier_cost_multiplier(model_id: &str, service_tier: Option<&str>) -> f64 {
    match service_tier {
        Some("flex") => 0.5,
        Some("priority") => {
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
                // null *= x → 0; absent → NaN → null.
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

/// `resolveCodexServiceTier(responseServiceTier, requestServiceTier)`.
pub fn resolve_codex_service_tier(response_service_tier: Option<&Value>, request_service_tier: Option<&Value>) -> Option<Value> {
    if response_service_tier.and_then(Value::as_str) == Some("default")
        && matches!(request_service_tier.and_then(Value::as_str), Some("flex") | Some("priority"))
    {
        return request_service_tier.cloned();
    }
    // responseServiceTier ?? requestServiceTier — nullish.
    match response_service_tier {
        None | Some(Value::Null) => request_service_tier.cloned(),
        Some(v) => Some(v.clone()),
    }
}

// ─── mapCodexEvents (openai-codex-responses.ts:760-810) — pre-pass ───────────

/// `normalizeCodexStatus(status)`.
pub fn normalize_codex_status(status: Option<&Value>) -> Option<Value> {
    let Some(s) = status else {
        return None; // typeof undefined !== "string"
    };
    match s.as_str() {
        Some(s) if CODEX_RESPONSE_STATUSES.contains(&s) => Some(json!(s)),
        _ => None,
    }
}

fn extract_codex_event_error(event: &Value) -> (Option<String>, Option<String>) {
    let nested = match event.get("error") {
        Some(v) if !v.is_null() && v.is_object() => Some(v),
        _ => None,
    };
    let code = match event.get("code") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => match nested.and_then(|n| n.get("code")) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        },
    };
    let message = match event.get("message") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => match nested.and_then(|n| n.get("message")) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        },
    };
    (code, message)
}

pub fn map_one_event(event: &Value, output: &mut Value) -> Result<Option<Value>, String> {
    if event.is_null() {
        return Err("null is not an object (evaluating 'event.type')".to_string());
    }
    let event_type = event.get("type").and_then(Value::as_str);
    let Some(event_type) = event_type else {
        return Ok(None); // !type → continue
    };
    if event_type == "error" {
        let (code, message) = extract_codex_event_error(event);
        // `Codex error: ${message || code || JSON.stringify(event)}` —
        // falsy chain; fallback = stringify well-formed (js_json_stringify).
        let detail = if message.as_ref().map(|m| !m.is_empty()).unwrap_or(false) {
            message.unwrap()
        } else if code.as_ref().map(|c| !c.is_empty()).unwrap_or(false) {
            code.unwrap()
        } else {
            js_json_stringify_of(event)
        };
        return Err(format!("Codex error: {detail}"));
    }
    if event_type == "response.failed" {
        // response?.error?.code / .message — optional chain.
        let error = event.get("response").and_then(|r| r.get("error"));
        let message = error.and_then(|e| e.get("message"));
        let code = error.and_then(|e| e.get("code"));
        let detail = match message {
            Some(v) if js_truthy(v) => template_value(v),
            _ => "Codex response failed".to_string(),
        };
        let _ = code;
        return Err(detail);
    }
    if matches!(event_type, "response.done" | "response.completed" | "response.incomplete") {
        let response = event.get("response");
        // typeof response?.end_turn === "boolean" → output.endTurn = …
        if let Some(Value::Bool(end_turn)) = response.and_then(|r| r.get("end_turn")) {
            output.as_object_mut().unwrap().insert("endTurn".to_string(), json!(end_turn));
        }
        let normalized_response = match response {
            Some(resp @ Value::Object(_)) => {
                let mut obj = resp.clone();
                match normalize_codex_status(resp.get("status")) {
                    Some(v) => obj["status"] = v,
                    None => {
                        if let Some(o) = obj.as_object_mut() {
                            o.remove("status");
                        }
                    }
                }
                obj
            }
            Some(other) => other.clone(), // null / primitive: spread primitive = primitive
            None => {
                let mut ev = Map::new();
                ev.insert("type".to_string(), json!("response.completed"));
                return Ok(Some(Value::Object(ev)));
            }
        };
        let mut out_event = event.clone();
        if let Some(obj) = out_event.as_object_mut() {
            obj.insert("type".to_string(), json!("response.completed"));
            obj.insert("response".to_string(), normalized_response);
        }
        return Ok(Some(out_event));
    }
    Ok(Some(event.clone()))
}

pub fn map_codex_events(events: &[Value], output: &mut Value) -> Result<Vec<Value>, String> {
    let mut mapped: Vec<Value> = Vec::new();
    for event in events {
        match map_one_event(event, output)? {
            None => continue,
            Some(mapped_event) => {
                let terminal = matches!(
                    event.get("type").and_then(Value::as_str),
                    Some("response.done") | Some("response.completed") | Some("response.incomplete")
                );
                mapped.push(mapped_event);
                if terminal {
                    return Ok(mapped);
                }
            }
        }
    }
    Ok(mapped)
}

/// JSON.stringify(event) — js_json_stringify (well-formed ES2019).
fn js_json_stringify_of(event: &Value) -> String {
    crate::utf16_json::js_json_stringify_utf16(event)
}

// ─── parseSSE (openai-codex-responses.ts:816-876) ────────────────────────────

pub(crate) fn jsc_json_parse_message(err: &serde_json::Error, source: &str) -> String {
    let display = err.to_string();
    let trimmed = js_trim(source);
    let awaits_value =
        trimmed.is_empty() || trimmed.ends_with(',') || trimmed.ends_with(':') || trimmed.ends_with('[');
    if display.contains("EOF while parsing a list") {
        if trimmed.ends_with('[') {
            "JSON Parse error: Unexpected EOF".to_string()
        } else {
            "JSON Parse error: Expected ']'".to_string()
        }
    } else if display.contains("EOF while parsing a string") {
        "JSON Parse error: Unterminated string".to_string()
    } else if display.contains("trailing characters") || display.contains("invalid number") {
        "JSON Parse error: Unable to parse JSON string".to_string()
    } else if display.contains("EOF while parsing a value") && awaits_value {
        "JSON Parse error: Unexpected EOF".to_string()
    } else {
        "SyntaxError: JSON Parse error".to_string()
    }
}

pub(crate) fn response_json_parse_message(err: &serde_json::Error) -> String {
    let display = err.to_string();
    if display.contains("EOF while parsing a value") && display.contains("column 0") {
        "Unexpected end of JSON input".to_string()
    } else {
        "Failed to parse JSON".to_string()
    }
}

pub fn parse_sse(body: &str) -> Vec<Result<Value, String>> {
    let mut buffer = body.to_string();
    // done → decoder.decode() flush + residual frame terminate.
    if !js_trim(&buffer).is_empty() {
        buffer.push_str("\n\n");
    }
    let mut events: Vec<Result<Value, String>> = Vec::new();
    while let Some(idx) = buffer.find("\n\n") {
        let chunk = buffer[..idx].to_string();
        buffer = buffer[idx + 2..].to_string();
        let data_lines: Vec<String> = chunk
            .split('\n')
            .filter(|l| l.starts_with("data:"))
            .map(|l| js_trim(&l[5..]).to_string())
            .collect();
        if !data_lines.is_empty() {
            let data = js_trim(&data_lines.join("\n")).to_string();
            if !data.is_empty() && data != "[DONE]" {
                match serde_json::from_str::<Value>(&data) {
                    Ok(event) => events.push(Ok(event)),
                    Err(e) => events.push(Err(format!(
                        "Invalid Codex SSE JSON: {}",
                        jsc_json_parse_message(&e, &data)
                    ))),
                }
            }
        }
    }
    events
}

// ─── parseErrorResponse (openai-codex-responses.ts:1613-1638) ────────────────

pub fn parse_error_response(raw: &str, status: f64, status_text: &str, now_ms: f64) -> (String, Option<String>) {
    let mut message = if !raw.is_empty() {
        raw.to_string()
    } else if !status_text.is_empty() {
        status_text.to_string()
    } else {
        "Request failed".to_string()
    };
    let mut friendly_message: Option<String> = None;
    let parsed: Option<Value> = serde_json::from_str(raw).ok();
    if let Some(parsed) = parsed {
        let err = if parsed.is_object() { parsed.get("error") } else { None };
        if let Some(err) = err {
            if !err.is_null() {
                let truthy_str = |v: Option<&Value>| -> Option<String> {
                    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
                };
                let code = truthy_str(err.get("code")).or_else(|| truthy_str(err.get("type"))).unwrap_or_default();
                let limit_hit = regex_i_test(
                    &code,
                    &[
                        ("usage_limit_reached", None),
                        ("usage_not_included", None),
                        ("rate_limit_exceeded", None),
                    ],
                ) || status == 429.0;
                if limit_hit {
                    // err.plan_type ? ` (${err.plan_type.toLowerCase()} plan)` : ""
                    let plan = match err.get("plan_type") {
                        Some(v) if js_truthy(v) => {
                            match v.as_str() {
                                Some(s) => format!(" ({} plan)", s.to_lowercase()),
                                None => {
                                    return (message, None);
                                }
                            }
                        }
                        _ => String::new(),
                    };
                    // resets_at ? Math.max(0, Math.round((resets_at*1000 - now)/60000)) : undefined
                    let mins = match err.get("resets_at") {
                        Some(v) if js_truthy(v) => {
                            let resets = JsNum::from_value(v).to_number();
                            let value = (resets * 1000.0 - now_ms) / 60000.0;
                            // Math.round JS = floor(x+0.5); Math.max(0, NaN) = NaN.
                            let rounded = if value.is_nan() { f64::NAN } else { (value + 0.5).floor() };
                            Some(js_max_with_zero(rounded))
                        }
                        _ => None,
                    };
                    let when = match mins {
                        Some(m) if !m.is_nan() => format!(" Try again in ~{} min.", js_number_to_string(m)),
                        Some(_) => " Try again in ~NaN min.".to_string(), // NaN !== undefined
                        None => String::new(),
                    };
                    // `.trim()` — JS trim.
                    friendly_message = Some(js_trim(&format!("You have hit your ChatGPT usage limit{plan}.{when}")).to_string());
                }
                message = truthy_str(err.get("message"))
                    .or(friendly_message.clone())
                    .unwrap_or(message);
            }
        }
    }
    (message, friendly_message)
}

// ─── extractAccountId (openai-codex-responses.ts:1644-1655) ──────────────────

pub(crate) fn atob_forgiving(input: &str) -> Result<String, ()> {
    let data: Vec<char> = input
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\u{0C}' | '\r' | ' '))
        .collect();
    let mut end = data.len();
    while end > 0 && data[end - 1] == '=' {
        end -= 1;
    }
    let core = &data[..end];
    if core.len() % 4 == 1 {
        return Err(());
    }
    let mut acc: u32 = 0;
    let mut acc_bits: u32 = 0;
    let mut out: Vec<u8> = Vec::new();
    for ch in core {
        let v = match ch {
            'A'..='Z' => *ch as u32 - 'A' as u32,
            'a'..='z' => *ch as u32 - 'a' as u32 + 26,
            '0'..='9' => *ch as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            _ => return Err(()),
        };
        acc = (acc << 6) | v;
        acc_bits += 6;
        if acc_bits >= 8 {
            acc_bits -= 8;
            out.push(((acc >> acc_bits) & 0xFF) as u8);
        }
    }
    Ok(out.iter().map(|b| char::from_u32(*b as u32).unwrap()).collect())
}

pub fn extract_account_id(token: &str) -> Result<Value, String> {
    let inner = || -> Result<Value, ()> {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(()); // "Invalid token"
        }
        let payload_text = atob_forgiving(parts[1])?;
        let payload: Value = serde_json::from_str(&payload_text).map_err(|_| ())?;
        let account = payload.get(JWT_CLAIM_PATH).and_then(|v| v.get("chatgpt_account_id"));
        match account {
            Some(v) if js_truthy(v) => Ok(v.clone()),
            _ => Err(()), // "No account ID in token"
        }
    };
    inner().map_err(|()| "Failed to extract accountId from token".to_string())
}

// ─── Headers builders (openai-codex-responses.ts:1657-1719) ──────────────────

/// `buildBaseCodexHeaders(defaultHeaders, initHeaders, additionalHeaders,
/// accountId, token)`.
pub fn build_base_codex_headers(
    default_headers: &[(String, String)],
    init_headers: Option<&Map<String, Value>>,
    additional_headers: Option<&Map<String, Value>>,
    account_id: &str,
    token: &str,
) -> Result<WhatWgHeaders, String> {
    let mut headers = WhatWgHeaders::default();
    for (name, value) in default_headers {
        headers.set_str(name, value)?;
    }
    if let Some(init) = init_headers {
        for (name, value) in init {
            headers.set(name, value)?;
        }
    }
    if let Some(additional) = additional_headers {
        for (name, value) in additional {
            if value.is_null() {
                headers.delete(name);
            } else {
                headers.set(name, value)?;
            }
        }
    }
    headers.set_str("Authorization", &format!("Bearer {token}"))?;
    headers.set_str("chatgpt-account-id", account_id)?;
    Ok(headers)
}

/// `buildSSEHeaders(identityHeaders, model.headers, options?.headers,
/// accountId, apiKey, codexSessionId?)`.
#[allow(clippy::too_many_arguments)]
pub fn build_sse_headers(
    default_headers: &[(String, String)],
    init_headers: Option<&Map<String, Value>>,
    additional_headers: Option<&Map<String, Value>>,
    account_id: &str,
    token: &str,
    session_id: Option<&Value>,
) -> Result<WhatWgHeaders, String> {
    let mut headers = build_base_codex_headers(default_headers, init_headers, additional_headers, account_id, token)?;
    headers.set_str("OpenAI-Beta", "responses=experimental")?;
    headers.set_str("accept", "text/event-stream")?;
    headers.set_str("content-type", "application/json")?;
    if let Some(session_id) = session_id {
        if js_truthy(session_id) {
            headers.set("session-id", session_id)?;
            headers.set("x-client-request-id", session_id)?;
        }
    }
    Ok(headers)
}

pub fn build_web_socket_headers(
    default_headers: &[(String, String)],
    init_headers: Option<&Map<String, Value>>,
    additional_headers: Option<&Map<String, Value>>,
    account_id: &str,
    token: &str,
    request_id: &Value,
) -> Result<WhatWgHeaders, String> {
    let mut headers = build_base_codex_headers(default_headers, init_headers, additional_headers, account_id, token)?;
    headers.delete("accept");
    headers.delete("content-type");
    headers.delete("OpenAI-Beta");
    headers.delete("openai-beta");
    headers.set_str("OpenAI-Beta", OPENAI_BETA_RESPONSES_WEBSOCKETS)?;
    headers.set("x-client-request-id", request_id)?;
    headers.set("session-id", request_id)?;
    Ok(headers)
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodexRequestBody {
    Text(String),
    CompressedZstd,
}

#[derive(Debug, Clone)]
pub struct CodexFetchInit {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: CodexRequestBody,
}

#[derive(Debug, Clone)]
pub struct CodexFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl CodexFetchResponse {
    /// `response.ok` — 200..=299.
    pub fn ok(&self) -> bool {
        (200..=299).contains(&self.status)
    }
}

#[derive(Debug, Clone)]
pub struct CodexFetchError {
    pub message: String,
}

/// Boundary I/O codex — `fetch(url, init)`.
pub trait CodexHttp {
    fn fetch(&self, init: &CodexFetchInit) -> Result<CodexFetchResponse, CodexFetchError>;
}

#[derive(Debug, Default)]
pub struct CodexStreamResult {
    pub events: Vec<Value>,
}

const CODEX_TICK_START: i64 = 3;
const CODEX_TICK_EVENT_BASE: i64 = 10;
const CODEX_TICK_STRIDE: i64 = 6;

pub fn stream(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn CodexHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> CodexStreamResult {
    let mut es = AssistantMessageEventStream::new(clock_ms, 0.0);
    let mid_convo = crate::openai_responses::ResponsesCompat::field(model, "supportsMidConvoSystemMessages", false);
    let normalized_context = resolve_transcript(context_messages, js_truthy(&mid_convo));

    let mut output = json!({
        "role": "assistant",
        "content": [],
        "api": "openai-codex-responses",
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

    let mut sched = EventScheduler::new();
    sched.schedule_generator(0);
    let mut tail_tick: i64 = CODEX_TICK_START + 1;
    let mut event_count: usize = 0;

    let mut run_inner = || -> Result<(), StreamError> {
        let get = |key: &str| options.and_then(|o| o.get(key));
        let api_key_value = get("apiKey").cloned().unwrap_or(Value::Null);
        if !js_truthy(&api_key_value) {
            return Err(StreamError::Message(format!("No API key for provider: {}", model.provider)));
        }
        let api_key = match &api_key_value {
            Value::String(s) => s.clone(),
            _ => {
                return Err(StreamError::Message(
                    "Failed to extract accountId from token".to_string(),
                ));
            }
        };
        let account_id = extract_account_id(&api_key).map_err(StreamError::Message)?;

        let grammar_tool_input_properties = create_grammar_tool_input_properties(
            Some(&get_declared_tools(&normalized_context)),
            js_truthy(&crate::openai_responses::ResponsesCompat::field(model, "supportsOpenAIGrammarTools", false)),
        )
        .map_err(StreamError::Message)?;

        let cache_retention_none = get("cacheRetention").and_then(Value::as_str) == Some("none");
        let cache_session_raw = if cache_retention_none { None } else { get("sessionId") };
        let codex_session_value: Option<Value> =
            clamp_openai_prompt_cache_key_value(cache_session_raw).map_err(StreamError::Message)?;

        let body = build_request_body(
            model,
            &normalized_context,
            options,
            codex_session_value.as_ref(),
            &grammar_tool_input_properties,
            clock_ms,
        )
        .map_err(StreamError::Message)?;

        let websocket_request_id = codex_session_value
            .clone()
            .filter(|v| js_truthy(v))
            .unwrap_or_else(|| json!(crate::uuid::uuid_v7()));

        // identityHeaders = { originator: "pi", ...getIdentityHeaders(...) }
        let identity_opt = get("identity").and_then(crate::identity::identity_from_value);
        let mut identity_headers: Vec<(String, String)> = vec![("originator".to_string(), "pi".to_string())];
        for (key, value) in get_identity_headers(&model.provider, &model.base_url, identity_opt.as_ref(), runtime) {
            identity_headers.push((key, value));
        }

        let options_headers = get("headers").and_then(Value::as_object);
        let account_id_str = js_value_to_string(&account_id);
        let mut sse_headers = build_sse_headers(
            &identity_headers,
            model.headers.as_ref(),
            options_headers,
            &account_id_str,
            &api_key,
            codex_session_value.as_ref(),
        )
        .map_err(StreamError::Message)?;
        let _websocket_headers = build_web_socket_headers(
            &identity_headers,
            model.headers.as_ref(),
            options_headers,
            &account_id_str,
            &api_key,
            &websocket_request_id,
        )
        .map_err(StreamError::Message)?;

        let body_json = crate::utf16_json::js_json_stringify_utf16(&body);
        let _http_timeout_ms = normalize_timeout_ms(get("timeoutMs")).map_err(StreamError::Message)?;
        let _websocket_connect_timeout_ms =
            normalize_timeout_ms(get("websocketConnectTimeoutMs")).map_err(StreamError::Message)?;

        // transport = options?.transport || "auto" — truthy chain.
        let transport_name = match get("transport") {
            Some(v) if js_truthy(v) => match v.as_str() {
                Some(s) => s.to_string(),
                None => js_value_to_string(v),
            },
            _ => "auto".to_string(),
        };
        let websocket_disabled_for_session = false;
        if transport_name != "sse" && !websocket_disabled_for_session {
            return Err(StreamError::Message(
                "websocket transport requires a runtime WebSocket implementation".to_string(),
            ));
        }

        // Compress the request body once for the SSE path.
        let compressed = compress_request_body_zstd(&body_json, runtime);
        if compressed.is_some() {
            sse_headers.set_str("content-encoding", "zstd").map_err(StreamError::Message)?;
        }
        let sse_body = match compressed {
            Some(()) => CodexRequestBody::CompressedZstd,
            None => CodexRequestBody::Text(body_json.clone()),
        };

        let mut response: Option<CodexFetchResponse> = None;
        let max_retries = match get("maxRetries") {
            None | Some(Value::Null) => DEFAULT_MAX_RETRIES,
            Some(v) => JsNum::from_value(v).to_number(),
        };
        let mut attempt: f64 = 0.0;
        while attempt <= max_retries {
            let init = CodexFetchInit {
                url: resolve_codex_url(Some(&model.base_url)),
                method: "POST".to_string(),
                headers: sse_headers.entries_sorted(),
                body: sse_body.clone(),
            };
            let fetch_result = transport.fetch(&init);
            match fetch_result {
                Err(net_error) => {
                    let message = net_error.message;
                    let is_retry_delay_exceeded = false;
                    if message.contains("usage limit") {
                        return Err(StreamError::Message(message));
                    }
                    if attempt < max_retries && !is_retry_delay_exceeded {
                        let delay_ms = BASE_DELAY_MS * 2f64.powf(attempt);
                        attempt += 1.0;
                        if delay_ms > 0.0 {
                            return Err(StreamError::Message(
                                "provider retry backoff requires an async timer runtime".to_string(),
                            ));
                        }
                        continue;
                    }
                    return Err(StreamError::Message(message));
                }
                Ok(resp) => {
                    if resp.ok() {
                        response = Some(resp);
                        break;
                    }
                    let error_text = resp.body.clone();
                    if attempt < max_retries && is_retryable_error(resp.status as f64, &error_text) {
                        let retry_after_delay_ms = get_retry_after_delay_ms(&resp.headers, clock_ms);
                        let delay_ms = match retry_after_delay_ms {
                            None => BASE_DELAY_MS * 2f64.powf(attempt),
                            Some(delay) => validate_retry_delay_ms(delay, options).map_err(StreamError::Message)?,
                        };
                        if delay_ms > 0.0 {
                            return Err(StreamError::Message(
                                "provider retry backoff requires an async timer runtime".to_string(),
                            ));
                        }
                        attempt += 1.0;
                        continue;
                    }
                    // parseErrorResponse(new Response(errorText, {...})) —
                    // throw new Error(info.friendlyMessage || info.message).
                    let (message, friendly) =
                        parse_error_response(&error_text, resp.status as f64, &resp.status_text, clock_ms);
                    let thrown = friendly.unwrap_or(message);
                    return Err(StreamError::Message(thrown));
                }
            }
        }
        let response = match response {
            Some(r) if r.ok() => r,
            _ => return Err(StreamError::Message("Failed after retries".to_string())),
        };

        sched.advance(CODEX_TICK_START, &output, &mut es);
        sched.push(PendingEv::Start, CODEX_TICK_START);

        let sse_results = parse_sse(&response.body);
        event_count = sse_results.len();
        let pulled_frames = std::cell::Cell::new(0usize);
        let stream_options = ResponsesStreamOptions {
            service_tier: get("serviceTier").cloned().filter(|v| !v.is_null()),
            grammar_tool_input_properties: grammar_tool_input_properties.clone(),
            resolve_service_tier: Some(Arc::new(resolve_codex_service_tier)),
            apply_service_tier_pricing: {
                let model_owned = model.clone();
                Some(Arc::new(move |usage: &mut Value, tier: Option<&Value>| {
                    apply_service_tier_pricing(usage, tier, &model_owned);
                }))
            },
        };
        let pre_map = |event: &Value, out: &mut Value| -> Result<crate::openai_responses_shared::PreMapped, String> {
            match map_one_event(event, out)? {
                None => Ok(crate::openai_responses_shared::PreMapped::Skip),
                Some(mapped_event) => {
                    if matches!(
                        event.get("type").and_then(Value::as_str),
                        Some("response.done") | Some("response.completed") | Some("response.incomplete")
                    ) {
                        Ok(crate::openai_responses_shared::PreMapped::Final(mapped_event))
                    } else {
                        Ok(crate::openai_responses_shared::PreMapped::Keep)
                    }
                }
            }
        };
        let loop_result = run_responses_events(
            PumpEvents::Deferred(&sse_results, &pulled_frames),
            &mut output,
            &mut es,
            model,
            Some(&stream_options),
            &mut sched,
            CODEX_TICK_EVENT_BASE,
            CODEX_TICK_STRIDE,
            Some(&pre_map),
        )
        .map_err(StreamError::Message);
        tail_tick = CODEX_TICK_EVENT_BASE
            + CODEX_TICK_STRIDE * pulled_frames.get() as i64
            + CODEX_TICK_STRIDE;
        loop_result?;

        assert_successful_output(&output).map_err(StreamError::Message)?;

        let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("").to_string();
        sched.push(PendingEv::Done { reason: stop_reason }, tail_tick);
        Ok(())
    };

    match run_inner() {
        Ok(()) => {}
        Err(error) => {
            output.as_object_mut().unwrap().insert("stopReason".to_string(), json!("error"));
            let message = match &error {
                StreamError::Message(m) => m.clone(),
                StreamError::Api(api_error) => {
                    let norm = normalize_provider_error(&api_error.to_sdk_error());
                    format_provider_error(&norm, None)
                }
            };
            let error_message = format_provider_error(
                &normalize_provider_error(&crate::error_body::SdkError::from_descriptor(&json!({
                    "message": message,
                }))),
                None,
            );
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
    CodexStreamResult { events: es.drain() }
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn CodexHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<CodexStreamResult, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let api_key_value = get("apiKey").cloned().unwrap_or(Value::Null);
    if !js_truthy(&api_key_value) {
        return Err(format!("No API key for provider: {}", model.provider));
    }
    let api_key_str = api_key_value.as_str();
    let mut base: Map<String, Value> =
        build_base_options(model, context_messages, options, api_key_str)?
            .as_object()
            .cloned()
            .unwrap_or_default();
    if api_key_str.is_none() {
        base.insert("apiKey".to_string(), api_key_value.clone());
    }
    if let Some(tool_choice) = get("toolChoice") {
        base.insert("toolChoice".to_string(), tool_choice.clone());
    }
    // clampedReasoning = options?.reasoning ? clampThinkingLevel(...) : undefined
    let clamped_reasoning: Option<crate::types::ModelThinkingLevel> = match get("reasoning") {
        Some(v) if js_truthy(v) => {
            let name = match v {
                Value::String(s) => s.clone(),
                other => js_value_to_string(other),
            };
            Some(match crate::types::ModelThinkingLevel::from_name(&name) {
                Some(level) => crate::models::clamp_thinking_level(model, level),
                None => {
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
    use serde_json::json;

    fn model() -> Model {
        serde_json::from_value(json!({
            "id": "gpt-x", "name": "GPT X", "api": "openai-codex-responses", "provider": "openai",
            "baseUrl": "https://chatgpt.com/backend-api", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": false, "contextWindow": 1000, "maxTokens": 500
        }))
        .expect("model")
    }

    #[test]
    fn resolve_codex_url_matrix() {
        assert_eq!(resolve_codex_url(None), "https://chatgpt.com/backend-api/codex/responses");
        assert_eq!(resolve_codex_url(Some("https://p.example.com/v1")), "https://p.example.com/v1/codex/responses");
        assert_eq!(resolve_codex_url(Some("https://p.example.com/v1///")), "https://p.example.com/v1/codex/responses");
        assert_eq!(resolve_codex_url(Some("https://p.example.com/codex")), "https://p.example.com/codex/responses");
        assert_eq!(
            resolve_codex_url(Some("https://p.example.com/codex/responses")),
            "https://p.example.com/codex/responses"
        );
        assert_eq!(resolve_codex_url(Some("   ")), "https://chatgpt.com/backend-api/codex/responses");
    }

    #[test]
    fn web_socket_url_replace_schema() {
        assert_eq!(
            resolve_codex_web_socket_url(Some("https://x.example.com/api")).unwrap(),
            "wss://x.example.com/api/codex/responses"
        );
        assert_eq!(
            resolve_codex_web_socket_url(Some("http://localhost:8080/api")).unwrap(),
            "ws://localhost:8080/api/codex/responses"
        );
        assert!(resolve_codex_web_socket_url(Some("ftp://x/")).is_err());
    }

    #[test]
    fn extract_account_id_matrix() {
        let jwt = "eyJhbGciOiJub25lIn0.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjLTEifX0.sig";
        assert_eq!(extract_account_id(jwt).unwrap(), json!("acc-1"));
        assert_eq!(
            extract_account_id("two.parts").unwrap_err(),
            "Failed to extract accountId from token"
        );
        assert_eq!(
            extract_account_id("a.aGk.c").unwrap_err(),
            "Failed to extract accountId from token"
        );
        assert_eq!(
            extract_account_id("a.!!!.c").unwrap_err(), // atob InvalidCharacterError
            "Failed to extract accountId from token"
        );
        assert_eq!(
            extract_account_id("a.-.c").unwrap_err(), // b64 len%4==1
            "Failed to extract accountId from token"
        );
    }

    #[test]
    fn retry_predicate_matrix() {
        assert!(is_retryable_error(429.0, "insufficient_quota") == false);
        assert!(is_retryable_error(429.0, "slow down"));
        assert!(is_retryable_error(503.0, ""));
        assert!(is_retryable_error(500.0, "Rate Limit hit"));
        assert!(is_retryable_error(404.0, "connection refused!"));
        assert!(is_retryable_error(404.0, "upstream-connect fail"));
        assert!(is_retryable_error(404.0, "SERVICExUNAVAILABLE"));
        assert!(!is_retryable_error(404.0, "serviceXXunavailable"));
        assert!(is_terminal_rate_limit_error("You have hit your Monthly usage limit reached"));
        assert!(is_terminal_rate_limit_error("BILLING error"));
        assert!(!is_terminal_rate_limit_error("quota ok"));
    }

    #[test]
    fn retry_after_ms_coercion_number() {
        let headers = vec![("retry-after-ms".to_string(), "0".to_string())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), Some(0.0));
        let headers = vec![("retry-after-ms".to_string(), "12.5".to_string())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), Some(12.5));
        let headers = vec![("retry-after-ms".to_string(), "abc".to_string())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), None);
        let headers = vec![("retry-after".to_string(), "2".to_string())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), Some(2000.0));
        let headers = vec![("retry-after".to_string(), "-3".to_string())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), Some(0.0));
        // "" falsy → undefined.
        let headers = vec![("retry-after".to_string(), String::new())];
        assert_eq!(get_retry_after_delay_ms(&headers, 0.0), None);
    }

    #[test]
    fn parse_http_date_ietf_subset_vs_date_parse() {
        let headers = |v: &str| vec![("retry-after".to_string(), v.to_string())];
        assert_eq!(
            get_retry_after_delay_ms(&headers("Sun, 06 Nov 1994 08:49:37 GMT"), 0.0),
            Some(784_111_777_000.0)
        );
        let gmt = 1_445_412_480_000.0;
        for v in [
            "Wed, 21 Oct 2015 07:28:00 GMT",
            "Wed, 21 Oct 2015 07:28:00 UTC",
            "Wed, 21 Oct 2015 07:28:00 Z",
            "wed, 21 oct 2015 07:28:00 gmt",
            "21 Oct 2015 07:28:00 GMT",
            "Wed, 21 Oct 2015 07:28 GMT",
        ] {
            assert_eq!(get_retry_after_delay_ms(&headers(v), 0.0), Some(gmt), "{v}");
        }
        assert_eq!(
            get_retry_after_delay_ms(&headers("Wed, 21 Oct 2015 07:28:00 +0100"), 0.0),
            Some(1_445_408_880_000.0)
        );
        assert_eq!(
            get_retry_after_delay_ms(&headers("Wed, 21 Oct 2015 07:28:00 -0500"), 0.0),
            Some(1_445_430_480_000.0)
        );
        // 2-digit year pivot <50 -> 2000s.
        assert_eq!(
            get_retry_after_delay_ms(&headers("Fri, 28 Nov 25 09:00:00 GMT"), 0.0),
            Some(1_764_320_400_000.0)
        );
        assert_eq!(
            get_retry_after_delay_ms(&headers("Tue, 01 Jan 2019 00:00:00 GMT"), 1_793_100_000_000.0),
            Some(0.0)
        );
        assert_eq!(
            get_retry_after_delay_ms(&headers("Wed, 01 Jan 2031 00:00:00 +0100"), 1_793_100_000_000.0),
            Some(131_888_400_000.0)
        );
        for v in [
            "Sun Nov  6 08:49:37 1994",
            "Wed, 21 Oct 2015 07:28:00 EST",
            "Wed, 21 Oct 2015 07:28:00",
            "2025-11-06T09:00:00Z",
            "not-a-date",
            "",
        ] {
            assert_eq!(get_retry_after_delay_ms(&headers(v), 1_793_100_000_000.0), None, "{v}");
        }
        for v in [
            "Wed, 32 Oct 2015 07:28:00 GMT",
            "Wed, 21 Xxx 2015 07:28:00 GMT",
            "Wed, 21 Oct 2015 25:28:00 GMT",
        ] {
            assert_eq!(get_retry_after_delay_ms(&headers(v), 0.0), None, "{v}");
        }
    }

    #[test]
    fn validate_retry_delay_exceeded_message() {
        assert_eq!(validate_retry_delay_ms(500.0, Some(&json!({"maxRetryDelayMs": 1000}))).unwrap(), 500.0);
        let err = validate_retry_delay_ms(99_999_999.0, Some(&json!({"maxRetryDelayMs": 100}))).unwrap_err();
        assert_eq!(err, "Server requested 100000s retry delay (max: 1s)");
        assert!(validate_retry_delay_ms(99_999_999.0, Some(&json!({"maxRetryDelayMs": 0}))).is_ok());
        // maxRetryDelayMs null → ?? default.
        assert!(validate_retry_delay_ms(2000.0, Some(&json!({"maxRetryDelayMs": null}))).is_ok());
    }

    #[test]
    fn normalize_timeout_ms_shape() {
        assert_eq!(normalize_timeout_ms(None).unwrap(), None);
        assert_eq!(normalize_timeout_ms(Some(&json!(1.7))).unwrap(), Some(1.0));
        assert_eq!(normalize_timeout_ms(Some(&json!(-5))).unwrap_err(), "Invalid timeoutMs: -5");
        assert_eq!(normalize_timeout_ms(Some(&json!("5"))).unwrap_err(), "Invalid timeoutMs: 5");
        assert_eq!(normalize_timeout_ms(Some(&json!(null))).unwrap_err(), "Invalid timeoutMs: null");
        assert_eq!(
            normalize_timeout_ms(Some(&json!({}))).unwrap_err(),
            "Invalid timeoutMs: [object Object]"
        );
    }

    #[test]
    fn service_tier_codex_without_fast() {
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.5", Some("priority")), 2.5);
        assert_eq!(get_service_tier_cost_multiplier("gpt-x", Some("priority")), 2.0);
        assert_eq!(get_service_tier_cost_multiplier("gpt-x", Some("flex")), 0.5);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.5", Some("fast")), 1.0);
        assert_eq!(get_service_tier_cost_multiplier("gpt-x", None), 1.0);
    }

    #[test]
    fn apply_service_tier_pricing_nan_and_null() {
        let mut usage = json!({"cost": {"input": 2, "output": "abc", "cacheRead": 0.2, "cacheWrite": [1], "total": 0}});
        apply_service_tier_pricing(&mut usage, Some(&json!("priority")), &model());
        assert_eq!(usage["cost"]["input"], json!(4.0));
        assert_eq!(usage["cost"]["output"], Value::Null);
        assert_eq!(usage["cost"]["cacheWrite"], json!(2.0));
        assert_eq!(usage["cost"]["total"], Value::Null);
        // null *= x → 0.
        let mut usage = json!({"cost": {"input": null, "output": 3, "cacheRead": 0.1, "cacheWrite": 0.1, "total": 0}});
        apply_service_tier_pricing(&mut usage, Some(&json!("flex")), &model());
        assert_eq!(usage["cost"]["input"], json!(0.0));
        let mut usage = json!({"cost": {"input": 2, "output": 3, "cacheRead": 0, "cacheWrite": 0, "total": 999}});
        apply_service_tier_pricing(&mut usage, Some(&json!("default")), &model());
        assert_eq!(usage["cost"]["total"], json!(999));
    }

    #[test]
    fn resolve_codex_service_tier_matrix() {
        let resolve = |r: Value, q: Value| {
            resolve_codex_service_tier(
                if r.is_null() { None } else { Some(&r) },
                if q.is_null() { None } else { Some(&q) },
            )
        };
        assert_eq!(resolve(json!("default"), json!("flex")), Some(json!("flex")));
        assert_eq!(resolve(json!("default"), json!("priority")), Some(json!("priority")));
        assert_eq!(resolve(json!("flex"), json!("priority")), Some(json!("flex")));
        assert_eq!(resolve(Value::Null, json!("flex")), Some(json!("flex")));
        assert_eq!(resolve(json!("default"), json!("fast")), Some(json!("default")));
        assert_eq!(resolve(Value::Null, Value::Null), None);
    }

    #[test]
    fn normalize_codex_status_set() {
        assert_eq!(normalize_codex_status(Some(&json!("completed"))), Some(json!("completed")));
        assert_eq!(normalize_codex_status(Some(&json!("in_progress"))), Some(json!("in_progress")));
        assert_eq!(normalize_codex_status(Some(&json!("weird"))), None);
        assert_eq!(normalize_codex_status(Some(&json!(5))), None);
        assert_eq!(normalize_codex_status(None), None);
    }

    #[test]
    fn build_request_body_reasoning_matrix() {
        let messages: Vec<Message> =
            serde_json::from_value(json!([{"role": "user", "content": "hi", "timestamp": 0}])).unwrap();
        let body = build_request_body(&model(), &messages, Some(&json!({"reasoningEffort": "high"})), None, &[], 0.0).unwrap();
        assert_eq!(body["reasoning"], json!({"effort": "high", "summary": "auto"}));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        let body = build_request_body(&model(), &messages, Some(&json!({"reasoningEffort": null})), None, &[], 0.0).unwrap();
        assert!(body.get("reasoning").is_none());
        let body = build_request_body(&model(), &messages, Some(&json!({"reasoningEffort": "none"})), None, &[], 0.0).unwrap();
        assert_eq!(body["reasoning"], json!({"effort": "none", "summary": "auto"}));
        // else-branch: model.reasoning + map.off = null → NO reasoning.
        let m = serde_json::from_value::<Model>(json!({
            "id": "gpt-x", "name": "X", "api": "openai-codex-responses", "provider": "openai",
            "baseUrl": "https://chatgpt.com/backend-api", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": true, "thinkingLevelMap": {"off": null},
            "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap();
        let body = build_request_body(&m, &messages, None, None, &[], 0.0).unwrap();
        assert!(body.get("reasoning").is_none());
        let m2 = serde_json::from_value::<Model>(json!({
            "id": "gpt-x", "name": "X", "api": "openai-codex-responses", "provider": "openai",
            "baseUrl": "https://chatgpt.com/backend-api", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap();
        let body = build_request_body(&m2, &messages, None, None, &[], 0.0).unwrap();
        assert_eq!(body["reasoning"], json!({"effort": "none"}));
        let m3 = serde_json::from_value::<Model>(json!({
            "id": "gpt-x", "name": "X", "api": "openai-codex-responses", "provider": "openai",
            "baseUrl": "https://chatgpt.com/backend-api", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": true, "thinkingLevelMap": {"high": 5},
            "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap();
        let body = build_request_body(&m3, &messages, Some(&json!({"reasoningEffort": "high", "reasoningSummary": 0})), None, &[], 0.0).unwrap();
        assert_eq!(body["reasoning"], json!({"effort": 5, "summary": 0}));
    }

    #[test]
    fn build_request_body_field_standard() {
        let messages: Vec<Message> =
            serde_json::from_value(json!([{"role": "user", "content": "hi", "timestamp": 0}])).unwrap();
        let body = build_request_body(
            &model(),
            &messages,
            Some(&json!({"temperature": null, "serviceTier": "flex", "toolChoice": null, "textVerbosity": ""})),
            Some(&json!("sess")),
            &[],
            0.0,
        )
        .unwrap();
        assert_eq!(body["instructions"], json!("You are a helpful assistant."));
        assert_eq!(body["store"], json!(false));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["prompt_cache_key"], json!("sess"));
        assert_eq!(body["tool_choice"], json!("auto")); // null ?? "auto"
        assert_eq!(body["parallel_tool_calls"], json!(true));
        assert_eq!(body["temperature"], Value::Null);
        assert_eq!(body["service_tier"], json!("flex"));
        assert_eq!(body["text"], json!({"verbosity": "low"})); // "" falsy → low
    }

    #[test]
    fn headers_whatwg_sorted_and_coercion() {
        let mut h = WhatWgHeaders::default();
        h.set_str("B", "2").unwrap();
        h.set_str("a", "1").unwrap();
        h.set_str("Content-Type", "text/plain").unwrap();
        assert_eq!(
            h.entries_sorted(),
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string()),
                ("content-type".to_string(), "text/plain".to_string()),
            ]
        );
        // set case-insensitive replace.
        h.set_str("A", "3").unwrap();
        assert_eq!(h.get("a"), Some("3".to_string()));
        h.set("x-n", &json!(5)).unwrap();
        assert_eq!(h.get("x-n"), Some("5".to_string()));
        h.set("x-null", &Value::Null).unwrap();
        assert_eq!(h.get("x-null"), Some("null".to_string()));
        h.set("x-arr", &json!([1, 2])).unwrap();
        assert_eq!(h.get("x-arr"), Some("1,2".to_string()));
        h.set("x-obj", &json!({"a": 1})).unwrap();
        assert_eq!(h.get("x-obj"), Some("[object Object]".to_string()));
        // trim HTTP-whitespace.
        h.set_str("x-p", "  padded  ").unwrap();
        assert_eq!(h.get("x-p"), Some("padded".to_string()));
        // delete case-insensitive.
        h.delete("CONTENT-TYPE");
        assert_eq!(h.get("content-type"), None);
        assert!(h.set_str("bad name", "x").is_err());
        assert!(h.set_str("", "x").is_err());
    }

    #[test]
    fn parse_error_response_matrix() {
        let now = 1_793_100_000_000.0;
        let (m, f) = parse_error_response(r#"{"error":{"message":"bad thing"}}"#, 500.0, "SE", now);
        assert_eq!(m, "bad thing");
        assert_eq!(f, None);
        let (m, f) = parse_error_response(
            r#"{"error":{"code":"usage_limit_reached","message":"m","plan_type":"Pro","resets_at":1793100060}}"#,
            429.0,
            "",
            now,
        );
        assert_eq!(m, "m");
        assert_eq!(f.as_deref(), Some("You have hit your ChatGPT usage limit (pro plan). Try again in ~1 min."));
        // resets_at "x" → NaN → "~NaN min.".
        let (m, f) = parse_error_response(r#"{"error":{"code":"rate_limit_exceeded","resets_at":"x"}}"#, 429.0, "", now);
        assert_eq!(m, "You have hit your ChatGPT usage limit. Try again in ~NaN min.");
        assert_eq!(f.as_deref(), Some("You have hit your ChatGPT usage limit. Try again in ~NaN min."));
        let (m, f) = parse_error_response(r#"{"error":{"code":"usage_limit_reached","plan_type":5}}"#, 429.0, "", now);
        assert_eq!(m, r#"{"error":{"code":"usage_limit_reached","plan_type":5}}"#);
        assert_eq!(f, None);
        // non-JSON → message = raw.
        let (m, f) = parse_error_response("plain text", 500.0, "Oops", now);
        assert_eq!(m, "plain text");
        assert_eq!(f, None);
        assert_eq!(parse_error_response("", 502.0, "Bad Gateway", now).0, "Bad Gateway");
        assert_eq!(parse_error_response("", 502.0, "", now).0, "Request failed");
        assert_eq!(parse_error_response("5", 500.0, "", now).0, "5");
    }

    #[test]
    fn parse_sse_matrix() {
        let unwrap_all = |results: Vec<Result<Value, String>>| -> Vec<Value> {
            results.into_iter().map(|r| r.unwrap()).collect()
        };
        let events = unwrap_all(parse_sse("data: {\"a\":1}\n\ndata: {\"b\":2}\n\n"));
        assert_eq!(events, vec![json!({"a": 1}), json!({"b": 2})]);
        let events = unwrap_all(parse_sse("data: [DONE]\n\ndata: {\"a\":1}\n\n"));
        assert_eq!(events, vec![json!({"a": 1})]);
        let events = unwrap_all(parse_sse("data: {\"a\":1}\n\ndata: {\"b\":2}"));
        assert_eq!(events, vec![json!({"a": 1}), json!({"b": 2})]);
        let events = unwrap_all(parse_sse("data: {\"a\":\ndata: 1}\n\ndata: {\"b\":2}\n\n"));
        assert_eq!(events, vec![json!({"a": 1}), json!({"b": 2})]);
        let events = unwrap_all(parse_sse("event: x\ndata: 5\n\n"));
        assert_eq!(events, vec![json!(5)]);
        let events = unwrap_all(parse_sse(": comment\n\ndata:  \n\n"));
        assert!(events.is_empty());
    }

    #[test]
    fn parse_sse_lazy_frame_invalid_err_in_place() {
        let results = parse_sse("data: {\"a\":1}\n\ndata: 012\n\ndata: {\"b\":2}\n\n");
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].as_ref().unwrap(), &json!({"a": 1}));
        assert_eq!(
            results[1].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: JSON Parse error: Unable to parse JSON string"
        );
    }

    #[test]
    fn parse_sse_error_message_subset() {
        let results = parse_sse("data: [\"a\"\n\n"); // EOF list → Expected ']'
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: JSON Parse error: Expected ']'"
        );
        let results = parse_sse("data: \"unterminated\n\n"); // EOF string
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: JSON Parse error: Unterminated string"
        );
        let results = parse_sse("data: 012\n\n"); // invalid number (leading zero)
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: JSON Parse error: Unable to parse JSON string"
        );
        let results = parse_sse("data: {\"a\":1} x\n\n"); // trailing characters
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: JSON Parse error: Unable to parse JSON string"
        );
        let results = parse_sse("data: {\"type\":\"x\"\n\n");
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: SyntaxError: JSON Parse error"
        );
        let results = parse_sse("data: nul\n\n");
        assert_eq!(
            results[0].as_ref().unwrap_err(),
            "Invalid Codex SSE JSON: SyntaxError: JSON Parse error"
        );
    }

    #[test]
    fn parse_sse_eof_list_two_subshapes() {
        for (data, expected) in [
            ("data: [\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [[\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [1,[\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [1,[2,[\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [  \n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [1\n\n", "JSON Parse error: Expected ']'"),
            ("data: [1,2\n\n", "JSON Parse error: Expected ']'"),
            ("data: [[1\n\n", "JSON Parse error: Expected ']'"),
            ("data: [1 \n\n", "JSON Parse error: Expected ']'"),
        ] {
            let results = parse_sse(data);
            assert_eq!(
                results[0].as_ref().unwrap_err(),
                &format!("Invalid Codex SSE JSON: {expected}"),
                "data = {data:?}"
            );
        }
    }

    #[test]
    fn parse_sse_eof_value_homogeneous_subshape() {
        for (data, expected) in [
            ("data: [1,\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [1,2,\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [[1,\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: [1,\t\n\n", "JSON Parse error: Unexpected EOF"),
            ("data: {\"a\":\n\n", "JSON Parse error: Unexpected EOF"),
        ] {
            let results = parse_sse(data);
            assert_eq!(
                results[0].as_ref().unwrap_err(),
                &format!("Invalid Codex SSE JSON: {expected}"),
                "data = {data:?}"
            );
        }
    }

    #[test]
    fn json_parse_message_empty_direct_family() {
        let err = serde_json::from_str::<Value>("").unwrap_err();
        assert_eq!(
            jsc_json_parse_message(&err, ""),
            "JSON Parse error: Unexpected EOF"
        );
        for body in ["-", "nul", "1."] {
            let err = serde_json::from_str::<Value>(body).unwrap_err();
            assert_eq!(
                jsc_json_parse_message(&err, body),
                "SyntaxError: JSON Parse error",
                "body = {body:?}"
            );
        }
    }

    #[test]
    fn response_json_parse_message_matrix() {
        let msg = |body: &str| {
            response_json_parse_message(&serde_json::from_str::<Value>(body).unwrap_err())
        };
        assert_eq!(msg(""), "Unexpected end of JSON input");
        for body in [
            "   ", "1.", "x", "@", "-", "nul", "tru", "012", "00", "-01", "1.5.", "0x1",
            "{\"a\":1} x", "[] extra", "[1,", "[1", "[1,2", "[1,2,", "[", "[[1,", "{\"a\":1",
            "{\"a\"", "{\"a\":", "\"abc", "\"abc\\", "{a:1}", "{'a':1}", "\"a\\qb\"", "NaN",
            "+1", "[1,2,]", "{\"a\":1,}", "\"a\nb\"",
        ] {
            assert_eq!(msg(body), "Failed to parse JSON", "body = {body:?}");
        }
    }

    #[test]
    fn map_codex_events_terminal_and_error() {
        let mut output = json!({"stopReason": "pending"});
        let events = vec![
            json!({"type": "response.created", "response": {"id": "r1"}}),
            json!({"type": "response.done", "response": {"status": "completed", "end_turn": true}}),
            json!({"type": "response.output_text.delta", "delta": "x"}),
        ];
        let mapped = map_codex_events(&events, &mut output).unwrap();
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[1]["type"], json!("response.completed"));
        assert_eq!(mapped[1]["response"]["status"], json!("completed"));
        assert_eq!(output["endTurn"], json!(true));
        let mut output = json!({});
        let mapped = map_codex_events(
            &[json!({"type": "response.incomplete", "response": {"status": "weird-status"}})],
            &mut output,
        )
        .unwrap();
        assert!(mapped[0]["response"].get("status").is_none());
        let mut output = json!({});
        let mapped = map_codex_events(&[json!({"type": "response.completed"})], &mut output).unwrap();
        assert_eq!(mapped[0], json!({"type": "response.completed"}));
        // Error event: falsy chain message || code || stringify.
        let mut output = json!({});
        assert_eq!(
            map_codex_events(&[json!({"type": "error", "code": "c", "message": "m"})], &mut output).unwrap_err(),
            "Codex error: m"
        );
        assert_eq!(
            map_codex_events(&[json!({"type": "error", "code": "only-code"})], &mut output).unwrap_err(),
            "Codex error: only-code"
        );
        assert_eq!(
            map_codex_events(&[json!({"type": "error"})], &mut output).unwrap_err(),
            "Codex error: {\"type\":\"error\"}"
        );
        assert_eq!(
            map_codex_events(&[json!({"type": "error", "error": {"code": "nc", "message": "nm"}})], &mut output)
                .unwrap_err(),
            "Codex error: nm"
        );
        let mut output = json!({});
        assert_eq!(
            map_codex_events(
                &[json!({"type": "response.failed", "response": {"error": {"code": "c1", "message": 7}}})],
                &mut output,
            )
            .unwrap_err(),
            "7"
        );
        let mut output = json!({});
        assert_eq!(
            map_codex_events(&[json!({"type": "response.failed"})], &mut output).unwrap_err(),
            "Codex response failed"
        );
    }

    #[test]
    fn assert_successful_output_matrix() {
        assert_eq!(
            assert_successful_output(&json!({"stopReason": "pending"})).unwrap_err(),
            "Codex stream ended without a stop reason"
        );
        assert_eq!(
            assert_successful_output(&json!({"stopReason": "error"})).unwrap_err(),
            "An unknown error occurred"
        );
        assert_eq!(
            assert_successful_output(&json!({"stopReason": "error", "errorMessage": "boom"})).unwrap_err(),
            "boom"
        );
        assert!(assert_successful_output(&json!({"stopReason": "stop"})).is_ok());
        assert!(assert_successful_output(&json!({"stopReason": "toolUse"})).is_ok());
    }
}
