use serde_json::{json, Map, Value};

use crate::constrained_sampling::create_grammar_tool_input_properties;
use crate::error_body::{format_provider_error, normalize_provider_error};
use crate::event_stream::AssistantMessageEventStream;
use crate::identity::{get_identity_headers, RuntimeInfo};
use crate::jssemantics::{js_truthy, js_value_to_string};
use crate::openai_completions::{EventScheduler, JsNum, PendingEv, StreamError};
use crate::openai_prompt_cache::clamp_openai_prompt_cache_key;
use crate::openai_responses::{OpenAiResponsesHttp, OPENAI_RESPONSES_MIN_OUTPUT_TOKENS};
use crate::openai_responses_shared::{
    convert_responses_messages, convert_responses_tools, get_responses_tool_support, run_responses_events,
    ConvertResponsesMessagesOptions, ConvertResponsesToolsOptions, PumpEvents, ResponsesStreamOptions,
};
use crate::simple_options::resolve_sampling_params;
use crate::transcript::{get_declared_tools, resolve_transcript, resolve_transcript_tools};
use crate::types::{Message, Model};

/// `AZURE_TOOL_CALL_PROVIDERS` (openai set + "azure").
pub const AZURE_TOOL_CALL_PROVIDERS: &[&str] = &["openai", "openai-codex", "opencode", "azure"];

fn format_azure_open_ai_error_from_message(message: &str) -> String {
    let norm = normalize_provider_error(&crate::error_body::SdkError::from_descriptor(&json!({
        "message": message,
    })));
    format_provider_error(&norm, Some("Azure OpenAI API error"))
}

fn compat_value(model: &Model, key: &str, default: bool) -> Value {
    crate::openai_responses::ResponsesCompat::field(model, key, default)
}

fn compat_truthy(model: &Model, key: &str, default: bool) -> bool {
    js_truthy(&compat_value(model, key, default))
}

// ─── createClient (azure-openai-responses.ts:154-171) ────────────────────────

pub fn create_client(
    model: &Model,
    api_key: &str,
    options: Option<&Value>,
    runtime: &RuntimeInfo,
) -> Result<Value, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    // { ...getIdentityHeaders(model, options?.identity), ...model.headers }
    let identity = get("identity").and_then(crate::identity::identity_from_value);
    let mut headers: Map<String, Value> = Map::new();
    for (key, value) in get_identity_headers(&model.provider, &model.base_url, identity.as_ref(), runtime) {
        headers.insert(key, Value::String(value));
    }
    if let Some(model_headers) = &model.headers {
        for (key, value) in model_headers {
            headers.insert(key.clone(), value.clone());
        }
    }
    if let Some(options_headers) = get("headers").and_then(Value::as_object) {
        for (key, value) in options_headers {
            headers.insert(key.clone(), value.clone());
        }
    }
    let endpoint: Option<crate::azure_openai_config::AzureEndpointOptions> = match options {
        None => None,
        Some(o) => Some(serde_json::from_value(o.clone()).map_err(|e| format!("invalid azure options: {e}"))?),
    };
    let config = crate::azure_openai_config::resolve_azure_config(Some(&model.base_url), endpoint.as_ref())?;
    Ok(json!({
        "apiKey": api_key,
        "apiVersion": config.api_version,
        "dangerouslyAllowBrowser": true,
        "defaultHeaders": Value::Object(headers),
        "baseURL": config.base_url,
    }))
}

// ─── buildParams (azure-openai-responses.ts:173-255) ─────────────────────────

pub fn build_params(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    deployment_name: &str,
    grammar_tool_input_properties: &[(String, String)],
    now: f64,
) -> Result<Value, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let supports_additional_tools = compat_value(model, "supportsAdditionalTools", false);
    let supports_tool_search = compat_value(model, "supportsToolSearch", false);
    let mid_convo = compat_value(model, "supportsMidConvoSystemMessages", false);
    let support = get_responses_tool_support(Some(&mid_convo), Some(&supports_additional_tools), Some(&supports_tool_search));
    let transcript_tools = resolve_transcript_tools(context_messages, support);
    let messages = convert_responses_messages(
        model,
        context_messages,
        &AZURE_TOOL_CALL_PROVIDERS.iter().map(|s| s.to_string()).collect(),
        Some(&ConvertResponsesMessagesOptions {
            grammar_tool_input_properties: Some(grammar_tool_input_properties.to_vec()),
            supports_mid_convo_system_messages: Some(mid_convo.clone()),
            supports_additional_tools: Some(supports_additional_tools.clone()),
            supports_tool_search: Some(supports_tool_search.clone()),
            tool_options: Some(ConvertResponsesToolsOptions {
                strict: None,
                supports_strict_mode: Some(compat_value(model, "supportsStrictMode", true)),
                supports_openai_grammar_tools: Some(compat_value(model, "supportsOpenAIGrammarTools", false)),
                tool_search_result: None,
            }),
            configuration_update_effort: None,
            include_system_prompt: None,
        }),
        now,
    )?;

    let mut params: Map<String, Value> = Map::new();
    params.insert("model".to_string(), json!(deployment_name));
    params.insert("input".to_string(), Value::Array(messages));
    params.insert("stream".to_string(), json!(true));
    if let Some(clamped) = clamp_openai_prompt_cache_key(get("sessionId").and_then(Value::as_str)) {
        params.insert("prompt_cache_key".to_string(), json!(clamped));
    }
    params.insert("store".to_string(), json!(false));

    if get("maxTokens").map(js_truthy).unwrap_or(false) {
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
        params.insert("temperature".to_string(), temperature.clone());
    }

    if !transcript_tools.request_tools.is_empty() {
        let tools: Vec<crate::types::Tool> = serde_json::from_value(Value::Array(transcript_tools.request_tools.clone()))
            .map_err(|e| format!("invalid transcript tools: {e}"))?;
        let converted = convert_responses_tools(
            &tools,
            Some(&ConvertResponsesToolsOptions {
                strict: None,
                supports_strict_mode: Some(compat_value(model, "supportsStrictMode", true)),
                supports_openai_grammar_tools: Some(compat_value(model, "supportsOpenAIGrammarTools", false)),
                tool_search_result: None,
            }),
        )?;
        params.insert("tools".to_string(), Value::Array(converted));
    }
    if let Some(tool_choice) = get("toolChoice") {
        params.insert("tool_choice".to_string(), tool_choice.clone());
    }

    // reasoningEffort = options?.reasoningEffort ?? (reasoningSummary ? "medium" : undefined)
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
            let effort = match get("reasoningEffort") {
                None | Some(Value::Null) => effort_name.clone(),
                _ => match model.thinking_level_map.as_ref().and_then(|m| m.get(&effort_name)) {
                    None | Some(Value::Null) => effort_name.clone(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => js_value_to_string(other),
                },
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
        } else if model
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
    }

    // Last: sampling parameters override named fields.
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

#[derive(Debug, Default)]
pub struct AzureResponsesStreamResult {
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
) -> AzureResponsesStreamResult {
    let mut es = AssistantMessageEventStream::new(clock_ms, 0.0);

    let normalized_context =
        resolve_transcript(context_messages, compat_truthy(model, "supportsMidConvoSystemMessages", false));
    let deployment_name = crate::azure_openai_config::resolve_deployment_name(
        &model.id,
        azure_endpoint_options(options).as_ref(),
    );

    let mut output = json!({
        "role": "assistant",
        "content": [],
        "api": "azure-openai-responses",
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
    let mut tail_tick: i64 = 0;
    let mut client_config_slot: Option<Value> = None;

    let mut run_inner = || -> Result<(), StreamError> {
        let get = |key: &str| options.and_then(|o| o.get(key));
        let api_key_value = get("apiKey").cloned();
        if !api_key_value.as_ref().map(js_truthy).unwrap_or(false) {
            return Err(StreamError::Message(format!(
                "No API key for provider: {}",
                model.provider
            )));
        }
        let api_key = match &api_key_value {
            Some(Value::String(s)) => s.clone(),
            Some(other) => js_value_to_string(other),
            None => unreachable!("truthy checked"),
        };
        let client_config = create_client(model, &api_key, options, runtime).map_err(StreamError::Message)?;
        client_config_slot = Some(client_config.clone());
        let grammar_tool_input_properties = create_grammar_tool_input_properties(
            Some(&get_declared_tools(&normalized_context)),
            compat_truthy(model, "supportsOpenAIGrammarTools", false),
        )
        .map_err(StreamError::Message)?;
        let params = build_params(
            model,
            &normalized_context,
            options,
            &deployment_name,
            &grammar_tool_input_properties,
            clock_ms,
        )
        .map_err(StreamError::Message)?;

        let mut request_options = Map::new();
        if let Some(timeout) = get("timeoutMs") {
            request_options.insert("timeout".to_string(), timeout.clone());
        }
        request_options.insert("maxRetries".to_string(), json!(0));

        let response =
            crate::openai_responses::retry_provider_request(transport, &params, &Value::Object(request_options.clone()), options)?;

        sched.advance(3, &output, &mut es);
        sched.push(PendingEv::Start, 3);

        let stream_options = ResponsesStreamOptions {
            service_tier: None,
            grammar_tool_input_properties: grammar_tool_input_properties.clone(),
            resolve_service_tier: None,
            apply_service_tier_pricing: None,
        };
        let loop_result = run_responses_events(
            PumpEvents::Ready(&response.chunks),
            &mut output,
            &mut es,
            model,
            Some(&stream_options),
            &mut sched,
            6,
            3,
            None,
        )
        .map_err(StreamError::Message);
        tail_tick = 3 + 3 * response.chunks.len() as i64 + 1;
        loop_result?;

        if output.get("stopReason").and_then(Value::as_str) == Some("pending") {
            return Err(StreamError::Message(
                "Azure OpenAI Responses stream ended without a stop reason".to_string(),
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
            output.as_object_mut().unwrap().insert("stopReason".to_string(), json!("error"));
            let error_message = match &error {
                StreamError::Message(message) => format_azure_open_ai_error_from_message(message),
                StreamError::Api(api_error) => {
                    let norm = normalize_provider_error(&api_error.to_sdk_error());
                    format_provider_error(&norm, Some("Azure OpenAI API error"))
                }
            };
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
    AzureResponsesStreamResult { events: es.drain(), client_config: client_config_slot }
}

fn azure_endpoint_options(options: Option<&Value>) -> Option<crate::azure_openai_config::AzureEndpointOptions> {
    match options {
        None => None,
        Some(o) => serde_json::from_value(o.clone()).ok(),
    }
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn OpenAiResponsesHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<AzureResponsesStreamResult, String> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let api_key_value = get("apiKey").cloned();
    if !api_key_value.as_ref().map(js_truthy).unwrap_or(false) {
        return Err(format!("No API key for provider: {}", model.provider));
    }
    let api_key = match &api_key_value {
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_value_to_string(other),
        None => unreachable!("truthy checked"),
    };
    let mut base: Map<String, Value> =
        crate::simple_options::build_base_options(model, context_messages, options, Some(&api_key))?
            .as_object()
            .cloned()
            .unwrap_or_default();
    if let Some(tool_choice) = get("toolChoice") {
        base.insert("toolChoice".to_string(), tool_choice.clone());
    }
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
    use crate::openai_responses::{build_params as openai_build_params, get_compat};
    use crate::types::Message;

    fn azure_model() -> Model {
        serde_json::from_value(json!({
            "id": "gpt-5o", "name": "GPT 5o",
            "api": "azure-openai-responses", "provider": "azure",
            "baseUrl": "https://res.openai.azure.com/openai/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": false, "contextWindow": 1000, "maxTokens": 500
        }))
        .expect("model azure")
    }

    fn openai_model() -> Model {
        let mut value = serde_json::to_value(azure_model()).expect("ser model");
        value["api"] = json!("openai-responses");
        value["provider"] = json!("openai");
        value["baseUrl"] = json!("https://api.openai.com/v1");
        serde_json::from_value(value).expect("model openai")
    }

    fn strict_tool_messages() -> Vec<Message> {
        serde_json::from_value(json!([
            {
                "role": "system", "content": "sys", "timestamp": 0,
                "toolsAdded": [{
                    "name": "f", "description": "tool",
                    "parameters": {"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]},
                    "constrainedSampling": {"type": "json_schema", "strict": "prefer"}
                }]
            },
            {"role": "user", "content": "hi", "timestamp": 0}
        ]))
        .expect("messages")
    }

    fn text_messages() -> Vec<Message> {
        serde_json::from_value(json!([{"role": "user", "content": "hi", "timestamp": 0}]))
            .expect("messages")
    }

    #[test]
    fn supports_strict_mode_defaults_differ_from_openai() {
        let messages = strict_tool_messages();
        let options = json!({"apiKey": "k"});
        let azure_params =
            build_params(&azure_model(), &messages, Some(&options), "dep", &[], 0.0).expect("azure params");
        let openai = openai_model();
        let openai_params =
            openai_build_params(&openai, &messages, Some(&options), &get_compat(&openai), &[], None, 0.0)
                .expect("openai params");
        assert_eq!(azure_params["tools"][0]["strict"], json!(true));
        assert!(
            openai_params["tools"][0].get("strict").is_none(),
            "openai (default FALSE) must not emit strict"
        );
    }

    #[test]
    fn prompt_cache_key_has_no_retention_gate() {
        let options = json!({"apiKey": "k", "sessionId": "s".repeat(70), "cacheRetention": "none"});
        let messages = text_messages();
        let azure_params =
            build_params(&azure_model(), &messages, Some(&options), "dep", &[], 0.0).expect("azure params");
        assert_eq!(
            azure_params.get("prompt_cache_key"),
            Some(&json!("s".repeat(64))),
            "azure clamps sessionId without cacheRetention gate"
        );
        let openai = openai_model();
        let openai_params =
            openai_build_params(&openai, &messages, Some(&options), &get_compat(&openai), &[], None, 0.0)
                .expect("openai params");
        assert!(
            openai_params.get("prompt_cache_key").is_none(),
            "openai drops prompt_cache_key when cacheRetention is none"
        );
    }
}
