use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::constrained_sampling::{
    get_json_schema_tool_parameters, resolve_json_schema_strict_sampling, IsUnsupportedKeyword,
    StrictError,
};
use crate::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::identity::{ClientIdentity, RuntimeInfo};
use crate::jssemantics::js_trim;
use crate::models::calculate_cost;
use crate::openrouter_cost::apply_open_router_reported_cost;
use crate::sanitize_unicode::sanitize_surrogates;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::text::{get_system_message_text, render_system_message_update};
use crate::transform_messages::{split_error_tool_result_images, transform_messages};
use crate::transcript::{get_current_tools, get_initial_system_message};
use crate::types::{
    AssistantBlock, AssistantMessage, Model, Message, StopReason, TextOrImage, ThinkingContent,
    Tool, ToolCall, Usage, UsageCost,
};

// ─── Stealth mode: Claude Code tool naming (anthropic-messages.ts:99-136) ───

pub const CLAUDE_CODE_VERSION: &str = "2.1.280";

/// Claude Code 2.x tool names (canonical casing) — verbatim.
pub const CLAUDE_CODE_TOOLS: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "KillShell",
    "NotebookEdit",
    "Skill",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
];

fn cc_tool_lookup(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    CLAUDE_CODE_TOOLS.iter().copied().find(|t| t.to_lowercase() == lower)
}

/// `toClaudeCodeName` (anthropic-messages.ts:128).
pub fn to_claude_code_name(name: &str) -> String {
    cc_tool_lookup(name).unwrap_or(name).to_string()
}

fn js_tolowercase_type_error(name: Option<&Value>) -> String {
    match name {
        None => "undefined is not an object (evaluating 'name.toLowerCase')".to_string(),
        Some(Value::Null) => "null is not an object (evaluating 'name.toLowerCase')".to_string(),
        Some(_) => {
            "name.toLowerCase is not a function. (In 'name.toLowerCase()', 'name.toLowerCase' is undefined)"
                .to_string()
        }
    }
}

/// `fromClaudeCodeName` (anthropic-messages.ts:129-136).
pub fn from_claude_code_name(name: &str, tools: Option<&[Tool]>) -> String {
    if let Some(tools) = tools {
        if !tools.is_empty() {
            let lower = name.to_lowercase();
            if let Some(matched) = tools.iter().find(|t| t.name.to_lowercase() == lower) {
                return matched.name.clone();
            }
        }
    }
    name.to_string()
}

fn convert_image_block(image: &TextOrImage) -> Value {
    match image {
        TextOrImage::Image(image) => json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": image.mime_type,
                "data": image.data,
            },
        }),
        _ => Value::Null,
    }
}

pub fn convert_content_blocks(content: &[TextOrImage]) -> Value {
    let has_images = content.iter().any(|c| matches!(c, TextOrImage::Image(_)));
    if !has_images {
        let joined: Vec<&str> = content
            .iter()
            .map(|c| match c {
                TextOrImage::Text(t) => t.text.as_str(),
                _ => "",
            })
            .collect();
        return Value::String(sanitize_surrogates(&joined.join("\n")));
    }
    let mut blocks: Vec<Value> = Vec::new();
    for block in content {
        match block {
            TextOrImage::Text(t) => blocks.push(json!({ "type": "text", "text": sanitize_surrogates(&t.text) })),
            image => blocks.push(convert_image_block(image)),
        }
    }
    let has_text = blocks.iter().any(|b| b["type"] == "text");
    if !has_text {
        blocks.insert(0, json!({ "type": "text", "text": "(see attached image)" }));
    }
    Value::Array(blocks)
}

// ─── Cache retention (anthropic-messages.ts:73-97) ───────────────────────────

/// `resolveCacheRetention` — default "short", env PI_CACHE_RETENTION "long".
pub fn resolve_cache_retention(cache_retention: Option<&str>, env: Option<&Map<String, Value>>) -> String {
    if let Some(retention) = cache_retention.filter(|r| !r.is_empty()) {
        return retention.to_string();
    }
    if get_provider_env_value("PI_CACHE_RETENTION", env).as_deref() == Some("long") {
        return "long".to_string();
    }
    "short".to_string()
}

/// `getCacheControl` — `{ retention, cacheControl? }`.
pub fn get_cache_control(model: &Model, cache_retention: Option<&str>, env: Option<&Map<String, Value>>) -> Value {
    let retention = resolve_cache_retention(cache_retention, env);
    if retention == "none" {
        return json!({ "retention": retention });
    }
    let ttl = if retention == "long" && get_anthropic_compat(model).supports_long_cache_retention {
        Some("1h")
    } else {
        None
    };
    let mut cache_control = json!({ "type": "ephemeral" });
    if let Some(ttl) = ttl {
        cache_control["ttl"] = json!(ttl);
    }
    json!({ "retention": retention, "cacheControl": cache_control })
}

fn get_provider_env_value(name: &str, env: Option<&Map<String, Value>>) -> Option<String> {
    let env = env?;
    match env.get(name) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

// ─── Compat flags (anthropic-messages.ts:219-237) ────────────────────────────

const FINE_GRAINED_TOOL_STREAMING_BETA: &str = "fine-grained-tool-streaming-2025-05-14";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
const SERVER_SIDE_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MID_CONVERSATION_OUTPUT_CONFIG_BETA: &str = "mid-conversation-output-config-2026-07-01";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const INLINE_TOOLS_BETA: &str = "inline-tools-2026-09-15";

/// `DEFERRED_TOOL_PLACEHOLDER` (anthropic-messages.ts:212-217).
pub fn deferred_tool_placeholder() -> Value {
    json!({
        "name": "__pi_deferred_placeholder__",
        "description": "Reserved placeholder. Never available. Never call this.",
        "input_schema": { "type": "object", "properties": {}, "required": [] },
        "defer_loading": true,
    })
}

fn compat_flag(compat: Option<&Value>, key: &str, default: bool) -> bool {
    match compat.and_then(|c| c.get(key)) {
        None | Some(Value::Null) => default,
        Some(v) => crate::jssemantics::js_truthy(v),
    }
}

pub fn get_anthropic_compat(model: &Model) -> CompatFlags {
    let compat = model.compat.as_ref();
    let is_open_router = model.provider == "openrouter" || model.base_url.contains("openrouter.ai");
    CompatFlags {
        supports_eager_tool_input_streaming: compat_flag(compat, "supportsEagerToolInputStreaming", true),
        supports_long_cache_retention: compat_flag(compat, "supportsLongCacheRetention", true),
        send_session_affinity_headers: compat_flag(compat, "sendSessionAffinityHeaders", is_open_router),
        session_affinity_format: compat
            .and_then(|c| c.get("sessionAffinityFormat"))
            .and_then(Value::as_str)
            .map(str::to_string),
        supports_cache_control_on_tools: compat_flag(compat, "supportsCacheControlOnTools", true),
        supports_temperature: compat_flag(compat, "supportsTemperature", true),
        allow_empty_signature: compat_flag(compat, "allowEmptySignature", false),
        supports_strict_tools: compat_flag(compat, "supportsStrictTools", false),
        supports_mid_convo_system_messages: compat_flag(compat, "supportsMidConvoSystemMessages", false),
        supports_mid_convo_tool_changes: compat_flag(compat, "supportsMidConvoToolChanges", false),
        force_adaptive_thinking: compat_flag(compat, "forceAdaptiveThinking", false),
        supports_mid_convo_effort: compat_flag(compat, "supportsMidConvoEffort", false),
        allowed_fallback_models: compat
            .and_then(|c| c.get("allowedFallbackModels"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    }
}

#[derive(Debug, Clone)]
pub struct CompatFlags {
    pub supports_eager_tool_input_streaming: bool,
    pub supports_long_cache_retention: bool,
    pub send_session_affinity_headers: bool,
    pub session_affinity_format: Option<String>,
    pub supports_cache_control_on_tools: bool,
    pub supports_temperature: bool,
    pub allow_empty_signature: bool,
    pub supports_strict_tools: bool,
    pub supports_mid_convo_system_messages: bool,
    pub supports_mid_convo_tool_changes: bool,
    pub force_adaptive_thinking: bool,
    pub supports_mid_convo_effort: bool,
    pub allowed_fallback_models: Vec<Value>,
}

fn should_use_server_side_fallback_beta(model: &Model) -> bool {
    !get_anthropic_compat(model).allowed_fallback_models.is_empty()
}

// ─── Auth helpers (anthropic-messages.ts:301-331) ────────────────────────────

pub fn merge_headers(sources: &[Option<&Map<String, Value>>]) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = Vec::new();
    for source in sources.iter().filter_map(|s| *s) {
        for (key, value) in source.iter() {
            let value = match value {
                Value::String(s) => s.clone(),
                Value::Null => continue,
                other => crate::jssemantics::js_value_to_string(other),
            };
            if let Some(slot) = merged.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
            } else {
                merged.push((key.clone(), value));
            }
        }
    }
    merged
}

fn is_open_router_model_pub(provider: &str, base_url: &str) -> bool {
    provider == "openrouter" || base_url.contains("openrouter.ai")
}

fn has_header(headers: Option<&Map<String, Value>>, name: &str) -> bool {
    let Some(headers) = headers else { return false };
    let expected = name.to_lowercase();
    headers.iter().any(|(key, value)| {
        key.to_lowercase() == expected
            && !value.is_null()
            && match value {
                Value::String(s) => !js_trim(s).is_empty(),
                _ => true,
            }
    })
}

/// `hasRequestAuth` (anthropic-messages.ts:320-327).
pub fn has_request_auth(api_key: Option<&str>, headers: Option<&Map<String, Value>>) -> bool {
    api_key.map(|k| !k.is_empty()).unwrap_or(false)
        || has_header(headers, "authorization")
        || has_header(headers, "x-api-key")
        || has_header(headers, "cf-aig-authorization")
}

/// `assertRequestAuth` (anthropic-messages.ts:329-331).
pub fn assert_request_auth(provider: &str, api_key: Option<&str>, headers: Option<&Map<String, Value>>) -> Result<(), String> {
    if has_request_auth(api_key, headers) {
        Ok(())
    } else {
        Err(format!("No API key for provider: {provider}"))
    }
}

pub fn get_anthropic_federation(
    model: &Model,
    api_key: Option<&str>,
    headers: Option<&Map<String, Value>>,
    env: Option<&Map<String, Value>>,
) -> Option<Value> {
    if model.provider != "anthropic" || has_request_auth(api_key, headers) {
        return None;
    }
    let federation_rule_id = get_provider_env_value("ANTHROPIC_FEDERATION_RULE_ID", env)?;
    let organization_id = get_provider_env_value("ANTHROPIC_ORGANIZATION_ID", env)?;
    let identity_token_file = get_provider_env_value("ANTHROPIC_IDENTITY_TOKEN_FILE", env)?;
    let mut authentication = json!({
        "type": "oidc_federation",
        "federation_rule_id": federation_rule_id,
    });
    if let Some(service_account_id) = get_provider_env_value("ANTHROPIC_SERVICE_ACCOUNT_ID", env) {
        authentication["service_account_id"] = json!(service_account_id);
    }
    authentication["identity_token"] = json!({ "source": "file", "path": identity_token_file });
    let mut config = json!({ "organization_id": organization_id, "authentication": authentication });
    if let Some(workspace_id) = get_provider_env_value("ANTHROPIC_WORKSPACE_ID", env) {
        config["workspace_id"] = json!(workspace_id);
    }
    Some(config)
}

/// `isOAuthToken` (anthropic-messages.ts:1006-1008).
pub fn is_oauth_token(api_key: &str) -> bool {
    api_key.contains("sk-ant-oat")
}

// ─── Client config (createClient, anthropic-messages.ts:1010-1109) ───────────

#[derive(Debug, Clone, Default)]
pub struct ClientConfig {
    pub api_key: Option<String>,
    pub auth_token: Option<String>,
    pub base_url: String,
    pub default_headers: Vec<(String, String)>,
    pub config_federation: Option<Value>,
    pub is_oauth_token: bool,
}

impl ClientConfig {
    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("apiKey".into(), self.api_key.clone().map(Value::String).unwrap_or(Value::Null));
        obj.insert("authToken".into(), self.auth_token.clone().map(Value::String).unwrap_or(Value::Null));
        if let Some(f) = &self.config_federation {
            obj.insert("config".into(), f.clone());
        }
        obj.insert("baseURL".into(), json!(self.base_url));
        obj.insert("dangerouslyAllowBrowser".into(), json!(true));
        let mut headers = Map::new();
        for (k, v) in &self.default_headers {
            headers.insert(k.clone(), json!(v));
        }
        obj.insert("defaultHeaders".into(), Value::Object(headers));
        Value::Object(obj)
    }
}

pub fn create_client(
    model: &Model,
    api_key: Option<&str>,
    options_headers: Option<&Map<String, Value>>,
    dynamic_headers: Option<Vec<(String, String)>>,
    session_id: Option<&str>,
    federation: Option<&Value>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> ClientConfig {
    let headers_obj = |pairs: Vec<(String, String)>| -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert(k, Value::String(v));
        }
        m
    };
    let dynamic_obj = dynamic_headers.map(|pairs| {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert(k, Value::String(v));
        }
        m
    });

    // Copilot: Bearer auth.
    if model.provider == "github-copilot" {
        let default_headers = merge_headers(&[
            Some(&headers_obj(crate::identity::get_identity_headers(
                &model.provider, &model.base_url, identity, runtime,
            ))),
            Some(&headers_obj(vec![
                ("accept".to_string(), "application/json".to_string()),
                ("anthropic-dangerous-direct-browser-access".to_string(), "true".to_string()),
            ])),
            model.headers.as_ref(),
            dynamic_obj.as_ref(),
            options_headers,
        ]);
        return ClientConfig {
            api_key: None,
            auth_token: api_key.map(str::to_string),
            base_url: model.base_url.clone(),
            default_headers,
            config_federation: None,
            is_oauth_token: false,
        };
    }

    // OAuth: Bearer auth, Claude Code identity headers.
    if let Some(api_key) = api_key {
        if is_oauth_token(api_key) {
            let default_headers = merge_headers(&[
                Some(&headers_obj(vec![
                    ("accept".to_string(), "application/json".to_string()),
                    ("anthropic-dangerous-direct-browser-access".to_string(), "true".to_string()),
                    ("user-agent".to_string(), format!("claude-cli/{CLAUDE_CODE_VERSION}")),
                    ("x-app".to_string(), "cli".to_string()),
                ])),
                model.headers.as_ref(),
                options_headers,
            ]);
            return ClientConfig {
                api_key: None,
                auth_token: Some(api_key.to_string()),
                base_url: model.base_url.clone(),
                default_headers,
                config_federation: None,
                is_oauth_token: true,
            };
        }
    }

    let compat = get_anthropic_compat(model);
    let mut session_affinity_headers: Map<String, Value> = Map::new();
    if let Some(session_id) = session_id {
        if compat.send_session_affinity_headers {
            let header = if compat.session_affinity_format.as_deref() == Some("openrouter") {
                "x-session-id"
            } else {
                "x-session-affinity"
            };
            session_affinity_headers.insert(header.to_string(), json!(session_id));
        }
    }
    let default_headers = merge_headers(&[
        Some(&headers_obj(crate::identity::get_identity_headers(
            &model.provider, &model.base_url, identity, runtime,
        ))),
        Some(&headers_obj(vec![
            ("accept".to_string(), "application/json".to_string()),
            ("anthropic-dangerous-direct-browser-access".to_string(), "true".to_string()),
        ])),
        Some(&session_affinity_headers),
        model.headers.as_ref(),
        options_headers,
    ]);
    if let Some(federation) = federation {
        return ClientConfig {
            api_key: None,
            auth_token: None,
            base_url: model.base_url.clone(),
            default_headers,
            config_federation: Some(federation.clone()),
            is_oauth_token: false,
        };
    }
    ClientConfig {
        api_key: api_key.map(str::to_string),
        auth_token: None,
        base_url: model.base_url.clone(),
        default_headers,
        config_federation: None,
        is_oauth_token: false,
    }
}

#[derive(Debug, Default, Clone)]
pub struct SseDecoderState {
    pub event: Option<String>,
    pub data: Vec<String>,
    pub raw: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerSentEvent {
    pub event: Option<String>,
    pub data: String,
    pub raw: Vec<String>,
}

fn flush_sse_event(state: &mut SseDecoderState) -> Option<ServerSentEvent> {
    if state.event.is_none() && state.data.is_empty() {
        return None;
    }
    let event = ServerSentEvent {
        event: state.event.clone(),
        data: state.data.join("\n"),
        raw: state.raw.clone(),
    };
    state.event = None;
    state.data.clear();
    state.raw.clear();
    Some(event)
}

fn decode_sse_line(line: &str, state: &mut SseDecoderState) -> Option<ServerSentEvent> {
    if line.is_empty() {
        return flush_sse_event(state);
    }
    state.raw.push(line.to_string());
    if line.starts_with(':') {
        return None;
    }
    let (field_name, value) = match line.find(':') {
        None => (line, ""),
        Some(i) => {
            let field = &line[..i];
            let mut value = &line[i + 1..];
            if let Some(stripped) = value.strip_prefix(' ') {
                value = stripped;
            }
            (field, value)
        }
    };
    if field_name == "event" {
        state.event = Some(value.to_string());
    } else if field_name == "data" {
        state.data.push(value.to_string());
    }
    None
}

fn next_line_break_index(text: &str) -> Option<usize> {
    let carriage = text.find('\r');
    let newline = text.find('\n');
    match (carriage, newline) {
        (None, None) => None,
        (Some(c), None) => Some(c),
        (None, Some(n)) => Some(n),
        (Some(c), Some(n)) => Some(c.min(n)),
    }
}

fn consume_line(text: &str) -> Option<(String, String)> {
    let line_break = next_line_break_index(text)?;
    let mut next_index = line_break + 1;
    let bytes = text.as_bytes();
    if bytes.get(line_break) == Some(&b'\r') && bytes.get(next_index) == Some(&b'\n') {
        next_index += 1;
    }
    Some((text[..line_break].to_string(), text[next_index..].to_string()))
}

pub fn iterate_sse_messages(body_chunks: &[String]) -> Vec<ServerSentEvent> {
    let mut state = SseDecoderState::default();
    let mut buffer = String::new();
    let mut events: Vec<ServerSentEvent> = Vec::new();
    let mut first_chunk = true;
    for value in body_chunks {
        let decoded: String = if first_chunk {
            first_chunk = false;
            value.strip_prefix('\u{FEFF}').unwrap_or(value).to_string()
        } else {
            value.clone()
        };
        buffer.push_str(&decoded);
        while let Some((line, rest)) = consume_line(&buffer) {
            buffer = rest;
            if let Some(event) = decode_sse_line(&line, &mut state) {
                events.push(event);
            }
        }
    }
    if !buffer.is_empty() {
        if let Some(event) = decode_sse_line(&buffer, &mut state) {
            events.push(event);
        }
    }
    if let Some(trailing) = flush_sse_event(&mut state) {
        events.push(trailing);
    }
    events
}

const ANTHROPIC_MESSAGE_EVENTS: &[&str] = &[
    "message_start",
    "message_delta",
    "message_stop",
    "content_block_start",
    "content_block_delta",
    "content_block_stop",
];

pub fn pump_anthropic_events(
    body_chunks: &[String],
    sink: &mut dyn FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let mut saw_message_start = false;
    let mut saw_message_end = false;
    for sse in iterate_sse_messages(body_chunks) {
        if sse.event.as_deref() == Some("error") {
            return Err(sse.data);
        }
        if !ANTHROPIC_MESSAGE_EVENTS.contains(&sse.event.as_deref().unwrap_or("")) {
            continue;
        }
        let parsed = crate::json_parse::parse_json_with_repair(&sse.data);
        match parsed {
            Ok(event) => {
                if event.get("type").and_then(Value::as_str) == Some("message_start") {
                    saw_message_start = true;
                } else if event.get("type").and_then(Value::as_str) == Some("message_stop") {
                    saw_message_end = true;
                }
                sink(event)?;
            }
            Err(message) => {
                return Err(format!(
                    "Could not parse Anthropic SSE event {}: {}; data={}; raw={}",
                    sse.event.clone().unwrap_or_default(),
                    message,
                    sse.data,
                    sse.raw.join("\\n")
                ))
            }
        }
    }
    if saw_message_start && !saw_message_end {
        return Err("Anthropic stream ended before message_stop".to_string());
    }
    Ok(())
}

fn anthropic_delta_parts(delta: &Value, key: &str) -> (String, Option<Value>) {
    match delta.get(key) {
        None => ("undefined".to_string(), None),
        Some(Value::Null) => ("null".to_string(), Some(Value::Null)),
        Some(Value::String(s)) => (s.clone(), Some(Value::String(s.clone()))),
        Some(other) => (crate::jssemantics::js_value_to_string(other), Some(other.clone())),
    }
}

pub fn iterate_anthropic_events(body_chunks: &[String]) -> Result<Vec<Value>, String> {
    let mut events: Vec<Value> = Vec::new();
    pump_anthropic_events(body_chunks, &mut |event| {
        events.push(event);
        Ok(())
    })?;
    Ok(events)
}

// ─── Stop reason & effort mapping (anthropic-messages.ts: mapStopReason 1664-1690; mapThinkingLevelToEffort 936-954) ─

pub fn map_stop_reason(reason: &str, stop_details: Option<&Value>) -> Result<(StopReason, Option<String>), String> {
    match reason {
        "end_turn" => Ok((StopReason::Stop, None)),
        "max_tokens" => Ok((StopReason::Length, None)),
        "tool_use" => Ok((StopReason::ToolUse, None)),
        "refusal" => {
            let explanation = stop_details
                .and_then(|d| d.get("explanation"))
                .and_then(Value::as_str)
                .filter(|e| !e.is_empty())
                .unwrap_or("The model refused to complete the request");
            Ok((StopReason::Error, Some(explanation.to_string())))
        }
        "pause_turn" => Ok((StopReason::Stop, None)),
        "stop_sequence" => Ok((StopReason::Stop, None)),
        "sensitive" => Ok((StopReason::Error, Some("Provider stopped with: sensitive".to_string()))),
        _ => Err(format!("Unhandled stop reason: {reason}")),
    }
}

/// `mapThinkingLevelToEffort` (anthropic-messages.ts:936-954).
pub fn map_thinking_level_to_effort(model: &Model, level: Option<&str>) -> String {
    let mapped = match level {
        Some(level) if !level.is_empty() => model
            .thinking_level_map
            .as_ref()
            .and_then(|m| m.get(level))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    };
    if let Some(mapped) = mapped {
        return mapped;
    }
    match level {
        Some("minimal") | Some("low") => "low".to_string(),
        Some("medium") => "medium".to_string(),
        _ => "high".to_string(),
    }
}

// ─── Strict sampling keywords Anthropic (anthropic-messages.ts:1587-1620) ───

const ANTHROPIC_STRICT_UNSUPPORTED_KEYWORDS: &[&str] = &[
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "maxItems",
    "uniqueItems",
    "minContains",
    "maxContains",
    "minProperties",
    "maxProperties",
];

const ANTHROPIC_STRICT_STRING_FORMATS: &[&str] = &[
    "date-time", "time", "date", "duration", "email", "hostname", "uri", "ipv4", "ipv6", "uuid",
];

/// `isAnthropicStrictUnsupportedKeyword`.
pub fn is_anthropic_strict_unsupported_keyword() -> IsUnsupportedKeyword {
    std::sync::Arc::new(|key: &str, value: &Value| {
        if ANTHROPIC_STRICT_UNSUPPORTED_KEYWORDS.contains(&key) {
            return true;
        }
        if key == "minItems" {
            return *value != Value::Number(0.into()) && *value != Value::Number(1.into());
        }
        if key == "format" {
            return match value {
                Value::String(s) => !ANTHROPIC_STRICT_STRING_FORMATS.contains(&s.as_str()),
                _ => true,
            };
        }
        false
    })
}

// ─── convertTools (anthropic-messages.ts:1622-1662) ──────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn convert_tools(
    tools: &[Tool],
    is_oauth: bool,
    supports_eager_tool_input_streaming: bool,
    supports_strict_tools: bool,
    cache_control: Option<&Value>,
    disable_preferred_strict_tools: bool,
) -> Result<Vec<Value>, String> {
    let check = is_anthropic_strict_unsupported_keyword();
    let mut definitions: Vec<Value> = Vec::new();
    for (index, tool) in tools.iter().enumerate() {
        let config_strict_prefer = matches!(
            tool.constrained_sampling,
            Some(crate::types::ConstrainedSamplingFalseOrConfig::Config(
                crate::types::ConstrainedSamplingConfig::JsonSchema { ref strict }
            )) if strict == "prefer"
        );
        let strict: Option<bool> = if disable_preferred_strict_tools && config_strict_prefer {
            None
        } else {
            match resolve_json_schema_strict_sampling(tool, supports_strict_tools, Some(&check)) {
                Ok(v) => v,
                Err(StrictError::Unsupported(message)) => return Err(message),
                Err(StrictError::Other(message)) => return Err(message),
            }
        };
        let parameters = get_json_schema_tool_parameters(tool, strict).map_err(|e| e.message().to_string())?;
        let legacy_input_schema = json!({
            "type": "object",
            "properties": parameters.get("properties").cloned().unwrap_or(json!({})),
            "required": parameters.get("required").cloned().unwrap_or(json!([])),
        });
        let input_schema = if strict == Some(true) {
            let mut merged = match &parameters {
                Value::Object(map) => map.clone(),
                _ => Map::new(),
            };
            if let Value::Object(legacy) = &legacy_input_schema {
                for (k, v) in legacy {
                    merged.insert(k.clone(), v.clone());
                }
            }
            Value::Object(merged)
        } else {
            legacy_input_schema
        };
        let mut definition = Map::new();
        definition.insert(
            "name".to_string(),
            json!(if is_oauth { to_claude_code_name(&tool.name) } else { tool.name.clone() }),
        );
        definition.insert("description".to_string(), json!(tool.description));
        if supports_eager_tool_input_streaming {
            definition.insert("eager_input_streaming".to_string(), json!(true));
        }
        if strict == Some(true) {
            definition.insert("strict".to_string(), json!(true));
        }
        definition.insert("input_schema".to_string(), input_schema);
        if let Some(cache_control) = cache_control {
            if index == tools.len() - 1 {
                definition.insert("cache_control".to_string(), cache_control.clone());
            }
        }
        definitions.push(Value::Object(definition));
    }
    Ok(definitions)
}

// ─── convertMessages (anthropic-messages.ts:1333-1558) ──────────────────────

pub fn normalize_tool_call_id(id: &str) -> String {
    let units = crate::jssemantics::utf16_units(id);
    let mut out = String::with_capacity(units.len().min(64));
    for &u in units.iter().take(64) {
        match u {
            0x61..=0x7A | 0x41..=0x5A | 0x30..=0x39 | 0x5F | 0x2D => out.push(u as u8 as char),
            _ => out.push('_'),
        }
    }
    out
}

/// `convertToolResult` (anthropic-messages.ts:1337-1344).
pub fn convert_tool_result(msg: &crate::types::ToolResultMessage, content: Option<&[TextOrImage]>) -> Value {
    let content = content.unwrap_or(match &msg.content {
        crate::types::ToolResultContent::Blocks(blocks) => blocks,
        crate::types::ToolResultContent::Null => &[],
    });
    json!({
        "type": "tool_result",
        "tool_use_id": msg.tool_call_id,
        "content": convert_content_blocks(content),
        "is_error": msg.is_error,
    })
}

#[derive(Debug, Default, Clone)]
pub struct ConvertedAnthropicMessages {
    pub messages: Vec<Value>,
    pub assistant_levels: Vec<(usize, String)>,
}

#[allow(clippy::too_many_arguments)]
pub fn convert_messages(
    transformed_messages: &[Message],
    is_oauth: bool,
    cache_control: Option<&Value>,
    allow_empty_signature: bool,
    managed_provider: Option<&str>,
    convert_tool_definitions: Option<&dyn Fn(&[Tool]) -> Result<Vec<Value>, String>>,
) -> Result<ConvertedAnthropicMessages, String> {
    let mut params: Vec<Value> = Vec::new();
    let mut assistant_levels: Vec<(usize, String)> = Vec::new();
    let mut pending_system_messages: Vec<Value> = Vec::new();

    let mut i = 0usize;
    while i < transformed_messages.len() {
        let msg = &transformed_messages[i];
        match msg {
            Message::System(sys) => {
                let text = render_system_message_update(sys);
                let mut blocks: Vec<Value> = Vec::new();
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": sanitize_surrogates(&text) }));
                }
                if let Some(convert_tool_definitions) = convert_tool_definitions {
                    let added: Vec<Tool> = sys.tools_added.clone().unwrap_or_default();
                    let redefined: Vec<&str> = added.iter().map(|t| t.name.as_str()).collect();
                    for tool in sys.tools_removed.iter().flatten() {
                        if redefined.contains(&tool.name.as_str()) {
                            continue;
                        }
                        blocks.push(json!({
                            "type": "tool_removal",
                            "tool": { "type": "tool_reference",
                                      "name": if is_oauth { to_claude_code_name(&tool.name) } else { tool.name.clone() } },
                        }));
                    }
                    for definition in convert_tool_definitions(&added)? {
                        blocks.push(json!({ "type": "tool_addition", "tool": { "type": "tool_definition", "definition": definition } }));
                    }
                }
                if !blocks.is_empty() {
                    pending_system_messages.push(json!({ "role": "system", "content": blocks }));
                }
            }
            Message::User(user) => match &user.content {
                crate::types::UserContent::Str(content) => {
                    if !js_trim(content).is_empty() {
                        params.push(json!({ "role": "user", "content": sanitize_surrogates(content) }));
                    }
                }
                crate::types::UserContent::Blocks(content) => {
                    let blocks: Vec<Value> = content
                        .iter()
                        .map(|item| match item {
                            TextOrImage::Text(t) => json!({ "type": "text", "text": sanitize_surrogates(&t.text) }),
                            image => convert_image_block(image),
                        })
                        .collect();
                    let filtered: Vec<Value> = blocks
                        .into_iter()
                        .filter(|b| {
                            if b["type"] == "text" {
                                !js_trim(b["text"].as_str().unwrap_or("")).is_empty()
                            } else {
                                true
                            }
                        })
                        .collect();
                    if filtered.is_empty() {
                        i += 1;
                        continue;
                    }
                    params.push(json!({ "role": "user", "content": filtered }));
                }
                crate::types::UserContent::Null => {}
            },
            Message::Assistant(assistant) => {
                let mut blocks: Vec<Value> = Vec::new();
                for block in &assistant.content {
                    match block {
                        AssistantBlock::Text(text) => {
                            if js_trim(&text.text).is_empty() {
                                continue;
                            }
                            blocks.push(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }));
                        }
                        AssistantBlock::Thinking(thinking) => {
                            if thinking.redacted == Some(true) {
                                blocks.push(json!({
                                    "type": "redacted_thinking",
                                    "data": thinking.thinking_signature.clone().unwrap_or_default(),
                                }));
                                continue;
                            }
                            let signature = thinking.thinking_signature.clone();
                            let has_signature = signature
                                .as_deref()
                                .map(|s| !js_trim(s).is_empty())
                                .unwrap_or(false);
                            if js_trim(&thinking.thinking).is_empty() && !has_signature {
                                continue;
                            }
                            if !has_signature {
                                if allow_empty_signature {
                                    blocks.push(json!({
                                        "type": "thinking",
                                        "thinking": sanitize_surrogates(&thinking.thinking),
                                        "signature": "",
                                    }));
                                } else {
                                    blocks.push(json!({
                                        "type": "text",
                                        "text": sanitize_surrogates(&thinking.thinking),
                                    }));
                                }
                            } else {
                                blocks.push(json!({
                                    "type": "thinking",
                                    "thinking": sanitize_surrogates(&thinking.thinking),
                                    "signature": signature.unwrap_or_default(),
                                }));
                            }
                        }
                        AssistantBlock::ToolCall(call) => {
                            let resolved_name: Option<Value> = if is_oauth {
                                match call.name.as_ref() {
                                    Some(Value::String(text)) => Some(Value::String(to_claude_code_name(text))),
                                    other => return Err(js_tolowercase_type_error(other)),
                                }
                            } else {
                                call.name.clone()
                            };
                            let mut block = Map::new();
                            block.insert("type".to_string(), json!("tool_use"));
                            block.insert("id".to_string(), json!(call.id));
                            if let Some(name_value) = &resolved_name {
                                block.insert("name".to_string(), name_value.clone());
                            }
                            block.insert("input".to_string(), call.arguments.clone());
                            blocks.push(Value::Object(block));
                        }
                    }
                }
                if blocks.is_empty() {
                    i += 1;
                    continue;
                }
                params.extend(pending_system_messages.drain(..));
                let message_index = params.len();
                params.push(json!({ "role": "assistant", "content": blocks }));
                if let Some(managed) = managed_provider {
                    if assistant.api == "anthropic-messages"
                        && assistant.provider == managed
                        && is_anthropic_effort(assistant.provider_thinking_level.as_deref())
                    {
                        assistant_levels.push((message_index, assistant.provider_thinking_level.clone().unwrap()));
                    }
                }
            }
            Message::ToolResult(_) => {
                let mut tool_results: Vec<Value> = Vec::new();
                let mut error_images: Vec<Value> = Vec::new();
                let mut j = i;
                while j < transformed_messages.len() {
                    if let Message::ToolResult(tool_msg) = &transformed_messages[j] {
                        let split = split_error_tool_result_images(tool_msg);
                        let content: Vec<TextOrImage> = match &split {
                            Some(s) => s.content.clone(),
                            None => match &tool_msg.content {
                                crate::types::ToolResultContent::Blocks(b) => b.clone(),
                                crate::types::ToolResultContent::Null => Vec::new(),
                            },
                        };
                        tool_results.push(convert_tool_result(tool_msg, Some(&content)));
                        if let Some(split) = split {
                            error_images.push(json!({ "type": "text", "text": split.caption }));
                            for image in &split.images {
                                error_images.push(convert_image_block(image));
                            }
                        }
                        j += 1;
                    } else {
                        break;
                    }
                }
                i = j - 1;
                let mut content = tool_results;
                content.extend(error_images);
                params.push(json!({ "role": "user", "content": content }));
            }
        }
        i += 1;
    }
    params.extend(pending_system_messages.drain(..));

    if let Some(cache_control) = cache_control {
        if let Some(last_message) = params.last_mut() {
            let role = last_message["role"].as_str().unwrap_or("");
            if role == "user" || role == "system" {
                if let Some(content) = last_message.get_mut("content") {
                    match content {
                        Value::Array(blocks) => {
                            if let Some(last_block) = blocks.last_mut() {
                                let btype = last_block["type"].as_str().unwrap_or("");
                                if matches!(
                                    btype,
                                    "text" | "image" | "tool_result" | "tool_addition" | "tool_removal"
                                ) {
                                    last_block["cache_control"] = cache_control.clone();
                                }
                            }
                        }
                        Value::String(text) => {
                            *content = json!([{ "type": "text", "text": text, "cache_control": cache_control }]);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(ConvertedAnthropicMessages { messages: params, assistant_levels })
}

/// `isAnthropicEffort` (anthropic-messages.ts:1560-1562).
pub fn is_anthropic_effort(value: Option<&str>) -> bool {
    matches!(value, Some("low") | Some("medium") | Some("high") | Some("xhigh") | Some("max"))
}

/// `insertThinkingLevelMessages` (anthropic-messages.ts:1564-1578).
pub fn insert_thinking_level_messages(converted: &ConvertedAnthropicMessages, active_effort: &str) -> Vec<Value> {
    let mut messages: Vec<Value> = Vec::new();
    let levels: BTreeMap<usize, &String> = converted.assistant_levels.iter().map(|(k, v)| (*k, v)).collect();
    for (index, message) in converted.messages.iter().enumerate() {
        if let Some(effort) = levels.get(&index) {
            messages.push(json!({ "role": "system", "content": [], "output_config": { "effort": effort } }));
        }
        messages.push(message.clone());
    }
    messages.push(json!({ "role": "system", "content": [], "output_config": { "effort": active_effort } }));
    messages
}

/// `shouldUseFineGrainedToolStreamingBeta` (anthropic-messages.ts:1580-1585).
pub fn should_use_fine_grained_tool_streaming_beta(model: &Model, messages: &[Message]) -> bool {
    !get_current_tools(messages).is_empty()
        && !get_anthropic_compat(model).supports_eager_tool_input_streaming
}

// ─── getBetaFeatures (anthropic-messages.ts:1111-1153) ──────────────────────

pub fn get_beta_features(
    model: &Model,
    messages: &[Message],
    is_oauth: bool,
    native_tool_changes: bool,
    options: Option<&AnthropicOptions>,
) -> Result<Vec<String>, String> {
    let mut configured: Option<Value> = None;
    for headers in [model.headers.as_ref(), options.and_then(|o| o.headers.as_ref())] {
        if let Some(headers) = headers {
            for (name, value) in headers {
                if name.to_lowercase() == "anthropic-beta" {
                    configured = Some(value.clone());
                }
            }
        }
    }
    if let Some(configured) = configured {
        if configured.is_null() {
            return Ok(Vec::new());
        }
        if let Some(features) = configured.as_str() {
            let mut out: Vec<String> = Vec::new();
            for feature in features.split(',') {
                let trimmed = js_trim(feature);
                if trimmed.is_empty() {
                    continue;
                }
                if !out.iter().any(|t| t == &trimmed) {
                    out.push(trimmed.to_string());
                }
            }
            return Ok(out);
        }
        return Err("anthropic-beta header value must be a string".to_string());
    }

    let mut features: Vec<String> = Vec::new();
    if is_oauth {
        features.push("claude-code-20250219".to_string());
        features.push("oauth-2025-04-20".to_string());
    }
    if should_use_fine_grained_tool_streaming_beta(model, messages) {
        features.push(FINE_GRAINED_TOOL_STREAMING_BETA.to_string());
    }
    let thinking_enabled = matches!(options.and_then(|o| o.thinking_enabled), Some(true));
    let interleaved = options.and_then(|o| o.interleaved_thinking).unwrap_or(true);
    if model.reasoning
        && thinking_enabled
        && interleaved
        && !get_anthropic_compat(model).force_adaptive_thinking
    {
        features.push(INTERLEAVED_THINKING_BETA.to_string());
    }
    if should_use_server_side_fallback_beta(model) {
        features.push(SERVER_SIDE_FALLBACK_BETA.to_string());
    }
    if get_anthropic_compat(model).supports_mid_convo_effort {
        features.push(MID_CONVERSATION_OUTPUT_CONFIG_BETA.to_string());
        features.push(THINKING_BINDING_CONTROLS_BETA.to_string());
    }
    if native_tool_changes {
        features.push(INLINE_TOOLS_BETA.to_string());
    }
    Ok(features)
}

// ─── AnthropicOptions (anthropic-messages.ts:239-299) ────────────────────────

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnthropicOptions {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub headers: Option<Map<String, Value>>,
    #[serde(default)]
    pub env: Option<Map<String, Value>>,
    #[serde(default)]
    pub cache_retention: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default, deserialize_with = "de_identity")]
    pub identity: Option<ClientIdentity>,
    #[serde(default)]
    pub thinking_enabled: Option<bool>,
    #[serde(default)]
    pub thinking_budget_tokens: Option<f64>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub thinking_display: Option<String>,
    #[serde(default)]
    pub interleaved_thinking: Option<bool>,
    #[serde(default)]
    pub tool_choice: Option<Value>,
    #[serde(default)]
    pub max_tokens: Option<f64>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub metadata: Option<Value>,
    #[serde(default)]
    pub timeout_ms: Option<f64>,
    #[serde(default)]
    pub max_retries: Option<f64>,
}

fn de_identity<'de, D>(deserializer: D) -> Result<Option<ClientIdentity>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(crate::identity::identity_from_value))
}

#[derive(Debug, Clone)]
pub struct BuiltParams {
    pub params: Value,
    pub has_preferred_strict_tools: bool,
    pub provider_thinking_level: Option<String>,
}

pub fn build_params(
    model: &Model,
    messages: &[Message],
    is_oauth: bool,
    options: Option<&AnthropicOptions>,
    disable_preferred_strict_tools: bool,
    clock_ms: f64,
) -> Result<BuiltParams, String> {
    let cache = get_cache_control(model, options.and_then(|o| o.cache_retention.as_deref()), options.and_then(|o| o.env.as_ref()));
    let cache_control = cache.get("cacheControl");
    let compat = get_anthropic_compat(model);
    let initial_system_message = get_initial_system_message(messages);
    let initial_system_text = initial_system_message.map(get_system_message_text).unwrap_or_default();
    let supports_images = model.input.iter().any(|i| i.as_str() == "image");
    let transformed = transform_messages(
        messages,
        &model.provider,
        &model.api,
        &model.id,
        supports_images,
        crate::transform_messages::NormalizeToolCallId::Fn(std::sync::Arc::new(normalize_tool_call_id)),
        clock_ms,
    );
    let conversation_messages: Vec<Message> = if initial_system_message.is_some() {
        transformed.iter().skip(1).cloned().collect()
    } else {
        transformed.clone()
    };
    let has_preferred_strict_tools_cell = std::cell::RefCell::new(false);
    let convert_defs = |tools: &[Tool], tool_cache_control: Option<&Value>| -> Result<Vec<Value>, String> {
        let definitions = convert_tools(
            tools,
            is_oauth,
            compat.supports_eager_tool_input_streaming,
            compat.supports_strict_tools,
            tool_cache_control,
            disable_preferred_strict_tools,
        )?;
        for (index, definition) in definitions.iter().enumerate() {
            let config = tools.get(index).and_then(|t| t.constrained_sampling.as_ref());
            if definition.get("strict").and_then(Value::as_bool) == Some(true) {
                if let Some(crate::types::ConstrainedSamplingFalseOrConfig::Config(
                    crate::types::ConstrainedSamplingConfig::JsonSchema { strict },
                )) = config
                {
                    if strict == "prefer" {
                        *has_preferred_strict_tools_cell.borrow_mut() = true;
                    }
                }
            }
        }
        Ok(definitions)
    };
    let convert_tool_definitions = |tools: &[Tool]| convert_defs(tools, None);
    let initial_tools: Vec<Tool> = initial_system_message
        .and_then(|m| m.tools_added.clone())
        .unwrap_or_default();
    let native_tool_changes = compat.supports_mid_convo_system_messages
        && compat.supports_mid_convo_tool_changes
        && !initial_tools.is_empty();
    let thinking_disabled = model.reasoning
        && matches!(options.and_then(|o| o.thinking_enabled), Some(false))
        && model
            .thinking_level_map
            .as_ref()
            .and_then(|m| m.get("off"))
            .map(|v| !v.is_null())
            .unwrap_or(false);
    let effort_messages = compat.supports_mid_convo_effort && !thinking_disabled;
    let converted = convert_messages(
        &conversation_messages,
        is_oauth,
        cache_control,
        compat.allow_empty_signature,
        if effort_messages { Some(model.provider.as_str()) } else { None },
        if native_tool_changes { Some(&convert_tool_definitions) } else { None },
    )?;
    let active_effort = options
        .and_then(|o| o.effort.clone())
        .unwrap_or_else(|| "high".to_string());
    let beta_features = get_beta_features(model, messages, is_oauth, native_tool_changes, options)?;
    let mut params = Map::new();
    params.insert("model".to_string(), json!(model.id));
    params.insert(
        "messages".to_string(),
        Value::Array(if effort_messages {
            insert_thinking_level_messages(&converted, &active_effort)
        } else {
            converted.messages.clone()
        }),
    );
    let max_tokens = options
        .and_then(|o| o.max_tokens)
        .unwrap_or(model.max_tokens);
    params.insert("max_tokens".to_string(), json!(max_tokens));
    params.insert("stream".to_string(), json!(true));
    if !beta_features.is_empty() {
        params.insert("betas".to_string(), json!(beta_features));
    }

    if is_oauth {
        let mut system: Vec<Value> = Vec::new();
        let mut first = json!({ "type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude." });
        if let Some(cc) = cache_control {
            first["cache_control"] = cc.clone();
        }
        system.push(first);
        if !initial_system_text.is_empty() {
            let mut block = json!({ "type": "text", "text": sanitize_surrogates(&initial_system_text) });
            if let Some(cc) = cache_control {
                block["cache_control"] = cc.clone();
            }
            system.push(block);
        }
        params.insert("system".to_string(), Value::Array(system));
    } else if !initial_system_text.is_empty() {
        let mut block = json!({ "type": "text", "text": sanitize_surrogates(&initial_system_text) });
        if let Some(cc) = cache_control {
            block["cache_control"] = cc.clone();
        }
        params.insert("system".to_string(), json!([block]));
    }

    if options.and_then(|o| o.temperature).is_some()
        && !matches!(options.and_then(|o| o.thinking_enabled), Some(true))
        && !compat.supports_mid_convo_effort
        && compat.supports_temperature
    {
        params.insert("temperature".to_string(), json!(options.and_then(|o| o.temperature)));
    }

    let tool_cache_control = if compat.supports_cache_control_on_tools { cache_control } else { None };
    if native_tool_changes {
        let mut tools = convert_defs(&initial_tools, tool_cache_control)?;
        tools.push(deferred_tool_placeholder());
        params.insert("tools".to_string(), Value::Array(tools));
    } else {
        let tools = get_current_tools(messages);
        if !tools.is_empty() {
            params.insert("tools".to_string(), Value::Array(convert_defs(&tools, tool_cache_control)?));
        }
    }

    if thinking_disabled {
        params.insert("thinking".to_string(), json!({ "type": "disabled" }));
    } else if effort_messages {
        params.insert(
            "thinking".to_string(),
            json!({
                "type": "adaptive",
                "display": options.and_then(|o| o.thinking_display.clone()).unwrap_or_else(|| "summarized".to_string()),
                "block_binding": { "prefix_mismatch_behavior": "drop_block" },
            }),
        );
        params.insert("output_config".to_string(), json!({ "effort": "low" }));
    } else if model.reasoning && matches!(options.and_then(|o| o.thinking_enabled), Some(true)) {
        let display = options
            .and_then(|o| o.thinking_display.clone())
            .unwrap_or_else(|| "summarized".to_string());
        if compat.force_adaptive_thinking {
            let thinking = json!({ "type": "adaptive", "display": display });
            if let Some(effort) = options.and_then(|o| o.effort.clone()) {
                params.insert("output_config".to_string(), json!({ "effort": effort }));
            }
            params.insert("thinking".to_string(), thinking);
        } else {
            let budget = options.and_then(|o| o.thinking_budget_tokens).unwrap_or(0.0);
            let budget = if budget != 0.0 { budget } else { 1024.0 };
            params.insert("thinking".to_string(), json!({ "type": "enabled", "budget_tokens": budget, "display": display }));
        }
    }

    if let Some(metadata) = options.and_then(|o| o.metadata.as_ref()) {
        if let Some(user_id) = metadata.get("user_id").and_then(Value::as_str) {
            params.insert("metadata".to_string(), json!({ "user_id": user_id }));
        }
    }

    if let Some(tool_choice) = options.and_then(|o| o.tool_choice.as_ref()) {
        match tool_choice {
            Value::String(choice) => {
                params.insert("tool_choice".to_string(), json!({ "type": choice }));
            }
            other => {
                params.insert("tool_choice".to_string(), other.clone());
            }
        }
    }

    if !compat.allowed_fallback_models.is_empty() {
        let fallbacks: Vec<Value> = compat
            .allowed_fallback_models
            .iter()
            .map(|f| match f.get("model") {
                Some(m) => json!({ "model": m }),
                None => json!({}),
            })
            .collect();
        params.insert("fallbacks".to_string(), Value::Array(fallbacks));
    }

    Ok(BuiltParams {
        params: Value::Object(params),
        has_preferred_strict_tools: has_preferred_strict_tools_cell.into_inner(),
        provider_thinking_level: if effort_messages { Some(active_effort) } else { None },
    })
}

#[derive(Debug, Clone)]
pub struct LlmApiError {
    pub status: Option<u16>,
    pub error_type: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct LlmHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_chunks: Vec<String>,
}

pub trait LlmHttp {
    /// `client.beta.messages.create(params, requestOptions).asResponse()`.
    fn beta_messages_create_as_response(
        &self,
        params: &Value,
        request_options: &Value,
    ) -> Result<LlmHttpResponse, LlmApiError>;
}

struct OpenBlock {
    content_index: usize,
    arguments: Option<ToolCallArgumentsStream>,
}

#[derive(Debug, Default)]
pub struct StreamResult {
    pub events: Vec<Value>,
    pub client_config: Option<ClientConfig>,
}

pub fn stream(
    model: &Model,
    messages: &[Message],
    options: Option<&AnthropicOptions>,
    transport: &dyn LlmHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> StreamResult {
    let mut events: Vec<Value> = Vec::new();
    let mut client_config_out: Option<ClientConfig> = None;
    let normalized_messages = crate::transcript::resolve_transcript(
        messages,
        get_anthropic_compat(model).supports_mid_convo_system_messages,
    );
    let messages: &[Message] = &normalized_messages;
    let mut output = AssistantMessage {
        role: Some("assistant".to_string()),
        content: Vec::new(),
        api: model.api.clone(),
        provider: model.provider.clone(),
        model: model.id.clone(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            cache_write_1h: None,
            reasoning: None,
            total_tokens: 0.0,
            cost: UsageCost {
                input: 0.0,
                output: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
                total: 0.0,
                total_from_provider: None,
            },
        },
        stop_reason: StopReason::Pending,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: clock_ms,
        duration_ms: None,
    };
    let push_event = |events: &mut Vec<Value>, event: Value| {
        events.push(event);
    };
    let snapshot = |output: &AssistantMessage| serde_json::to_value(output).unwrap_or(Value::Null);

    let mut run = || -> Result<(), String> {
        let mut usage_model = model.clone();
        let mut input_transformations: Option<Vec<Value>> = None;

        let api_key = options.and_then(|o| o.api_key.as_deref());
        let federation = get_anthropic_federation(model, api_key, options.and_then(|o| o.headers.as_ref()), options.and_then(|o| o.env.as_ref()));
        if federation.is_none() {
            assert_request_auth(&model.provider, api_key, options.and_then(|o| o.headers.as_ref()))?;
        }

        let mut copilot_dynamic_headers: Option<Vec<(String, String)>> = None;
        if model.provider == "github-copilot" {
            let has_images = has_copilot_vision_input(messages);
            copilot_dynamic_headers = Some(
                build_copilot_dynamic_headers(messages, has_images)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            );
        }

        let cache_retention = resolve_cache_retention(options.and_then(|o| o.cache_retention.as_deref()), options.and_then(|o| o.env.as_ref()));
        let cache_session_id = if cache_retention == "none" { None } else { options.and_then(|o| o.session_id.as_deref()) };

        let client_config = create_client(
            model,
            api_key,
            options.and_then(|o| o.headers.as_ref()),
            copilot_dynamic_headers,
            cache_session_id,
            federation.as_ref(),
            options.and_then(|o| o.identity.as_ref()),
            runtime,
        );
        client_config_out = Some(client_config.clone());

        let mut request_options = Map::new();
        if let Some(timeout) = options.and_then(|o| o.timeout_ms) {
            request_options.insert("timeout".to_string(), json!(timeout));
        }
        request_options.insert("maxRetries".to_string(), json!(0));

        let mut disable_preferred_strict_tools = false;
        let response: LlmHttpResponse = loop {
            let built = build_params(model, messages, client_config.is_oauth_token, options, disable_preferred_strict_tools, clock_ms)?;
            if let Some(level) = &built.provider_thinking_level {
                output.provider_thinking_level = Some(level.clone());
            }
            match transport.beta_messages_create_as_response(&built.params, &Value::Object(request_options.clone())) {
                Ok(response) => break response,
                Err(error) => {
                    let retriable_syntax = matches!(
                        error.status,
                        Some(400)
                    ) && error.error_type.as_deref() == Some("invalid_request_error")
                        && ["The compiled grammar is too large", "Too many strict tools (", "Schemas contains too many parameters with union types ("]
                            .iter()
                            .any(|needle| error.message.contains(needle));
                    if disable_preferred_strict_tools || !built.has_preferred_strict_tools || !retriable_syntax {
                        return Err(error.message);
                    }
                    disable_preferred_strict_tools = true;
                    let diagnostic = crate::diagnostics::AssistantMessageDiagnostic {
                        kind: "anthropic_strict_tools_fallback".to_string(),
                        timestamp: clock_ms,
                        error: Some(crate::diagnostics::DiagnosticErrorInfo {
                            name: None,
                            message: error.message.clone(),
                            stack: None,
                            code: None,
                        }),
                        details: Some([(
                            "reason".to_string(),
                            Value::String("strict_tool_limits_exceeded".to_string()),
                        )]
                        .into_iter()
                        .collect()),
                    };
                    output.diagnostics = Some(
                        crate::diagnostics::append_assistant_message_diagnostic(
                            output
                                .diagnostics
                                .take()
                                .unwrap_or_default()
                                .into_iter()
                                .filter_map(|v| serde_json::from_value(v).ok())
                                .collect(),
                            diagnostic,
                        )
                        .into_iter()
                        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
                        .collect(),
                    );
                }
            }
        };

        push_event(
            &mut events,
            json!({ "type": "start", "partial": snapshot(&output) }),
        );

        let mut open_blocks: BTreeMap<u64, OpenBlock> = BTreeMap::new();
        let mut process_event = |event: Value| -> Result<(), String> {
            let event_type = event.get("type").and_then(Value::as_str).unwrap_or("").to_string();
            match event_type.as_str() {
                "message_start" => {
                    let message = &event["message"];
                    output.response_id = message.get("id").and_then(Value::as_str).map(str::to_string);
                    if let Some(transformations) = message.get("input_transformations").filter(|t| t.is_array()) {
                        input_transformations = Some(transformations.as_array().cloned().unwrap_or_default());
                    }
                    if let Some(response_model) = message.get("model").and_then(Value::as_str) {
                        if response_model != model.id {
                            output.response_model = Some(response_model.to_string());
                        }
                    }
                    if let Some(response_model) = message.get("model").and_then(Value::as_str) {
                        let fallback_cost = if response_model == model.id {
                            None
                        } else {
                            get_anthropic_compat(model)
                                .allowed_fallback_models
                                .iter()
                                .find(|f| {
                                    f.get("provider").and_then(Value::as_str) == Some(model.provider.as_str())
                                        && f.get("model").and_then(Value::as_str) == Some(response_model)
                                })
                                .and_then(|f| f.get("cost").cloned())
                        };
                        if let Some(cost) = fallback_cost {
                            let parsed: crate::types::ModelCost = serde_json::from_value(cost)
                                .map_err(|e| format!("invalid fallback cost: {e}"))?;
                            usage_model = {
                                let mut m = (*model).clone();
                                m.id = response_model.to_string();
                                m.cost = parsed;
                                m
                            };
                        }
                    }
                    let usage = &message["usage"];
                    let num_or_zero = |v: &Value| -> f64 {
                        match v {
                            Value::Number(n) => n.as_f64().unwrap_or(0.0),
                            _ => 0.0,
                        }
                    };
                    output.usage.input = num_or_zero(&usage["input_tokens"]);
                    output.usage.output = num_or_zero(&usage["output_tokens"]);
                    output.usage.cache_read = num_or_zero(&usage["cache_read_input_tokens"]);
                    output.usage.cache_write = num_or_zero(&usage["cache_creation_input_tokens"]);
                    output.usage.cache_write_1h = Some(num_or_zero(&usage["cache_creation"]["ephemeral_1h_input_tokens"]));
                    output.usage.total_tokens =
                        output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
                    calculate_cost(&crate::types::AnyModel::Chat(Box::new(usage_model.clone())), &mut output.usage);
                }
                "content_block_start" => {
                    let content_block = &event["content_block"];
                    let block_type = content_block.get("type").and_then(Value::as_str).unwrap_or("");
                    let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                    if block_type == "fallback" {
                        if !output.content.is_empty() {
                            return Err("Anthropic performed an unsupported mid-output model fallback".to_string());
                        }
                        return Ok(());
                    }
                    if block_type == "text" {
                        output.content.push(AssistantBlock::Text(crate::types::TextContent {
                            text: content_block.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                            text_signature: None,
                        }));
                        open_blocks.insert(index, OpenBlock { content_index: output.content.len() - 1, arguments: None });
                        push_event(
                            &mut events,
                            json!({ "type": "text_start", "contentIndex": output.content.len() - 1, "partial": snapshot(&output) }),
                        );
                    } else if block_type == "thinking" {
                        output.content.push(AssistantBlock::Thinking(ThinkingContent {
                            thinking: content_block.get("thinking").and_then(Value::as_str).unwrap_or("").to_string(),
                            thinking_signature: Some(content_block.get("signature").and_then(Value::as_str).unwrap_or("").to_string()),
                            redacted: None,
                        }));
                        open_blocks.insert(index, OpenBlock { content_index: output.content.len() - 1, arguments: None });
                        push_event(
                            &mut events,
                            json!({ "type": "thinking_start", "contentIndex": output.content.len() - 1, "partial": snapshot(&output) }),
                        );
                    } else if block_type == "redacted_thinking" {
                        output.content.push(AssistantBlock::Thinking(ThinkingContent {
                            thinking: "[Reasoning redacted]".to_string(),
                            thinking_signature: Some(content_block.get("data").and_then(Value::as_str).unwrap_or("").to_string()),
                            redacted: Some(true),
                        }));
                        open_blocks.insert(index, OpenBlock { content_index: output.content.len() - 1, arguments: None });
                        push_event(
                            &mut events,
                            json!({ "type": "thinking_start", "contentIndex": output.content.len() - 1, "partial": snapshot(&output) }),
                        );
                    } else if block_type == "tool_use" {
                        let name_raw: Option<Value> = content_block.get("name").cloned();
                        let current_tools = get_current_tools(messages);
                        let name: Option<Value> = if client_config.is_oauth_token {
                            match &name_raw {
                                Some(Value::String(text)) => {
                                    Some(Value::String(from_claude_code_name(text, Some(&current_tools))))
                                }
                                other => {
                                    if !current_tools.is_empty() {
                                        return Err(js_tolowercase_type_error(other.as_ref()));
                                    }
                                    other.clone()
                                }
                            }
                        } else {
                            name_raw
                        };
                        output.content.push(AssistantBlock::ToolCall(ToolCall {
                            id: content_block.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                            name,
                            arguments: match content_block.get("input") {
                                Some(Value::Null) | None => json!({}),
                                Some(input) => input.clone(),
                            },
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }));
                        open_blocks.insert(
                            index,
                            OpenBlock {
                                content_index: output.content.len() - 1,
                                arguments: Some(ToolCallArgumentsStream::new()),
                            },
                        );
                        push_event(
                            &mut events,
                            json!({ "type": "toolcall_start", "contentIndex": output.content.len() - 1, "partial": snapshot(&output) }),
                        );
                    }
                }
                "content_block_delta" => {
                    let delta = &event["delta"];
                    let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
                    let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                    if delta_type == "input_json_delta" {
                        let open = open_blocks.get_mut(&index);
                        if let Some(open) = open {
                            if open.arguments.is_some() {
                                if let AssistantBlock::ToolCall(call) = &mut output.content[open.content_index] {
                                    let arguments = match delta.get("partial_json") {
                                        None => {
                                            return Err("undefined is not an object (evaluating 'text.length')".to_string());
                                        }
                                        Some(Value::Null) => {
                                            return Err("null is not an object (evaluating 'text.length')".to_string());
                                        }
                                        Some(Value::String(s)) => {
                                            open.arguments.as_mut().unwrap().append(s)
                                        }
                                        Some(other) => {
                                            open.arguments.as_mut().unwrap().append_non_string(other)
                                        }
                                    };
                                    call.arguments = arguments;
                                    push_event(
                                        &mut events,
                                        json!({ "type": "toolcall_delta", "contentIndex": open.content_index, "delta": delta.get("partial_json").cloned().unwrap_or(Value::Null), "partial": snapshot(&output) }),
                                    );
                                }
                            }
                        }
                    } else {
                    let open = open_blocks.get(&index);
                    if delta_type == "text_delta" {
                        if let Some(open) = open {
                            if let AssistantBlock::Text(text) = &mut output.content[open.content_index] {
                                let (piece, raw) = anthropic_delta_parts(delta, "text");
                                text.text.push_str(&piece);
                                let mut event = Map::new();
                                event.insert("type".into(), json!("text_delta"));
                                event.insert("contentIndex".into(), json!(open.content_index));
                                if let Some(raw) = raw {
                                    event.insert("delta".into(), raw);
                                }
                                event.insert("partial".into(), snapshot(&output));
                                push_event(&mut events, Value::Object(event));
                            }
                        }
                    } else if delta_type == "thinking_delta" {
                        if let Some(open) = open {
                            if let AssistantBlock::Thinking(thinking) = &mut output.content[open.content_index] {
                                let (piece, raw) = anthropic_delta_parts(delta, "thinking");
                                thinking.thinking.push_str(&piece);
                                let mut event = Map::new();
                                event.insert("type".into(), json!("thinking_delta"));
                                event.insert("contentIndex".into(), json!(open.content_index));
                                if let Some(raw) = raw {
                                    event.insert("delta".into(), raw);
                                }
                                event.insert("partial".into(), snapshot(&output));
                                push_event(&mut events, Value::Object(event));
                            }
                        }
                    } else if delta_type == "signature_delta" {
                        if let Some(open) = open {
                            if let AssistantBlock::Thinking(thinking) = &mut output.content[open.content_index] {
                                let (piece, _raw) = anthropic_delta_parts(delta, "signature");
                                let signature = thinking.thinking_signature.clone().unwrap_or_default();
                                thinking.thinking_signature = Some(format!("{signature}{piece}"));
                            }
                        }
                    }
                    }
                }
                "content_block_stop" => {
                    let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let open = open_blocks.remove(&index);
                    if let Some(open) = open {
                        let content_index = open.content_index;
                        match &mut output.content[content_index] {
                            AssistantBlock::Text(text) => {
                                push_event(
                                    &mut events,
                                    json!({ "type": "text_end", "contentIndex": content_index, "content": text.text, "partial": snapshot(&output) }),
                                );
                            }
                            AssistantBlock::Thinking(thinking) => {
                                push_event(
                                    &mut events,
                                    json!({ "type": "thinking_end", "contentIndex": content_index, "content": thinking.thinking, "partial": snapshot(&output) }),
                                );
                            }
                            AssistantBlock::ToolCall(call) => {
                                if let Some(arguments) = &open.arguments {
                                    let finished = arguments.finish();
                                    call.arguments = finished.get("arguments").cloned().unwrap_or(json!({}));
                                    call.arguments_error = finished.get("argumentsError").and_then(Value::as_str).map(str::to_string);
                                }
                                push_event(
                                    &mut events,
                                    json!({ "type": "toolcall_end", "contentIndex": content_index, "toolCall": serde_json::to_value(&output.content[content_index]).unwrap_or(Value::Null), "partial": snapshot(&output) }),
                                );
                            }
                        }
                    }
                }
                "message_delta" => {
                    if let Some(transformations) = event.get("input_transformations").filter(|t| t.is_array()) {
                        input_transformations = Some(transformations.as_array().cloned().unwrap_or_default());
                    }
                    let delta = &event["delta"];
                    if let Some(reason_value) = delta.get("stop_reason") {
                        if crate::jssemantics::js_truthy(reason_value) {
                        let reason = match reason_value {
                            Value::String(s) => s.clone(),
                            other => crate::jssemantics::js_value_to_string(other),
                        };
                            output.raw_stop_reason = Some(reason.clone());
                            let stop_details = delta.get("stop_details");
                            let (stop_reason, error_message) = map_stop_reason(&reason, stop_details)?;
                            output.stop_reason = stop_reason;
                            if let Some(error_message) = error_message {
                                output.error_message = Some(error_message);
                            }
                        }
                    }
                    let usage = event.get("usage").filter(|u| !u.is_null());
                    if let Some(usage) = usage {
                        let opt_num = |v: Option<&Value>| -> Option<f64> {
                            match v {
                                Some(Value::Number(n)) => Some(n.as_f64().unwrap_or(0.0)),
                                _ => None,
                            }
                        };
                        if let Some(v) = opt_num(usage.get("input_tokens")) {
                            output.usage.input = v;
                        }
                        if let Some(v) = opt_num(usage.get("output_tokens")) {
                            output.usage.output = v;
                        }
                        if let Some(v) = opt_num(usage.get("cache_read_input_tokens")) {
                            output.usage.cache_read = v;
                        }
                        if let Some(v) = opt_num(usage.get("cache_creation_input_tokens")) {
                            output.usage.cache_write = v;
                        }
                        if let Some(v) = opt_num(usage.get("cache_creation").and_then(|c| c.get("ephemeral_1h_input_tokens"))) {
                            output.usage.cache_write_1h = Some(v);
                        }
                        if let Some(v) = opt_num(usage.get("output_tokens_details").and_then(|d| d.get("thinking_tokens"))) {
                            output.usage.reasoning = Some(v);
                        }
                    }
                    output.usage.total_tokens =
                        output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
                    calculate_cost(&crate::types::AnyModel::Chat(Box::new(usage_model.clone())), &mut output.usage);
                    if is_open_router_model_pub(&model.provider, &model.base_url) && usage.is_some() {
                        apply_open_router_reported_cost(&mut output.usage, usage.unwrap());
                    }
                }
                _ => {}
            }
            Ok(())
        };
        pump_anthropic_events(&response.body_chunks, &mut process_event)?;

        if output.stop_reason == StopReason::Pending {
            return Err("Anthropic stream ended without a stop reason".to_string());
        }
        if output.stop_reason == StopReason::Aborted || output.stop_reason == StopReason::Error {
            return Err(output
                .error_message
                .clone()
                .unwrap_or_else(|| "An unknown error occurred".to_string()));
        }
        if let Some(transformations) = &input_transformations {
            if !transformations.is_empty() {
                let mapped: Vec<Value> = transformations
                    .iter()
                    .map(|t| {
                        let mut obj = Map::new();
                        if let Some(ty) = t.get("type") {
                            if !ty.is_null() {
                                obj.insert("type".to_string(), ty.clone());
                            }
                        }
                        if let Some(path) = t.get("path") {
                            if !path.is_null() {
                                obj.insert("path".to_string(), path.clone());
                            }
                        }
                        if let Some(reason) = t.get("reason") {
                            if !reason.is_null() {
                                obj.insert("reason".to_string(), reason.clone());
                            }
                        }
                        Value::Object(obj)
                    })
                    .collect();
                let diagnostic = crate::diagnostics::AssistantMessageDiagnostic {
                    kind: "anthropic_input_transformations".to_string(),
                    timestamp: clock_ms,
                    error: None,
                    details: Some([("transformations".to_string(), Value::Array(mapped))]
                        .into_iter()
                        .collect()),
                };
                output.diagnostics = Some(
                    crate::diagnostics::append_assistant_message_diagnostic(
                        output
                            .diagnostics
                            .take()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|v| serde_json::from_value(v).ok())
                            .collect(),
                        diagnostic,
                    )
                    .into_iter()
                    .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
                    .collect(),
                );
            }
        }
        push_event(
            &mut events,
            json!({ "type": "done", "reason": output.stop_reason, "message": snapshot(&output) }),
        );
        Ok(())
    };

    match run() {
        Ok(()) => {}
        Err(message) => {
            output.stop_reason = StopReason::Error;
            output.error_message = Some(message);
            push_event(
                &mut events,
                json!({ "type": "error", "reason": output.stop_reason, "error": snapshot(&output) }),
            );
        }
    }
    StreamResult { events, client_config: client_config_out }
}
