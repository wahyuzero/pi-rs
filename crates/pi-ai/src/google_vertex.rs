use std::sync::atomic::AtomicI64;

use serde_json::{json, Map, Value};

use crate::error_body::{format_provider_error, normalize_provider_error};
use crate::google_generative_ai::{
    process_chunk, BlockKind, GoogleApiError, GoogleGenAiHttp, GooglePump, PendingEv,
    CHUNK_STRIDE_CONST, START_TICK_CONST,
};
use crate::google_shared::{resolve_google_thinking_level, uses_google_thinking_level};
use crate::identity::{ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_truthy, js_value_to_string};
use crate::types::{Message, Model, ModelThinkingLevel};

pub static TOOL_CALL_COUNTER_VERTEX: AtomicI64 = AtomicI64::new(0);

const API_VERSION: &str = "v1";
const GCP_VERTEX_CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";

pub struct GoogleVertexStreamResult {
    pub events: Vec<Value>,
    pub client_config: Option<Value>,
}

fn get_provider_env_value(name: &str, env: Option<&Map<String, Value>>) -> Option<String> {
    let env = env?;
    match env.get(name) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `/^<[^>]+>$/` — full match placeholder.
pub fn is_placeholder_api_key(api_key: &str) -> bool {
    let bytes = api_key.as_bytes();
    bytes.len() >= 3 && bytes[0] == b'<' && bytes[bytes.len() - 1] == b'>'
        && bytes[1..bytes.len() - 1].iter().all(|b| *b != b'>')
}

pub fn resolve_api_key(options: Option<&Value>) -> Option<String> {
    let raw = options?.get("apiKey")?;
    let trimmed = crate::jssemantics::js_trim(raw.as_str()?);
    if trimmed.is_empty() || trimmed == GCP_VERTEX_CREDENTIALS_MARKER || is_placeholder_api_key(trimmed) {
        return None;
    }
    Some(trimmed.to_string())
}

/// `resolveProject` (google-vertex.ts:448-459) — truthy chain
/// options.project → env GOOGLE_CLOUD_PROJECT → env GCLOUD_PROJECT.
pub fn resolve_project(options: Option<&Value>) -> Result<String, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let env = get("env").and_then(Value::as_object);
    let project = get("project")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| get_provider_env_value("GOOGLE_CLOUD_PROJECT", env))
        .or_else(|| get_provider_env_value("GCLOUD_PROJECT", env));
    project.ok_or_else(|| {
        "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options.".to_string()
    })
}

/// `resolveLocation` (google-vertex.ts:461-467).
pub fn resolve_location(options: Option<&Value>) -> Result<String, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let env = get("env").and_then(Value::as_object);
    let location = get("location")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .or_else(|| get_provider_env_value("GOOGLE_CLOUD_LOCATION", env));
    location
        .ok_or_else(|| "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options.".to_string())
}

/// `/^v\d+(?:beta\d*)?$/` — full match part pathname.
fn re_v_version_part(part: &str) -> bool {
    let bytes = part.as_bytes();
    if bytes.first() != Some(&b'v') {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 1 {
        return false;
    }
    if i < bytes.len() {
        if !part[i..].starts_with("beta") {
            return false;
        }
        i += 4;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    i == bytes.len()
}

fn re_catch_v_version(base_url: &str) -> bool {
    let bytes = base_url.as_bytes();
    let mut from = 0;
    while from <= bytes.len() {
        let candidate_start = if from == 0 { 0 } else { from };
        let rest = &base_url[candidate_start..];
        if !(candidate_start == 0 || bytes.get(candidate_start) == Some(&b'/')) {
            from += 1;
            continue;
        }
        let seg = rest.trim_start_matches('/');
        let prefix_len = rest.len() - seg.len();
        let _ = prefix_len;
        let seg_end = seg.find('/').unwrap_or(seg.len());
        let seg = &seg[..seg_end];
        if re_v_version_part(seg) {
            let starts_ok = candidate_start == 0 || bytes[candidate_start] == b'/';
            if starts_ok && !seg.is_empty() {
                return true;
            }
        }
        from = candidate_start + 1;
    }
    false
}

fn try_url_pathname(base_url: &str) -> Option<String> {
    let colon = base_url.find(':')?;
    let scheme = &base_url[..colon];
    if scheme.is_empty()
        || !scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return None;
    }
    let rest = &base_url[colon + 1..];
    if let Some(after_slashes) = rest.strip_prefix("//") {
        let authority_end = after_slashes
            .find(|c| c == '/' || c == '?' || c == '#')
            .unwrap_or(after_slashes.len());
        let remainder = &after_slashes[authority_end..];
        let pathname_end = remainder.find(|c| c == '?' || c == '#').unwrap_or(remainder.len());
        let pathname = &remainder[..pathname_end];
        return Some(if pathname.is_empty() { "/".to_string() } else { pathname.to_string() });
    }
    let path_end = rest.find(|c| c == '?' || c == '#').unwrap_or(rest.len());
    Some(rest[..path_end].to_string())
}

/// `baseUrlIncludesApiVersion` (google-vertex.ts:422-429).
pub fn base_url_includes_api_version(base_url: &str) -> bool {
    match try_url_pathname(base_url) {
        Some(pathname) => pathname.split('/').any(re_v_version_part),
        None => re_catch_v_version(base_url),
    }
}

pub fn resolve_custom_base_url(base_url: &str) -> Option<String> {
    let trimmed = crate::jssemantics::js_trim(base_url);
    if trimmed.is_empty() || trimmed.contains("{location}") {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn build_http_options(
    model: &Model,
    options_headers: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Option<Value> {
    let mut http_options = Map::new();
    if let Some(base_url) = resolve_custom_base_url(&model.base_url) {
        http_options.insert("baseUrl".to_string(), json!(base_url));
        http_options.insert("baseUrlResourceScope".to_string(), json!("COLLECTION"));
        if base_url_includes_api_version(&base_url) {
            http_options.insert("apiVersion".to_string(), json!(""));
        }
    }
    let identity_headers =
        crate::identity::get_identity_headers(&model.provider, &model.base_url, identity, runtime);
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
    if http_options.is_empty() {
        None
    } else {
        Some(Value::Object(http_options))
    }
}

pub fn build_google_auth_options(env: Option<&Map<String, Value>>) -> Option<Value> {
    let key_filename = get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", env)?;
    Some(json!({ "keyFilename": key_filename }))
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

/// `createClientWithApiKey` (google-vertex.ts:377-389) — config construct:
/// `{vertexai: true, apiKey, apiVersion: "v1", httpOptions?}`.
pub(crate) fn create_client_with_api_key_config(
    model: &Model,
    api_key: Option<&Value>,
    options_headers: Option<&Map<String, Value>>,
    runtime: &RuntimeInfo,
) -> Value {
    let mut config = Map::new();
    config.insert("vertexai".to_string(), Value::Bool(true));
    if let Some(api_key) = api_key {
        config.insert("apiKey".to_string(), api_key.clone());
    }
    config.insert("apiVersion".to_string(), json!(API_VERSION));
    if let Some(http_options) = build_http_options(model, options_headers, None, runtime) {
        config.insert("httpOptions".to_string(), http_options);
    }
    Value::Object(config)
}

pub(crate) fn create_client_adc_config(
    model: &Model,
    project: Option<&Value>,
    location: Option<&Value>,
    options_headers: Option<&Map<String, Value>>,
    env: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Value {
    let google_auth_options = build_google_auth_options(env);
    let mut config = Map::new();
    config.insert("vertexai".to_string(), Value::Bool(true));
    if let Some(project) = project {
        config.insert("project".to_string(), project.clone());
    }
    if let Some(location) = location {
        config.insert("location".to_string(), location.clone());
    }
    config.insert("apiVersion".to_string(), json!(API_VERSION));
    if let Some(auth) = google_auth_options {
        config.insert("googleAuthOptions".to_string(), auth);
    }
    if let Some(http_options) = build_http_options(model, options_headers, identity, runtime) {
        config.insert("httpOptions".to_string(), http_options);
    }
    Value::Object(config)
}

pub fn stream(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn GoogleGenAiHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> GoogleVertexStreamResult {
    let mut pump = GooglePump::new(clock_ms);
    let collapsed = crate::transcript::collapse_system_messages(context_messages);

    let mut output = json!({
        "role": "assistant",
        "content": [],
        "api": "google-vertex",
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
    let mut current_block: Option<(usize, BlockKind)> = None;

    let mut run_inner = || -> Result<(), GoogleApiError> {
        let get = |key: &str| options.and_then(|o| o.get(key));
        if get("fetch").map(js_truthy).unwrap_or(false) {
            return Err(GoogleApiError {
                message: "Custom fetch is not supported by the Google Vertex adapter".to_string(),
                status: None,
            });
        }
        let api_key = resolve_api_key(options);
        let client_config = if let Some(api_key) = &api_key {
            create_client_with_api_key_config(
                model,
                Some(&Value::String(api_key.clone())),
                get("headers").and_then(Value::as_object),
                runtime,
            )
        } else {
            let project = resolve_project(options)
                .map_err(|message| GoogleApiError { message, status: None })?;
            let location = resolve_location(options)
                .map_err(|message| GoogleApiError { message, status: None })?;
            let identity = get("identity").and_then(crate::identity::identity_from_value);
            create_client_adc_config(
                model,
                Some(&json!(project)),
                Some(&json!(location)),
                get("headers").and_then(Value::as_object),
                get("env").and_then(Value::as_object),
                identity.as_ref(),
                runtime,
            )
        };
        client_config_slot = Some(client_config);
        let params = crate::google_generative_ai::build_params(model, &collapsed, options, clock_ms)
            .map_err(|message| GoogleApiError { message, status: None })?;

        let chunks = crate::google_generative_ai::retry_google_request(
            options,
            || transport.generate_content_stream(&params),
        )?;

        pump.advance(START_TICK_CONST, &output);
        pump.push(PendingEv::Start, START_TICK_CONST);

        for (index, chunk) in chunks.iter().enumerate() {
            let burst_tick = START_TICK_CONST + CHUNK_STRIDE_CONST * (index as i64 + 1);
            pump.advance(burst_tick, &output);
            process_chunk(
                chunk,
                &mut output,
                &mut pump,
                model,
                &mut current_block,
                burst_tick,
                clock_ms,
                &TOOL_CALL_COUNTER_VERTEX,
            )
            .map_err(|e| e)?;
        }

        let tail_tick = START_TICK_CONST + CHUNK_STRIDE_CONST * chunks.len() as i64 + 1;
        pump.advance(tail_tick, &output);
        if let Some(state) = current_block {
            push_block_end_vertex(&mut pump, &output, state, tail_tick);
        }
        if output.get("stopReason").and_then(Value::as_str) == Some("pending") {
            return Err(GoogleApiError {
                message: "Google Vertex stream ended without a finish reason".to_string(),
                status: None,
            });
        }
        let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("");
        if stop_reason == "aborted" || stop_reason == "error" {
            let message = match output.get("rawStopReason") {
                Some(raw) if js_truthy(raw) => {
                    format!("Provider stopped with: {}", js_value_to_string(raw))
                }
                _ => "An unknown error occurred".to_string(),
            };
            return Err(GoogleApiError { message, status: None });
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
            pump.push(PendingEv::Error { reason }, START_TICK_CONST);
        }
    }
    pump.finish(&output);
    pump.es.end(None);
    GoogleVertexStreamResult { events: pump.es.drain(), client_config: client_config_slot }
}

fn push_block_end_vertex(
    pump: &mut GooglePump,
    output: &Value,
    state: (usize, BlockKind),
    tick: i64,
) {
    let (index, kind) = state;
    let key = match kind {
        BlockKind::Text => "text",
        BlockKind::Thinking => "thinking",
    };
    let content = output
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.get(index))
        .and_then(|b| b.get(key))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => js_value_to_string(other),
        })
        .unwrap_or_default();
    pump.push(
        match kind {
            BlockKind::Text => PendingEv::TextEnd { content_index: index, content },
            BlockKind::Thinking => PendingEv::ThinkingEnd { content_index: index, content },
        },
        tick,
    );
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn GoogleGenAiHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<GoogleVertexStreamResult, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let mut base: Map<String, Value> = crate::simple_options::build_base_options(
        model,
        context_messages,
        options,
        None, // buildBaseOptions(model, context, options, undefined)
    )?
    .as_object()
    .cloned()
    .unwrap_or_default();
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
                json!({
                    "enabled": true,
                    "level": crate::google_shared::to_google_thinking_level(&json!(resolved_level)),
                })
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

    let result = stream(
        model,
        context_messages,
        Some(&Value::Object(base)),
        transport,
        clock_ms,
        runtime,
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_of(mid: &str, base_url: &str) -> Model {
        serde_json::from_value(json!({
            "id": mid, "name": "M", "api": "google-vertex", "provider": "google",
            "baseUrl": base_url, "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap()
    }

    #[test]
    fn create_client_with_api_key_raw_contract() {
        let model = model_of("gemini-vx", "");
        let runtime = crate::identity::RuntimeInfo::default();
        let config = create_client_with_api_key_config(&model, None, None, &runtime);
        assert!(config.get("apiKey").is_none(), "absent → key drop");
        assert_eq!(config.get("vertexai"), Some(&json!(true)));
        let config = create_client_with_api_key_config(&model, Some(&Value::Null), None, &runtime);
        assert_eq!(config.get("apiKey"), Some(&Value::Null), "null preserved");
        for raw in [json!("vk"), json!(""), json!(false), json!(0)] {
            let config = create_client_with_api_key_config(&model, Some(&raw), None, &runtime);
            assert_eq!(config.get("apiKey"), Some(&raw), "raw {raw} shape");
        }
    }

    /// resolveApiKey: trim → falsy/marker/placeholder → None (ADC).
    #[test]
    fn resolve_api_key_variants() {
        let opts = |key: Value| json!({ "apiKey": key });        assert_eq!(
            resolve_api_key(Some(&opts(json!("  key1  ")))).as_deref(),
            Some("key1")
        );
        assert_eq!(resolve_api_key(Some(&opts(json!("")))), None);
        assert_eq!(resolve_api_key(Some(&opts(json!("gcp-vertex-credentials")))), None);
        assert_eq!(resolve_api_key(Some(&opts(json!("<placeholder>")))), None);
        assert_eq!(resolve_api_key(Some(&opts(json!("<a>b>")))).as_deref(), Some("<a>b>"));
        assert_eq!(resolve_api_key(Some(&json!({}))), None);
        assert_eq!(resolve_api_key(None), None);
    }

    /// isPlaceholderApiKey: /^<[^>]+>$/ full match.
    #[test]
    fn placeholder_pattern() {
        assert!(is_placeholder_api_key("<x>"));
        assert!(is_placeholder_api_key("<a b>"));
        assert!(!is_placeholder_api_key("<>"));
        assert!(!is_placeholder_api_key("<a>b>"));
        assert!(!is_placeholder_api_key("<x"));
        assert!(!is_placeholder_api_key("x"));
    }

    #[test]
    fn base_url_version() {
        assert!(base_url_includes_api_version("https://aiplatform.googleapis.com/v1/projects/p"));
        assert!(base_url_includes_api_version("https://x.com/v1beta/y"));
        assert!(base_url_includes_api_version("https://x.com/v2beta"));
        assert!(base_url_includes_api_version("host/v1beta/x")); // catch regex
        assert!(base_url_includes_api_version("foo:v1beta/x")); // opaque URL
        assert!(!base_url_includes_api_version("a/b/v3gamma/c"));
        assert!(!base_url_includes_api_version("https://x.com/xv1"));
        assert!(!base_url_includes_api_version("https://x.com/V1")); // case
        assert!(!base_url_includes_api_version("https://x.com/a?v1"));
        assert!(!base_url_includes_api_version("https://x.com"));
    }

    #[test]
    fn budget_without_flash_lite() {
        assert_eq!(get_google_budget(&model_of("gemini-2.5-pro", ""), "high", None), json!(32768));
        assert_eq!(get_google_budget(&model_of("gemini-2.5-flash", ""), "high", None), json!(24576));
        assert_eq!(get_google_budget(&model_of("gemini-2.5-flash-lite", ""), "minimal", None), json!(128));
        assert_eq!(get_google_budget(&model_of("gemini-2.5-flash-lite", ""), "high", None), json!(24576));
        let budgets = serde_json::from_str::<Map<String, Value>>(r#"{"low": null}"#).unwrap();
        assert_eq!(get_google_budget(&model_of("gemini-x", ""), "low", Some(&budgets)), Value::Null);
        for level in ["off", "banana", "HIGH", "5"] {
            assert_eq!(get_google_budget(&model_of("gemini-2.5-pro", ""), level, None), Value::Null);
            assert_eq!(get_google_budget(&model_of("gemini-2.5-flash", ""), level, None), Value::Null);
            assert_eq!(get_google_budget_opt(&model_of("gemini-2.5-pro", ""), level, None), None);
        }
        let bn = serde_json::from_str::<Map<String, Value>>(r#"{"high": null}"#).unwrap();
        assert_eq!(get_google_budget_opt(&model_of("gemini-2.5-pro", ""), "high", Some(&bn)), Some(Value::Null));
        assert_eq!(get_google_budget_opt(&model_of("gemini-x", ""), "off", None), Some(json!(-1)));
    }

    #[test]
    fn project_location_chain() {
        let opts = json!({"project": "p1", "env": {"GOOGLE_CLOUD_PROJECT": "env"}});
        assert_eq!(resolve_project(Some(&opts)).unwrap(), "p1");
        let opts = json!({"project": "", "env": {"GCLOUD_PROJECT": "p3"}});
        assert_eq!(resolve_project(Some(&opts)).unwrap(), "p3");
        let err = resolve_project(Some(&json!({"env": {}}))).unwrap_err();
        assert_eq!(
            err,
            "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options."
        );
        let err = resolve_location(Some(&json!({}))).unwrap_err();
        assert_eq!(err, "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options.");
    }

    #[test]
    fn stream_vertex_retry_wiring() {
        struct Scripted(std::cell::RefCell<std::collections::VecDeque<Option<i64>>>);
        impl crate::google_generative_ai::GoogleGenAiHttp for Scripted {
            fn generate_content_stream(
                &self,
                _params: &Value,
            ) -> Result<Vec<Value>, crate::google_generative_ai::GoogleApiError> {
                match self.0.borrow_mut().pop_front() {
                    Some(status) => Err(crate::google_generative_ai::GoogleApiError {
                        message: "rate limited".to_string(),
                        status: status.map(|s| json!(s)),
                    }),
                    None => Ok(vec![json!({"candidates": [{"finishReason": "STOP"}]})]),
                }
            }
        }
        let messages: Vec<Message> =
            serde_json::from_value(json!([{ "role": "user", "content": "hi", "timestamp": 1 }])).unwrap();
        let base = json!({"apiKey": "real-key", "project": "p", "location": "l"});

        let transport = Scripted(std::cell::RefCell::new(
            std::collections::VecDeque::from(vec![Some(429)]),
        ));
        let mut options = base.clone();
        options["maxRetries"] = json!(1);
        let result = stream(
            &model_of("gemini-2.5-flash", ""),
            &messages,
            Some(&options),
            &transport,
            1793100000000.0,
            &crate::identity::RuntimeInfo::default(),
        );
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0]["type"], json!("error"));
        assert_eq!(
            result.events[0]["error"]["errorMessage"],
            json!("provider retry backoff requires an async timer runtime")
        );

        let transport = Scripted(std::cell::RefCell::new(
            std::collections::VecDeque::from(vec![Some(429)]),
        ));
        let result = stream(
            &model_of("gemini-2.5-flash", ""),
            &messages,
            Some(&base),
            &transport,
            1793100000000.0,
            &crate::identity::RuntimeInfo::default(),
        );
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0]["type"], json!("error"));
        assert_eq!(result.events[0]["error"]["errorMessage"], json!("rate limited"));

        let transport = Scripted(std::cell::RefCell::new(Default::default()));
        let mut options = base.clone();
        options["maxRetries"] = json!(1);
        let result = stream(
            &model_of("gemini-2.5-flash", ""),
            &messages,
            Some(&options),
            &transport,
            1793100000000.0,
            &crate::identity::RuntimeInfo::default(),
        );
        assert!(result.events.iter().any(|e| e["type"] == json!("done")));
    }
}
