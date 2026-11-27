use std::collections::VecDeque;

use serde_json::{json, Map, Value};

use crate::azure_openai_config::url as whatwg_url;
use crate::diagnostics::AssistantMessageDiagnostic;
use crate::error_body::{normalize_provider_error, SdkError};
use crate::event_stream::AssistantMessageEventStream;
use crate::identity::{get_client_version, identity_from_value, ClientIdentity, UserAgentMode};
use crate::jssemantics::{js_truthy, js_value_to_string, utf16_len};
use crate::openai_completions::{js_add, js_max_with_zero, js_mul, js_sub, JsNum};
use crate::openai_responses_shared::JsKey;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::transform_messages::{split_error_tool_result_images, transform_messages, NormalizeToolCallId};
use crate::types::Model;

pub const STOP_REASON_END_TURN: &str = "end_turn";
pub const STOP_REASON_STOP_SEQUENCE: &str = "stop_sequence";
pub const STOP_REASON_MAX_TOKENS: &str = "max_tokens";
pub const STOP_REASON_MODEL_CONTEXT_WINDOW_EXCEEDED: &str = "model_context_window_exceeded";
pub const STOP_REASON_TOOL_USE: &str = "tool_use";
pub const CACHE_TTL_ONE_HOUR: &str = "1h";
pub const CONVERSATION_ROLE_ASSISTANT: &str = "assistant";

const EMPTY_TEXT_PLACEHOLDER: &str = "<empty>";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const REDACTED_THINKING_PLACEHOLDER: &str = "[Reasoning redacted]";
const BEDROCK_DATA_RETENTION_DOCS_URL: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html";

fn bedrock_error_prefix(name: &str) -> Option<&'static str> {
    match name {
        "InternalServerException" => Some("Internal server error"),
        "ModelStreamErrorException" => Some("Model stream error"),
        "ValidationException" => Some("Validation error"),
        "ThrottlingException" => Some("Throttling error"),
        "ServiceUnavailableException" => Some("Service unavailable"),
        _ => None,
    }
}

const INITIAL_TICK: i64 = 0;
const SEND_BASE_TICK: i64 = 2;
const ITEM_BASE_TICK: i64 = 6;
const ITEM_STRIDE: i64 = 3;
const CUSTOM_HEADERS_EXTRA: i64 = 3;
const EXCEPTION_UNWIND_EXTRA: i64 = 2;
const LOOP_EXIT_BASE: i64 = 4;
const READ_QUEUE_DELTA: i64 = 2;
const WAKE_DELTA: i64 = 3;

#[derive(Debug, Clone)]
pub enum BedrockError {
    ServiceException { name: String, error: SdkError },
    Other { name: Option<String>, error: SdkError },
}

pub fn bedrock_error_from_thrown(thrown: &Value) -> BedrockError {
    let name = thrown.get("name").and_then(Value::as_str);
    if let Some(name) = name {
        if name.ends_with("Exception") {
            return BedrockError::ServiceException {
                name: name.to_string(),
                error: bedrock_sdk_error_from_descriptor(thrown, true),
            };
        }
    }
    BedrockError::Other {
        name: name.map(str::to_string),
        error: bedrock_sdk_error_from_descriptor(thrown, true),
    }
}

fn bedrock_sdk_error_from_descriptor(descriptor: &Value, stream_level: bool) -> SdkError {
    let mut owned = descriptor.clone();
    if stream_level {
        if let Some(Value::Null) = descriptor.get("message") {
            if let Some(obj) = owned.as_object_mut() {
                obj.insert("message".to_string(), json!("null"));
            }
        }
    }
    if let Some(metadata) = descriptor.get("$metadata") {
        if let Some(obj) = owned.as_object_mut() {
            obj.entry("metadata".to_string()).or_insert_with(|| metadata.clone());
        }
    }
    SdkError::from_descriptor(&owned)
}

pub fn bedrock_error_from_descriptor_arm(descriptor: &Value) -> BedrockError {
    let name = descriptor.get("name").and_then(Value::as_str);
    if let Some(name) = name {
        if name.ends_with("Exception") {
            return BedrockError::ServiceException {
                name: name.to_string(),
                error: bedrock_sdk_error_from_descriptor(descriptor, false),
            };
        }
    }
    BedrockError::Other {
        name: name.map(str::to_string),
        error: bedrock_sdk_error_from_descriptor(descriptor, false),
    }
}

pub fn bedrock_error_from_item(key: &str, value: &Value) -> BedrockError {
    let name = format!("{}{}", key[..1].to_ascii_uppercase(), &key[1..]);
    if value.is_object() {
        BedrockError::ServiceException {
            name,
            error: bedrock_sdk_error_from_descriptor(value, true),
        }
    } else {
        BedrockError::Other {
            name: None,
            error: match value {
                Value::Null => SdkError::NonError(Value::Null),
                v => SdkError::NonError(v.clone()),
            },
        }
    }
}

impl BedrockError {
    fn service_exception_name(&self) -> Option<&str> {
        match self {
            BedrockError::ServiceException { name, .. } => Some(name),
            BedrockError::Other { .. } => None,
        }
    }

    fn error_name(&self) -> Option<&str> {
        match self {
            BedrockError::ServiceException { name, .. } => Some(name),
            BedrockError::Other { name, error } => match error {
                SdkError::Error { .. } => name.as_deref(),
                _ => None,
            },
        }
    }

    fn metadata(&self) -> Option<&Value> {
        match self {
            BedrockError::ServiceException { error, .. } | BedrockError::Other { error, .. } => match error {
                SdkError::Error { metadata, .. } => metadata.as_ref(),
                _ => None,
            },
        }
    }

    /// `normalizeProviderError(error)` — non-Error → safeJsonStringify.
    fn normalize(&self) -> crate::error_body::NormalizedProviderError {
        match self {
            BedrockError::ServiceException { error, .. } | BedrockError::Other { error, .. } => {
                normalize_provider_error(error)
            }
        }
    }
}

// ── Boundary trait ──────────────────────────────────────────────────────────

pub struct BedrockSendOk {
    /// `response.$metadata` — {httpStatusCode, requestId?} (stub).
    pub metadata: Value,
    pub items: Vec<Value>,
}

pub struct BedrockSendErr {
    pub error: BedrockError,
}

pub trait BedrockSdk {
    fn construct(&self, config: &Value);
    fn send(&self, input: &Value, header_overlay: Option<&[(String, Value)]>) -> Result<BedrockSendOk, BedrockSendErr>;
}

fn get_provider_env_value_raw(name: &str, env: Option<&Map<String, Value>>) -> Option<Value> {
    let value = env?.get(name)?;
    if js_truthy(value) {
        Some(value.clone())
    } else {
        None
    }
}

const DEFAULT_PROXY_PORTS: &[(&str, i64)] = &[
    ("ftp", 21),
    ("gopher", 70),
    ("http", 80),
    ("https", 443),
    ("ws", 80),
    ("wss", 443),
];

fn default_proxy_port(protocol: &str) -> i64 {
    DEFAULT_PROXY_PORTS
        .iter()
        .find(|(scheme, _)| *scheme == protocol)
        .map(|(_, port)| *port)
        .unwrap_or(0)
}

fn get_proxy_env(key: &str, env: Option<&Map<String, Value>>) -> String {
    let lowercase = key.to_ascii_lowercase();
    let uppercase = key.to_ascii_uppercase();
    let lower_value = get_provider_env_value_raw(&lowercase, env);
    let upper_value = get_provider_env_value_raw(&uppercase, env);
    let picked = lower_value.or(upper_value);
    match picked {
        Some(value) if js_truthy(&value) => js_value_to_string(&value),
        _ => String::new(),
    }
}

fn strip_brackets(host: &str) -> &str {
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        &host[1..host.len() - 1]
    } else {
        host
    }
}

/// `parseNoProxyEntry` (node-http-proxy.ts:52-82).
fn parse_no_proxy_entry(entry: &str) -> Option<(String, i64)> {
    let trimmed = crate::jssemantics::js_trim(entry).to_lowercase();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('[') {
        if let Some(closing) = trimmed.find(']') {
            let host = trimmed[1..closing].to_string();
            let rest = &trimmed[closing + 1..];
            if let Some(port_str) = rest.strip_prefix(':') {
                let port = parse_int_10(port_str);
                return Some((host, port.unwrap_or(0)));
            }
            return Some((host, 0));
        }
    }

    if trimmed.contains(':') && trimmed.split(':').count() > 2 {
        return Some((trimmed.clone(), 0));
    }

    let colon_index = trimmed.rfind(':');
    if let Some(colon) = colon_index {
        if trimmed[colon..].len() == 1 || trimmed.find(':') == Some(colon) {
            let host = trimmed[..colon].to_string();
            if let Some(port) = parse_int_10(&trimmed[colon + 1..]) {
                return Some((host, port));
            }
        }
    }

    Some((trimmed.clone(), 0))
}

fn parse_int_10(input: &str) -> Option<i64> {
    let trimmed: &str = crate::jssemantics::js_trim(input);
    let (sign, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    let value: i128 = digits.parse::<i128>().unwrap_or(i128::from(i64::MAX));
    let value = if value > i128::from(i64::MAX) { i128::from(i64::MAX) } else { value };
    Some(sign * value as i64)
}

/// `shouldProxyHostname` (node-http-proxy.ts:84-118).
fn should_proxy_hostname(hostname: &str, port: i64, env: Option<&Map<String, Value>>) -> bool {
    let no_proxy = get_proxy_env("no_proxy", env).to_lowercase();
    if no_proxy.is_empty() {
        return true;
    }
    if no_proxy == "*" {
        return false;
    }

    let normalized_target_host = strip_brackets(&hostname.to_lowercase()).to_string();

    no_proxy
        .split(|c: char| c == ',' || crate::jssemantics::is_js_ws(c))
        .all(|entry| {
            let Some((host, parsed_port)) = parse_no_proxy_entry(entry) else {
                return true;
            };
            if parsed_port != 0 && parsed_port != port {
                return true;
            }
            let mut domain = strip_brackets(&host).to_string();
            if domain.starts_with("*.") {
                domain = domain[2..].to_string();
            } else if domain.starts_with('.') || domain.starts_with('*') {
                domain = domain[1..].to_string();
            }
            if domain.is_empty() {
                return true;
            }
            if normalized_target_host == domain {
                return false;
            }
            if normalized_target_host.ends_with(&format!(".{domain}")) {
                return false;
            }
            true
        })
}

/// `getProxyForUrl` (node-http-proxy.ts:120-137).
fn get_proxy_for_url(target_url: &str, env: Option<&Map<String, Value>>) -> String {
    let Some(parsed) = whatwg_url::parse(target_url) else {
        return String::new();
    };
    if parsed.host.is_empty() {
        return String::new();
    }
    let protocol = parsed.scheme.clone();
    let hostname = strip_brackets(&parsed.host).to_string();
    let port = parsed
        .explicit_port
        .map(i64::from)
        .unwrap_or_else(|| default_proxy_port(&protocol));
    if !should_proxy_hostname(&hostname, port, env) {
        return String::new();
    }

    let mut proxy = {
        let protocol_proxy = get_proxy_env(&format!("{protocol}_proxy"), env);
        if protocol_proxy.is_empty() {
            get_proxy_env("all_proxy", env)
        } else {
            protocol_proxy
        }
    };
    if !proxy.is_empty() && !proxy.contains("://") {
        proxy = format!("{protocol}://{proxy}");
    }
    proxy
}

pub const UNSUPPORTED_PROXY_PROTOCOL_MESSAGE: &str =
    "Unsupported proxy protocol. SOCKS and PAC proxy URLs are not supported; use an HTTP or HTTPS proxy URL.";

pub fn resolve_http_proxy_url_for_target(
    target_url: &str,
    env: Option<&Map<String, Value>>,
) -> Result<Option<String>, String> {
    let proxy = get_proxy_for_url(target_url, env);
    if proxy.is_empty() {
        return Ok(None);
    }
    let proxy_url = whatwg_url::parse(&proxy).ok_or_else(|| {
        format!(
            "Invalid proxy URL {}: Invalid URL",
            crate::utf16_json::js_json_stringify_utf16(&Value::String(proxy.clone()))
        )
    })?;
    if proxy_url.scheme != "http" && proxy_url.scheme != "https" {
        return Err(format!(
            "{UNSUPPORTED_PROXY_PROTOCOL_MESSAGE} Got {}:",
            proxy_url.scheme
        ));
    }
    Ok(Some(proxy_url.to_href()))
}

// ── Config client ───────────────────────────────────────────────────────────

fn bedrock_user_agent(identity: Option<&ClientIdentity>) -> Value {
    let mode = identity
        .and_then(|i| i.user_agent.as_ref())
        .map(|mode| mode.clone())
        .unwrap_or(UserAgentMode::Detailed);
    match mode {
        UserAgentMode::Custom(custom) => json!(custom),
        UserAgentMode::Short => json!([["pi"]]),
        UserAgentMode::Detailed => json!([["pi", get_client_version(identity)]]),
    }
}

pub fn get_standard_bedrock_endpoint_region(base_url: Option<&str>) -> Option<String> {
    let base_url = base_url?;
    let parsed = whatwg_url::parse(base_url)?;
    let hostname = parsed.host.to_lowercase();
    let rest = hostname.strip_prefix("bedrock-runtime")?;
    let rest = rest.strip_prefix("-fips").unwrap_or(rest);
    let rest = rest.strip_prefix('.')?;
    let (region, suffix) = rest.split_once('.')?;
    if region.is_empty() || !region.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return None;
    }
    if suffix != "amazonaws.com" && suffix != "amazonaws.com.cn" {
        return None;
    }
    Some(region.to_string())
}

pub fn should_use_explicit_bedrock_endpoint(
    base_url: &str,
    configured_region: Option<&str>,
    has_ambient_configured_profile: bool,
) -> bool {
    let endpoint_region = get_standard_bedrock_endpoint_region(Some(base_url));
    match endpoint_region {
        None => true,
        Some(_) => configured_region.is_none() && !has_ambient_configured_profile,
    }
}

fn get_configured_bedrock_region(options: &Map<String, Value>) -> Option<Value> {
    options
        .get("region")
        .cloned()
        .filter(js_truthy)
        .or_else(|| get_provider_env_value_raw("AWS_REGION", options.get("env").and_then(Value::as_object)))
        .or_else(|| {
            get_provider_env_value_raw("AWS_DEFAULT_REGION", options.get("env").and_then(Value::as_object))
        })
}

fn get_configured_bedrock_credentials(env: Option<&Map<String, Value>>) -> Option<Value> {
    let access_key_id = get_provider_env_value_raw("AWS_ACCESS_KEY_ID", env);
    let secret_access_key = get_provider_env_value_raw("AWS_SECRET_ACCESS_KEY", env);
    let (access_key_id, secret_access_key) = match (access_key_id, secret_access_key) {
        (Some(a), Some(s)) => (a, s),
        _ => return None,
    };
    let session_token = get_provider_env_value_raw("AWS_SESSION_TOKEN", env);
    let mut credentials = Map::new();
    credentials.insert("accessKeyId".to_string(), access_key_id);
    credentials.insert("secretAccessKey".to_string(), secret_access_key);
    if let Some(token) = session_token {
        credentials.insert("sessionToken".to_string(), token);
    }
    Some(Value::Object(credentials))
}

fn is_gov_cloud_bedrock_target(model: &Model, options: &Map<String, Value>) -> bool {
    let region = get_configured_bedrock_region(options);
    if let Some(region) = region {
        if js_value_to_string(&region).to_lowercase().starts_with("us-gov-") {
            return true;
        }
    }
    let model_id = model.id.to_lowercase();
    model_id.starts_with("us-gov.") || model_id.starts_with("arn:aws-us-gov:")
}

pub fn build_client_config(model: &Model, options: &Map<String, Value>) -> Result<Value, ProxyPrologError> {
    let env_record = options.get("env").and_then(Value::as_object);
    let identity = options.get("identity").and_then(identity_from_value);

    // `options.profile || options.env?.AWS_PROFILE` — truthy chain RAW.
    let options_profile = options
        .get("profile")
        .cloned()
        .filter(js_truthy)
        .or_else(|| get_provider_env_value_raw("AWS_PROFILE", env_record));
    let mut config = Map::new();
    let options_profile_shadow = options_profile.clone();
    let profile = options_profile
        .or_else(|| get_provider_env_value_raw("AWS_PROFILE", env_record));
    if let Some(profile) = profile {
        config.insert("profile".to_string(), profile);
    }
    config.insert("customUserAgent".to_string(), bedrock_user_agent(identity.as_ref()));

    let configured_region = get_configured_bedrock_region(options);
    let has_ambient_configured_profile = false;
    let endpoint_region = get_standard_bedrock_endpoint_region(Some(model.base_url.as_str()));
    let use_explicit_endpoint = should_use_explicit_bedrock_endpoint(
        &model.base_url,
        configured_region.as_ref().and_then(Value::as_str),
        has_ambient_configured_profile,
    );
    if use_explicit_endpoint {
        config.insert("endpoint".to_string(), json!(model.base_url));
    }

    // Bearer token resolution.
    let skip_auth = get_provider_env_value_raw("AWS_BEDROCK_SKIP_AUTH", env_record)
        .map(|v| v == json!("1"))
        .unwrap_or(false);
    let bearer_token = options
        .get("bearerToken")
        .cloned()
        .filter(js_truthy)
        .or_else(|| options.get("apiKey").cloned().filter(js_truthy))
        .or_else(|| get_provider_env_value_raw("AWS_BEARER_TOKEN_BEDROCK", env_record));
    let use_bearer_token = bearer_token.is_some() && !skip_auth;

    let arn_region = arn_region_of(&model.id);
    let region = match arn_region {
        Some(region) => Some(json!(region)),
        None => configured_region.clone().filter(|v| js_truthy(v)),
    }
    .or_else(|| match (&endpoint_region, use_explicit_endpoint) {
        (Some(region), true) => Some(json!(region)),
        _ => None,
    })
    .or_else(|| if !has_ambient_configured_profile { Some(json!("us-east-1")) } else { None });
    if let Some(region) = region {
        config.insert("region".to_string(), region);
    }

    if skip_auth {
        config.insert(
            "credentials".to_string(),
            json!({"accessKeyId": "dummy-access-key", "secretAccessKey": "dummy-secret-key"}),
        );
    }

    let credentials = get_configured_bedrock_credentials(env_record);
    if !skip_auth && credentials.is_some() && options_profile_shadow.is_none() {
        config.insert("credentials".to_string(), credentials.unwrap());
    }

    let proxy_url = resolve_http_proxy_url_for_target(&model.base_url, env_record)
        .map_err(|message| ProxyPrologError { message })?;
    if let Some(proxy_url) = proxy_url {
        config.insert(
            "requestHandler".to_string(),
            json!({"args": {
                "httpAgent": {"__proxy": proxy_url},
                "httpsAgent": {"__proxy": proxy_url},
            }}),
        );
    } else if get_provider_env_value_raw("AWS_BEDROCK_FORCE_HTTP1", env_record)
        .map(|v| v == json!("1"))
        .unwrap_or(false)
    {
        config.insert("requestHandler".to_string(), json!({"args": {}}));
    }

    if use_bearer_token {
        config.insert(
            "token".to_string(),
            json!({"token": bearer_token.unwrap_or(Value::Null)}),
        );
        config.insert("authSchemePreference".to_string(), json!(["httpBearerAuth"]));
    }

    Ok(Value::Object(config))
}

pub struct ProxyPrologError {
    #[allow(dead_code)]
    pub message: String,
}

fn arn_region_of(model_id: &str) -> Option<String> {
    let rest = model_id.strip_prefix("arn:aws")?;
    let after_partition = match rest.strip_prefix('-') {
        Some(after_dash) => {
            let end = after_dash
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
                .unwrap_or(after_dash.len());
            if end == 0 {
                return None;
            }
            let partition = &after_dash[..end];
            if partition.starts_with('-') || partition.ends_with('-') {
            }
            &after_dash[end..]
        }
        None => rest,
    };
    let after_bedrock = after_partition.strip_prefix(":bedrock:")?;
    let region_end = after_bedrock
        .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .unwrap_or(after_bedrock.len());
    if region_end == 0 {
        return None;
    }
    let region = &after_bedrock[..region_end];
    let after_region = &after_bedrock[region_end..];
    if !after_region.starts_with(':') {
        return None;
    }
    Some(region.to_string())
}

// ── Model match helpers ─────────────────────────────────────────────────────

fn get_model_match_candidates(model_id: &str, model_name: Option<&str>) -> Vec<String> {
    let values: Vec<&str> = match model_name {
        Some(name) => vec![model_id, name],
        None => vec![model_id],
    };
    values
        .iter()
        .flat_map(|value| {
            let lower = value.to_lowercase();
            let replaced = replace_whitespace_punct_run(&lower);
            vec![lower, replaced]
        })
        .collect()
}

fn replace_whitespace_punct_run(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_run = false;
    for c in value.chars() {
        if c == '_' || c == '.' || c == ':' || crate::jssemantics::is_js_ws(c) {
            if !in_run {
                out.push('-');
                in_run = true;
            }
        } else {
            in_run = false;
            out.push(c);
        }
    }
    out
}

fn includes_any(candidates: &[String], needles: &[&str]) -> bool {
    candidates.iter().any(|s| needles.iter().any(|n| s.contains(n)))
}

pub fn supports_adaptive_thinking(model_id: &str, model_name: Option<&str>) -> bool {
    let candidates = get_model_match_candidates(model_id, model_name);
    includes_any(
        &candidates,
        &[
            "opus-4-6",
            "opus-4-7",
            "opus-4-8",
            "opus-5",
            "sonnet-4-6",
            "sonnet-5",
            "haiku-5",
            "fable-5",
        ],
    )
}

fn supports_native_xhigh_effort(model: &Model) -> bool {
    let candidates = get_model_match_candidates(&model.id, Some(&model.name));
    includes_any(
        &candidates,
        &["opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable-5"],
    )
}

fn supports_thinking_block_binding(model: &Model) -> bool {
    supports_native_xhigh_effort(model)
}

pub fn is_anthropic_claude_model(model: &Model) -> bool {
    let id = model.id.to_lowercase();
    let name = model.name.to_lowercase();
    id.contains("anthropic.claude")
        || id.contains("anthropic/claude")
        || name.contains("anthropic.claude")
        || name.contains("anthropic/claude")
        || name.contains("claude")
}

pub fn supports_prompt_caching(model: &Model, env: Option<&Map<String, Value>>) -> bool {
    let candidates = get_model_match_candidates(&model.id, Some(&model.name));
    let has_claude_ref = candidates.iter().any(|s| s.contains("claude"));
    if !has_claude_ref {
        if get_provider_env_value_raw("AWS_BEDROCK_FORCE_CACHE", env)
            .map(|v| v == json!("1"))
            .unwrap_or(false)
        {
            return true;
        }
        return false;
    }
    if includes_any(&candidates, &["fable-5", "opus-5", "sonnet-5", "haiku-5"]) {
        return true;
    }
    if candidates.iter().any(|s| s.contains("-4-")) {
        return true;
    }
    if candidates.iter().any(|s| s.contains("claude-3-7-sonnet")) {
        return true;
    }
    if candidates.iter().any(|s| s.contains("claude-3-5-haiku")) {
        return true;
    }
    false
}

fn supports_thinking_signature(model: &Model) -> bool {
    is_anthropic_claude_model(model)
}

// ── Thinking payload ────────────────────────────────────────────────────────

pub fn map_thinking_level_to_effort(model: &Model, level: &Value) -> String {
    if level.as_str() == Some("xhigh") && supports_native_xhigh_effort(model) {
        return "xhigh".to_string();
    }
    let mapped = if js_truthy(level) {
        model
            .thinking_level_map
            .as_ref()
            .and_then(|map| map.get(&js_map_key(level)))
            .cloned()
    } else {
        None
    };
    if let Some(mapped) = mapped.filter(|m| m.is_string()) {
        return js_value_to_string(&mapped);
    }
    match level.as_str() {
        Some("minimal") | Some("low") => "low".to_string(),
        Some("medium") => "medium".to_string(),
        Some("high") => "high".to_string(),
        _ => "high".to_string(),
    }
}

fn js_map_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => crate::jssemantics::js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items
            .iter()
            .map(crate::jssemantics::js_value_to_string)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

pub fn resolve_cache_retention(
    cache_retention: Option<&Value>,
    env: Option<&Map<String, Value>>,
) -> Value {
    if let Some(retention) = cache_retention.filter(|v| js_truthy(v)) {
        return retention.clone();
    }
    if get_provider_env_value_raw("PI_CACHE_RETENTION", env).as_ref().and_then(Value::as_str) == Some("long") {
        return json!("long");
    }
    json!("short")
}

pub fn build_system_prompt(
    system_prompt: Option<&str>,
    model: &Model,
    cache_retention: &Value,
    env: Option<&Map<String, Value>>,
) -> Option<Value> {
    let system_prompt = system_prompt?;
    let mut blocks = vec![json!({"text": crate::sanitize_unicode::sanitize_surrogates(system_prompt)})];
    if cache_retention.as_str() != Some("none") && supports_prompt_caching(model, env) {
        let mut cache_point = Map::new();
        cache_point.insert("type".to_string(), json!("default"));
        if cache_retention.as_str() == Some("long") {
            cache_point.insert("ttl".to_string(), json!(CACHE_TTL_ONE_HOUR));
        }
        blocks.push(json!({"cachePoint": Value::Object(cache_point)}));
    }
    Some(json!(blocks))
}

pub fn normalize_tool_call_id(id: &str) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(id.len());
    for c in id.encode_utf16() {
        let is_id_char =
            (48..=57).contains(&c) || (65..=90).contains(&c) || (97..=122).contains(&c) || c == b'_' as u16 || c == b'-' as u16;
        if is_id_char {
            units.push(c);
        } else {
            units.push(b'_' as u16);
        }
    }
    if units.len() > 64 {
        String::from_utf16_lossy(&units[..64])
    } else {
        String::from_utf16_lossy(&units)
    }
}

fn create_non_blank_text_block(text: &str) -> Option<Value> {
    let sanitized = crate::sanitize_unicode::sanitize_surrogates(text);
    if crate::jssemantics::js_trim(&sanitized).is_empty() {
        None
    } else {
        Some(json!({"text": sanitized}))
    }
}

fn create_required_text_block(text: &str) -> Value {
    create_non_blank_text_block(text).unwrap_or_else(|| json!({"text": EMPTY_TEXT_PLACEHOLDER}))
}

pub fn sanitize_bedrock_document(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sanitize_bedrock_document).collect()),
        Value::Object(entries) => {
            let mut out = Map::new();
            for (key, nested) in entries {
                if !key.is_empty() {
                    out.insert(key.clone(), sanitize_bedrock_document(nested));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn create_image_block(mime_type: &str, data: &str) -> Result<Value, String> {
    let format = match mime_type {
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Err(format!("Unknown image type: {mime_type}")),
    };
    let bytes = base64_to_bytes(data)?;
    Ok(json!({"source": {"bytes": bytes}, "format": format}))
}

fn base64_to_bytes(data: &str) -> Result<Value, String> {
    let binary = crate::openai_codex_responses::atob_forgiving(data)
        .map_err(|()| "The string contains invalid characters.".to_string())?;
    let mut out = Map::new();
    for (index, byte) in binary.bytes().enumerate() {
        out.insert(index.to_string(), json!(byte));
    }
    Ok(Value::Object(out))
}

fn btoa(binary: &str) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = binary.chars().map(|c| {
        let code = c as u32;
        debug_assert!(code <= 0xFF);
        code as u8
    }).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).map(|b| *b as u32);
        let b2 = chunk.get(2).map(|b| *b as u32);
        out.push(ALPHABET[(b0 >> 2) as usize] as char);
        out.push(ALPHABET[(((b0 & 0x03) << 4) | b1.map(|b| b >> 4).unwrap_or(0)) as usize] as char);
        if b1.is_some() {
            out.push(ALPHABET[(((b1.unwrap() & 0x0F) << 2) | b2.map(|b| b >> 6).unwrap_or(0)) as usize] as char);
        } else {
            out.push('=');
        }
        if b2.is_some() {
            out.push(ALPHABET[(b2.unwrap() & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn decode_redacted_content(signature: Option<&str>) -> Option<Value> {
    let signature = signature?;
    if signature.is_empty() {
        return None;
    }
    base64_to_bytes(signature).ok()
}

const SUBARRAY_UNDEFINED_MESSAGE: &str = "chunk.subarray is not a function. (In 'chunk.subarray(i, i + WINDOW)', 'chunk.subarray' is undefined)";

fn bytes_to_base64(chunks: &[Value]) -> Result<String, String> {
    let mut binary = String::new();
    for chunk in chunks {
        let length = js_length_of(chunk);
        if length == 0 {
            continue;
        }
        match chunk {
            Value::Object(obj) => {
                let mut keys: Vec<(usize, u32)> = obj
                    .iter()
                    .filter_map(|(k, v)| {
                        k.parse::<usize>()
                            .ok()
                            .zip(v.as_u64().map(|n| n as u32))
                    })
                    .collect();
                if keys.is_empty() {
                    return Err(SUBARRAY_UNDEFINED_MESSAGE.to_string());
                }
                keys.sort_by_key(|(index, _)| *index);
                for (_, byte) in keys {
                    if let Some(c) = char::from_u32(byte) {
                        binary.push(c);
                    }
                }
            }
            _ => return Err(SUBARRAY_UNDEFINED_MESSAGE.to_string()),
        }
    }
    Ok(btoa(&binary))
}

fn js_length_of(chunk: &Value) -> usize {
    match chunk {
        Value::String(s) => crate::jssemantics::utf16_len(s),
        Value::Array(items) => items.len(),
        Value::Object(entries) => entries
            .get("length")
            .and_then(|v| v.as_u64())
            .map(|n| n.min(usize::MAX as u64) as usize)
            .unwrap_or(0),
        _ => 0,
    }
}

fn convert_tool_result_content(content: &[crate::types::TextOrImage]) -> Result<Vec<Value>, String> {
    let mut result: Vec<Value> = Vec::new();
    for block in content {
        match block {
            crate::types::TextOrImage::Image(image) => {
                // Union member ToolResultContentBlock → `{image: …}` wrapper.
                result.push(json!({"image": create_image_block(&image.mime_type, &image.data)?}));
            }
            crate::types::TextOrImage::Text(text) => {
                if let Some(text_block) = create_non_blank_text_block(&text.text) {
                    result.push(text_block);
                }
            }
        }
    }
    if result.is_empty() {
        result.push(json!({"text": EMPTY_TEXT_PLACEHOLDER}));
    }
    Ok(result)
}

// ── convertMessages ─────────────────────────────────────────────────────────

pub fn convert_messages(
    context_messages: &[crate::types::Message],
    model: &Model,
    cache_retention: &Value,
    env: Option<&Map<String, Value>>,
    clock_ms: f64,
) -> Result<Vec<Value>, String> {
    let without_initial = crate::transcript::without_initial_system_message(context_messages);
    let transformed = transform_messages(
        &without_initial,
        &model.provider,
        &model.api,
        &model.id,
        model.input.iter().any(|m| matches!(m, crate::types::ModelInputModality::Image)),
        NormalizeToolCallId::Fn(std::sync::Arc::new(normalize_tool_call_id)),
        clock_ms,
    );

    let mut result: Vec<Value> = Vec::new();
    let mut i = 0;
    while i < transformed.len() {
        let message = &transformed[i];
        match message {
            crate::types::Message::User(user) => {
                let mut content: Vec<Value> = Vec::new();
                match &user.content {
                    crate::types::UserContent::Str(text) => {
                        content.push(create_required_text_block(text));
                    }
                    crate::types::UserContent::Blocks(blocks) => {
                        for block in blocks {
                            match block {
                                crate::types::TextOrImage::Text(text) => {
                                    if let Some(text_block) = create_non_blank_text_block(&text.text) {
                                        content.push(text_block);
                                    }
                                }
                                crate::types::TextOrImage::Image(image) => {
                                    content.push(json!({"image": create_image_block(&image.mime_type, &image.data)?}));
                                }
                            }
                        }
                        if content.is_empty() {
                            content.push(json!({"text": EMPTY_TEXT_PLACEHOLDER}));
                        }
                    }
                    crate::types::UserContent::Null => {
                        content.push(json!({"text": EMPTY_TEXT_PLACEHOLDER}));
                    }
                }
                result.push(json!({"role": "user", "content": content}));
            }
            crate::types::Message::Assistant(assistant) => {
                if assistant.content.is_empty() {
                    i += 1;
                    continue;
                }
                let mut content_blocks: Vec<Value> = Vec::new();
                for block in &assistant.content {
                    match block {
                        crate::types::AssistantBlock::Text(text) => {
                            if let Some(text_block) = create_non_blank_text_block(&text.text) {
                                content_blocks.push(text_block);
                            }
                        }
                        crate::types::AssistantBlock::ToolCall(tool_call) => {
                            let mut tool_use = Map::new();
                            tool_use.insert("toolUseId".to_string(), json!(tool_call.id));
                            if let Some(name_value) = &tool_call.name {
                                tool_use.insert("name".to_string(), name_value.clone());
                            }
                            tool_use.insert(
                                "input".to_string(),
                                sanitize_bedrock_document(&tool_call.arguments),
                            );
                            content_blocks.push(json!({ "toolUse": Value::Object(tool_use) }));
                        }
                        crate::types::AssistantBlock::Thinking(thinking) => {
                            if thinking.redacted.unwrap_or(false) {
                                if let Some(redacted) =
                                    decode_redacted_content(thinking.thinking_signature.as_deref())
                                {
                                    content_blocks
                                        .push(json!({"reasoningContent": {"redactedContent": redacted}}));
                                }
                                continue;
                            }
                            let thought = crate::sanitize_unicode::sanitize_surrogates(&thinking.thinking);
                            if crate::jssemantics::js_trim(&thought).is_empty() {
                                continue;
                            }
                            if supports_thinking_signature(model) {
                                let signature = thinking.thinking_signature.as_deref();
                                let signature_blank = match signature {
                                    None => true,
                                    Some(sig) => crate::jssemantics::js_trim(sig).is_empty(),
                                };
                                if signature_blank {
                                    content_blocks.push(json!({"text": thought}));
                                } else {
                                    content_blocks.push(json!({
                                        "reasoningContent": {
                                            "reasoningText": {
                                                "text": thought,
                                                "signature": signature.unwrap_or(""),
                                            }
                                        }
                                    }));
                                }
                            } else {
                                content_blocks.push(json!({
                                    "reasoningContent": {
                                        "reasoningText": {"text": thought}
                                    }
                                }));
                            }
                        }
                    }
                }
                if content_blocks.is_empty() {
                    i += 1;
                    continue;
                }
                result.push(json!({"role": "assistant", "content": content_blocks}));
            }
            crate::types::Message::ToolResult(_) => {
                let mut tool_results: Vec<Value> = Vec::new();
                let mut error_images: Vec<Value> = Vec::new();
                let mut j = i;
                while j < transformed.len() {
                    let crate::types::Message::ToolResult(tool_msg) = &transformed[j] else {
                        break;
                    };
                    let split = if is_anthropic_claude_model(model) {
                        split_error_tool_result_images(tool_msg)
                    } else {
                        None
                    };
                    let content: Vec<crate::types::TextOrImage> = match &split {
                        Some(split) => split.content.clone(),
                        None => match &tool_msg.content {
                            crate::types::ToolResultContent::Blocks(blocks) => blocks.clone(),
                            crate::types::ToolResultContent::Null => Vec::new(),
                        },
                    };
                    let content_blocks = convert_tool_result_content(&content)?;
                    tool_results.push(json!({
                        "toolResult": {
                            "toolUseId": tool_msg.tool_call_id,
                            "content": content_blocks,
                            "status": if tool_msg.is_error { "error" } else { "success" },
                        }
                    }));
                    if let Some(split) = split {
                        error_images.push(json!({"text": split.caption}));
                        for block in &split.images {
                            if let crate::types::TextOrImage::Image(image) = block {
                                error_images.push(json!({"image": create_image_block(&image.mime_type, &image.data)?}));
                            }
                        }
                    }
                    j += 1;
                }
                i = j - 1;
                let mut content = tool_results;
                content.extend(error_images);
                result.push(json!({"role": "user", "content": content}));
            }
            crate::types::Message::System(_) => {
            }
        }
        i += 1;
    }

    if cache_retention.as_str() != Some("none") && supports_prompt_caching(model, env) && !result.is_empty() {
        let last = result.last_mut().unwrap();
        if last.get("role").and_then(Value::as_str) == Some("user") {
            if let Some(content) = last.get_mut("content").and_then(Value::as_array_mut) {
                let mut cache_point = Map::new();
                cache_point.insert("type".to_string(), json!("default"));
                if cache_retention.as_str() == Some("long") {
                    cache_point.insert("ttl".to_string(), json!(CACHE_TTL_ONE_HOUR));
                }
                content.push(json!({"cachePoint": Value::Object(cache_point)}));
            }
        }
    }

    Ok(result)
}

// ── convertToolConfig ───────────────────────────────────────────────────────

pub fn convert_tool_config(
    tools: &[crate::types::Tool],
    tool_choice: Option<&Value>,
    supports_strict_mode: bool,
) -> Result<Option<Value>, String> {
    if tools.is_empty() {
        return Ok(None);
    }
    if tool_choice == Some(&json!("none")) {
        return Ok(None);
    }

    let mut bedrock_tools: Vec<Value> = Vec::new();
    for tool in tools {
        let strict = crate::constrained_sampling::resolve_json_schema_strict_sampling(
            tool,
            supports_strict_mode,
            None,
        )
        .map_err(|error| match error {
            crate::constrained_sampling::StrictError::Unsupported(message) => format!(
                "Tool \"{}\" requires JSON-schema constrained sampling, but {message}.",
                tool.name
            ),
            crate::constrained_sampling::StrictError::Other(message) => message,
        })?;
        let parameters = crate::constrained_sampling::get_json_schema_tool_parameters(tool, strict)
            .map_err(|error| match error {
                crate::constrained_sampling::StrictError::Unsupported(message) => format!(
                    "Tool \"{}\" requires JSON-schema constrained sampling, but {message}.",
                    tool.name
                ),
                crate::constrained_sampling::StrictError::Other(message) => message,
            })?;
        let mut tool_spec = Map::new();
        tool_spec.insert("name".to_string(), json!(tool.name));
        tool_spec.insert("description".to_string(), json!(tool.description));
        tool_spec.insert("inputSchema".to_string(), json!({"json": parameters}));
        if strict == Some(true) {
            tool_spec.insert("strict".to_string(), json!(true));
        }
        bedrock_tools.push(json!({"toolSpec": Value::Object(tool_spec)}));
    }

    let bedrock_tool_choice = match tool_choice {
        Some(value) if value.as_str() == Some("auto") => Some(json!({"auto": {}})),
        Some(value) if value.as_str() == Some("any") => Some(json!({"any": {}})),
        Some(choice) => {
            if choice.get("type").and_then(Value::as_str) == Some("tool") {
                Some(json!({"tool": {"name": choice.get("name").cloned().unwrap_or(Value::Null)}}))
            } else {
                None
            }
        }
        None => None,
    };

    let mut config = Map::new();
    config.insert("tools".to_string(), json!(bedrock_tools));
    if let Some(choice) = bedrock_tool_choice {
        config.insert("toolChoice".to_string(), choice);
    }
    Ok(Some(Value::Object(config)))
}

// ── mapStopReason ───────────────────────────────────────────────────────────

pub fn map_stop_reason(reason: Option<&Value>) -> (String, Option<String>) {
    match reason {
        Some(value) if value.as_str() == Some(STOP_REASON_END_TURN) || value.as_str() == Some(STOP_REASON_STOP_SEQUENCE) => {
            ("stop".to_string(), None)
        }
        Some(value)
            if value.as_str() == Some(STOP_REASON_MAX_TOKENS)
                || value.as_str() == Some(STOP_REASON_MODEL_CONTEXT_WINDOW_EXCEEDED) =>
        {
            ("length".to_string(), None)
        }
        Some(value) if value.as_str() == Some(STOP_REASON_TOOL_USE) => ("toolUse".to_string(), None),
        Some(value) if js_truthy(value) => (
            "error".to_string(),
            Some(format!("Provider stopped with: {}", js_value_to_string(value))),
        ),
        _ => ("error".to_string(), None),
    }
}

// ── buildAdditionalModelRequestFields ───────────────────────────────────────

const OPENAI_GPT_EFFORT: &[(&str, &str)] = &[
    ("minimal", "low"),
    ("low", "low"),
    ("medium", "medium"),
    ("high", "high"),
    ("xhigh", "xhigh"),
    ("max", "max"),
];

const OPENAI_GPT_OSS_EFFORT: &[(&str, &str)] = &[
    ("minimal", "low"),
    ("low", "low"),
    ("medium", "medium"),
    ("high", "high"),
    ("xhigh", "high"),
    ("max", "high"),
];

fn effort_table_lookup(table: &[(&str, &str)], level: &Value) -> Option<Value> {
    let key = js_map_key(level);
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, effort)| json!(effort))
}

pub fn build_additional_model_request_fields(model: &Model, options: &Map<String, Value>) -> Option<Value> {
    let reasoning = options.get("reasoning").cloned().filter(js_truthy)?;
    if !model.reasoning {
        return None;
    }

    if is_anthropic_claude_model(model) {
        let is_gov_cloud = is_gov_cloud_bedrock_target(model, options);
        let display = if is_gov_cloud {
            None
        } else {
            Some(
                options
                    .get("thinkingDisplay")
                    .cloned()
                    .unwrap_or(json!("summarized")),
            )
        };
        let use_block_binding = !is_gov_cloud && supports_thinking_block_binding(model);
        let mut result = Map::new();
        let adaptive = supports_adaptive_thinking(&model.id, Some(&model.name));
        let thinking = if adaptive {
            let mut thinking = Map::new();
            thinking.insert("type".to_string(), json!("adaptive"));
            if let Some(display) = &display {
                thinking.insert("display".to_string(), display.clone());
            }
            if use_block_binding {
                thinking.insert(
                    "block_binding".to_string(),
                    json!({"prefix_mismatch_behavior": "drop_block"}),
                );
            }
            Value::Object(thinking)
        } else {
            let default_budgets: &[(&str, f64)] = &[
                ("minimal", 1024.0),
                ("low", 2048.0),
                ("medium", 8192.0),
                ("high", 16384.0),
                ("xhigh", 16384.0),
                ("max", 16384.0),
            ];
            let level = match reasoning.as_str() {
                Some("xhigh") | Some("max") => "high".to_string(),
                _ => js_value_to_string(&reasoning),
            };
            let budgets = options.get("thinkingBudgets").and_then(Value::as_object);
            let budget = budgets
                .and_then(|b| b.get(&level))
                .cloned()
                .or_else(|| {
                    default_budgets
                        .iter()
                        .find(|(name, _)| *name == js_map_key(&reasoning))
                        .map(|(_, value)| json!(value))
                });
            let mut thinking = Map::new();
            thinking.insert("type".to_string(), json!("enabled"));
            if let Some(budget) = budget {
                thinking.insert("budget_tokens".to_string(), budget);
            }
            if let Some(display) = &display {
                thinking.insert("display".to_string(), display.clone());
            }
            Value::Object(thinking)
        };
        result.insert("thinking".to_string(), thinking);
        let effort = map_thinking_level_to_effort(model, &reasoning);
        result.insert("output_config".to_string(), json!({"effort": effort}));
        if adaptive && use_block_binding {
            result.insert(
                "anthropic_beta".to_string(),
                json!([THINKING_BINDING_CONTROLS_BETA]),
            );
        }
        let interleaved = options
            .get("interleavedThinking")
            .cloned()
            .unwrap_or(json!(true));
        if !adaptive && js_truthy(&interleaved) {
            result.insert(
                "anthropic_beta".to_string(),
                json!(["interleaved-thinking-2025-05-14"]),
            );
        }
        return Some(Value::Object(result));
    }

    let candidates = get_model_match_candidates(&model.id, Some(&model.name));
    if candidates.iter().any(|s| s.contains("gpt-oss")) {
        let mut out = Map::new();
        if let Some(effort) = effort_table_lookup(OPENAI_GPT_OSS_EFFORT, &reasoning) {
            out.insert("reasoning_effort".to_string(), effort);
        }
        return Some(Value::Object(out));
    }
    if candidates.iter().any(|s| s.contains("gpt-")) {
        let mapped = model
            .thinking_level_map
            .as_ref()
            .and_then(|map| map.get(&js_map_key(&reasoning)))
            .cloned();
        let effort = match mapped.filter(|m| m.is_string()) {
            Some(mapped) => mapped,
            None => effort_table_lookup(OPENAI_GPT_EFFORT, &reasoning).unwrap_or(Value::Null),
        };
        return Some(json!({"reasoning": {"effort": effort}}));
    }
    None
}

// ── handleMetadata (usage + cacheWrite1h + cost) ────────────────────────────

pub fn handle_metadata(model: &Model, event: &Value) -> Option<Value> {
    let usage_event = event.get("usage")?;
    if !js_truthy(usage_event) {
        return None;
    }
    let get_raw = |key: &str| -> Value {
        usage_event
            .get(key)
            .cloned()
            .filter(|v| js_truthy(v))
            .unwrap_or(json!(0))
    };
    let input = get_raw("inputTokens");
    let output = get_raw("outputTokens");
    let cache_read = get_raw("cacheReadInputTokens");
    let cache_write = get_raw("cacheWriteInputTokens");
    let cache_write_1h: Option<Value> = usage_event.get("cacheDetails").and_then(|details| {
        if details.is_null() {
            return None;
        }
        let mut total = JsNum::Num(0.0);
        for detail in details.as_array()?.iter() {
            let matches_ttl = detail
                .get("ttl")
                .map(|ttl| ttl.as_str() == Some(CACHE_TTL_ONE_HOUR))
                .unwrap_or(false);
            let addend = if matches_ttl {
                detail
                    .get("inputTokens")
                    .cloned()
                    .unwrap_or(json!(0)) // `?? 0` — nullish → 0
            } else {
                json!(0)
            };
            total = js_add(&total, &JsNum::from_value(&addend));
        }
        Some(total.to_value())
    });
    // `totalTokens || input + output` — falsy → js_add RAW.
    let total_tokens = match usage_event.get("totalTokens") {
        Some(value) if js_truthy(value) => value.clone(),
        _ => js_add(&JsNum::from_value(&input), &JsNum::from_value(&output)).to_value(),
    };

    let mut usage = Map::new();
    usage.insert("input".to_string(), input.clone());
    usage.insert("output".to_string(), output.clone());
    usage.insert("cacheRead".to_string(), cache_read.clone());
    usage.insert("cacheWrite".to_string(), cache_write.clone());
    if let Some(value) = &cache_write_1h {
        usage.insert("cacheWrite1h".to_string(), value.clone());
    }
    usage.insert("totalTokens".to_string(), total_tokens.clone());
    let cost = calculate_cost_value(
        model,
        &input,
        &output,
        &cache_read,
        &cache_write,
        cache_write_1h.as_ref(),
    );
    usage.insert("cost".to_string(), cost);
    Some(Value::Object(usage))
}

fn calculate_cost_value(
    model: &Model,
    input: &Value,
    output: &Value,
    cache_read: &Value,
    cache_write: &Value,
    cache_write_1h: Option<&Value>,
) -> Value {
    let input_num = JsNum::from_value(input);
    let output_num = JsNum::from_value(output);
    let cache_read_num = JsNum::from_value(cache_read);
    let cache_write_num = JsNum::from_value(cache_write);
    let input_tokens_js = js_add(&js_add(&input_num, &cache_read_num), &cache_write_num);
    let rates = model_cost_rates(model, input_tokens_js.to_number());

    // `usage.cacheWrite1h ?? 0` — nullish → 0 (undefined/null → 0).
    let long_write = cache_write_1h
        .filter(|v| !v.is_null())
        .map(|v| JsNum::from_value(v).to_number())
        .unwrap_or(0.0);
    let short_write = js_sub(&cache_write_num, &JsNum::Num(long_write)).to_number();

    let cost_input = js_mul(&JsNum::Num(rates.input / 1_000_000.0), &input_num);
    let cost_output = js_mul(&JsNum::Num(rates.output / 1_000_000.0), &output_num);
    let cost_cache_read = js_mul(&JsNum::Num(rates.cache_read / 1_000_000.0), &cache_read_num);
    let cost_cache_write = JsNum::Num(
        (rates.cache_write * short_write + rates.input * 2.0 * long_write) / 1_000_000.0,
    );
    let total = JsNum::Num(
        cost_input.to_number()
            + cost_output.to_number()
            + cost_cache_read.to_number()
            + cost_cache_write.to_number(),
    );
    json!({
        "input": cost_input.to_value(),
        "output": cost_output.to_value(),
        "cacheRead": cost_cache_read.to_value(),
        "cacheWrite": cost_cache_write.to_value(),
        "total": total.to_value(),
        "totalFromProvider": false,
    })
}

fn model_cost_rates(model: &Model, input_tokens: f64) -> crate::types::ModelCostRates {
    let base = &model.cost;
    let mut rates = crate::types::ModelCostRates::from(base);
    let mut matched_threshold = -1.0f64;
    for tier in base.tiers.iter().flatten() {
        if input_tokens > tier.input_tokens_above && tier.input_tokens_above > matched_threshold {
            rates = crate::types::ModelCostRates::from(tier);
            matched_threshold = tier.input_tokens_above;
        }
    }
    rates
}

// ── formatBedrockError + diagnostic ─────────────────────────────────────────

const MAX_BEDROCK_DIAGNOSTIC_VALUE_CHARS: usize = 200;

fn normalize_diagnostic_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let value = value.as_str()?;
    let trimmed = crate::jssemantics::js_trim(value);
    let units = utf16_len(&trimmed);
    if units == 0 || units > MAX_BEDROCK_DIAGNOSTIC_VALUE_CHARS {
        return None;
    }
    Some(trimmed.to_string())
}

fn extract_bedrock_error_code(error: &BedrockError) -> Option<String> {
    let name = error.error_name()?;
    if !name.ends_with("Exception") {
        return None;
    }
    normalize_diagnostic_value(Some(&json!(name)))
}

pub fn format_bedrock_error(error: &BedrockError) -> String {
    let norm = error.normalize();
    let core = if !norm.message_carries_body && norm.status.is_some() && norm.body.is_some() {
        let status = norm.status.unwrap();
        format!("{}: {}", crate::jssemantics::js_number_to_string(status), norm.body.unwrap())
    } else {
        norm.message.clone()
    };
    let data_retention_hint = if core.to_lowercase().contains("data retention mode") {
        format!(" See {BEDROCK_DATA_RETENTION_DOCS_URL} for supported data retention modes.")
    } else {
        String::new()
    };
    if let Some(name) = error.service_exception_name() {
        let prefix = bedrock_error_prefix(name).unwrap_or(name);
        return format!("{prefix}: {core}{data_retention_hint}");
    }
    format!("{core}{data_retention_hint}")
}

pub fn append_bedrock_failure_diagnostic(
    output: &mut Value,
    error: &BedrockError,
    fallback_request_id: Option<&str>,
    clock_ms: f64,
) {
    let metadata = error.metadata();
    let mut details = Map::new();

    let http_status = metadata
        .and_then(|m| m.get("httpStatusCode"))
        .filter(|v| v.is_number())
        .cloned();
    if let Some(status) = http_status {
        details.insert("status".to_string(), status);
    }

    if let Some(error_code) = extract_bedrock_error_code(error) {
        details.insert("errorCode".to_string(), json!(error_code));
    }

    let request_id = normalize_diagnostic_value(metadata.and_then(|m| m.get("requestId")))
        .or_else(|| fallback_request_id.map(str::to_string));
    if let Some(request_id) = request_id {
        details.insert("requestId".to_string(), json!(request_id));
    }

    if details.is_empty() {
        return;
    }
    let diagnostic = AssistantMessageDiagnostic {
        kind: "bedrock_response_failure".to_string(),
        timestamp: clock_ms,
        error: None,
        details: Some(details),
    };
    let diagnostic_value = serde_json::to_value(&diagnostic).unwrap_or(Value::Null);
    if let Some(obj) = output.as_object_mut() {
        let diagnostics = obj
            .entry("diagnostics")
            .or_insert_with(|| json!([]));
        if let Some(array) = diagnostics.as_array_mut() {
            array.push(diagnostic_value);
        }
    }
}

// ── Stream state (OpenBlocks) ───────────────────────────────────────────────

struct OpenBlock {
    content_index: usize,
    arguments: Option<ToolCallArgumentsStream>,
    redacted_chunks: Option<Vec<Value>>,
}

fn flush_redacted_content(open: &mut OpenBlock, output: &mut Value) -> Result<(), String> {
    let Some(chunks) = open.redacted_chunks.take() else {
        return Ok(());
    };
    let index = open.content_index;
    let Some(block) = output
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|c| c.get_mut(index))
        .and_then(Value::as_object_mut)
    else {
        open.redacted_chunks = Some(chunks);
        return Ok(());
    };
    let is_thinking = block.get("type").and_then(Value::as_str) == Some("thinking");
    if !is_thinking {
        open.redacted_chunks = Some(chunks);
        return Ok(());
    }
    let signature = bytes_to_base64(&chunks).map_err(|message| {
        open.redacted_chunks = Some(chunks);
        message
    })?;
    block.insert("thinkingSignature".to_string(), json!(signature));
    Ok(())
}

fn flush_open_blocks(
    open_blocks: &mut Vec<(JsKey, OpenBlock)>,
    output: &mut Value,
) -> Result<(), String> {
    for (_, open) in open_blocks.iter_mut() {
        flush_redacted_content(open, output)?;
    }
    open_blocks.clear();
    Ok(())
}

// ── Pump ────────────────────────────────────────────────────────────────────

enum PendingEv {
    Start,
    TextStart { content_index: usize },
    TextDelta { content_index: usize, delta: Value },
    TextEnd { content_index: usize, content: Value },
    ThinkingStart { content_index: usize },
    ThinkingDelta { content_index: usize, delta: Value },
    ThinkingEnd { content_index: usize, content: Value },
    ToolcallStart { content_index: usize },
    ToolcallDelta { content_index: usize, delta: Value },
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
            PendingEv::Start => json!({"type": "start", "partial": output}),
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
            PendingEv::Done { reason } => json!({
                "type": "done", "reason": reason, "message": output,
            }),
            PendingEv::Error { reason } => json!({
                "type": "error", "reason": reason, "error": output,
            }),
        }
    }
}

struct BedrockPump {
    queue: VecDeque<PendingEv>,
    read_task: Option<i64>,
    waiter: bool,
}

impl BedrockPump {
    fn new() -> BedrockPump {
        BedrockPump { queue: VecDeque::new(), read_task: None, waiter: false }
    }

    fn start(&mut self, time: i64) {
        if self.queue.is_empty() {
            self.waiter = true;
        } else {
            self.read_task = Some(time + READ_QUEUE_DELTA);
        }
    }

    fn push(&mut self, ev: PendingEv, time: i64) {
        self.queue.push_back(ev);
        if self.waiter {
            self.waiter = false;
            self.read_task = Some(time + WAKE_DELTA);
        }
    }

    fn run_read(&mut self, time: i64, output: &Value, es: &mut AssistantMessageEventStream) {
        if let Some(ev) = self.queue.pop_front() {
            es.push(ev.build(output));
        }
        if self.queue.is_empty() {
            self.waiter = true;
            self.read_task = None;
        } else {
            self.read_task = Some(time + READ_QUEUE_DELTA);
        }
    }

    fn advance(&mut self, limit: i64, output: &Value, es: &mut AssistantMessageEventStream) {
        while let Some(time) = self.read_task {
            if time > limit {
                break;
            }
            self.read_task = None;
            self.run_read(time, output, es);
        }
    }

    fn finish(&mut self, output: &Value, es: &mut AssistantMessageEventStream) {
        while let Some(time) = self.read_task.take() {
            self.run_read(time, output, es);
        }
        while let Some(ev) = self.queue.pop_front() {
            es.push(ev.build(output));
        }
    }
}

// ── Failure ─────────────────────────────────────────────────────────────────

struct BedrockFailure {
    error: BedrockError,
    tick: i64,
}

// ── Handlers ────────────────────────────────────────────────────────────────

fn handle_content_block_start(
    event: &Value,
    open_blocks: &mut Vec<(JsKey, OpenBlock)>,
    output: &mut Value,
    sched: &mut BedrockPump,
    tick: i64,
) {
    let start = event.get("start").filter(|v| js_truthy(v));
    let tool_use = start.and_then(|s| s.get("toolUse")).filter(|v| js_truthy(v));
    let Some(tool_use) = tool_use else {
        return;
    };
    let id = tool_use
        .get("toolUseId")
        .filter(|v| js_truthy(v))
        .cloned()
        .unwrap_or(json!(""));
    let name = tool_use
        .get("name")
        .filter(|v| js_truthy(v))
        .cloned()
        .unwrap_or(json!(""));
    let content_index = {
        let content = output
            .as_object_mut()
            .unwrap()
            .entry("content")
            .or_insert_with(|| json!([]));
        let array = content.as_array_mut().unwrap();
        array.push(json!({
            "type": "toolCall", "id": id, "name": name, "arguments": {},
        }));
        array.len() - 1
    };
    let key = JsKey::from_event(event, "contentBlockIndex");
    open_blocks.retain(|(existing, _)| *existing != key);
    open_blocks.push((
        key,
        OpenBlock {
            content_index,
            arguments: Some(ToolCallArgumentsStream::new()),
            redacted_chunks: None,
        },
    ));
    sched.push(PendingEv::ToolcallStart { content_index }, tick);
}

fn handle_content_block_delta(
    event: &Value,
    open_blocks: &mut Vec<(JsKey, OpenBlock)>,
    output: &mut Value,
    sched: &mut BedrockPump,
    tick: i64,
) {
    let key = JsKey::from_event(event, "contentBlockIndex");
    let delta = event.get("delta").filter(|v| js_truthy(v)).cloned();
    let open_position = open_blocks.iter().position(|(existing, _)| *existing == key);
    let open_content_index = open_position.and_then(|position| {
        open_blocks
            .get(position)
            .map(|(_, open)| open.content_index)
    });
    let mut block_type = open_content_index.and_then(|index| {
        output
            .get("content")
            .and_then(Value::as_array)
            .and_then(|c| c.get(index))
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });

    let text_delta = delta.as_ref().and_then(|d| d.get("text")).cloned();
    if text_delta.is_some() {
        let text = text_delta.unwrap();
        let mut open_index = open_content_index;
        if open_index.is_none() {
            let content_index = {
                let content = output
                    .as_object_mut()
                    .unwrap()
                    .entry("content")
                    .or_insert_with(|| json!([]));
                let array = content.as_array_mut().unwrap();
                array.push(json!({"type": "text", "text": ""}));
                array.len() - 1
            };
            open_blocks.retain(|(existing, _)| *existing != key);
            open_blocks.push((
                key.clone(),
                OpenBlock {
                    content_index,
                    arguments: None,
                    redacted_chunks: None,
                },
            ));
            open_index = Some(content_index);
            sched.push(PendingEv::TextStart { content_index }, tick);
            block_type = Some("text".to_string());
        }
        let content_index = open_index.unwrap();
        if block_type.as_deref() == Some("text") {
            append_block_text(output, content_index, &text);
            sched.push(
                PendingEv::TextDelta {
                    content_index,
                    delta: text,
                },
                tick,
            );
        }
        return;
    }

    let tool_use_delta = delta
        .as_ref()
        .and_then(|d| d.get("toolUse"))
        .filter(|v| js_truthy(v))
        .cloned();
    if let Some(tool_use) = tool_use_delta {
        // `delta?.toolUse && block?.type === "toolCall" && open?.arguments !== undefined`
        let arguments_open = open_position
            .and_then(|position| open_blocks.get(position))
            .map(|(_, open)| open.arguments.is_some())
            .unwrap_or(false);
        if block_type.as_deref() == Some("toolCall") && arguments_open {
            let raw = tool_use
                .get("input")
                .cloned()
                .filter(|v| js_truthy(v))
                .unwrap_or(json!(""));
            let raw_string = js_value_to_string(&raw);
            let position = open_position.unwrap();
            let arguments = open_blocks.get_mut(position).unwrap().1.arguments.as_mut().unwrap();
            let arguments_value = arguments.append(&raw_string);
            set_block_field(output, open_content_index.unwrap(), "arguments", arguments_value);
            sched.push(
                PendingEv::ToolcallDelta {
                    content_index: open_content_index.unwrap(),
                    delta: json!(raw_string),
                },
                tick,
            );
        }
        return;
    }

    let reasoning_delta = delta
        .as_ref()
        .and_then(|d| d.get("reasoningContent"))
        .filter(|v| js_truthy(v))
        .cloned();
    if let Some(reasoning) = reasoning_delta {
        let mut open_index = open_content_index;
        if open_index.is_none() {
            let content_index = {
                let content = output
                    .as_object_mut()
                    .unwrap()
                    .entry("content")
                    .or_insert_with(|| json!([]));
                let array = content.as_array_mut().unwrap();
                array.push(json!({
                    "type": "thinking", "thinking": "", "thinkingSignature": "",
                }));
                array.len() - 1
            };
            open_blocks.retain(|(existing, _)| *existing != key.clone());
            open_blocks.push((
                key.clone(),
                OpenBlock {
                    content_index,
                    arguments: None,
                    redacted_chunks: None,
                },
            ));
            open_index = Some(content_index);
            sched.push(PendingEv::ThinkingStart { content_index }, tick);
            block_type = Some("thinking".to_string());
        }
        let thinking_index = open_index.unwrap();
        if block_type.as_deref() == Some("thinking") {
            let reasoning_text = reasoning.get("text").filter(|v| js_truthy(v)).cloned();
            if let Some(text) = reasoning_text {
                append_block_thinking(output, thinking_index, &text);
                sched.push(
                    PendingEv::ThinkingDelta {
                        content_index: thinking_index,
                        delta: text,
                    },
                    tick,
                );
            }
            // Signature truthy && !block.redacted — concatenate.
            let signature = reasoning.get("signature").filter(|v| js_truthy(v)).cloned();
            let block_redacted = output
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| c.get(thinking_index))
                .and_then(|block| block.get("redacted"))
                .map(js_truthy)
                .unwrap_or(false);
            if let Some(signature) = signature {
                if !block_redacted {
                    let existing = output
                        .get("content")
                        .and_then(Value::as_array)
                        .and_then(|c| c.get(thinking_index))
                        .and_then(|block| block.get("thinkingSignature"))
                        .cloned()
                        .unwrap_or(json!(""));
                    let existing_truthy = if js_truthy(&existing) {
                        js_value_to_string(&existing)
                    } else {
                        String::new()
                    };
                    set_block_field(
                        output,
                        thinking_index,
                        "thinkingSignature",
                        json!(format!("{existing_truthy}{}", js_value_to_string(&signature))),
                    );
                }
            }
            let redacted_content = reasoning.get("redactedContent").cloned();
            if let Some(redacted) = redacted_content.filter(|v| !v.is_null()) {
                let length_ok = match &redacted {
                    Value::Object(entries) => entries
                        .get("length")
                        .map(|v| js_truthy(v))
                        .unwrap_or(false),
                    Value::Array(items) => js_truthy(&json!(items.len())),
                    Value::String(s) => js_truthy(&json!(crate::jssemantics::utf16_len(s))),
                    _ => false,
                };
                if length_ok {
                    if !block_redacted {
                        set_block_field(output, thinking_index, "redacted", json!(true));
                        set_block_field(output, thinking_index, "thinkingSignature", json!(""));
                        append_block_thinking(output, thinking_index, &json!(REDACTED_THINKING_PLACEHOLDER));
                        sched.push(
                            PendingEv::ThinkingDelta {
                                content_index: thinking_index,
                                delta: json!(REDACTED_THINKING_PLACEHOLDER),
                            },
                            tick,
                        );
                    }
                    let position = open_blocks
                        .iter()
                        .position(|(existing, _)| *existing == key)
                        .unwrap();
                    let open = &mut open_blocks.get_mut(position).unwrap().1;
                    open.redacted_chunks.get_or_insert_with(Vec::new).push(redacted);
                }
            }
        }
    }
}

fn append_block_text(output: &mut Value, content_index: usize, delta: &Value) {
    let existing = output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.get(content_index))
        .and_then(|block| block.get("text"))
        .cloned()
        .unwrap_or(Value::Null);
    let combined = format!("{}{}", js_value_to_string(&existing), js_value_to_string(delta));
    set_block_field(output, content_index, "text", json!(combined));
}

fn append_block_thinking(output: &mut Value, content_index: usize, delta: &Value) {
    let existing = output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.get(content_index))
        .and_then(|block| block.get("thinking"))
        .cloned()
        .unwrap_or(Value::Null);
    let combined = format!("{}{}", js_value_to_string(&existing), js_value_to_string(delta));
    set_block_field(output, content_index, "thinking", json!(combined));
}

fn set_block_field(output: &mut Value, content_index: usize, field: &str, value: Value) {
    if let Some(block) = output
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|c| c.get_mut(content_index))
        .and_then(Value::as_object_mut)
    {
        block.insert(field.to_string(), value);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_content_block_stop(
    event: &Value,
    open_blocks: &mut Vec<(JsKey, OpenBlock)>,
    output: &mut Value,
    sched: &mut BedrockPump,
    tick: i64,
) -> Result<(), String> {
    let key = JsKey::from_event(event, "contentBlockIndex");
    let Some(position) = open_blocks.iter().position(|(existing, _)| *existing == key) else {
        return Ok(());
    };
    let (_, mut open) = open_blocks.remove(position);
    let index = open.content_index;
    let block_type = output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.get(index))
        .and_then(|block| block.get("type"))
        .and_then(Value::as_str)
        .map(str::to_string);
    match block_type.as_deref() {
        Some("text") => {
            let content = output
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| c.get(index))
                .and_then(|block| block.get("text"))
                .cloned()
                .unwrap_or(Value::Null);
            sched.push(PendingEv::TextEnd { content_index: index, content }, tick);
        }
        Some("thinking") => {
            flush_redacted_content(&mut open, output)?;
            let content = output
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| c.get(index))
                .and_then(|block| block.get("thinking"))
                .cloned()
                .unwrap_or(Value::Null);
            sched.push(PendingEv::ThinkingEnd { content_index: index, content }, tick);
        }
        Some("toolCall") => {
            if open.arguments.is_some() {
                let finished = open.arguments.as_ref().unwrap().finish();
                if let Some(entries) = finished.as_object() {
                    for (field, value) in entries {
                        set_block_field(output, index, field, value.clone());
                    }
                }
            }
            sched.push(PendingEv::ToolcallEnd { content_index: index }, tick);
        }
        _ => {}
    }
    Ok(())
}

// ── stream ──────────────────────────────────────────────────────────────────

pub struct BedrockStreamResult {
    pub events: Vec<Value>,
}

fn create_output(model: &Model, clock_ms: f64) -> Value {
    json!({
        "role": "assistant",
        "content": [],
        "api": "bedrock-converse-stream",
        "provider": model.provider,
        "model": model.id,
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
        },
        "stopReason": "pending",
        "timestamp": clock_ms,
    })
}

pub fn stream(
    model: &Model,
    context_messages: &[crate::types::Message],
    options: Option<&Value>,
    transport: &dyn BedrockSdk,
    clock_ms: f64,
) -> BedrockStreamResult {
    let options_map = options.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut event_stream = AssistantMessageEventStream::new(clock_ms, 0.0);
    let mut pump = BedrockPump::new();
    let normalized = crate::transcript::collapse_system_messages(context_messages);

    let mut output = create_output(model, clock_ms);
    let mut open_blocks: Vec<(JsKey, OpenBlock)> = Vec::new();
    let mut response_request_id: Option<String> = None;

    let mut run_inner = || -> Result<(), BedrockFailure> {
        // ── prolog sync (tick 0) ──
        let config = match build_client_config(model, &options_map) {
            Ok(config) => config,
            Err(_prolog) => {
                return Err(BedrockFailure {
                    error: BedrockError::Other {
                        name: None,
                        error: SdkError::NonErrorUndefined,
                    },
                    tick: PROLOG_UNREACHABLE_TICK,
                });
            }
        };
        transport.construct(&config);

        // ── try ──
        let supports_strict_mode = model
            .compat
            .as_ref()
            .and_then(|c| c.get("supportsStrictMode"))
            .map(js_truthy)
            .unwrap_or(false);
        let custom_headers_record = provider_headers_to_record_for_bedrock(&options_map);
        let header_overlay = custom_headers_record
            .as_ref()
            .map(|record| compute_header_overlay(record));
        let custom_extra = if header_overlay.is_some() { CUSTOM_HEADERS_EXTRA } else { 0 };
        let cache_retention =
            resolve_cache_retention(options_map.get("cacheRetention"), options_map.get("env").and_then(Value::as_object));
        let inference_max_tokens = match options_map.get("maxTokens") {
            Some(value) if !value.is_null() => Some(value.clone()),
            _ => {
                if is_anthropic_claude_model(model) {
                    Some(json!(model.max_tokens))
                } else {
                    None
                }
            }
        };
        let initial_system_message = crate::transcript::get_initial_system_message(&normalized);
        let initial_system_prompt = initial_system_message.map(crate::text::get_system_message_text);

        let command_input = build_command_input(
            model,
            &normalized,
            &options_map,
            cache_retention.clone(),
            inference_max_tokens.as_ref(),
            initial_system_prompt.as_deref(),
            supports_strict_mode,
            clock_ms,
        )
        .map_err(|message| BedrockFailure {
            error: BedrockError::Other {
                name: None,
                error: SdkError::Error {
                    message,
                    status_code: None,
                    status: None,
                    body: None,
                    error: None,
                    metadata: None,
                    response: None,
                },
            },
            tick: 0,
        })?;

        pump.start(INITIAL_TICK);

        let send_tick = SEND_BASE_TICK + custom_extra;
        let response = transport
            .send(&command_input, header_overlay.as_deref())
            .map_err(|err| BedrockFailure { error: err.error, tick: send_tick })?;

        // responseRequestId = normalizeDiagnosticValue($metadata.requestId).
        response_request_id =
            normalize_diagnostic_value(response.metadata.get("requestId").filter(|v| !v.is_null()));

        // ── for await (item of response.stream) ──
        let mut last_item_tick = send_tick + (ITEM_BASE_TICK - SEND_BASE_TICK) - 1;
        for (item_index, item) in response.items.iter().enumerate() {
            let tick = ITEM_BASE_TICK + custom_extra + ITEM_STRIDE * item_index as i64;
            last_item_tick = tick;
            pump.advance(tick, &output, &mut event_stream);
            process_stream_item(item, model, &mut open_blocks, &mut output, &mut pump, tick)
                .map_err(|error| BedrockFailure { error, tick: tick + EXCEPTION_UNWIND_EXTRA })?;
        }

        let exit_tick = LOOP_EXIT_BASE + ITEM_STRIDE * response.items.len() as i64 + custom_extra;
        let _ = last_item_tick;
        pump.advance(exit_tick, &output, &mut event_stream);
        let stop_reason = output
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("pending")
            .to_string();
        if stop_reason == "pending" {
            return Err(BedrockFailure {
                error: plain_error("Bedrock stream ended without a stop reason"),
                tick: exit_tick,
            });
        }
        if stop_reason == "error" || stop_reason == "aborted" {
            let message = match output.get("errorMessage") {
                Some(message) if js_truthy(message) => js_value_to_string(message),
                _ => "An unknown error occurred".to_string(),
            };
            return Err(BedrockFailure {
                error: plain_error(&message),
                tick: exit_tick,
            });
        }
        flush_open_blocks(&mut open_blocks, &mut output)
            .map_err(|message| BedrockFailure { error: plain_error(&message), tick: exit_tick })?;
        pump.push(PendingEv::Done { reason: stop_reason }, exit_tick);
        Ok(())
    };

    match run_inner() {
        Ok(()) => {}
        Err(failure) => {
            if failure.tick == PROLOG_UNREACHABLE_TICK {
                event_stream.end(None);
                return BedrockStreamResult { events: event_stream.drain() };
            }
            pump.advance(failure.tick, &output, &mut event_stream);
            if flush_open_blocks(&mut open_blocks, &mut output).is_err() {
                event_stream.end(None);
                return BedrockStreamResult { events: Vec::new() };
            }
            let aborted = false;
            let stop_reason = if aborted { "aborted" } else { "error" };
            let error_message = format_bedrock_error(&failure.error);
            {
                let obj = output.as_object_mut().unwrap();
                obj.insert("stopReason".to_string(), json!(stop_reason));
                obj.insert("errorMessage".to_string(), json!(error_message));
            }
            if stop_reason == "error" {
                append_bedrock_failure_diagnostic(&mut output, &failure.error, response_request_id.as_deref(), clock_ms);
            }
            pump.push(PendingEv::Error { reason: stop_reason.to_string() }, failure.tick);
            if failure.tick == 0 {
                pump.start(INITIAL_TICK);
            }
        }
    }
    pump.finish(&output, &mut event_stream);
    event_stream.end(None);
    BedrockStreamResult { events: event_stream.drain() }
}

const PROLOG_UNREACHABLE_TICK: i64 = -1;

fn plain_error(message: &str) -> BedrockError {
    BedrockError::Other {
        name: None,
        error: SdkError::Error {
            message: message.to_string(),
            status_code: None,
            status: None,
            body: None,
            error: None,
            metadata: None,
            response: None,
        },
    }
}

fn is_reserved_header(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.starts_with("x-amz-") || lower == "authorization" || lower == "host"
}

fn compute_header_overlay(record: &Map<String, Value>) -> Vec<(String, Value)> {
    record
        .iter()
        .filter(|(key, _)| !is_reserved_header(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn provider_headers_to_record_for_bedrock(options: &Map<String, Value>) -> Option<Map<String, Value>> {
    let headers = options.get("headers")?;
    let record: Map<String, Value> = match headers {
        Value::Null => return None,
        Value::Object(map) => map.clone(),
        Value::String(s) => {
            let mut pseudo = Map::new();
            for (index, unit) in s.encode_utf16().enumerate() {
                pseudo.insert(
                    index.to_string(),
                    Value::String(unit_to_json_string(unit)),
                );
            }
            pseudo
        }
        Value::Array(items) => {
            let mut pseudo = Map::new();
            for (index, value) in items.iter().enumerate() {
                pseudo.insert(index.to_string(), value.clone());
            }
            pseudo
        }
        _ => Map::new(),
    };
    crate::headers::provider_headers_to_record(&[Some(&record)])
}

fn unit_to_json_string(unit: u16) -> String {
    match char::from_u32(unit as u32) {
        Some(c) => c.to_string(),
        None => '\u{FFFD}'.to_string(),
    }
}

fn build_command_input(
    model: &Model,
    normalized: &[crate::types::Message],
    options: &Map<String, Value>,
    cache_retention: Value,
    inference_max_tokens: Option<&Value>,
    initial_system_prompt: Option<&str>,
    supports_strict_mode: bool,
    clock_ms: f64,
) -> Result<Value, String> {
    let env_record = options.get("env").and_then(Value::as_object);
    let mut input = Map::new();
    input.insert("modelId".to_string(), json!(model.id));
    let messages = convert_messages(normalized, model, &cache_retention, env_record, clock_ms)?;
    input.insert("messages".to_string(), json!(messages));
    if let Some(system) = build_system_prompt(initial_system_prompt, model, &cache_retention, env_record) {
        input.insert("system".to_string(), system);
    }
    let mut inference_config = Map::new();
    if let Some(max_tokens) = inference_max_tokens {
        inference_config.insert("maxTokens".to_string(), max_tokens.clone());
    }
    if let Some(temperature) = options.get("temperature") {
        inference_config.insert("temperature".to_string(), temperature.clone());
    }
    input.insert("inferenceConfig".to_string(), Value::Object(inference_config));
    let tools = crate::transcript::get_current_tools(normalized);
    let tool_choice = options.get("toolChoice");
    if let Some(tool_config) = convert_tool_config(&tools, tool_choice, supports_strict_mode)? {
        input.insert("toolConfig".to_string(), tool_config);
    }
    if let Some(additional) = build_additional_model_request_fields(model, options) {
        input.insert("additionalModelRequestFields".to_string(), additional);
    }
    if let Some(request_metadata) = options.get("requestMetadata") {
        input.insert("requestMetadata".to_string(), request_metadata.clone());
    }
    Ok(Value::Object(input))
}

#[allow(clippy::too_many_arguments)]
fn process_stream_item(
    item: &Value,
    model: &Model,
    open_blocks: &mut Vec<(JsKey, OpenBlock)>,
    output: &mut Value,
    pump: &mut BedrockPump,
    tick: i64,
) -> Result<(), BedrockError> {
    let truthy_key = |key: &str| item.get(key).map(js_truthy).unwrap_or(false);

    if truthy_key("messageStart") {
        let role = item
            .get("messageStart")
            .and_then(|m| m.get("role"))
            .cloned()
            .unwrap_or(Value::Null);
        if role != json!(CONVERSATION_ROLE_ASSISTANT) {
            return Err(plain_error("Unexpected assistant message start but got user message start instead").into_owned());
        }
        pump.push(PendingEv::Start, tick);
        return Ok(());
    }
    if truthy_key("contentBlockStart") {
        let event = item.get("contentBlockStart").cloned().unwrap_or(Value::Null);
        handle_content_block_start(&event, open_blocks, output, pump, tick);
        return Ok(());
    }
    if truthy_key("contentBlockDelta") {
        let event = item.get("contentBlockDelta").cloned().unwrap_or(Value::Null);
        handle_content_block_delta(&event, open_blocks, output, pump, tick);
        return Ok(());
    }
    if truthy_key("contentBlockStop") {
        let event = item.get("contentBlockStop").cloned().unwrap_or(Value::Null);
        handle_content_block_stop(&event, open_blocks, output, pump, tick)
            .map_err(|message| plain_error(&message))?;
        return Ok(());
    }
    if truthy_key("messageStop") {
        let event = item.get("messageStop").cloned().unwrap_or(Value::Null);
        let raw_stop = event.get("stopReason").cloned();
        if let Some(obj) = output.as_object_mut() {
            if let Some(value) = raw_stop.clone() {
                obj.insert("rawStopReason".to_string(), value);
            }
        }
        let (stop_reason, error_message) = map_stop_reason(raw_stop.as_ref());
        let obj = output.as_object_mut().unwrap();
        obj.insert("stopReason".to_string(), json!(stop_reason));
        if let Some(message) = error_message {
            obj.insert("errorMessage".to_string(), json!(message));
        }
        return Ok(());
    }
    if truthy_key("metadata") {
        let event = item.get("metadata").cloned().unwrap_or(Value::Null);
        if let Some(usage) = handle_metadata(model, &event) {
            if let Some(obj) = output.as_object_mut() {
                obj.insert("usage".to_string(), usage);
            }
        }
        return Ok(());
    }
    for key in [
        "internalServerException",
        "modelStreamErrorException",
        "validationException",
        "throttlingException",
        "serviceUnavailableException",
    ] {
        if truthy_key(key) {
            let value = item.get(key).cloned().unwrap_or(Value::Null);
            let error = bedrock_error_from_item(key, &value);
            return Err(error);
        }
    }
    Ok(())
}

impl BedrockError {
    fn into_owned(self) -> BedrockError {
        self
    }
}

// ── streamSimple ────────────────────────────────────────────────────────────

pub fn stream_simple(
    model: &Model,
    context_messages: &[crate::types::Message],
    options: Option<&Value>,
    transport: &dyn BedrockSdk,
    clock_ms: f64,
) -> Result<BedrockStreamResult, String> {
    let options_map = options.and_then(Value::as_object).cloned().unwrap_or_default();
    let base = crate::simple_options::build_base_options(model, context_messages, options, None)?;
    let mut merged = match base {
        Value::Object(entries) => entries,
        _ => Map::new(),
    };
    merged.insert(
        "toolChoice".to_string(),
        options_map.get("toolChoice").cloned().unwrap_or(Value::Null),
    );

    let reasoning = options_map.get("reasoning").cloned();
    let reasoning_truthy = reasoning.as_ref().map(js_truthy).unwrap_or(false);
    if !reasoning_truthy {
        merged.remove("reasoning");
        return Ok(stream(model, context_messages, Some(&Value::Object(merged)), transport, clock_ms));
    }

    if is_anthropic_claude_model(model) {
        if supports_adaptive_thinking(&model.id, Some(&model.name)) {
            merged.insert("reasoning".to_string(), reasoning.clone().unwrap_or(Value::Null));
            if let Some(budgets) = options_map.get("thinkingBudgets") {
                merged.insert("thinkingBudgets".to_string(), budgets.clone());
            }
        } else {
            let base_max_tokens = merged.get("maxTokens").and_then(Value::as_f64);
            let (adjusted_max, adjusted_budget) = adjust_max_tokens_for_thinking_value(
                base_max_tokens,
                model.max_tokens,
                reasoning.as_ref().unwrap_or(&Value::Null),
                options_map.get("thinkingBudgets").and_then(Value::as_object),
            );
            let context_tokens = crate::estimate::estimate_context_tokens(context_messages)?.tokens;
            let max_tokens = crate::simple_options::clamp_max_tokens_to_context(
                model,
                context_tokens,
                adjusted_max,
            );
            merged.insert("maxTokens".to_string(), json!(max_tokens));
            merged.insert("reasoning".to_string(), reasoning.clone().unwrap_or(Value::Null));
            // `{...(options.thinkingBudgets || {}), [clampReasoning(reasoning)!]:
            // Math.min(adjusted.thinkingBudget, Math.max(0, maxTokens - 1024))}`
            let mut budgets = options_map
                .get("thinkingBudgets")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let clamp_key = crate::simple_options::clamp_reasoning(
                reasoning.as_ref().and_then(as_thinking_level),
            );
            let budget = js_min_two(
                &JsNum::Num(adjusted_budget),
                &JsNum::Num(js_max_with_zero(max_tokens - 1024.0)),
            );
            let key = match clamp_key {
                Some(level) => level.as_str().to_string(),
                // `!` non-null assertion: clampReasoning("off") → undefined →
                // computed key "undefined".
                None => "undefined".to_string(),
            };
            budgets.insert(key, budget.to_value());
            merged.insert("thinkingBudgets".to_string(), Value::Object(budgets));
        }
    } else {
        merged.insert("reasoning".to_string(), reasoning.clone().unwrap_or(Value::Null));
        if let Some(budgets) = options_map.get("thinkingBudgets") {
            merged.insert("thinkingBudgets".to_string(), budgets.clone());
        }
    }

    Ok(stream(model, context_messages, Some(&Value::Object(merged)), transport, clock_ms))
}

fn as_thinking_level(value: &Value) -> Option<crate::types::ThinkingLevel> {
    value.as_str().and_then(crate::types::ThinkingLevel::from_name)
}

fn thinking_budget_for_level_value(
    reasoning: &Value,
    custom_budgets: Option<&Map<String, Value>>,
) -> Option<Value> {
    let key = js_map_key(reasoning);
    custom_budgets
        .and_then(|budgets| budgets.get(&key))
        .cloned()
        .or_else(|| {
            match reasoning.as_str() {
                Some("minimal") => Some(json!(1024.0)),
                Some("low") => Some(json!(2048.0)),
                Some("medium") => Some(json!(8192.0)),
                Some("high") => Some(json!(16384.0)),
                _ => None,
            }
        })
}

fn adjust_max_tokens_for_thinking_value(
    base_max_tokens: Option<f64>,
    model_max_tokens: f64,
    reasoning: &Value,
    custom_budgets: Option<&Map<String, Value>>,
) -> (f64, f64) {
    let lookup_level = match reasoning.as_str() {
        Some("xhigh") | Some("max") => json!("high"),
        _ => reasoning.clone(),
    };
    let budget_value = thinking_budget_for_level_value(&lookup_level, custom_budgets);
    let budget = JsNum::from_value(&budget_value.unwrap_or(Value::Null)).to_number();
    let max_tokens = match base_max_tokens {
        None => model_max_tokens,
        Some(base) => js_min_two(&JsNum::Num(base + budget), &JsNum::Num(model_max_tokens)).to_number(),
    };
    let mut thinking_budget = budget;
    if max_tokens <= thinking_budget {
        // clampThinkingBudgetToAnswerRoom — Math.min(budget, Math.max(0, maxTokens-1024)).
        thinking_budget = js_min_two(
            &JsNum::Num(thinking_budget),
            &JsNum::Num(js_max_with_zero(max_tokens - 1024.0)),
        )
        .to_number();
    }
    (max_tokens, thinking_budget)
}

fn js_min_two(a: &JsNum, b: &JsNum) -> JsNum {
    let (x, y) = (a.to_number(), b.to_number());
    if x.is_nan() || y.is_nan() {
        JsNum::Num(f64::NAN)
    } else {
        JsNum::Num(x.min(y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_of(mid: &str) -> Model {
        serde_json::from_value(json!({
            "id": mid, "name": "M", "api": "bedrock-converse-stream",
            "provider": "amazon-bedrock",
            "baseUrl": "https://bedrock-runtime.us-east-1.amazonaws.com",
            "input": ["text", "image"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap()
    }

    #[test]
    fn pump_push_when_waiter_armed_preserved() {
        let mut pump = BedrockPump::new();
        pump.start(INITIAL_TICK);
        pump.push(PendingEv::Start, 6);
        pump.push(PendingEv::TextStart { content_index: 0 }, 6);
        let output = json!({"content": []});
        let mut es = AssistantMessageEventStream::new(0.0, 0.0);
        pump.finish(&output, &mut es);
        let events = es.drain();
        let types: Vec<&str> = events
            .iter()
            .map(|e| e.get("type").and_then(Value::as_str).unwrap_or(""))
            .collect();
        assert_eq!(types, vec!["start", "text_start"], "both pushes must be delivered");
    }

    #[test]
    fn delta_auto_create_push_text_delta() {
        let mut open_blocks: Vec<(JsKey, OpenBlock)> = Vec::new();
        let mut output = create_output(&model_of("m"), 0.0);
        let mut pump = BedrockPump::new();
        pump.start(INITIAL_TICK);
        let item = json!({
            "contentBlockIndex": 0,
            "delta": {"text": "hello"},
        });
        handle_content_block_delta(&item, &mut open_blocks, &mut output, &mut pump, 6);
        let count = pump.queue.len();
        assert_eq!(count, 2, "TextStart and TextDelta must both be queued");
        let second = pump.queue.get(1).unwrap();
        assert!(matches!(second, PendingEv::TextDelta { .. }));
    }

    #[test]
    fn thinking_append_to_field_thinking() {
        let mut open_blocks: Vec<(JsKey, OpenBlock)> = Vec::new();
        let mut output = create_output(&model_of("m"), 0.0);
        let mut pump = BedrockPump::new();
        pump.start(INITIAL_TICK);
        let item = json!({
            "contentBlockIndex": 0,
            "delta": {"reasoningContent": {"text": "ab"}},
        });
        handle_content_block_delta(&item, &mut open_blocks, &mut output, &mut pump, 6);
        let block = &output["content"][0];
        assert_eq!(block["thinking"], json!("ab"));
        assert!(block.get("text").is_none(), "text field must not be created");
    }

    #[test]
    fn metadata_bridge_from_descriptor_stream() {
        let thrown = json!({
            "name": "ValidationException",
            "message": "bad",
            "$metadata": {"httpStatusCode": 400, "requestId": "req-9"},
        });
        let error = bedrock_error_from_thrown(&thrown);
        let mut output = create_output(&model_of("m"), 0.0);
        append_bedrock_failure_diagnostic(&mut output, &error, None, 0.0);
        let diag = &output["diagnostics"][0];
        assert_eq!(diag["details"]["status"], json!(400));
        assert_eq!(diag["details"]["errorCode"], json!("ValidationException"));
        assert_eq!(diag["details"]["requestId"], json!("req-9"));
    }

    #[test]
    fn user_image_wrapped_image_key() {
        let model = model_of("m");
        let messages = vec![crate::types::Message::User(crate::types::UserMessage {
            content: crate::types::UserContent::Blocks(vec![
                crate::types::TextOrImage::Image(crate::types::ImageContent {
                    data: "aGk=".to_string(),
                    mime_type: "image/gif".to_string(),
                }),
            ]),
            timestamp: 1.0,
        })];
        let result = convert_messages(&messages, &model, &json!("none"), None, 0.0).unwrap();
        let block = &result[0]["content"][0];
        assert!(
            block.get("image").is_some(),
            "union member must be wrapped with image key: {block}"
        );
        assert_eq!(block["image"]["format"], json!("gif"));
    }

    #[test]
    fn message_null_stream_vs_arm() {
        let descriptor = json!({"name": "TimeoutError", "message": None::<Value>});
        let stream_error = bedrock_error_from_thrown(&descriptor);
        assert_eq!(format_bedrock_error(&stream_error), "null");
        let arm_error = bedrock_error_from_descriptor_arm(&descriptor);
        assert_eq!(format_bedrock_error(&arm_error), "");
    }

    #[test]
    fn bytes_to_base64_index_keyed() {
        let mut genuine = serde_json::Map::new();
        for (k, v) in [("0", 44), ("1", 255), ("2", 7)] {
            genuine.insert(k.to_string(), json!(v));
        }
        genuine.insert("length".to_string(), json!(3));
        assert_eq!(bytes_to_base64(&[Value::Object(genuine)]), Ok("LP8H".to_string()));
        assert_eq!(bytes_to_base64(&[json!({})]), Ok(String::new()));
        let error = bytes_to_base64(&[json!(["x"])]);
        assert_eq!(
            error,
            Err("chunk.subarray is not a function. (In 'chunk.subarray(i, i + WINDOW)', 'chunk.subarray' is undefined)".to_string())
        );
        assert_eq!(
            bytes_to_base64(&[json!("plain string")]),
            Err("chunk.subarray is not a function. (In 'chunk.subarray(i, i + WINDOW)', 'chunk.subarray' is undefined)".to_string())
        );
        assert_eq!(bytes_to_base64(&[json!([])]), Ok(String::new()));
        assert_eq!(bytes_to_base64(&[json!("")]), Ok(String::new()));
        assert_eq!(bytes_to_base64(&[json!({"0": 44})]), Ok(String::new()));
        assert_eq!(
            bytes_to_base64(&[json!({"length": 1})]),
            Err(SUBARRAY_UNDEFINED_MESSAGE.to_string())
        );
    }

    #[test]
    fn redacted_length_gate_object_without_length_is_falsy() {
        let raw = json!({"0": 300});
        let ok = match &raw {
            Value::Object(entries) => entries.get("length").map(js_truthy).unwrap_or(false),
            Value::Array(items) => js_truthy(&json!(items.len())),
            Value::String(s) => js_truthy(&json!(crate::jssemantics::utf16_len(s))),
            _ => false,
        };
        assert!(!ok);
        let bridged = json!({"0": 44, "length": 1});
        assert!(js_truthy(bridged.get("length").unwrap()));
        assert!(!js_truthy(&json!(0usize)));
    }

    #[test]
    fn to_uint8_f64_domain_not_i64_saturating() {
        let to_uint8 = |value: f64| -> u64 {
            if value.is_finite() {
                value.trunc().rem_euclid(256.0) as u64
            } else {
                0
            }
        };
        assert_eq!(to_uint8(12345678901234567890.0), 0);
        assert_eq!(to_uint8(1e21), 0);
        assert_eq!(to_uint8(1e18), 0);
        assert_eq!(to_uint8(300.0), 44);
        assert_eq!(to_uint8(-1.0), 255);
        assert_eq!(to_uint8(7.9), 7);
        assert_eq!(to_uint8(-0.5), 0);
        assert_eq!(to_uint8(-256.75), 0);
        assert_eq!(to_uint8(9007199254740993.0), 0); // 2^53 (fold f64)
        assert_eq!(to_uint8(255.0), 255);
        assert_eq!(to_uint8(256.0), 0);
        assert_eq!(to_uint8(257.0), 1);
        assert_eq!(to_uint8(f64::NAN), 0);
        assert_eq!(to_uint8(f64::INFINITY), 0);
    }
}
