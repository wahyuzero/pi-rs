use std::collections::VecDeque;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::constrained_sampling::{
    append_grammar_tool_input_json_delta, close_grammar_tool_input_json, create_grammar_tool_input_properties,
    get_grammar_tool_input, get_json_schema_tool_parameters, resolve_grammar_constrained_sampling,
    resolve_json_schema_strict_sampling, GrammarToolInputJsonBuffer,
};
use crate::error_body::{format_provider_error, normalize_provider_error, SdkError};
use crate::event_stream::AssistantMessageEventStream;
use crate::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::hash::short_hash;
use crate::identity::{ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_number_to_string, js_string_to_number, js_trim, js_truthy, utf16_len};
use crate::openai_prompt_cache::clamp_openai_prompt_cache_key;
use crate::openrouter_cost::is_open_router_model;
use crate::sanitize_unicode::sanitize_surrogates;
use crate::simple_options::{
    clamp_thinking_budget_to_answer_room, resolve_sampling_params, thinking_budget_for_level,
};
use crate::streaming_json::ToolCallArgumentsStream;
use crate::text::{get_system_message_text, js_slice, render_system_message_update};
use crate::transform_messages::{transform_messages, NormalizeToolCallId};
use crate::transcript::{get_declared_tools, resolve_transcript, resolve_transcript_tools, TranscriptToolSupport};
use crate::types::{AnyModel, Message, Model, ModelThinkingLevel, Tool};

#[derive(Debug, Clone, PartialEq)]
pub enum JsNum {
    Num(f64),
    Str(String),
    Bool(bool),
    Other(Value),
}

impl JsNum {
    pub fn from_truthy_or_zero(value: Option<&Value>) -> JsNum {
        match value {
            None | Some(Value::Null) => JsNum::Num(0.0),
            Some(v) if !js_truthy(v) => JsNum::Num(0.0),
            Some(v) => JsNum::from_value(v),
        }
    }

    pub fn from_nullish_chain(values: &[Option<&Value>]) -> JsNum {
        for value in values {
            match value {
                Some(v) if !v.is_null() => return JsNum::from_value(v),
                _ => continue,
            }
        }
        JsNum::Num(0.0)
    }

    pub fn from_value(value: &Value) -> JsNum {
        match value {
            Value::Number(n) => JsNum::Num(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) => JsNum::Str(s.clone()),
            Value::Bool(b) => JsNum::Bool(*b),
            Value::Null => JsNum::Num(0.0),
            other => JsNum::Other(other.clone()),
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            JsNum::Num(n) => *n,
            JsNum::Str(s) => js_string_to_number(s),
            JsNum::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            JsNum::Other(value) => js_string_to_number(&crate::jssemantics::js_value_to_string(value)),
        }
    }

    pub fn to_display_string(&self) -> String {
        match self {
            JsNum::Num(n) => js_number_to_string(*n),
            JsNum::Str(s) => s.clone(),
            JsNum::Bool(b) => b.to_string(),
            JsNum::Other(value) => crate::jssemantics::js_value_to_string(value),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            JsNum::Num(n) => crate::error_body::js_num_to_value(*n),
            JsNum::Str(s) => Value::String(s.clone()),
            JsNum::Bool(b) => Value::Bool(*b),
            JsNum::Other(value) => value.clone(),
        }
    }

    fn stringifies_on_plus(&self) -> bool {
        matches!(self, JsNum::Str(_) | JsNum::Other(_))
    }
}

pub fn js_add(a: &JsNum, b: &JsNum) -> JsNum {
    if a.stringifies_on_plus() || b.stringifies_on_plus() {
        JsNum::Str(format!("{}{}", a.to_display_string(), b.to_display_string()))
    } else {
        JsNum::Num(a.to_number() + b.to_number())
    }
}

pub fn js_sub(a: &JsNum, b: &JsNum) -> JsNum {
    JsNum::Num(a.to_number() - b.to_number())
}

pub fn js_mul(a: &JsNum, b: &JsNum) -> JsNum {
    JsNum::Num(a.to_number() * b.to_number())
}

pub fn js_max_with_zero(x: f64) -> f64 {
    if x.is_nan() {
        f64::NAN
    } else {
        x.max(0.0)
    }
}

pub fn template_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    template_value(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

pub fn js_parse_float(s: &str) -> f64 {
    let trimmed = s.trim_start();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    if trimmed.starts_with("Infinity") || trimmed.starts_with("+Infinity") {
        return f64::INFINITY;
    }
    if trimmed.starts_with("-Infinity") {
        return f64::NEG_INFINITY;
    }
    if bytes.first() == Some(&b'+') || bytes.first() == Some(&b'-') {
        i = 1;
    }
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == start_digits || (i == start_digits + 1 && bytes[start_digits] == b'.') {
        return f64::NAN;
    }
    let end_mantissa = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    js_string_to_number(&trimmed[..i.max(end_mantissa).min(trimmed.len())])
}

// ─── Helper auth & history (openai-completions.ts:84-111) ────────────────────

pub fn has_header(headers: Option<&Map<String, Value>>, name: &str) -> bool {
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

pub fn get_client_api_key(
    provider: &str,
    api_key: Option<&str>,
    headers: Option<&Map<String, Value>>,
) -> Result<String, String> {
    if let Some(api_key) = api_key {
        if !api_key.is_empty() {
            return Ok(api_key.to_string());
        }
    }
    if has_header(headers, "authorization") || has_header(headers, "cf-aig-authorization") {
        return Ok("unused".to_string());
    }
    Err(format!("No API key for provider: {provider}"))
}

pub fn has_tool_history(messages: &[Message]) -> bool {
    for msg in messages {
        match msg {
            Message::ToolResult(_) => return true,
            Message::Assistant(assistant) => {
                if assistant.content.iter().any(|b| matches!(b, crate::types::AssistantBlock::ToolCall(_))) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

// ─── Reasoning details (openai-completions.ts:129-277) ───────────────────────

/// `hasValidCommonReasoningDetailFields` — id undefined/null/string;
/// format undefined/string; index undefined/number.
fn has_valid_common_reasoning_detail_fields(candidate: &Map<String, Value>) -> bool {
    let check = |key: &str, pred: &dyn Fn(&Value) -> bool| -> bool {
        match candidate.get(key) {
            None => true, // undefined TS
            Some(Value::Null) => key == "id",
            Some(v) => pred(v),
        }
    };
    check("id", &|v: &Value| v.is_string())
        && check("format", &|v: &Value| v.is_string())
        && check("index", &|v: &Value| v.is_number())
}

/// `isOpenAIReasoningDetail` (openai-completions.ts:141-158).
pub fn is_openai_reasoning_detail(detail: &Value) -> bool {
    let Some(map) = detail.as_object() else {
        return false;
    };
    if !has_valid_common_reasoning_detail_fields(map) {
        return false;
    }
    match map.get("type").and_then(Value::as_str) {
        Some("reasoning.summary") => matches!(map.get("summary"), Some(Value::String(_))),
        Some("reasoning.encrypted") => matches!(map.get("data"), Some(Value::String(_))),
        Some("reasoning.text") => {
            matches!(map.get("text"), Some(Value::String(_)))
                && match map.get("signature") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(_)) => true,
                    _ => false,
                }
        }
        _ => false,
    }
}

pub fn parse_openai_reasoning_details(signature: Option<&str>) -> Option<Vec<Value>> {
    let signature = signature.filter(|s| !s.is_empty())?;
    let parsed = crate::json_parse::js_json_parse(signature).ok()?;
    let items = parsed.as_array()?;
    if items.is_empty() || !items.iter().all(is_openai_reasoning_detail) {
        return None;
    }
    Some(items.clone())
}

pub fn parse_legacy_encrypted_reasoning_detail(signature: Option<&str>) -> Option<Value> {
    let signature = signature.filter(|s| !s.is_empty())?;
    let parsed = crate::json_parse::js_json_parse(signature).ok()?;
    let map = parsed.as_object()?;
    if !is_openai_reasoning_detail(&parsed) {
        return None;
    }
    let id_ok = matches!(map.get("id"), Some(Value::String(s)) if !s.is_empty());
    let data_ok = matches!(map.get("data"), Some(Value::String(s)) if !s.is_empty());
    if map.get("type").and_then(Value::as_str) == Some("reasoning.encrypted") && id_ok && data_ok {
        Some(parsed)
    } else {
        None
    }
}

fn fill_missing_common_reasoning_detail_fields(target: &mut Map<String, Value>, source: &Value) {
    let source_map = match source.as_object() {
        Some(m) => m,
        None => return,
    };
    // id ??= source.id
    match target.get("id") {
        None | Some(Value::Null) => {
            match source_map.get("id") {
                Some(v) if !v.is_null() => {
                    target.insert("id".to_string(), v.clone());
                }
                Some(Value::Null) => {
                    target.insert("id".to_string(), Value::Null);
                }
                _ => {
                    target.remove("id");
                }
            };
        }
        _ => {}
    }
    // format ||= source.format
    let format_missing = match target.get("format") {
        Some(v) => !js_truthy(v),
        None => true,
    };
    if format_missing {
        match source_map.get("format") {
            Some(v) if !v.is_null() => {
                target.insert("format".to_string(), v.clone());
            }
            _ => {
                target.remove("format");
            }
        }
    }
    // index ??= source.index
    match target.get("index") {
        None | Some(Value::Null) => match source_map.get("index") {
            Some(v) if !v.is_null() => {
                target.insert("index".to_string(), v.clone());
            }
            Some(Value::Null) => {
                target.insert("index".to_string(), Value::Null);
            }
            _ => {
                target.remove("index");
            }
        },
        _ => {}
    }
}

pub fn append_openai_reasoning_detail(details: &mut Vec<Value>, detail: &Value) {
    let detail_map = match detail.as_object() {
        Some(m) => m,
        None => {
            details.push(Value::Object(Map::new()));
            return;
        }
    };
    let detail_type = detail_map.get("type").and_then(Value::as_str).unwrap_or("");
    if let Some(last) = details.last_mut() {
        let last_type = last.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        if detail_type == "reasoning.text" && last_type == "reasoning.text" {
            if let Some(last_map) = last.as_object_mut() {
                // lastDetail.text += detail.text
                let text = match last_map.get("text") {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                let addition = match detail_map.get("text") {
                    Some(Value::String(s)) => s.clone(),
                    _ => template_value(detail_map.get("text").unwrap_or(&Value::Null)),
                };
                last_map.insert("text".to_string(), Value::String(format!("{text}{addition}")));
                // lastDetail.signature ||= detail.signature
                let signature_missing = match last_map.get("signature") {
                    Some(v) => !js_truthy(v),
                    None => true,
                };
                if signature_missing {
                    match detail_map.get("signature") {
                        Some(v) if !v.is_null() => {
                            last_map.insert("signature".to_string(), v.clone());
                        }
                        _ => {
                            last_map.remove("signature");
                        }
                    }
                }
                fill_missing_common_reasoning_detail_fields(last_map, detail);
            }
            return;
        }
        if detail_type == "reasoning.summary" && last_type == "reasoning.summary" {
            if let Some(last_map) = last.as_object_mut() {
                let summary = match last_map.get("summary") {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                let addition = match detail_map.get("summary") {
                    Some(Value::String(s)) => s.clone(),
                    _ => template_value(detail_map.get("summary").unwrap_or(&Value::Null)),
                };
                last_map.insert("summary".to_string(), Value::String(format!("{summary}{addition}")));
                fill_missing_common_reasoning_detail_fields(last_map, detail);
            }
            return;
        }
    }
    details.push(detail.clone()); // {...detail} — shallow copy
}

pub const OPENAI_COMPLETIONS_REASONING_FIELDS: &[&str] = &["reasoning", "reasoning_content", "reasoning_text"];

/// `isOpenAICompletionsReasoningField`.
pub fn is_openai_completions_reasoning_field(field: &str) -> bool {
    OPENAI_COMPLETIONS_REASONING_FIELDS.contains(&field)
}

// ─── Compat (openai-completions.ts:1582-1728) ────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct OpenAiCompat {
    pub supports_store: Value,
    pub supports_developer_role: Value,
    pub supports_reasoning_effort: Value,
    pub supports_usage_in_streaming: Value,
    pub supports_finish_reason: Value,
    pub max_tokens_field: String,
    pub requires_tool_result_name: Value,
    pub requires_assistant_after_tool_result: Value,
    pub requires_thinking_as_text: Value,
    pub requires_reasoning_content_on_assistant_messages: Value,
    pub thinking_format: String,
    pub open_router_routing: Value,
    pub vercel_gateway_routing: Value,
    pub chat_template_kwargs: Map<String, Value>,
    pub chat_template_args: Map<String, Value>,
    pub zai_tool_stream: Value,
    pub supports_thinking_token_budget: Value,
    pub thinking_token_budget_field: Option<String>,
    pub supports_strict_mode: Value,
    pub supports_openai_grammar_tools: Value,
    pub supports_mid_convo_system_messages: Value,
    pub supports_mid_convo_tool_additions: Value,
    pub cache_control_format: Option<String>,
    pub send_session_affinity_headers: Value,
    pub session_affinity_format: Option<String>,
    pub supports_long_cache_retention: Value,
    pub vllm_priority: Option<Value>,
}

impl OpenAiCompat {
    fn bool_default(value: Option<&Value>, default: bool) -> Value {
        match value {
            None | Some(Value::Null) => Value::Bool(default),
            Some(v) => v.clone(),
        }
    }

    fn string_default(value: Option<&Value>, default: &str) -> String {
        match value {
            None | Some(Value::Null) => default.to_string(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => crate::jssemantics::js_value_to_string(other),
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("supportsStore".into(), self.supports_store.clone());
        obj.insert("supportsDeveloperRole".into(), self.supports_developer_role.clone());
        obj.insert("supportsReasoningEffort".into(), self.supports_reasoning_effort.clone());
        obj.insert("supportsUsageInStreaming".into(), self.supports_usage_in_streaming.clone());
        obj.insert("supportsFinishReason".into(), self.supports_finish_reason.clone());
        obj.insert("maxTokensField".into(), json!(self.max_tokens_field));
        obj.insert("requiresToolResultName".into(), self.requires_tool_result_name.clone());
        obj.insert(
            "requiresAssistantAfterToolResult".into(),
            self.requires_assistant_after_tool_result.clone(),
        );
        obj.insert("requiresThinkingAsText".into(), self.requires_thinking_as_text.clone());
        obj.insert(
            "requiresReasoningContentOnAssistantMessages".into(),
            self.requires_reasoning_content_on_assistant_messages.clone(),
        );
        obj.insert("thinkingFormat".into(), json!(self.thinking_format));
        obj.insert("openRouterRouting".into(), self.open_router_routing.clone());
        obj.insert("vercelGatewayRouting".into(), self.vercel_gateway_routing.clone());
        obj.insert("chatTemplateKwargs".into(), Value::Object(self.chat_template_kwargs.clone()));
        obj.insert("chatTemplateArgs".into(), Value::Object(self.chat_template_args.clone()));
        obj.insert("zaiToolStream".into(), self.zai_tool_stream.clone());
        obj.insert("supportsThinkingTokenBudget".into(), self.supports_thinking_token_budget.clone());
        if let Some(field) = &self.thinking_token_budget_field {
            obj.insert("thinkingTokenBudgetField".into(), Value::String(field.clone()));
        }
        obj.insert("supportsStrictMode".into(), self.supports_strict_mode.clone());
        obj.insert("supportsOpenAIGrammarTools".into(), self.supports_openai_grammar_tools.clone());
        obj.insert(
            "supportsMidConvoSystemMessages".into(),
            self.supports_mid_convo_system_messages.clone(),
        );
        obj.insert(
            "supportsMidConvoToolAdditions".into(),
            self.supports_mid_convo_tool_additions.clone(),
        );
        if let Some(format) = &self.cache_control_format {
            obj.insert("cacheControlFormat".into(), Value::String(format.clone()));
        }
        obj.insert("sendSessionAffinityHeaders".into(), self.send_session_affinity_headers.clone());
        if let Some(format) = &self.session_affinity_format {
            obj.insert("sessionAffinityFormat".into(), Value::String(format.clone()));
        }
        obj.insert("supportsLongCacheRetention".into(), self.supports_long_cache_retention.clone());
        if let Some(priority) = &self.vllm_priority {
            obj.insert("vllmPriority".into(), priority.clone());
        }
        Value::Object(obj)
    }
}

pub fn detect_compat(model: &Model) -> OpenAiCompat {
    let provider = model.provider.as_str();
    let base_url = model.base_url.as_str();

    let is_zai = provider == "zai"
        || provider == "zai-coding-cn"
        || base_url.contains("api.z.ai")
        || base_url.contains("open.bigmodel.cn");
    let is_together =
        provider == "together" || base_url.contains("api.together.ai") || base_url.contains("api.together.xyz");
    let is_moonshot = provider == "moonshotai" || provider == "moonshotai-cn" || base_url.contains("api.moonshot.");
    let is_open_router = provider == "openrouter" || base_url.contains("openrouter.ai");
    let is_cloudflare_workers_ai = provider == "cloudflare-workers-ai" || base_url.contains("api.cloudflare.com");
    let is_cloudflare_ai_gateway =
        provider == "cloudflare-ai-gateway" || base_url.contains("gateway.ai.cloudflare.com");
    let is_nvidia = provider == "nvidia" || base_url.contains("integrate.api.nvidia.com");
    let is_ant_ling = provider == "ant-ling" || base_url.contains("api.ant-ling.com");
    let is_cerebras = provider == "cerebras" || base_url.contains("cerebras.ai");
    let is_deep_seek = provider == "deepseek" || base_url.to_lowercase().contains("deepseek.com");

    let is_non_standard = is_nvidia
        || is_cerebras
        || provider == "xai"
        || base_url.contains("api.x.ai")
        || is_together
        || base_url.contains("chutes.ai")
        || is_deep_seek
        || is_zai
        || is_moonshot
        || provider == "opencode"
        || base_url.contains("opencode.ai")
        || is_cloudflare_workers_ai
        || is_cloudflare_ai_gateway
        || is_ant_ling;

    let use_max_tokens = base_url.contains("chutes.ai")
        || is_deep_seek
        || is_moonshot
        || is_cloudflare_ai_gateway
        || is_together
        || is_nvidia
        || is_ant_ling
        || is_zai;

    let is_grok = provider == "xai" || base_url.contains("api.x.ai");
    let is_open_router_developer_role_model =
        is_open_router && (model.id.starts_with("anthropic/") || model.id.starts_with("openai/"));
    let cache_control_format = if provider == "openrouter" && model.id.starts_with("anthropic/") {
        Some("anthropic".to_string())
    } else {
        None
    };

    OpenAiCompat {
        supports_store: Value::Bool(!is_non_standard),
        supports_developer_role: Value::Bool(is_open_router_developer_role_model || (!is_non_standard && !is_open_router)),
        supports_reasoning_effort: Value::Bool(
            !is_grok && !is_zai && !is_moonshot && !is_together && !is_cloudflare_ai_gateway && !is_nvidia && !is_ant_ling,
        ),
        supports_usage_in_streaming: Value::Bool(true),
        supports_finish_reason: Value::Bool(true),
        max_tokens_field: if use_max_tokens { "max_tokens" } else { "max_completion_tokens" }.to_string(),
        requires_tool_result_name: Value::Bool(false),
        requires_assistant_after_tool_result: Value::Bool(false),
        requires_thinking_as_text: Value::Bool(false),
        requires_reasoning_content_on_assistant_messages: Value::Bool(is_deep_seek),
        thinking_format: if is_deep_seek {
            "deepseek"
        } else if is_zai {
            "zai"
        } else if is_together {
            "together"
        } else if is_ant_ling {
            "ant-ling"
        } else if is_open_router {
            "openrouter"
        } else {
            "openai"
        }
        .to_string(),
        open_router_routing: json!({}),
        vercel_gateway_routing: json!({}),
        chat_template_kwargs: Map::new(),
        chat_template_args: Map::new(),
        zai_tool_stream: Value::Bool(false),
        supports_thinking_token_budget: Value::Bool(false),
        thinking_token_budget_field: None,
        supports_strict_mode: Value::Bool(false),
        supports_openai_grammar_tools: Value::Bool(false),
        supports_mid_convo_system_messages: Value::Bool(false),
        supports_mid_convo_tool_additions: Value::Bool(false),
        cache_control_format,
        send_session_affinity_headers: Value::Bool(is_open_router),
        session_affinity_format: Some(if is_open_router { "openrouter" } else { "openai" }.to_string()),
        supports_long_cache_retention: Value::Bool(
            !(is_together || is_cloudflare_workers_ai || is_cloudflare_ai_gateway || is_nvidia || is_ant_ling)
        ),
        vllm_priority: None,
    }
}

pub fn get_compat(model: &Model) -> OpenAiCompat {
    let detected = detect_compat(model);
    let Some(compat) = model.compat.as_ref().and_then(Value::as_object) else {
        return detected;
    };
    let get = |key: &str| compat.get(key);
    let map_default = |value: Option<&Value>, default: &Map<String, Value>| -> Map<String, Value> {
        match value {
            None | Some(Value::Null) => default.clone(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => Map::new(),
        }
    };
    let value_default = |value: Option<&Value>, default: &Value| -> Value {
        match value {
            None | Some(Value::Null) => default.clone(),
            Some(v) => v.clone(),
        }
    };
    OpenAiCompat {
        supports_store: OpenAiCompat::bool_default(get("supportsStore"), detected.supports_store == Value::Bool(true)),
        supports_developer_role: OpenAiCompat::bool_default(
            get("supportsDeveloperRole"),
            detected.supports_developer_role == Value::Bool(true),
        ),
        supports_reasoning_effort: OpenAiCompat::bool_default(
            get("supportsReasoningEffort"),
            detected.supports_reasoning_effort == Value::Bool(true),
        ),
        supports_usage_in_streaming: OpenAiCompat::bool_default(
            get("supportsUsageInStreaming"),
            detected.supports_usage_in_streaming == Value::Bool(true),
        ),
        supports_finish_reason: OpenAiCompat::bool_default(
            get("supportsFinishReason"),
            detected.supports_finish_reason == Value::Bool(true),
        ),
        max_tokens_field: OpenAiCompat::string_default(get("maxTokensField"), &detected.max_tokens_field),
        requires_tool_result_name: OpenAiCompat::bool_default(
            get("requiresToolResultName"),
            detected.requires_tool_result_name == Value::Bool(true),
        ),
        requires_assistant_after_tool_result: OpenAiCompat::bool_default(
            get("requiresAssistantAfterToolResult"),
            detected.requires_assistant_after_tool_result == Value::Bool(true),
        ),
        requires_thinking_as_text: OpenAiCompat::bool_default(
            get("requiresThinkingAsText"),
            detected.requires_thinking_as_text == Value::Bool(true),
        ),
        requires_reasoning_content_on_assistant_messages: OpenAiCompat::bool_default(
            get("requiresReasoningContentOnAssistantMessages"),
            detected.requires_reasoning_content_on_assistant_messages == Value::Bool(true),
        ),
        thinking_format: OpenAiCompat::string_default(get("thinkingFormat"), &detected.thinking_format),
        open_router_routing: value_default(get("openRouterRouting"), &json!({})),
        vercel_gateway_routing: value_default(get("vercelGatewayRouting"), &detected.vercel_gateway_routing),
        chat_template_kwargs: map_default(get("chatTemplateKwargs"), &detected.chat_template_kwargs),
        chat_template_args: map_default(get("chatTemplateArgs"), &detected.chat_template_args),
        zai_tool_stream: OpenAiCompat::bool_default(get("zaiToolStream"), detected.zai_tool_stream == Value::Bool(true)),
        supports_thinking_token_budget: OpenAiCompat::bool_default(
            get("supportsThinkingTokenBudget"),
            detected.supports_thinking_token_budget == Value::Bool(true),
        ),
        thinking_token_budget_field: get("thinkingTokenBudgetField")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(detected.thinking_token_budget_field),
        supports_strict_mode: OpenAiCompat::bool_default(
            get("supportsStrictMode"),
            detected.supports_strict_mode == Value::Bool(true),
        ),
        supports_openai_grammar_tools: OpenAiCompat::bool_default(
            get("supportsOpenAIGrammarTools"),
            detected.supports_openai_grammar_tools == Value::Bool(true),
        ),
        supports_mid_convo_system_messages: OpenAiCompat::bool_default(
            get("supportsMidConvoSystemMessages"),
            detected.supports_mid_convo_system_messages == Value::Bool(true),
        ),
        supports_mid_convo_tool_additions: OpenAiCompat::bool_default(
            get("supportsMidConvoToolAdditions"),
            detected.supports_mid_convo_tool_additions == Value::Bool(true),
        ),
        cache_control_format: get("cacheControlFormat")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(detected.cache_control_format),
        send_session_affinity_headers: OpenAiCompat::bool_default(
            get("sendSessionAffinityHeaders"),
            detected.send_session_affinity_headers == Value::Bool(true),
        ),
        session_affinity_format: get("sessionAffinityFormat")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(detected.session_affinity_format),
        supports_long_cache_retention: OpenAiCompat::bool_default(
            get("supportsLongCacheRetention"),
            detected.supports_long_cache_retention == Value::Bool(true),
        ),
        vllm_priority: get("vllmPriority").cloned(),
    }
}

pub fn resolve_cache_retention(
    cache_retention: Option<&str>,
    env: Option<&Map<String, Value>>,
) -> String {
    crate::anthropic_messages::resolve_cache_retention(cache_retention, env)
}

// ─── Thinking budget (openai-completions.ts:997-1060) ────────────────────────

/// `resolveThinkingTokenBudgetField`.
pub fn resolve_thinking_token_budget_field(compat: &OpenAiCompat) -> Option<String> {
    if let Some(field) = &compat.thinking_token_budget_field {
        return Some(field.clone());
    }
    if js_truthy(&compat.supports_thinking_token_budget) {
        return Some("thinking_token_budget".to_string());
    }
    None
}

/// `resolveClampedThinkingBudget` — ceiling = params.max_tokens ??
/// params.max_completion_tokens ?? model.maxTokens; budget > 0 → Some.
pub fn resolve_clamped_thinking_budget(
    model: &Model,
    options: Option<&Value>,
    params: &Map<String, Value>,
) -> Option<f64> {
    let effort = options.and_then(|o| o.get("reasoningEffort"));
    if !effort.map(js_truthy).unwrap_or(false) || !model.reasoning {
        return None;
    }
    let ceiling = params
        .get("max_tokens")
        .filter(|v| !v.is_null())
        .or_else(|| params.get("max_completion_tokens").filter(|v| !v.is_null()))
        .and_then(Value::as_f64)
        .unwrap_or(model.max_tokens);
    let effort_name = match effort {
        Some(Value::String(s)) => s.clone(),
        Some(other) => crate::jssemantics::js_value_to_string(other),
        None => return None,
    };
    let budgets = options.and_then(|o| o.get("thinkingBudgets")).and_then(Value::as_object);
    let budget = match crate::types::ThinkingLevel::from_name(&effort_name) {
        Some(level) => {
            let raw = thinking_budget_for_level(level, budgets);
            let clamped = clamp_thinking_budget_to_answer_room(raw, ceiling);
            if clamped > 0.0 {
                Some(clamped)
            } else {
                None
            }
        }
        None => None,
    };
    budget
}

fn thinking_level_of(name: &str, model: &Model) -> ModelThinkingLevel {
    match ModelThinkingLevel::from_name(name) {
        Some(level) => level,
        None => {
            let supported = crate::models::get_supported_thinking_levels(model);
            supported.first().copied().unwrap_or(ModelThinkingLevel::Off)
        }
    }
}

pub fn build_chat_template_values(
    model: &Model,
    options: Option<&Value>,
    values: &Map<String, Value>,
    thinking_budget: Option<f64>,
) -> Option<Map<String, Value>> {
    let mut resolved_values = Map::new();
    for (key, value) in values {
        if let Some(resolved) = resolve_chat_template_kwarg_value(model, options, value, thinking_budget) {
            resolved_values.insert(key.clone(), resolved);
        }
    }
    if resolved_values.is_empty() {
        None
    } else {
        Some(resolved_values)
    }
}

pub fn resolve_chat_template_kwarg_value(
    model: &Model,
    options: Option<&Value>,
    value: &Value,
    thinking_budget: Option<f64>,
) -> Option<Value> {
    if !value.is_object() {
        return Some(value.clone()); // typeof !== "object" || null
    }
    let map = value.as_object().unwrap();
    let reasoning_effort = options.and_then(|o| o.get("reasoningEffort"));
    let effort_truthy = reasoning_effort.map(js_truthy).unwrap_or(false);
    if !effort_truthy && js_truthy(map.get("omitWhenOff").unwrap_or(&Value::Bool(false))) {
        return None;
    }
    let var_name = map.get("$var").and_then(Value::as_str);
    if var_name == Some("thinking.enabled") {
        return Some(Value::Bool(effort_truthy));
    }
    if var_name == Some("thinking.budget") {
        return Some(thinking_budget.map(|b| crate::error_body::js_num_to_value(b)).unwrap_or(Value::Null));
    }
    if var_name.is_some() {
    }
    let effort_name = match reasoning_effort {
        Some(Value::String(s)) if effort_truthy => Some(s.clone()),
        Some(other) if effort_truthy => Some(crate::jssemantics::js_value_to_string(other)),
        _ => None,
    };
    let mapped = match &effort_name {
        Some(name) => model.thinking_level_map.as_ref().and_then(|m| m.get(name)).cloned(),
        None => model
            .thinking_level_map
            .as_ref()
            .and_then(|m| m.get("off"))
            .cloned(),
    };
    match mapped {
        None => Some(reasoning_effort.cloned().unwrap_or(Value::Null)),
        Some(Value::String(s)) => Some(Value::String(s)),
        Some(Value::Null) => None, // typeof null !== string → undefined
        Some(_) => None,
    }
}

// ─── Cache control anthropic (openai-completions.ts:1062-1176) ───────────────

pub fn get_compat_cache_control(compat: &OpenAiCompat, cache_retention: &str) -> Option<Value> {
    if compat.cache_control_format.as_deref() != Some("anthropic") || cache_retention == "none" {
        return None;
    }
    let ttl = if cache_retention == "long" && js_truthy(&compat.supports_long_cache_retention) {
        Some("1h")
    } else {
        None
    };
    let mut control = json!({ "type": "ephemeral" });
    if let Some(ttl) = ttl {
        control["ttl"] = json!(ttl);
    }
    Some(control)
}

pub fn apply_anthropic_cache_control(messages: &mut [Value], tools: Option<&mut Vec<Value>>, cache_control: &Value) {
    add_cache_control_to_system_prompt(messages, cache_control);
    if let Some(tools) = tools {
        add_cache_control_to_last_tool(tools, cache_control);
    }
    add_cache_control_to_last_conversation_message(messages, cache_control);
}

fn add_cache_control_to_system_prompt(messages: &mut [Value], cache_control: &Value) {
    for message in messages.iter_mut() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" || role == "developer" {
            add_cache_control_to_text_content(message, cache_control);
            return;
        }
    }
}

fn add_cache_control_to_last_conversation_message(messages: &mut [Value], cache_control: &Value) {
    for message in messages.iter_mut().rev() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "user" || role == "assistant" || role == "tool" {
            if add_cache_control_to_text_content(message, cache_control) {
                return;
            }
        }
    }
}

/// `addCacheControlToLastTool`.
fn add_cache_control_to_last_tool(tools: &mut Vec<Value>, cache_control: &Value) {
    if let Some(last_tool) = tools.last_mut() {
        if let Some(obj) = last_tool.as_object_mut() {
            obj.insert("cache_control".to_string(), cache_control.clone());
        }
    }
}

fn add_cache_control_to_text_content(message: &mut Value, cache_control: &Value) -> bool {
    let Some(obj) = message.as_object_mut() else { return false };
    match obj.get_mut("content") {
        Some(Value::String(content)) => {
            if content.is_empty() {
                return false;
            }
            let text = content.clone();
            obj.insert(
                "content".to_string(),
                json!([{ "type": "text", "text": text, "cache_control": cache_control }]),
            );
            true
        }
        Some(Value::Array(parts)) => {
            for part in parts.iter_mut().rev() {
                if part.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(part_obj) = part.as_object_mut() {
                        part_obj.insert("cache_control".to_string(), cache_control.clone());
                    }
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

// ─── convertTools (openai-completions.ts:1471-1506) ──────────────────────────

pub fn convert_tools(tools: &[Tool], compat: &OpenAiCompat) -> Result<Vec<Value>, String> {
    let supports_strict_mode = !matches!(compat.supports_strict_mode, Value::Bool(false));
    let supports_grammar = js_truthy(&compat.supports_openai_grammar_tools);
    let mut out = Vec::new();
    for tool in tools {
        let grammar = resolve_grammar_constrained_sampling(tool, supports_grammar)?;
        if let Some(grammar) = grammar {
            out.push(json!({
                "type": "custom",
                "custom": {
                    "name": tool.name,
                    "description": tool.description,
                    "format": {
                        "type": "grammar",
                        "grammar": {
                            "syntax": grammar.format,
                            "definition": grammar.definition,
                        },
                    },
                },
            }));
            continue;
        }
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)
            .map_err(|e| match e {
                crate::constrained_sampling::StrictError::Unsupported(message) => message,
                crate::constrained_sampling::StrictError::Other(message) => message,
            })?;
        let parameters = get_json_schema_tool_parameters(tool, strict).map_err(|e| e.message().to_string())?;
        let mut function = Map::new();
        function.insert("name".to_string(), json!(tool.name));
        function.insert("description".to_string(), json!(tool.description));
        function.insert("parameters".to_string(), parameters);
        // ...(compat.supportsStrictMode !== false && { strict: strict ?? false })
        if supports_strict_mode {
            function.insert("strict".to_string(), json!(strict.unwrap_or(false)));
        }
        out.push(json!({ "type": "function", "function": Value::Object(function) }));
    }
    Ok(out)
}

fn sanitize_tool_id_units(input: &str) -> String {
    let units = crate::jssemantics::utf16_units(input);
    let mut out = String::with_capacity(units.len());
    for &u in &units {
        match u {
            0x61..=0x7A | 0x41..=0x5A | 0x30..=0x39 | 0x5F | 0x2D => out.push(u as u8 as char),
            _ => out.push('_'),
        }
    }
    out
}

fn utf16_index_of(haystack: &str, needle: char) -> Option<usize> {
    let units = crate::jssemantics::utf16_units(haystack);
    let target = needle as u32;
    units.iter().position(|&u| u as u32 == target)
}

pub fn normalize_openai_tool_call_id(id: &str, provider: &str) -> String {
    if id.contains('|') {
        let separator_index = utf16_index_of(id, '|').unwrap_or(0);
        let call_id = sanitize_tool_id_units(&js_slice(id, 0, Some(separator_index as i64)));
        let item_id = sanitize_tool_id_units(&js_slice(id, separator_index as i64 + 1, None));
        let combined_id = if !item_id.is_empty() {
            format!("{call_id}_{item_id}")
        } else {
            call_id.clone()
        };
        if utf16_len(&combined_id) <= 40 {
            return combined_id;
        }
        let hash = js_slice(&short_hash(id), 0, Some(8));
        let prefix_len = ((40.0 - utf16_len(&hash) as f64 - 1.0).max(1.0)) as usize;
        let prefix = js_slice(&call_id, 0, Some(prefix_len as i64));
        return format!("{prefix}_{hash}");
    }
    if provider == "openai" {
        return if utf16_len(id) > 40 { js_slice(id, 0, Some(40)) } else { id.to_string() };
    }
    id.to_string()
}

fn js_grammar_map_get<'a>(properties: &'a [(String, String)], name: &Value) -> Option<&'a str> {
    let name = name.as_str()?;
    properties.iter().find(|(key, _)| key == name).map(|(_, property)| property.as_str())
}

pub fn convert_messages(
    model: &Model,
    context_messages: &[Message],
    compat: &OpenAiCompat,
    grammar_tool_input_properties: Option<&[(String, String)]>,
    clock_ms: f64,
) -> Result<Vec<Value>, String> {
    let normalized_context = resolve_transcript(
        context_messages,
        js_truthy(&compat.supports_mid_convo_system_messages),
    );
    let mut params: Vec<Value> = Vec::new();

    let provider = model.provider.clone();
    let normalize_tool_call_id = Arc::new(move |id: &str| normalize_openai_tool_call_id(id, &provider));
    let supports_images = model.input.iter().any(|i| i.as_str() == "image");
    let transformed_messages =
        transform_messages(&normalized_context, &model.provider, &model.api, &model.id, supports_images, NormalizeToolCallId::Fn(normalize_tool_call_id), clock_ms);

    let support = if matches!(compat.supports_mid_convo_system_messages, Value::Bool(true))
        && matches!(compat.supports_mid_convo_tool_additions, Value::Bool(true))
    {
        TranscriptToolSupport::Additions
    } else {
        TranscriptToolSupport::None
    };
    let transcript_tools = resolve_transcript_tools(&normalized_context, support);
    let instruction_role =
        if model.reasoning && js_truthy(&compat.supports_developer_role) { "developer" } else { "system" };

    let mut last_role: Option<String> = None;
    let mut system_index: f64 = 0.0;

    let mut i = 0usize;
    while i < transformed_messages.len() {
        let msg = &transformed_messages[i];
        if js_truthy(&compat.requires_assistant_after_tool_result)
            && last_role.as_deref() == Some("toolResult")
            && msg.role() == "user"
        {
            params.push(json!({ "role": "assistant", "content": "I have processed the tool results." }));
        }

        match msg {
            Message::System(sys) => {
                let added_tools: Vec<Tool> = if system_index >= transcript_tools.folded_system_messages {
                    sys.tools_added.clone().unwrap_or_default()
                } else {
                    Vec::new()
                };
                system_index += 1.0;
                if !added_tools.is_empty() {
                    let tools = convert_tools(&added_tools, compat)?;
                    let mut kimi = Map::new();
                    kimi.insert("role".to_string(), json!("system"));
                    kimi.insert("tools".to_string(), Value::Array(tools));
                    params.push(Value::Object(kimi));
                }
                let text = if i == 0 {
                    get_system_message_text(sys)
                } else {
                    render_system_message_update(sys)
                };
                if !text.is_empty() {
                    params.push(json!({ "role": instruction_role, "content": sanitize_surrogates(&text) }));
                }
            }
            Message::User(user) => match &user.content {
                crate::types::UserContent::Str(content) => {
                    params.push(json!({ "role": "user", "content": sanitize_surrogates(content) }));
                }
                crate::types::UserContent::Blocks(content) => {
                    let parts: Vec<Value> = content
                        .iter()
                        .filter(|item| match item {
                            crate::types::TextOrImage::Text(t) => utf16_len(&t.text) > 0,
                            crate::types::TextOrImage::Image(_) => true,
                        })
                        .map(|item| match item {
                            crate::types::TextOrImage::Text(t) => {
                                json!({ "type": "text", "text": sanitize_surrogates(&t.text) })
                            }
                            crate::types::TextOrImage::Image(image) => json!({
                                "type": "image_url",
                                "image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
                            }),
                        })
                        .collect();
                    if parts.is_empty() {
                        i += 1;
                        continue;
                    }
                    params.push(json!({ "role": "user", "content": parts }));
                }
                crate::types::UserContent::Null => {}
            },
            Message::Assistant(assistant) => {
                let mut assistant_msg = Map::new();
                assistant_msg.insert("role".to_string(), json!("assistant"));
                assistant_msg.insert(
                    "content".to_string(),
                    if js_truthy(&compat.requires_assistant_after_tool_result) {
                        json!("")
                    } else {
                        Value::Null
                    },
                );

                let assistant_text_parts: Vec<Value> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        crate::types::AssistantBlock::Text(t) => Some(t),
                        _ => None,
                    })
                    .filter(|t| !js_trim(&t.text).is_empty())
                    .map(|t| json!({ "type": "text", "text": sanitize_surrogates(&t.text) }))
                    .collect();
                let assistant_text: String = assistant_text_parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("");

                let thinking_blocks: Vec<&crate::types::ThinkingContent> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        crate::types::AssistantBlock::Thinking(t) => Some(t),
                        _ => None,
                    })
                    .collect();
                let tool_calls: Vec<&crate::types::ToolCall> = assistant
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        crate::types::AssistantBlock::ToolCall(c) => Some(c),
                        _ => None,
                    })
                    .collect();

                let signed_reasoning_details = thinking_blocks
                    .iter()
                    .filter_map(|b| parse_openai_reasoning_details(b.thinking_signature.as_deref()))
                    .next();
                let legacy_reasoning_details: Vec<Value> = tool_calls
                    .iter()
                    .filter_map(|tc| parse_legacy_encrypted_reasoning_detail(tc.thought_signature.as_deref()))
                    .collect();
                let preserved_reasoning_details = signed_reasoning_details.or_else(|| {
                    if legacy_reasoning_details.is_empty() {
                        None
                    } else {
                        Some(legacy_reasoning_details)
                    }
                });

                let non_empty_thinking_blocks: Vec<&&crate::types::ThinkingContent> =
                    thinking_blocks.iter().filter(|b| !js_trim(&b.thinking).is_empty()).collect();
                if !non_empty_thinking_blocks.is_empty() {
                    if js_truthy(&compat.requires_thinking_as_text) {
                        let thinking_text = non_empty_thinking_blocks
                            .iter()
                            .map(|b| sanitize_surrogates(&b.thinking))
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let mut content_parts = vec![json!({ "type": "text", "text": thinking_text })];
                        content_parts.extend(assistant_text_parts.clone());
                        assistant_msg.insert("content".to_string(), Value::Array(content_parts));
                    } else {
                        if !assistant_text.is_empty() {
                            assistant_msg.insert("content".to_string(), json!(assistant_text));
                        }
                        if preserved_reasoning_details.is_none() {
                            let mut signature =
                                non_empty_thinking_blocks[0].thinking_signature.clone().unwrap_or_default();
                            if model.provider == "opencode-go" && signature == "reasoning" {
                                signature = "reasoning_content".to_string();
                            }
                            if is_openai_completions_reasoning_field(&signature) {
                                let joined = non_empty_thinking_blocks
                                    .iter()
                                    .map(|b| b.thinking.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                assistant_msg.insert(signature, json!(joined));
                            }
                        }
                    }
                } else if !assistant_text.is_empty() {
                    assistant_msg.insert("content".to_string(), json!(assistant_text));
                }

                if !tool_calls.is_empty() {
                    let mut mapped = Vec::new();
                    for tc in &tool_calls {
                        let tc_name_str = tc.name.as_ref().and_then(Value::as_str);
                        let custom_input_property = grammar_tool_input_properties
                            .and_then(|props| {
                                props
                                    .iter()
                                    .find(|(name, _)| tc_name_str == Some(name.as_str()))
                                    .map(|(_, prop)| prop.clone())
                            });
                        if let Some(property) = custom_input_property {
                            let matched_name = tc_name_str.unwrap_or_default();
                            let input = get_grammar_tool_input(matched_name, arguments_as_map(&tc.arguments)?, &property)?;
                            let mut custom = Map::new();
                            if let Some(name_value) = &tc.name {
                                custom.insert("name".to_string(), name_value.clone());
                            }
                            custom.insert("input".to_string(), json!(sanitize_surrogates(&input)));
                            mapped.push(json!({
                                "id": tc.id,
                                "type": "custom",
                                "custom": Value::Object(custom),
                            }));
                        } else {
                            let mut function = Map::new();
                            if let Some(name_value) = &tc.name {
                                function.insert("name".to_string(), name_value.clone());
                            }
                            function.insert(
                                "arguments".to_string(),
                                json!(crate::utf16_json::js_json_stringify_utf16(&tc.arguments)),
                            );
                            mapped.push(json!({
                                "id": tc.id,
                                "type": "function",
                                "function": Value::Object(function),
                            }));
                        }
                    }
                    assistant_msg.insert("tool_calls".to_string(), Value::Array(mapped));
                }
                if let Some(details) = &preserved_reasoning_details {
                    assistant_msg.insert("reasoning_details".to_string(), Value::Array(details.clone()));
                }
                if js_truthy(&compat.requires_reasoning_content_on_assistant_messages)
                    && model.reasoning
                    && !assistant_msg.contains_key("reasoning_content")
                {
                    assistant_msg.insert("reasoning_content".to_string(), json!(""));
                }
                let content = assistant_msg.get("content").cloned().unwrap_or(Value::Null);
                let has_content = match &content {
                    Value::String(s) => !s.is_empty(),
                    Value::Array(parts) => !parts.is_empty(),
                    Value::Null => false,
                    _ => true,
                };
                if !has_content && !assistant_msg.contains_key("tool_calls") {
                    i += 1;
                    continue;
                }
                params.push(Value::Object(assistant_msg));
            }
            Message::ToolResult(_) => {
                let mut image_blocks: Vec<Value> = Vec::new();
                let mut j = i;
                while j < transformed_messages.len() && transformed_messages[j].role() == "toolResult" {
                    let tool_msg = match &transformed_messages[j] {
                        Message::ToolResult(t) => t,
                        _ => unreachable!(),
                    };
                    let blocks: Vec<&crate::types::TextOrImage> = match &tool_msg.content {
                        crate::types::ToolResultContent::Blocks(blocks) => blocks.iter().collect(),
                        crate::types::ToolResultContent::Null => Vec::new(),
                    };
                    let text_result = blocks
                        .iter()
                        .filter_map(|b| match b {
                            crate::types::TextOrImage::Text(t) => Some(t.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let has_images = blocks.iter().any(|b| matches!(b, crate::types::TextOrImage::Image(_)));
                    let has_text = !js_trim(&text_result).is_empty();
                    let tool_result_text = if has_text {
                        text_result
                    } else if has_images {
                        "(see attached image)".to_string()
                    } else {
                        "(no tool output)".to_string()
                    };
                    let mut tool_result_msg = Map::new();
                    tool_result_msg.insert("role".to_string(), json!("tool"));
                    tool_result_msg.insert("content".to_string(), json!(sanitize_surrogates(&tool_result_text)));
                    tool_result_msg.insert("tool_call_id".to_string(), json!(tool_msg.tool_call_id));
                    if js_truthy(&compat.requires_tool_result_name)
                        && tool_msg.tool_name.as_ref().map(js_truthy).unwrap_or(false)
                    {
                        if let Some(name_value) = &tool_msg.tool_name {
                            tool_result_msg.insert("name".to_string(), name_value.clone());
                        }
                    }
                    params.push(Value::Object(tool_result_msg));

                    if has_images && model.input.iter().any(|m| m.as_str() == "image") {
                        for block in blocks.iter() {
                            if let crate::types::TextOrImage::Image(image) = block {
                                image_blocks.push(json!({
                                    "type": "image_url",
                                    "image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
                                }));
                            }
                        }
                    }
                    j += 1;
                }
                i = j - 1;

                if !image_blocks.is_empty() {
                    if js_truthy(&compat.requires_assistant_after_tool_result) {
                        params.push(json!({ "role": "assistant", "content": "I have processed the tool results." }));
                    }
                    let mut content = vec![json!({ "type": "text", "text": "Attached image(s) from tool result:" })];
                    content.extend(image_blocks);
                    params.push(json!({ "role": "user", "content": content }));
                    last_role = Some("user".to_string());
                } else {
                    last_role = Some("toolResult".to_string());
                }
                i += 1;
                continue;
            }
        }
        last_role = Some(msg.role().to_string());
        i += 1;
    }

    Ok(params)
}

fn arguments_as_map(arguments: &Value) -> Result<&Map<String, Value>, String> {
    arguments.as_object().ok_or_else(|| "tool call arguments must be an object".to_string())
}

// ─── parseChunkUsage (openai-completions.ts:1508-1554) ───────────────────────

pub fn parse_chunk_usage(raw_usage: &Value, model: &AnyModel) -> Value {
    let usage_map = raw_usage.as_object();
    let get = |key: &str| usage_map.and_then(|m| m.get(key));
    let prompt_tokens_details = get("prompt_tokens_details").and_then(Value::as_object);
    let completion_tokens_details = get("completion_tokens_details").and_then(Value::as_object);

    let prompt_tokens = JsNum::from_truthy_or_zero(get("prompt_tokens"));
    let cache_read_tokens = JsNum::from_nullish_chain(&[
        prompt_tokens_details.and_then(|d| d.get("cached_tokens")),
        get("prompt_cache_hit_tokens"),
        get("cached_tokens"),
        None,
    ]);
    let cache_write_tokens = JsNum::from_truthy_or_zero(
        prompt_tokens_details.and_then(|d| d.get("cache_write_tokens")),
    );
    let output_tokens = JsNum::from_truthy_or_zero(get("completion_tokens"));
    let reasoning_tokens = JsNum::from_truthy_or_zero(
        completion_tokens_details.and_then(|d| d.get("reasoning_tokens")),
    );

    // input = Math.max(0, promptTokens - cacheReadTokens - cacheWriteTokens)
    let diff = js_sub(&js_sub(&prompt_tokens, &cache_read_tokens), &cache_write_tokens);
    let input = JsNum::Num(js_max_with_zero(diff.to_number()));

    let total_tokens = js_add(&js_add(&js_add(&input, &output_tokens), &cache_read_tokens), &cache_write_tokens);

    let cost = calculate_cost_from_tokens(model, &input, &output_tokens, &cache_read_tokens, &cache_write_tokens);

    let mut usage = json!({
        "input": input.to_value(),
        "output": output_tokens.to_value(),
        "cacheRead": cache_read_tokens.to_value(),
        "cacheWrite": cache_write_tokens.to_value(),
        "reasoning": reasoning_tokens.to_value(),
        "totalTokens": total_tokens.to_value(),
        "cost": cost,
    });
    let (provider, base_url) = match model {
        AnyModel::Chat(m) => (m.provider.as_str(), m.base_url.as_str()),
        AnyModel::Image(m) => (m.provider.as_str(), m.base_url.as_str()),
        AnyModel::Classifier(m) => (m.provider.as_str(), m.base_url.as_str()),
    };
    if is_open_router_model(provider, base_url) {
        apply_open_router_reported_cost_value(&mut usage, raw_usage);
    }
    usage
}

pub fn calculate_cost_from_tokens(
    model: &AnyModel,
    input: &JsNum,
    output: &JsNum,
    cache_read: &JsNum,
    cache_write: &JsNum,
) -> Value {
    let input_tokens_js = js_add(&js_add(input, cache_read), cache_write);
    let rates = model_cost_rates(model, input_tokens_js.to_number());
    let long_write = 0.0;
    let short_write = cache_write.to_number() - long_write;
    let cost_input = js_mul(&JsNum::Num(rates.input / 1_000_000.0), input);
    let cost_output = js_mul(&JsNum::Num(rates.output / 1_000_000.0), output);
    let cost_cache_read = js_mul(&JsNum::Num(rates.cache_read / 1_000_000.0), cache_read);
    let cost_cache_write = JsNum::Num(
        (rates.cache_write * short_write + rates.input * 2.0 * long_write) / 1_000_000.0,
    );
    let total = JsNum::Num(
        cost_input.to_number() + cost_output.to_number() + cost_cache_read.to_number() + cost_cache_write.to_number(),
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

fn model_cost_rates(model: &AnyModel, input_tokens: f64) -> crate::types::ModelCostRates {
    let base = match model {
        AnyModel::Chat(m) => &m.cost,
        AnyModel::Image(m) => &m.cost,
        AnyModel::Classifier(m) => &m.cost,
    };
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

fn apply_open_router_reported_cost_value(usage: &mut Value, reported: &Value) {
    let Some(cost) = reported.get("cost") else { return };
    if !is_valid_cost(cost) {
        return;
    }
    let set_total = |usage: &mut Value, total: Value, from_provider: bool| {
        if let Some(obj) = usage.as_object_mut() {
            let cost_obj = obj.entry("cost").or_insert_with(|| json!({}));
            if let Some(cost_obj) = cost_obj.as_object_mut() {
                cost_obj.insert("total".to_string(), total);
                cost_obj.insert("totalFromProvider".to_string(), Value::Bool(from_provider));
            }
        }
    };
    if reported.get("is_byok") == Some(&Value::Bool(false)) {
        set_total(usage, cost.clone(), true);
        return;
    }
    if reported.get("is_byok") == Some(&Value::Bool(true)) {
        let Some(details) = reported.get("cost_details").filter(|d| !d.is_null()) else {
            return;
        };
        let raw_upstream = details.get("upstream_inference_cost");
        let upstream_cost: Option<f64> = if raw_upstream == Some(&Value::Null) {
            let prompt_cost = details.get("upstream_inference_prompt_cost");
            let completions_cost = details.get("upstream_inference_completions_cost");
            let both_valid = prompt_cost.map(is_valid_cost).unwrap_or(false)
                && completions_cost.map(is_valid_cost).unwrap_or(false);
            if !both_valid {
                return;
            }
            Some(prompt_cost.unwrap().as_f64().unwrap_or(0.0) + completions_cost.unwrap().as_f64().unwrap_or(0.0))
        } else if let Some(value) = raw_upstream {
            if is_valid_cost(value) {
                value.as_f64()
            } else {
                return;
            }
        } else {
            return;
        };
        let Some(upstream) = upstream_cost else { return };
        set_total(usage, crate::error_body::js_num_to_value(cost.as_f64().unwrap_or(0.0) + upstream), true);
    }
}

/// `isValidCost` (openrouter-cost.ts:15-17) — number finite ≥ 0.
fn is_valid_cost(value: &Value) -> bool {
    value
        .as_f64()
        .map(|v| v.is_finite() && v >= 0.0)
        .unwrap_or(false)
}

// ─── mapStopReason (openai-completions.ts:1556-1580) ─────────────────────────

pub fn map_stop_reason(reason: &Value) -> (String, Option<String>) {
    if reason.is_null() {
        return ("stop".to_string(), None);
    }
    match reason {
        Value::String(s) => match s.as_str() {
            "stop" | "end" => ("stop".to_string(), None),
            "length" => ("length".to_string(), None),
            "function_call" | "tool_calls" => ("toolUse".to_string(), None),
            "content_filter" => (
                "error".to_string(),
                Some("Provider finish_reason: content_filter".to_string()),
            ),
            "network_error" => (
                "error".to_string(),
                Some("Provider finish_reason: network_error".to_string()),
            ),
            _ => ("error".to_string(), Some(format!("Provider finish_reason: {s}"))),
        },
        other => (
            "error".to_string(),
            Some(format!("Provider finish_reason: {}", template_value(other))),
        ),
    }
}

// ─── createClient (openai-completions.ts:739-783) ────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn create_client(
    model: &Model,
    context_messages: &[Message],
    api_key: &Value,
    options_headers: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    session_id: Option<&str>,
    compat: &OpenAiCompat,
    runtime: &RuntimeInfo,
) -> Value {
    let mut headers: Map<String, Value> = Map::new();
    // {...getIdentityHeaders(model, identity), ...model.headers}
    for (key, value) in crate::identity::get_identity_headers(&model.provider, &model.base_url, identity, runtime) {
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
        if !session_id.is_empty() && js_truthy(&compat.send_session_affinity_headers) {
            if compat.session_affinity_format.as_deref() == Some("openrouter") {
                headers.insert("x-session-id".to_string(), json!(session_id));
            } else {
                if compat.session_affinity_format.as_deref() == Some("openai") {
                    headers.insert("session_id".to_string(), json!(session_id));
                }
                headers.insert("x-client-request-id".to_string(), json!(session_id));
                headers.insert("x-session-affinity".to_string(), json!(session_id));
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

// ─── Trait transport + error (openai-completions.ts:382-390) ─────────────────

#[derive(Debug, Clone)]
pub struct OpenAiApiError {
    pub status: Option<f64>,
    pub headers: Vec<(String, String)>,
    pub error: Option<Value>,
    pub message: String,
}

impl OpenAiApiError {
    /// `Headers.prototype.get` — case-insensitive.
    pub fn header_get(&self, name: &str) -> Option<&str> {
        let expected = name.to_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| key.to_lowercase() == expected)
            .map(|(_, value)| value.as_str())
    }

    pub fn to_sdk_error(&self) -> SdkError {
        SdkError::from_descriptor(&json!({
            "message": self.message,
            "status": self.status.map(crate::error_body::js_num_to_value).unwrap_or(Value::Null),
            "error": self.error.clone().unwrap_or(Value::Null),
        }))
    }
}

#[derive(Debug, Clone)]
pub struct OpenAiStreamResponse {
    pub status: u16,
    pub chunks: Vec<Value>,
}

pub trait OpenAiLlmHttp {
    /// `client.chat.completions.create(params, requestOptions).withResponse()`.
    fn chat_completions_create_with_response(
        &self,
        params: &Value,
        request_options: &Value,
    ) -> Result<OpenAiStreamResponse, OpenAiApiError>;
}

#[derive(Debug, Clone)]
pub enum StreamError {
    Message(String),
    Api(OpenAiApiError),
}

/// DEFAULT_MAX_RETRY_DELAY_MS (provider-retry.ts:1).
const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;

const MAX_TOOL_CALLS_PER_CHUNK: usize = 10_000;
const MAX_SNAPSHOT_WORK: u64 = 500_000;
const MAX_STREAM_CHUNKS: u64 = 10_000;

fn check_stream_magnitude(chunks: &[Value]) -> Result<(), StreamError> {
    let mut total_tool_calls: u64 = 0;
    for chunk in chunks {
        let Some(choices) = chunk.get("choices").and_then(Value::as_array) else { continue };
        for choice in choices {
            let Some(tool_calls) =
                choice.get("delta").and_then(|d| d.get("tool_calls")).and_then(Value::as_array)
            else {
                continue;
            };
            if tool_calls.len() > MAX_TOOL_CALLS_PER_CHUNK {
                return Err(StreamError::Message(format!(
                    "openai stream rejected by magnitude guard: {} tool_calls in one chunk (max {})",
                    tool_calls.len(),
                    MAX_TOOL_CALLS_PER_CHUNK
                )));
            }
            total_tool_calls += tool_calls.len() as u64;
        }
    }
    let chunk_count = chunks.len() as u64;
    if chunk_count > MAX_STREAM_CHUNKS {
        return Err(StreamError::Message(format!(
            "openai stream rejected by magnitude guard: {chunk_count} chunks (max {MAX_STREAM_CHUNKS})"
        )));
    }
    let work = 3u64
        .saturating_mul(total_tool_calls)
        .saturating_mul(chunk_count.saturating_add(total_tool_calls));
    if work > MAX_SNAPSHOT_WORK {
        return Err(StreamError::Message(format!(
            "openai stream rejected by magnitude guard: estimated snapshot work {work} (max {MAX_SNAPSHOT_WORK})"
        )));
    }
    Ok(())
}

fn retry_provider_request(
    transport: &dyn OpenAiLlmHttp,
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
        match transport.chat_completions_create_with_response(params, request_options) {
            Ok(response) => return Ok(response),
            Err(error) => {
                if retries_remaining <= 0.0 {
                    return Err(StreamError::Api(error));
                }
                if !is_retryable_provider_error(&error) {
                    return Err(StreamError::Api(error));
                }
                let retry_index = max_retries - retries_remaining;
                retries_remaining -= 1.0;
                match get_retry_delay_ms(&error, retry_index, max_retry_delay_ms) {
                    Err(throw) => return Err(StreamError::Message(throw)),
                    Ok(_delay_ms) => {
                    }
                }
            }
        }
    }
}

pub(crate) fn is_retryable_provider_error(error: &OpenAiApiError) -> bool {
    match error.header_get("x-should-retry") {
        Some("true") => return true,
        Some("false") => return false,
        _ => {}
    }
    match error.status {
        None => true,
        Some(status) => status == 408.0 || status == 409.0 || status == 429.0 || status >= 500.0,
    }
}

pub(crate) fn get_retry_delay_ms(
    error: &OpenAiApiError,
    retry_index: f64,
    max_retry_delay_ms: Option<f64>,
) -> Result<f64, String> {
    let validate = |delay_ms: f64, provider_error_message: &str| -> Result<f64, String> {
        let max_delay_ms = max_retry_delay_ms.unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
        if max_delay_ms > 0.0 && delay_ms > max_delay_ms {
            return Err(format!(
                "Server requested {}s retry delay (max: {}s). {}",
                js_number_to_string((delay_ms / 1000.0).ceil()),
                js_number_to_string((max_delay_ms / 1000.0).ceil()),
                provider_error_message
            ));
        }
        Ok(delay_ms)
    };
    if let Some(retry_after_ms) = error.header_get("retry-after-ms").filter(|v| !v.is_empty()) {
        let value = js_parse_float(retry_after_ms);
        if value.is_finite() {
            return validate(value, &error.message);
        }
    }
    if let Some(retry_after) = error.header_get("retry-after").filter(|v| !v.is_empty()) {
        let seconds = js_parse_float(retry_after);
        let delay_ms = if seconds.is_nan() {
            f64::NAN
        } else {
            seconds * 1000.0
        };
        if delay_ms.is_finite() {
            return validate(delay_ms, &error.message);
        }
    }
    let exponential_delay = js_min_pub(0.5 * exp2(retry_index), 8.0) * 1000.0;
    Ok(exponential_delay)
}

fn exp2(n: f64) -> f64 {
    2.0f64.powf(n)
}

fn js_min_pub(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// State input tool call (json stream / grammar custom).
struct ToolCallInput {
    kind_json: bool,
    arguments: Option<ToolCallArgumentsStream>,
    property: String,
    buffer: GrammarToolInputJsonBuffer,
}

struct ToolCallState {
    stream_index: Option<f64>,
    input: ToolCallInput,
}

#[derive(Debug, Default)]
pub struct OpenAiStreamResult {
    pub events: Vec<Value>,
    pub client_config: Option<Value>,
}

#[allow(clippy::too_many_arguments)]
pub fn stream(
    model: &Model,
    messages: &[Message],
    options: Option<&Value>,
    transport: &dyn OpenAiLlmHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> OpenAiStreamResult {
    let mut event_stream = AssistantMessageEventStream::new(clock_ms, 0.0);
    let mut client_config_out: Option<Value> = None;

    let mut run = || -> Result<(), StreamError> {
        let compat = get_compat(model);
        let usage_model = AnyModel::Chat(Box::new(model.clone()));
        let normalized_context = resolve_transcript(messages, js_truthy(&compat.supports_mid_convo_system_messages));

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

        let mut streamed_reasoning_details: Option<Vec<Value>> = None;

        let mut sched = EventScheduler::new();
        sched.schedule_generator(0);
        let mut completion_time: i64 = 1;

        // ── try ──
        let mut run_inner = || -> Result<(), StreamError> {
            let api_key = get_client_api_key(
                &model.provider,
                options.and_then(|o| o.get("apiKey")).and_then(Value::as_str),
                options.and_then(|o| o.get("headers")).and_then(Value::as_object),
            )
            .map_err(StreamError::Message)?;
            let compat = get_compat(model);
            let declared_tools = get_declared_tools(&normalized_context);
            let grammar_tool_input_properties =
                create_grammar_tool_input_properties(Some(&declared_tools), js_truthy(&compat.supports_openai_grammar_tools))
                    .map_err(StreamError::Message)?;
            let cache_retention = resolve_cache_retention(
                options.and_then(|o| o.get("cacheRetention")).and_then(Value::as_str),
                options.and_then(|o| o.get("env")).and_then(Value::as_object),
            );
            let cache_session_id = if cache_retention == "none" {
                None
            } else {
                options.and_then(|o| o.get("sessionId")).and_then(Value::as_str)
            };
            let identity_opt = options
                .and_then(|o| o.get("identity"))
                .and_then(crate::identity::identity_from_value);
            let client_config = create_client(
                model,
                &normalized_context,
                &Value::String(api_key.clone()),
                options.and_then(|o| o.get("headers")).and_then(Value::as_object),
                identity_opt.as_ref(),
                cache_session_id,
                &compat,
                runtime,
            );
            client_config_out = Some(client_config.clone());
            let mut params = build_params(model, &normalized_context, options, clock_ms)
                .map_err(StreamError::Message)?;

            let mut request_options = Map::new();
            if let Some(timeout) = options.and_then(|o| o.get("timeoutMs")) {
                request_options.insert("timeout".to_string(), timeout.clone());
            }
            request_options.insert("maxRetries".to_string(), json!(0));

            let response = retry_provider_request(transport, &params, &Value::Object(request_options.clone()), options)?;
            check_stream_magnitude(&response.chunks)?;

            params = Value::Null;
            let _ = params;

            sched.push(PendingEv::Start, 0);

            // ── State streaming ──
            let mut text_block: Option<usize> = None;
            let mut thinking_block: Option<usize> = None;
            let mut has_finish_reason = false;
            let mut tool_call_blocks_by_index: Vec<(f64, usize)> = Vec::new();
            let mut tool_call_blocks_by_id: Vec<(String, usize)> = Vec::new();
            let mut tool_call_states: Vec<(usize, ToolCallState)> = Vec::new();

            let content_len = |output: &Value| -> usize {
                output.get("content").and_then(Value::as_array).map(Vec::len).unwrap_or(0)
            };
            fn content_mut(output: &mut Value) -> &mut Vec<Value> {
                output
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .expect("content array")
            }

            macro_rules! finish_block {
                ($content_index:expr, $time:expr) => {{
                    let content_index = $content_index;
                    let event_time = $time;
                    let block_type =
                        content_mut(&mut output)[content_index].get("type").and_then(Value::as_str).unwrap_or("").to_string();
                    match block_type.as_str() {
                        "text" => {
                            let text = content_mut(&mut output)[content_index]
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            sched.push(PendingEv::TextEnd { content_index, content: text }, event_time);
                        }
                        "thinking" => {
                            apply_streamed_reasoning_details(
                                &mut content_mut(&mut output)[content_index],
                                streamed_reasoning_details.as_ref(),
                            );
                            let thinking = content_mut(&mut output)[content_index]
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            sched.push(PendingEv::ThinkingEnd { content_index, content: thinking }, event_time);
                        }
                        "toolCall" => {
                            let state = tool_call_states
                                .iter()
                                .position(|(idx, _)| *idx == content_index)
                                .map(|pos| tool_call_states.remove(pos).1);
                            if let Some(state) = state {
                                if !state.input.kind_json {
                                    let mut buffer = state.input.buffer;
                                    let property = state.input.property.clone();
                                    let delta =
                                        close_grammar_tool_input_json(&mut buffer, &property, None).unwrap_or(None);
                                    if let Some(delta) = delta {
                                        sched.push(
                                            PendingEv::ToolcallDelta {
                                                content_index,
                                                delta: Value::String(delta),
                                            },
                                            event_time,
                                        );
                                    }
                                } else if let Some(arguments) = &state.input.arguments {
                                    let finished = arguments.finish();
                                    let block = &mut content_mut(&mut output)[content_index];
                                    if let Some(obj) = block.as_object_mut() {
                                        if let Some(args) = finished.get("arguments") {
                                            obj.insert("arguments".to_string(), args.clone());
                                        }
                                        if let Some(err) = finished.get("argumentsError") {
                                            if !err.is_null() {
                                                obj.insert("argumentsError".to_string(), err.clone());
                                            }
                                        }
                                    }
                                }
                            }
                            sched.push(PendingEv::ToolcallEnd { content_index }, event_time);
                        }
                        _ => {}
                    }
                }};
            }

            // ensureTextBlock / ensureThinkingBlock / ensureToolCallBlock.
            macro_rules! ensure_text_block {
                ($time:expr) => {{
                    let event_time = $time;
                    match text_block {
                        Some(idx) => idx,
                        None => {
                            content_mut(&mut output).push(json!({ "type": "text", "text": "" }));
                            let idx = content_len(&output) - 1;
                            text_block = Some(idx);
                            sched.push(PendingEv::TextStart { content_index: idx }, event_time);
                            idx
                        }
                    }
                }};
            }
            macro_rules! ensure_thinking_block {
                ($signature:expr, $time:expr) => {{
                    let event_time = $time;
                    match thinking_block {
                        Some(idx) => idx,
                        None => {
                            content_mut(&mut output).push(
                                json!({ "type": "thinking", "thinking": "", "thinkingSignature": $signature }),
                            );
                            let idx = content_len(&output) - 1;
                            thinking_block = Some(idx);
                            sched.push(PendingEv::ThinkingStart { content_index: idx }, event_time);
                            idx
                        }
                    }
                }};
            }

            let mut chunk_index: i64 = 0;
            for chunk in &response.chunks {
                chunk_index += 1;
                let chunk_time = 3 * chunk_index;
                sched.advance(chunk_time, &output, &mut event_stream);
                if !chunk.is_object() {
                    continue;
                }
                if !output.get("responseId").map(js_truthy).unwrap_or(false) {
                    match chunk.get("id") {
                        Some(id) => {
                            output["responseId"] = id.clone();
                        }
                        None => {
                            if let Some(obj) = output.as_object_mut() {
                                obj.remove("responseId");
                            }
                        }
                    }
                }
                if let Some(Value::String(chunk_model)) = chunk.get("model") {
                    if !chunk_model.is_empty() && chunk_model != &model.id {
                        let response_model_falsy = match output.get("responseModel") {
                            Some(v) => !js_truthy(v),
                            None => true,
                        };
                        if response_model_falsy {
                            output["responseModel"] = json!(chunk_model);
                        }
                    }
                }
                if chunk.get("usage").map(js_truthy).unwrap_or(false) {
                    output["usage"] = parse_chunk_usage(chunk.get("usage").unwrap(), &usage_model);
                }

                let choice = chunk
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|choices| choices.first());
                let Some(choice) = choice else { continue };
                if !js_truthy(choice) {
                    continue; // choice null → skip
                }

                if !chunk.get("usage").map(js_truthy).unwrap_or(false)
                    && choice.get("usage").map(js_truthy).unwrap_or(false)
                {
                    output["usage"] = parse_chunk_usage(choice.get("usage").unwrap(), &usage_model);
                }

                if choice.get("finish_reason").map(js_truthy).unwrap_or(false) {
                    let raw = choice.get("finish_reason").unwrap();
                    output["rawStopReason"] = raw.clone();
                    let (stop_reason, error_message) = map_stop_reason(raw);
                    output["stopReason"] = json!(stop_reason);
                    if let Some(error_message) = error_message {
                        output["errorMessage"] = json!(error_message);
                    }
                    has_finish_reason = true;
                }

                if choice.get("delta").map(js_truthy).unwrap_or(false) {
                    let delta = choice.get("delta").unwrap();

                    let mut found_reasoning_field: Option<(String, String)> = None;
                    for field in ["reasoning_content", "reasoning", "reasoning_text"] {
                        if let Some(Value::String(value)) = delta.get(field) {
                            if utf16_len(value) > 0 {
                                found_reasoning_field = Some((field.to_string(), value.clone()));
                                break;
                            }
                        }
                    }
                    if let Some((field, delta_text)) = found_reasoning_field {
                        let thinking_signature = if model.provider == "opencode-go" && field == "reasoning" {
                            "reasoning_content".to_string()
                        } else {
                            field
                        };
                        let idx = ensure_thinking_block!(thinking_signature, chunk_time);
                        let block = &mut content_mut(&mut output)[idx];
                        if let Some(obj) = block.as_object_mut() {
                            let existing = obj.get("thinking").and_then(Value::as_str).unwrap_or("").to_string();
                            obj.insert("thinking".to_string(), Value::String(format!("{existing}{delta_text}")));
                        }
                        sched.push(PendingEv::ThinkingDelta { content_index: idx, delta: delta_text }, chunk_time);
                    }

                    if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
                        for detail in details {
                            if !is_openai_reasoning_detail(detail) {
                                continue;
                            }
                            let _ = ensure_thinking_block!("", chunk_time);
                            streamed_reasoning_details.get_or_insert_with(Vec::new);
                            if let Some(details) = streamed_reasoning_details.as_mut() {
                                append_openai_reasoning_detail(details, detail);
                            }
                        }
                    }

                    match delta.get("content") {
                        Some(Value::String(content)) if utf16_len(content) > 0 => {
                            let idx = ensure_text_block!(chunk_time);
                            let block = &mut content_mut(&mut output)[idx];
                            if let Some(obj) = block.as_object_mut() {
                                let existing = obj.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                                obj.insert("text".to_string(), Value::String(format!("{existing}{content}")));
                            }
                            sched.push(PendingEv::TextDelta { content_index: idx, delta: Value::String(content.clone()) }, chunk_time);
                        }
                        _ => {}
                    }

                    // tool_calls
                    if delta.get("tool_calls").map(js_truthy).unwrap_or(false) {
                        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                            for tool_call in tool_calls {
                                // ensureToolCallBlock
                                let stream_index = tool_call.get("index").and_then(Value::as_f64);
                                let name: Option<Value> = ["function", "custom"].iter().find_map(|key| {
                                    match tool_call.get(*key) {
                                        Some(container) if !container.is_null() => match container.get("name") {
                                            Some(value) if !value.is_null() => Some(value.clone()),
                                            _ => None,
                                        },
                                        _ => None,
                                    }
                                });
                                let tool_call_id = tool_call.get("id").cloned();
                                let id_truthy = tool_call_id.as_ref().map(js_truthy).unwrap_or(false);

                                let mut current: Option<usize> = None;
                                if let Some(stream_index) = stream_index {
                                    current = tool_call_blocks_by_index
                                        .iter()
                                        .find(|(idx_at, _)| *idx_at == stream_index)
                                        .map(|(_, content_idx)| *content_idx);
                                }
                                if current.is_none() && id_truthy {
                                    let id = tool_call_id.clone().unwrap();
                                    current = tool_call_blocks_by_id
                                        .iter()
                                        .find(|(id_at, _)| id_at == &crate::jssemantics::js_value_to_string(&id))
                                        .map(|(_, content_idx)| *content_idx);
                                }
                                let content_index = match current {
                                    Some(idx) => idx,
                                    None => {
                                        let custom_branch = tool_call.get("custom").map(js_truthy).unwrap_or(false)
                                            && !tool_call.get("function").map(js_truthy).unwrap_or(false);
                                        let custom_input_property = if custom_branch {
                                            Some(
                                                js_grammar_map_get(
                                                    &grammar_tool_input_properties,
                                                    name.as_ref().unwrap_or(&Value::String(String::new())),
                                                )
                                                .unwrap_or("input")
                                                .to_string(),
                                            )
                                        } else {
                                            None
                                        };
                                        let arguments = match &custom_input_property {
                                            Some(property) => {
                                                let mut m = Map::new();
                                                m.insert(property.clone(), json!(""));
                                                Value::Object(m)
                                            }
                                            None => json!({}),
                                        };
                                        let block = json!({
                                            "type": "toolCall",
                                            "id": tool_call_id.clone().filter(|v| js_truthy(v)).map(|v| crate::jssemantics::js_value_to_string(&v)).unwrap_or_default(),
                                            "name": name.clone().unwrap_or(Value::String(String::new())),
                                            "arguments": arguments,
                                        });
                                        content_mut(&mut output).push(block);
                                        let idx = content_len(&output) - 1;
                                        tool_call_states.push((
                                            idx,
                                            ToolCallState {
                                                stream_index,
                                                input: match &custom_input_property {
                                                    Some(property) => ToolCallInput {
                                                        kind_json: false,
                                                        arguments: None,
                                                        property: property.clone(),
                                                        buffer: GrammarToolInputJsonBuffer::default(),
                                                    },
                                                    None => ToolCallInput {
                                                        kind_json: true,
                                                        arguments: Some(ToolCallArgumentsStream::new()),
                                                        property: String::new(),
                                                        buffer: GrammarToolInputJsonBuffer::default(),
                                                    },
                                                },
                                            },
                                        ));
                                        if let Some(stream_index) = stream_index {
                                            tool_call_blocks_by_index.push((stream_index, idx));
                                        }
                                        if id_truthy {
                                            tool_call_blocks_by_id.push((
                                                crate::jssemantics::js_value_to_string(tool_call_id.as_ref().unwrap()),
                                                idx,
                                            ));
                                        }
                                        sched.push(PendingEv::ToolcallStart { content_index: idx }, chunk_time);
                                        idx
                                    }
                                };

                                let Some(state_position) = tool_call_states
                                    .iter()
                                    .position(|(idx, _)| *idx == content_index)
                                else {
                                    continue;
                                };
                                if let Some(stream_index) = stream_index {
                                    if tool_call_states[state_position].1.stream_index.is_none() {
                                        tool_call_states[state_position].1.stream_index = Some(stream_index);
                                        tool_call_blocks_by_index.push((stream_index, content_index));
                                    }
                                }
                                if id_truthy {
                                    let id = crate::jssemantics::js_value_to_string(tool_call_id.as_ref().unwrap());
                                    if !tool_call_blocks_by_id.iter().any(|(id_at, _)| *id_at == id) {
                                        tool_call_blocks_by_id.push((id, content_index));
                                    }
                                }
                                {
                                    let block = &mut content_mut(&mut output)[content_index];
                                    let block_name_falsy = !block.get("name").map(js_truthy).unwrap_or(false);
                                    if block_name_falsy {
                                        if let Some(name_value) = &name {
                                            if js_truthy(name_value) {
                                                if let Some(obj) = block.as_object_mut() {
                                                    obj.insert("name".to_string(), name_value.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                                let custom_branch = tool_call.get("custom").map(js_truthy).unwrap_or(false)
                                    && !tool_call.get("function").map(js_truthy).unwrap_or(false);
                                if custom_branch && tool_call_states[state_position].1.input.kind_json {
                                    let block_name_value = content_mut(&mut output)[content_index]
                                        .get("name")
                                        .cloned()
                                        .unwrap_or(Value::Null);
                                    let property = js_grammar_map_get(&grammar_tool_input_properties, &block_name_value)
                                        .unwrap_or("input")
                                        .to_string();
                                    let mut arguments = Map::new();
                                    arguments.insert(property.clone(), json!(""));
                                    content_mut(&mut output)[content_index]["arguments"] = Value::Object(arguments);
                                    tool_call_states[state_position].1.input = ToolCallInput {
                                        kind_json: false,
                                        arguments: None,
                                        property,
                                        buffer: GrammarToolInputJsonBuffer::default(),
                                    };
                                }

                                // Delta arguments.
                                let mut delta_out = Value::String(String::new());
                                let function_arguments =
                                    tool_call.get("function").filter(|f| !f.is_null()).and_then(|f| f.get("arguments"));
                                let custom_input =
                                    tool_call.get("custom").filter(|c| !c.is_null()).and_then(|c| c.get("input"));
                                let kind_json = tool_call_states[state_position].1.input.kind_json;
                                if function_arguments.map(js_truthy).unwrap_or(false) && kind_json {
                                    let raw = function_arguments.unwrap();
                                    delta_out = raw.clone();
                                    let piece = crate::jssemantics::js_value_to_string(raw);
                                    let appended = tool_call_states[state_position]
                                        .1
                                        .input
                                        .arguments
                                        .as_mut()
                                        .expect("json state")
                                        .append(&piece);
                                    content_mut(&mut output)[content_index]["arguments"] = appended;
                                } else if custom_input.map(js_truthy).unwrap_or(false) && !kind_json {
                                    let raw = custom_input.unwrap();
                                    let piece = crate::jssemantics::js_value_to_string(raw);
                                    let state = &mut tool_call_states[state_position].1.input;
                                    delta_out = match append_grammar_tool_input_json_delta(
                                        &mut state.buffer,
                                        &state.property,
                                        &piece,
                                    ) {
                                        Ok(Some(delta)) => Value::String(delta),
                                        _ => Value::String(String::new()),
                                    };
                                    let input_text = state.buffer.input.clone();
                                    let mut arguments = Map::new();
                                    arguments.insert(state.property.clone(), json!(input_text));
                                    content_mut(&mut output)[content_index]["arguments"] = Value::Object(arguments);
                                }
                                sched.push(PendingEv::ToolcallDelta { content_index, delta: delta_out }, chunk_time);
                            }
                        }
                    }
                }
            }

            completion_time = 3 * chunk_index + 1;
            sched.advance(completion_time, &output, &mut event_stream);

            for content_index in 0..content_len(&output) {
                finish_block!(content_index, completion_time);
            }

            if output.get("stopReason").and_then(Value::as_str) == Some("aborted") {
                return Err(StreamError::Message("Request was aborted".to_string()));
            }
            if !has_finish_reason && !js_truthy(&compat.supports_finish_reason) {
                let has_tool_call = output
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|blocks| blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("toolCall")))
                    .unwrap_or(false);
                output["stopReason"] = json!(if has_tool_call { "toolUse" } else { "stop" });
            }
            if output.get("stopReason").and_then(Value::as_str) == Some("error") {
                return Err(StreamError::Message(
                    output
                        .get("errorMessage")
                        .and_then(Value::as_str)
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| "Provider returned an error stop reason".to_string()),
                ));
            }
            if (js_truthy(&compat.supports_finish_reason) && !has_finish_reason)
                || output.get("stopReason").and_then(Value::as_str) == Some("pending")
            {
                return Err(StreamError::Message("Stream ended without finish_reason".to_string()));
            }

            let reason = output
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            sched.push(PendingEv::Done { reason }, completion_time);
            sched.finish(&output, &mut event_stream);
            event_stream.end(None);
            Ok(())
        };

        match run_inner() {
            Ok(()) => {}
            Err(error) => {
                // catch: thinking signatures + error event.
                let caught_details = streamed_reasoning_details.clone();
                if let Some(details) = caught_details.as_ref() {
                    if let Some(blocks) = output.get_mut("content").and_then(Value::as_array_mut) {
                        for block in blocks.iter_mut() {
                            if block.get("type").and_then(Value::as_str) == Some("thinking") {
                                apply_streamed_reasoning_details_value(block, Some(details));
                            }
                        }
                    }
                }
                output["stopReason"] = json!("error");
                let (message, raw_metadata) = match &error {
                    StreamError::Message(message) => (message.clone(), None),
                    StreamError::Api(api_error) => {
                        let norm = normalize_provider_error(&api_error.to_sdk_error());
                        let raw = api_error
                            .error
                            .as_ref()
                            .and_then(|e| e.get("metadata"))
                            .and_then(|m| m.get("raw"));
                        (format_provider_error(&norm, None), raw.cloned())
                    }
                };
                let mut error_message = message;
                if let Some(raw) = raw_metadata {
                    if js_truthy(&raw) {
                        let raw_text = template_value(&raw);
                        if !error_message.contains(&raw_text) {
                            error_message = format!("{error_message}\n{raw_text}");
                        }
                    }
                }
                output["errorMessage"] = json!(error_message);
                let reason = output
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                sched.push(PendingEv::Error { reason }, completion_time);
                sched.finish(&output, &mut event_stream);
                event_stream.end(None);
            }
        }
        Ok(())
    };

    let _ = run(); // closure &mut
    OpenAiStreamResult {
        events: event_stream.drain(),
        client_config: client_config_out,
    }
}

pub(crate) enum PendingEv {
    Start,
    TextStart { content_index: usize },
    TextDelta { content_index: usize, delta: Value },
    TextEnd { content_index: usize, content: String },
    ThinkingStart { content_index: usize },
    ThinkingDelta { content_index: usize, delta: String },
    ThinkingEnd { content_index: usize, content: String },
    ToolcallStart { content_index: usize },
    ToolcallDelta { content_index: usize, delta: Value },
    ToolcallEnd { content_index: usize },
    Done { reason: String },
    Error { reason: String },
    TextDeltaRaw { content_index: usize, delta: Option<Value> },
    ThinkingDeltaRaw { content_index: usize, delta: Option<Value> },
}

impl PendingEv {
    pub(crate) fn build(self, output: &Value) -> Value {
        let content_at = |index: usize| -> Value {
            output.get("content").and_then(Value::as_array).and_then(|c| c.get(index)).cloned().unwrap_or(Value::Null)
        };
        match self {
            PendingEv::Start => json!({ "type": "start", "partial": output }),
            PendingEv::TextStart { content_index } => json!({
                "type": "text_start", "contentIndex": content_index, "partial": output,
            }),
            PendingEv::TextDelta { content_index, delta } => json!({
                "type": "text_delta", "contentIndex": content_index, "delta": delta, "partial": output,
            }),
            PendingEv::TextDeltaRaw { content_index, delta } => match delta {
                Some(delta) => json!({
                    "type": "text_delta", "contentIndex": content_index, "delta": delta, "partial": output,
                }),
                None => json!({
                    "type": "text_delta", "contentIndex": content_index, "partial": output,
                }),
            },
            PendingEv::TextEnd { content_index, content } => json!({
                "type": "text_end", "contentIndex": content_index, "content": content, "partial": output,
            }),
            PendingEv::ThinkingStart { content_index } => json!({
                "type": "thinking_start", "contentIndex": content_index, "partial": output,
            }),
            PendingEv::ThinkingDelta { content_index, delta } => json!({
                "type": "thinking_delta", "contentIndex": content_index, "delta": delta, "partial": output,
            }),
            PendingEv::ThinkingDeltaRaw { content_index, delta } => match delta {
                Some(delta) => json!({
                    "type": "thinking_delta", "contentIndex": content_index, "delta": delta, "partial": output,
                }),
                None => json!({
                    "type": "thinking_delta", "contentIndex": content_index, "partial": output,
                }),
            },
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
                "type": "toolcall_end", "contentIndex": content_index, "toolCall": content_at(content_index), "partial": output,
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

pub(crate) struct EventScheduler {
    queue: VecDeque<PendingEv>,
    tasks: Vec<SchedTask>,
    seq: u64,
    waiting: bool,
}

pub(crate) struct SchedTask {
    time: i64,
    seq: u64,
    kind: SchedKind,
}

pub(crate) enum SchedKind {
    /// Generator iterator EventStream (`[Symbol.asyncIterator]`).
    Generator,
    Read(PendingEv),
}

impl EventScheduler {
    pub(crate) fn new() -> EventScheduler {
        EventScheduler { queue: VecDeque::new(), tasks: Vec::new(), seq: 0, waiting: false }
    }

    fn schedule(&mut self, time: i64, kind: SchedKind) {
        self.seq += 1;
        self.tasks.push(SchedTask { time, seq: self.seq, kind });
    }

    pub(crate) fn schedule_generator(&mut self, time: i64) {
        self.schedule(time, SchedKind::Generator);
    }

    pub(crate) fn push(&mut self, ev: PendingEv, time: i64) {
        if self.waiting {
            self.waiting = false;
            self.schedule(time + 3, SchedKind::Read(ev));
        } else {
            self.queue.push_back(ev);
        }
    }

    fn pop_due(&mut self, limit: i64) -> Option<SchedTask> {
        let mut best: Option<usize> = None;
        for (index, task) in self.tasks.iter().enumerate() {
            if task.time > limit {
                continue;
            }
            match best {
                None => best = Some(index),
                Some(current) => {
                    let c = &self.tasks[current];
                    if (task.time, task.seq) < (c.time, c.seq) {
                        best = Some(index);
                    }
                }
            }
        }
        best.map(|index| self.tasks.remove(index))
    }

    fn run_task(&mut self, task: SchedTask, output: &Value, es: &mut AssistantMessageEventStream) {
        match task.kind {
            SchedKind::Read(ev) => {
                es.push(ev.build(output));
                self.schedule(task.time + 1, SchedKind::Generator);
            }
            SchedKind::Generator => {
                if let Some(ev) = self.queue.pop_front() {
                    self.schedule(task.time + 1, SchedKind::Read(ev));
                } else {
                    self.waiting = true;
                }
            }
        }
    }

    pub(crate) fn advance(&mut self, limit: i64, output: &Value, es: &mut AssistantMessageEventStream) {
        while let Some(task) = self.pop_due(limit) {
            self.run_task(task, output, es);
        }
    }

    pub(crate) fn finish(&mut self, output: &Value, es: &mut AssistantMessageEventStream) {
        while let Some(task) = self.pop_due(i64::MAX) {
            self.run_task(task, output, es);
        }
        while let Some(ev) = self.queue.pop_front() {
            es.push(ev.build(output));
        }
    }
}

fn apply_streamed_reasoning_details_value(block: &mut Value, details: Option<&Vec<Value>>) {
    if let Some(details) = details {
        if let Some(obj) = block.as_object_mut() {
            obj.insert(
                "thinkingSignature".to_string(),
                Value::String(crate::utf16_json::js_json_stringify_utf16(&Value::Array(details.clone()))),
            );
        }
    }
}

fn apply_streamed_reasoning_details(block: &mut Value, details: Option<&Vec<Value>>) {
    apply_streamed_reasoning_details_value(block, details);
}

pub fn build_params(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    clock_ms: f64,
) -> Result<Value, String> {
    let compat = get_compat(model);
    let cache_retention = resolve_cache_retention(
        options.and_then(|o| o.get("cacheRetention")).and_then(Value::as_str),
        options.and_then(|o| o.get("env")).and_then(Value::as_object),
    );
    let declared_tools = get_declared_tools(context_messages);
    let grammar_tool_input_properties =
        create_grammar_tool_input_properties(Some(&declared_tools), js_truthy(&compat.supports_openai_grammar_tools))?;

    let support = if matches!(compat.supports_mid_convo_system_messages, Value::Bool(true))
        && matches!(compat.supports_mid_convo_tool_additions, Value::Bool(true))
    {
        TranscriptToolSupport::Additions
    } else {
        TranscriptToolSupport::None
    };
    let transcript_tools = resolve_transcript_tools(context_messages, support);
    let mut messages = convert_messages(model, context_messages, &compat, Some(&grammar_tool_input_properties), clock_ms)?;
    let cache_control = get_compat_cache_control(&compat, &cache_retention);

    let mut params = Map::new();
    params.insert("model".to_string(), json!(model.id));
    params.insert("messages".to_string(), Value::Array(messages.clone()));
    params.insert("stream".to_string(), json!(true));
    let cache_key_condition = (model.base_url.contains("api.openai.com") && cache_retention != "none")
        || (cache_retention == "long" && js_truthy(&compat.supports_long_cache_retention));
    if cache_key_condition {
        let session_id = options.and_then(|o| o.get("sessionId")).and_then(Value::as_str);
        if let Some(clamped) = clamp_openai_prompt_cache_key(session_id) {
            params.insert("prompt_cache_key".to_string(), json!(clamped));
        }
    }
    if cache_retention == "long" && js_truthy(&compat.supports_long_cache_retention) {
        params.insert("prompt_cache_retention".to_string(), json!("24h"));
    }

    if !matches!(compat.supports_usage_in_streaming, Value::Bool(false)) {
        params.insert("stream_options".to_string(), json!({ "include_usage": true }));
    }
    if js_truthy(&compat.supports_store) {
        params.insert("store".to_string(), json!(false));
    }

    if options
        .and_then(|o| o.get("maxTokens"))
        .map(js_truthy)
        .unwrap_or(false)
    {
        let max_tokens = options.and_then(|o| o.get("maxTokens")).cloned().unwrap_or(Value::Null);
        if compat.max_tokens_field == "max_tokens" {
            params.insert("max_tokens".to_string(), max_tokens);
        } else {
            params.insert("max_completion_tokens".to_string(), max_tokens);
        }
    }

    if let Some(temperature) = options.and_then(|o| o.get("temperature")) {
        params.insert("temperature".to_string(), temperature.clone());
    }

    if !transcript_tools.request_tools.is_empty() {
        let tools = tools_from_json(&transcript_tools.request_tools)?;
        let converted = convert_tools(&tools, &compat)?;
        params.insert("tools".to_string(), Value::Array(converted.clone()));
        if js_truthy(&compat.zai_tool_stream) {
            params.insert("tool_stream".to_string(), json!(true));
        }
    } else if has_tool_history(context_messages) {
        params.insert("tools".to_string(), Value::Array(Vec::new()));
    }

    if let Some(cache_control) = &cache_control {
        let tools_mut = params.get_mut("tools").and_then(Value::as_array_mut);
        apply_anthropic_cache_control(&mut messages, tools_mut, cache_control);
        params["messages"] = Value::Array(messages.clone());
    }

    if options
        .and_then(|o| o.get("toolChoice"))
        .map(js_truthy)
        .unwrap_or(false)
    {
        params.insert(
            "tool_choice".to_string(),
            options.and_then(|o| o.get("toolChoice")).cloned().unwrap_or(Value::Null),
        );
    }

    if let Some(priority) = &compat.vllm_priority {
        params.insert("priority".to_string(), priority.clone());
    }

    let thinking_token_budget_field = resolve_thinking_token_budget_field(&compat);
    let thinking_budget = resolve_clamped_thinking_budget(model, options, &params);

    let reasoning_effort_value = options.and_then(|o| o.get("reasoningEffort"));
    let effort_truthy = reasoning_effort_value.map(js_truthy).unwrap_or(false);
    let effort_name = match reasoning_effort_value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(other) if js_truthy(other) => Some(crate::jssemantics::js_value_to_string(other)),
        _ => None,
    };
    let map_lookup = |key: &str| -> Option<Value> {
        model.thinking_level_map.as_ref().and_then(|m| m.get(key)).cloned()
    };

    if compat.thinking_format == "zai" && model.reasoning {
        params.insert(
            "thinking".to_string(),
            if effort_truthy {
                json!({ "type": "enabled", "clear_thinking": false })
            } else {
                json!({ "type": "disabled" })
            },
        );
        if effort_truthy && js_truthy(&compat.supports_reasoning_effort) {
            if let Some(effort_name) = &effort_name {
                let mapped = map_lookup(effort_name);
                let effort_value = match mapped {
                    None => Value::String(effort_name.clone()), // undefined map → effort
                    Some(v) if v.is_null() => Value::Null,
                    Some(v) => v,
                };
                if let Value::String(effort_string) = effort_value {
                    params.insert("reasoning_effort".to_string(), json!(effort_string));
                }
            }
        }
    } else if compat.thinking_format == "qwen" && model.reasoning {
        params.insert("enable_thinking".to_string(), json!(effort_truthy));
        if effort_truthy && js_truthy(&compat.supports_reasoning_effort) {
            if let Some(effort_name) = &effort_name {
                let effort_value = match map_lookup(effort_name) {
                    None | Some(Value::Null) => Value::String(effort_name.clone()),
                    Some(v) => v,
                };
                if let Value::String(effort_string) = effort_value {
                    params.insert("reasoning_effort".to_string(), json!(effort_string));
                }
            }
        }
    } else if compat.thinking_format == "qwen-chat-template" && model.reasoning {
        params.insert(
            "chat_template_kwargs".to_string(),
            json!({ "enable_thinking": effort_truthy, "preserve_thinking": true }),
        );
    } else if compat.thinking_format == "chat-template" && model.reasoning {
        if let Some(kwargs) = build_chat_template_values(model, options, &compat.chat_template_kwargs, thinking_budget) {
            params.insert("chat_template_kwargs".to_string(), Value::Object(kwargs));
        }
    } else if compat.thinking_format == "baseten" && model.reasoning {
        if let Some(args) = build_chat_template_values(model, options, &compat.chat_template_args, thinking_budget) {
            params.insert("chat_template_args".to_string(), Value::Object(args));
        }
        if js_truthy(&compat.supports_reasoning_effort) {
            let mapped = match &effort_name {
                Some(name) => map_lookup(name),
                None => map_lookup("off"),
            };
            let effort_value = match mapped {
                None => effort_name.clone().map(Value::String), // undefined → requested
                Some(v) if v.is_null() => None,                 // null → typeof ≠ string
                Some(Value::String(s)) => Some(Value::String(s)),
                Some(_) => None,
            };
            if let Some(Value::String(effort_string)) = effort_value {
                params.insert("reasoning_effort".to_string(), json!(effort_string));
            }
        }
    } else if compat.thinking_format == "deepseek" && model.reasoning {
        if effort_truthy {
            params.insert("thinking".to_string(), json!({ "type": "enabled" }));
        } else if map_lookup("off") != Some(Value::Null) {
            params.insert("thinking".to_string(), json!({ "type": "disabled" }));
        }
        if effort_truthy && js_truthy(&compat.supports_reasoning_effort) {
            if let Some(effort_name) = &effort_name {
                let effort_value = match map_lookup(effort_name) {
                    None | Some(Value::Null) => Value::String(effort_name.clone()),
                    Some(v) => v,
                };
                if let Value::String(effort_string) = effort_value {
                    params.insert("reasoning_effort".to_string(), json!(effort_string));
                }
            }
        }
    } else if compat.thinking_format == "openrouter" && model.reasoning {
        if effort_truthy {
            if let Some(effort_name) = &effort_name {
                let effort_value = match map_lookup(effort_name) {
                    None | Some(Value::Null) => Value::String(effort_name.clone()),
                    Some(v) => v,
                };
                params.insert("reasoning".to_string(), json!({ "effort": effort_value }));
            }
        } else if map_lookup("off") != Some(Value::Null) {
            let effort_value = match map_lookup("off") {
                None | Some(Value::Null) => json!("none"),
                Some(v) => v,
            };
            params.insert("reasoning".to_string(), json!({ "effort": effort_value }));
        }
    } else if compat.thinking_format == "ant-ling" && model.reasoning && effort_truthy {
        if let Some(effort_name) = &effort_name {
            if let Some(Value::String(effort)) = map_lookup(effort_name) {
                params.insert("reasoning".to_string(), json!({ "effort": effort }));
            }
        }
    } else if compat.thinking_format == "together" && model.reasoning {
        params.insert("reasoning".to_string(), json!({ "enabled": effort_truthy }));
        if effort_truthy && js_truthy(&compat.supports_reasoning_effort) {
            if let Some(effort_name) = &effort_name {
                let effort_value = match map_lookup(effort_name) {
                    None | Some(Value::Null) => Value::String(effort_name.clone()),
                    Some(v) => v,
                };
                if let Value::String(effort_string) = effort_value {
                    params.insert("reasoning_effort".to_string(), json!(effort_string));
                }
            }
        }
    } else if compat.thinking_format == "string-thinking" && model.reasoning {
        if effort_truthy {
            if let Some(effort_name) = &effort_name {
                let effort_value = match map_lookup(effort_name) {
                    None | Some(Value::Null) => Value::String(effort_name.clone()),
                    Some(v) => v,
                };
                params.insert("thinking".to_string(), effort_value);
            }
        } else if map_lookup("off") != Some(Value::Null) {
            let effort_value = match map_lookup("off") {
                None | Some(Value::Null) => json!("none"),
                Some(v) => v,
            };
            params.insert("thinking".to_string(), effort_value);
        }
    } else if effort_truthy && model.reasoning && js_truthy(&compat.supports_reasoning_effort) {
        // OpenAI-style reasoning_effort.
        if let Some(effort_name) = &effort_name {
            let effort_value = match map_lookup(effort_name) {
                None | Some(Value::Null) => Value::String(effort_name.clone()),
                Some(v) => v,
            };
            if let Value::String(effort_string) = effort_value {
                params.insert("reasoning_effort".to_string(), json!(effort_string));
            }
        }
    } else if !effort_truthy && model.reasoning && js_truthy(&compat.supports_reasoning_effort) {
        if let Some(Value::String(off_value)) = map_lookup("off") {
            params.insert("reasoning_effort".to_string(), json!(off_value));
        }
    }

    if let (Some(field), Some(budget)) = (thinking_token_budget_field, thinking_budget) {
        params.insert(field, json!(budget));
    }

    if let Some(routing) = model.compat.as_ref().and_then(|c| c.get("openRouterRouting")) {
        if js_truthy(routing) {
            params.insert("provider".to_string(), routing.clone());
        }
    }
    if let Some(routing) = model.compat.as_ref().and_then(|c| c.get("vercelGatewayRouting")) {
        if js_truthy(routing) {
            let only = routing.get("only").filter(|v| js_truthy(v));
            let order = routing.get("order").filter(|v| js_truthy(v));
            if only.is_some() || order.is_some() {
                let mut gateway_options = Map::new();
                if let Some(only) = only {
                    gateway_options.insert("only".to_string(), only.clone());
                }
                if let Some(order) = order {
                    gateway_options.insert("order".to_string(), order.clone());
                }
                params.insert("providerOptions".to_string(), json!({ "gateway": Value::Object(gateway_options) }));
            }
        }
    }

    let requested_level = match reasoning_effort_value {
        None | Some(Value::Null) => "off".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => crate::jssemantics::js_value_to_string(other),
    };
    let sampling_params = resolve_sampling_params(
        model,
        thinking_level_of(&requested_level, model),
        options.and_then(|o| o.get("samplingParams")).and_then(Value::as_object),
    );
    if let Some(sampling_params) = sampling_params {
        for (key, value) in sampling_params {
            params.insert(key, value);
        }
    }

    Ok(Value::Object(params))
}

fn tools_from_json(values: &[Value]) -> Result<Vec<Tool>, String> {
    values
        .iter()
        .map(|v| serde_json::from_value(v.clone()).map_err(|e| format!("invalid tool: {e}")))
        .collect()
}

// ─── streamSimple (openai-completions.ts:718-737) ────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn stream_simple(
    model: &Model,
    messages: &[Message],
    options: Option<&Value>,
    transport: &dyn OpenAiLlmHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<OpenAiStreamResult, String> {
    get_client_api_key(
        &model.provider,
        options.and_then(|o| o.get("apiKey")).and_then(Value::as_str),
        options.and_then(|o| o.get("headers")).and_then(Value::as_object),
    )?;

    let base = crate::simple_options::build_base_options(
        model,
        messages,
        options,
        options.and_then(|o| o.get("apiKey")).and_then(Value::as_str),
    )?;
    let clamped_reasoning: Option<ModelThinkingLevel> = options
        .and_then(|o| o.get("reasoning"))
        .map(js_truthy)
        .unwrap_or(false)
        .then(|| {
            let name = match options.and_then(|o| o.get("reasoning")) {
                Some(Value::String(s)) => s.clone(),
                Some(other) => crate::jssemantics::js_value_to_string(other),
                None => "off".to_string(),
            };
            thinking_level_of(&name, model)
        })
        .map(|level| crate::models::clamp_thinking_level(model, level));
    let reasoning_effort = clamped_reasoning.filter(|level| *level != ModelThinkingLevel::Off);

    let mut merged = match base {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(tool_choice) = options.and_then(|o| o.get("toolChoice")) {
        merged.insert("toolChoice".to_string(), tool_choice.clone());
    }
    if let Some(level) = reasoning_effort {
        merged.insert("reasoningEffort".to_string(), json!(level.as_str()));
    }
    if let Some(budgets) = options.and_then(|o| o.get("thinkingBudgets")) {
        merged.insert("thinkingBudgets".to_string(), budgets.clone());
    }

    Ok(stream(
        model,
        messages,
        Some(&Value::Object(merged)),
        transport,
        clock_ms,
        runtime,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AnyModel;
    use serde_json::json;

    fn chat_model(value: Value) -> Model {
        serde_json::from_value(value).expect("model valid")
    }

    fn base_model() -> Model {
        chat_model(json!({
            "id": "gpt-x", "name": "GPT X", "api": "openai-completions",
            "provider": "openai", "baseUrl": "https://api.openai.com/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": false, "contextWindow": 1000, "maxTokens": 500
        }))
    }

    #[test]
    fn create_client_api_key_null_absent_dropped() {
        let model = base_model();
        let runtime = crate::identity::RuntimeInfo::default();
        let compat = get_compat(&model);
        let config = create_client(&model, &[], &Value::Null, None, None, None, &compat, &runtime);
        assert!(config.get("apiKey").is_none(), "null → key drop");
        assert!(config.get("baseURL").is_some());
        assert!(config.get("defaultHeaders").is_some());
        for raw in [json!(""), json!(false), json!(0), json!({"a": 1})] {
            let config = create_client(&model, &[], &raw, None, None, None, &compat, &runtime);
            assert_eq!(config.get("apiKey"), Some(&raw), "raw {raw} shape");
        }
    }

    #[test]
    fn map_stop_reason_matrix() {
        assert_eq!(map_stop_reason(&Value::Null), ("stop".to_string(), None));
        assert_eq!(map_stop_reason(&json!("stop")), ("stop".to_string(), None));
        assert_eq!(map_stop_reason(&json!("end")), ("stop".to_string(), None));
        assert_eq!(map_stop_reason(&json!("length")), ("length".to_string(), None));
        assert_eq!(map_stop_reason(&json!("function_call")), ("toolUse".to_string(), None));
        assert_eq!(map_stop_reason(&json!("tool_calls")), ("toolUse".to_string(), None));
        assert_eq!(
            map_stop_reason(&json!("content_filter")),
            ("error".to_string(), Some("Provider finish_reason: content_filter".to_string()))
        );
        assert_eq!(
            map_stop_reason(&json!("network_error")),
            ("error".to_string(), Some("Provider finish_reason: network_error".to_string()))
        );
        assert_eq!(
            map_stop_reason(&json!("weird")),
            ("error".to_string(), Some("Provider finish_reason: weird".to_string()))
        );
        assert_eq!(map_stop_reason(&json!(3)), ("error".to_string(), Some("Provider finish_reason: 3".to_string())));
    }

    #[test]
    fn detect_compat_provider_matrix() {
        let openrouter = chat_model(json!({
            "id": "anthropic/claude-x", "name": "X", "api": "openai-completions",
            "provider": "openrouter", "baseUrl": "https://openrouter.ai/api/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        }));
        let compat = detect_compat(&openrouter);
        assert_eq!(compat.cache_control_format.as_deref(), Some("anthropic"));
        assert_eq!(compat.thinking_format, "openrouter");
        assert_eq!(compat.send_session_affinity_headers, Value::Bool(true));
        assert_eq!(compat.max_tokens_field, "max_completion_tokens");

        let deepseek = chat_model(json!({
            "id": "deepseek-chat", "name": "D", "api": "openai-completions",
            "provider": "deepseek", "baseUrl": "https://api.deepseek.com/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0.1},
            "reasoning": false, "contextWindow": 1000, "maxTokens": 500
        }));
        let compat = detect_compat(&deepseek);
        assert_eq!(compat.thinking_format, "deepseek");
        assert_eq!(compat.max_tokens_field, "max_tokens");
        assert_eq!(compat.requires_reasoning_content_on_assistant_messages, Value::Bool(true));
        assert_eq!(compat.supports_store, Value::Bool(false));

        let plain = detect_compat(&base_model());
        assert_eq!(plain.max_tokens_field, "max_completion_tokens");
        assert_eq!(plain.thinking_format, "openai");
        assert_eq!(plain.supports_store, Value::Bool(true));
        assert_eq!(plain.cache_control_format, None);
    }

    #[test]
    fn get_compat_override_and_null_returns_detection() {
        let mut model = base_model();
        model.compat = Some(json!({
            "supportsReasoningEffort": false,
            "maxTokensField": null,
            "thinkingFormat": "custom-fmt"
        }));
        let compat = get_compat(&model);
        assert_eq!(compat.supports_reasoning_effort, Value::Bool(false));
        assert_eq!(compat.max_tokens_field, "max_completion_tokens");
        assert_eq!(compat.thinking_format, "custom-fmt");
    }

    #[test]
    fn parse_chunk_usage_and_cost() {
        let model = AnyModel::Chat(Box::new(base_model()));
        let usage = parse_chunk_usage(&json!({"prompt_tokens": 10, "completion_tokens": 5}), &model);
        assert_eq!(usage["input"], json!(10.0));
        assert_eq!(usage["output"], json!(5.0));
        assert_eq!(usage["totalTokens"], json!(15.0));
        let total = usage["cost"]["total"].as_f64().unwrap();
        assert!((total - 0.00002).abs() < 1e-12, "total={total}");
        let usage = parse_chunk_usage(
            &json!({"prompt_tokens": 10, "completion_tokens": 5,
                    "prompt_tokens_details": {"cached_tokens": 4, "cache_write_tokens": 2}}),
            &model,
        );
        assert_eq!(usage["cacheRead"], json!(4.0));
        assert_eq!(usage["cacheWrite"], json!(2.0));
        assert_eq!(usage["input"], json!(4.0));
    }

    #[test]
    fn parse_chunk_usage_nan_and_toproperty_array() {
        let model = AnyModel::Chat(Box::new(base_model()));
        let usage = parse_chunk_usage(&json!({"prompt_tokens": "abc"}), &model);
        assert!(usage["input"].is_null(), "input={}", usage["input"]);
        assert!(usage["totalTokens"].is_null(), "total={}", usage["totalTokens"]);
        assert!(usage["cost"]["input"].is_null(), "cost.input={}", usage["cost"]["input"]);
        assert!(usage["cost"]["total"].is_null(), "cost.total={}", usage["cost"]["total"]);
        assert_eq!(usage["cost"]["output"], json!(0.0));

        let usage =
            parse_chunk_usage(&json!({"prompt_tokens": "10abc", "completion_tokens": 5}), &model);
        assert!(usage["input"].is_null());
        assert_eq!(usage["output"], json!(5.0));
        assert!(usage["cost"]["input"].is_null());
        assert!(usage["cost"]["total"].is_null());
        assert!(usage["cost"]["output"].as_f64().unwrap() > 0.0);

        // "Infinity" → Number("Infinity") = +∞ → input null.
        let usage = parse_chunk_usage(&json!({"prompt_tokens": "Infinity", "completion_tokens": 2}), &model);
        assert!(usage["input"].is_null());
        assert!(usage["cost"]["input"].is_null());

        for (input, expect) in [
            (json!([]), Some(0.0)),
            (json!([5]), Some(5.0)),
            (json!([[5]]), Some(5.0)),
            (json!(["5"]), Some(5.0)),
            (json!([null]), Some(0.0)),
            (json!([1, 2]), None),
            (json!([true]), None),
            (json!({}), None),
        ] {
            let usage = parse_chunk_usage(&json!({"prompt_tokens": input.clone()}), &model);
            match expect {
                Some(n) => {
                    assert_eq!(usage["input"].as_f64(), Some(n), "input {input}");
                    assert_eq!(usage["totalTokens"].as_f64(), Some(n), "total {input}");
                }
                None => assert!(usage["input"].is_null(), "input {input} must be NaN"),
            }
        }

        let usage = parse_chunk_usage(
            &json!({"prompt_tokens": 10, "prompt_tokens_details": {"cached_tokens": [3]}}),
            &model,
        );
        assert_eq!(usage["cacheRead"], json!([3]));
        assert_eq!(usage["input"], json!(7.0));
        assert_eq!(usage["totalTokens"], json!("730"));
    }

    fn chunk_with_tool_calls(n: usize) -> Value {
        let tool_calls: Vec<Value> = (0..n)
            .map(|i| {
                json!({
                    "index": i,
                    "id": format!("c{i}"),
                    "type": "function",
                    "function": {"name": "t", "arguments": "{}"},
                })
            })
            .collect();
        json!({
            "id": "cc",
            "model": "m",
            "choices": [{"index": 0, "delta": {"tool_calls": tool_calls}, "finish_reason": "tool_calls"}],
        })
    }

    fn chunk_with_text(text: &str) -> Value {
        json!({
            "id": "cc",
            "model": "m",
            "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}],
        })
    }

    #[test]
    fn stream_magnitude_guard_both_sides() {
        assert!(check_stream_magnitude(&[chunk_with_tool_calls(400)]).is_ok());
        assert!(check_stream_magnitude(&[chunk_with_tool_calls(1600)]).is_err());
        let err = check_stream_magnitude(&[chunk_with_tool_calls(10_001)]).unwrap_err();
        assert!(
            format!("{err:?}").contains("tool_calls in one chunk"),
            "err={err:?}"
        );
        let many: Vec<Value> = (0..50).map(|_| chunk_with_tool_calls(200)).collect();
        assert!(check_stream_magnitude(&many).is_err());
        let text_ok: Vec<Value> = (0..400).map(|_| chunk_with_text("a")).collect();
        assert!(check_stream_magnitude(&text_ok).is_ok());
        let text_big: Vec<Value> = (0..20_000).map(|_| chunk_with_text("a")).collect();
        let err = check_stream_magnitude(&text_big).unwrap_err();
        assert!(format!("{err:?}").contains("chunks"), "err={err:?}");
    }

    #[test]
    fn convert_tools_strict_only_when_supports_strict_mode() {
        let tools: Vec<crate::types::Tool> = serde_json::from_value(json!([{
            "name": "read", "description": "read",
            "parameters": {"type": "object", "properties": {"p": {"type": "string"}}, "required": ["p"]}
        }]))
        .unwrap();

        let mut compat = detect_compat(&base_model());
        compat.supports_strict_mode = Value::Bool(false);
        let out = convert_tools(&tools, &compat).unwrap();
        assert!(out[0]["function"].get("strict").is_none());

        compat.supports_strict_mode = Value::Bool(true);
        let out = convert_tools(&tools, &compat).unwrap();
        assert_eq!(out[0]["function"]["strict"], json!(false));
        assert_eq!(out[0]["type"], json!("function"));
    }

    #[test]
    fn resolve_cache_retention_matrix() {
        assert_eq!(resolve_cache_retention(Some("long"), None), "long");
        assert_eq!(resolve_cache_retention(Some(""), None), "short");
        let env = serde_json::from_value::<Map<String, Value>>(json!({"PI_CACHE_RETENTION": "long"})).unwrap();
        assert_eq!(resolve_cache_retention(None, Some(&env)), "long");
        let env = serde_json::from_value::<Map<String, Value>>(json!({"PI_CACHE_RETENTION": "x"})).unwrap();
        assert_eq!(resolve_cache_retention(None, Some(&env)), "short");
    }

    #[test]
    fn normalize_tool_call_id_pipe_and_slice() {
        let long = "a".repeat(50);
        assert_eq!(normalize_openai_tool_call_id(&long, "openai"), "a".repeat(40));
        assert_eq!(normalize_openai_tool_call_id("short", "openai"), "short");
        assert_eq!(normalize_openai_tool_call_id(&long, "other"), long);
        assert_eq!(normalize_openai_tool_call_id("call:1|item 2", "openai"), "call_1_item_2");
        assert_eq!(normalize_openai_tool_call_id("call|", "openai"), "call");
    }

    fn schedule_reads(n: i64) -> Vec<i64> {
        let mut sched = EventScheduler::new();
        sched.schedule_generator(0);
        let mut es = AssistantMessageEventStream::new(0.0, 0.0);
        let mut output = json!({"state": 0});
        sched.push(PendingEv::Start, 0);
        for k in 1..=n {
            sched.advance(3 * k, &output, &mut es);
            output = json!({"state": k});
            if k == 1 {
                sched.push(PendingEv::TextStart { content_index: 0 }, 3 * k);
                sched.push(PendingEv::TextDelta { content_index: 0, delta: json!("d") }, 3 * k);
            } else {
                sched.push(PendingEv::TextDelta { content_index: 0, delta: json!("d") }, 3 * k);
            }
        }
        let completion = 3 * n + 1;
        sched.advance(completion, &output, &mut es);
        sched.push(PendingEv::TextEnd { content_index: 0, content: "x".to_string() }, completion);
        sched.push(PendingEv::Error { reason: "error".to_string() }, completion);
        sched.finish(&output, &mut es);
        es.drain()
            .iter()
            .map(|e| e.get("partial").or_else(|| e.get("error")).unwrap()["state"].as_i64().unwrap())
            .collect()
    }

    #[test]
    fn event_scheduler_reads_chunks_1_to_4() {
        assert_eq!(schedule_reads(1), vec![0, 1, 1, 1, 1]);
        assert_eq!(schedule_reads(2), vec![0, 1, 2, 2, 2, 2]);
        // n=3.
        assert_eq!(schedule_reads(3), vec![0, 1, 2, 3, 3, 3, 3]);
        assert_eq!(schedule_reads(4), vec![0, 1, 2, 3, 3, 4, 4, 4]);
    }

    #[test]
    fn retry_provider_request_max_retries_coercion() {
        use std::cell::Cell;
        struct MockHttp(Cell<usize>);
        impl OpenAiLlmHttp for MockHttp {
            fn chat_completions_create_with_response(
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
