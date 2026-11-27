use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::constrained_sampling::{
    get_json_schema_tool_parameters, resolve_json_schema_strict_sampling, StrictError,
};
use crate::error_body::truncate_error_text;
use crate::event_stream::AssistantMessageEventStream;
use crate::hash::short_hash;
use crate::identity::{get_identity_headers, ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_number_to_string, js_trim, js_trim_start, js_truthy, js_value_to_string, utf16_units};
use crate::openai_codex_responses::jsc_json_parse_message;
use crate::openai_completions::{
    calculate_cost_from_tokens, js_add, js_max_with_zero, js_sub, EventScheduler, JsNum,
};
use crate::openai_completions::PendingEv as SchedEv;
use crate::sanitize_unicode::sanitize_surrogates;
use crate::simple_options::build_base_options;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::text::{get_system_message_text, render_system_message_update};
use crate::transform_messages::{transform_messages, NormalizeToolCallId};
use crate::transcript::{get_current_tools, resolve_transcript};
use crate::types::{AnyModel, AssistantBlock, Message, Model, ModelThinkingLevel};

const MISTRAL_TOOL_CALL_ID_LENGTH: usize = 9;
const MAX_MISTRAL_ERROR_BODY_CHARS: f64 = 4000.0;

pub(crate) const INITIAL_TICK: i64 = 1;
pub(crate) const CONSTRUCTION_ERR_TICK: i64 = 0;
pub(crate) const SYNC_TRANSPORT_ERR_TICK: i64 = 2;
pub(crate) const STUB_ERR_TICK: i64 = 3;
pub(crate) const START_TICK: i64 = 4;
pub(crate) const NONOK_ERR_TICK: i64 = 5;
pub(crate) const FRAME_BASE_TICK: i64 = 8;
pub(crate) const FRAME_STRIDE: i64 = 3;
pub(crate) const EOF_NO_FRAMES_TICK: i64 = 7;
pub(crate) const DONE_NO_FRAMES_TICK: i64 = 8;
pub(crate) const DONE_RETURN_EXTRA: i64 = 2;
pub(crate) const EOF_RETURN_EXTRA: i64 = 3;
pub(crate) const TRAILING_DATA_EVENT_EXTRA: i64 = 4;
pub(crate) const TRAILING_DATA_RETURN_EXTRA: i64 = 6;
pub(crate) const TRAILING_THROW_EXTRA: i64 = 4;
pub(crate) const PROCESSING_THROW_EXTRA: i64 = 4;

const MSG_DELTA_UNDEFINED: &str = "undefined is not an object (evaluating 'delta.content')";
const MSG_DELTA_NULL: &str = "null is not an object (evaluating 'delta.content')";
const MSG_ITEM_NULL_TYPE: &str = "null is not an object (evaluating 'item.type')";
const MSG_PART_NULL_TEXT: &str = "null is not an object (evaluating 'part.text')";
const MSG_TOOLCALL_NULL_ID: &str = "null is not an object (evaluating 'toolCall.id')";
const MSG_TOOLCALL_FN_NAME: &str = "undefined is not an object (evaluating 'toolCall.function.name')";
const MSG_TOOLCHOICE_FN_NAME: &str = "undefined is not an object (evaluating 'choice.function.name')";
const MSG_THINKING_MAP: &str = "(item.thinking ?? []).map is not a function. (In '(item.thinking ?? []).map((part) => part.text ?? \"\")', '(item.thinking ?? []).map' is undefined)";
const MSG_SANITIZE_REPLACE: &str = "text.replace is not a function. (In 'text.replace(/[\\uD800-\\uDBFF](?![\\uDC00-\\uDFFF])|(?<![\\uD800-\\uDBFF])[\\uDC00-\\uDFFF]/g, \"\")', 'text.replace' is undefined)";
const MSG_FETCH_NON_FN: &str = "fetch is not a function";
const MSG_INVALID_EVENT: &str = "Invalid Mistral streaming event";
const MSG_PENDING: &str = "Mistral stream ended without a finish reason";
const MSG_UNKNOWN_TAIL: &str = "An unknown error occurred";

pub(crate) fn msg_not_iterable(value: &Value) -> String {
    match value {
        Value::Number(_) => "number is not iterable".to_string(),
        Value::Bool(b) => format!("{} is not iterable", b),
        Value::String(s) => format!("\"{s}\" is not iterable"),
        Value::Object(_) => "{} is not iterable".to_string(),
        other => format!("{} is not iterable", crate::utf16_json::js_json_stringify_utf16(other)),
    }
}

// ── Error ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum MistralError {
    Http { status_code: f64, body: String, message: String },
    Plain { message: String },
}

impl MistralError {
    pub fn plain(message: impl Into<String>) -> MistralError {
        MistralError::Plain { message: message.into() }
    }

    pub fn format(&self) -> String {
        match self {
            MistralError::Http { status_code, body, message } => {
                let body_text = js_trim(body);
                if !body_text.is_empty() {
                    return format!(
                        "Mistral API error ({}): {}",
                        js_number_to_string(*status_code),
                        truncate_error_text(&body_text, MAX_MISTRAL_ERROR_BODY_CHARS)
                    );
                }
                format!("Mistral API error ({}): {}", js_number_to_string(*status_code), message)
            }
            MistralError::Plain { message } => message.clone(),
        }
    }
}

pub struct MistralFetchInit {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct MistralFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub body: String,
}

pub struct MistralFetchError {
    pub message: String,
}

pub trait MistralHttp {
    fn fetch(&self, init: &MistralFetchInit) -> Result<MistralFetchResponse, MistralFetchError>;
}

pub(crate) struct TimedFailure {
    pub error: MistralError,
    pub tick: i64,
}

fn is_header_token(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            matches!(c,
                '!' | '#' | '$' | '%' | '&' | '\'' | '*' | '+' | '-' | '.' | '^' | '_' | '`' | '|' | '~'
                | '0'..='9' | 'a'..='z' | 'A'..='Z')
        })
}

fn byte_string_value(name: &str, value: &str) -> Result<String, MistralError> {
    if value.chars().all(|c| (c as u32) <= 0xFF) {
        Ok(value.to_string())
    } else {
        Err(MistralError::plain(format!("Header '{name}' has invalid value: '{value}'")))
    }
}

#[derive(Default)]
pub struct WireHeaders {
    entries: Vec<(String, String)>,
}

impl WireHeaders {
    pub fn from_init(entries: Vec<(String, String)>) -> Result<WireHeaders, MistralError> {
        let mut headers = WireHeaders::default();
        for (name, value) in entries {
            headers.set_raw(&name, &json!(value))?;
        }
        Ok(headers)
    }

    pub fn set_raw(&mut self, name: &str, value: &Value) -> Result<(), MistralError> {
        let lower = name.to_lowercase();
        if !is_header_token(&lower) {
            return Err(MistralError::plain(format!("Invalid header name: '{name}'")));
        }
        let rendered = js_value_to_string(value);
        let value = byte_string_value(&lower, &rendered)?;
        if let Some(slot) = self.entries.iter_mut().find(|(n, _)| *n == lower) {
            slot.1 = value;
        } else {
            self.entries.push((lower, value));
        }
        Ok(())
    }

    pub fn delete(&mut self, name: &str) {
        let lower = name.to_lowercase();
        self.entries.retain(|(n, _)| *n != lower);
    }

    pub fn entries_sorted(&self) -> Vec<(String, String)> {
        let mut out = self.entries.clone();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

#[derive(Debug, Clone)]
struct MiniUrl {
    scheme: String,
    userinfo: Option<String>,
    host: String,
    port: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn default_port(scheme: &str) -> Option<&'static str> {
    match scheme {
        "http" | "ws" => Some("80"),
        "https" | "wss" => Some("443"),
        "ftp" => Some("21"),
        _ => None,
    }
}

fn parse_url(input: &str) -> Result<MiniUrl, MistralError> {
    let fail = || MistralError::plain(format!("\"{input}\" cannot be parsed as a URL."));
    let (scheme_raw, rest) = match input.split_once(':') {
        Some(pair) => pair,
        None => return Err(fail()),
    };
    let scheme = scheme_raw.to_lowercase();
    let special = matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp");
    if !special {
        return Err(fail());
    }
    let rest = rest.strip_prefix("//").ok_or_else(fail)?;
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];
    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((u, hp)) => (Some(u.to_string()), hp),
        None => (None, authority),
    };
    let (host, port) = if let Some(stripped) = host_port.strip_prefix('[') {
        let close = stripped.find(']').ok_or_else(fail)?;
        let host = format!("[{}]", &stripped[..close]);
        let after = &stripped[close + 1..];
        let port = after.strip_prefix(':').map(|p| p.to_string());
        (host, port)
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), (!p.is_empty()).then(|| p.to_string())),
            None => (host_port.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err(fail());
    }
    let host_lower: String = host.chars().map(|c| c.to_ascii_lowercase()).collect();
    if !host_lower
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '[' | ']' | ':'))
    {
        return Err(fail());
    }
    let port = match port {
        None => None,
        Some(p) if p.is_empty() => None,
        Some(p) if p.chars().all(|c| c.is_ascii_digit()) => Some(p),
        Some(_) => return Err(fail()),
    };
    let (before_frag, fragment) = match remainder.split_once('#') {
        Some((a, f)) => (a, Some(f.to_string())),
        None => (remainder, None),
    };
    let (path_raw, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q.to_string())),
        None => (before_frag, None),
    };
    let path = if path_raw.is_empty() { "/".to_string() } else { path_raw.to_string() };
    Ok(MiniUrl { scheme, userinfo, host: host_lower, port, path, query, fragment })
}

impl MiniUrl {
    fn serialize(&self) -> String {
        let mut out = format!("{}://", self.scheme);
        if let Some(userinfo) = &self.userinfo {
            out.push_str(userinfo);
            out.push('@');
        }
        out.push_str(&self.host);
        let is_default = self.port.as_deref() == default_port(&self.scheme);
        if let Some(port) = &self.port {
            if !is_default {
                out.push(':');
                out.push_str(port);
            }
        }
        out.push_str(&self.path);
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }

    fn set_pathname(&mut self, value: &str) {
        self.path = value.to_string();
    }

    fn resolve_relative(&self, relative: &str) -> Result<MiniUrl, MistralError> {
        let fail = || MistralError::plain(format!("\"{relative}\" cannot be parsed as a URL."));
        if !self.path.starts_with('/') {
            return Err(fail());
        }
        let (before_frag, fragment) = match relative.split_once('#') {
            Some((a, f)) => (a, Some(f.to_string())),
            None => (relative, None),
        };
        let (path_part, query) = match before_frag.split_once('?') {
            Some((p, q)) => (p, Some(q.to_string())),
            None => (before_frag, None),
        };
        let _ = &self.query;
        let _ = &self.fragment;
        let mut segments: Vec<&str> = self.path.split('/').collect();
        segments.pop();
        for seg in path_part.split('/') {
            match seg {
                "." | "" => {}
                ".." => {
                    segments.pop();
                }
                other => segments.push(other),
            }
        }
        let mut path = segments.join("/");
        if !path.starts_with('/') {
            path.insert(0, '/');
        }
        if path_part.ends_with('/') && !path.ends_with('/') {
            path.push('/');
        }
        Ok(MiniUrl {
            scheme: self.scheme.clone(),
            userinfo: self.userinfo.clone(),
            host: self.host.clone(),
            port: self.port.clone(),
            path,
            query,
            fragment,
        })
    }
}

/// `deriveMistralToolCallId(id, attempt)` (mistral-conversations.ts:257-265).
pub fn derive_mistral_tool_call_id(id: &str, attempt: i64) -> String {
    let keep_alnum = |text: &str| -> String {
        let is_alnum = |u: &u16| {
            (0x30..=0x39).contains(u) || (0x41..=0x5A).contains(u) || (0x61..=0x7A).contains(u)
        };
        String::from_utf16(
            &utf16_units(text)
                .into_iter()
                .filter(|u| is_alnum(u))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default()
    };
    let normalized = keep_alnum(id);
    if attempt == 0 && utf16_units(&normalized).len() == MISTRAL_TOOL_CALL_ID_LENGTH {
        return normalized;
    }
    let seed_base = if normalized.is_empty() { id.to_string() } else { normalized };
    let seed = if attempt == 0 {
        seed_base
    } else {
        format!("{}:{}", seed_base, js_number_to_string(attempt as f64))
    };
    let hashed = keep_alnum(&short_hash(&seed));
    let units = utf16_units(&hashed);
    String::from_utf16_lossy(&units[..units.len().min(MISTRAL_TOOL_CALL_ID_LENGTH)])
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum JsKey {
    Num(u64),
    Str(String),
}

impl JsKey {
    fn from_number(f: f64) -> JsKey {
        if f.is_nan() {
            JsKey::Num(0x7ff8000000000000u64)
        } else if f == 0.0 {
            JsKey::Num(0)
        } else {
            JsKey::Num(f.to_bits())
        }
    }
}

pub fn create_mistral_tool_call_id_normalizer() -> NormalizeToolCallId {
    let maps: Arc<Mutex<(Vec<(String, String)>, Vec<(String, String)>)>> =
        Arc::new(Mutex::new((Vec::new(), Vec::new())));
    NormalizeToolCallId::Fn(Arc::new(move |id: &str| {
        let mut maps = maps.lock().unwrap();
        let (id_map, reverse_map) = &mut *maps;
        if let Some((_, existing)) = id_map.iter().find(|(k, _)| k == id) {
            if !existing.is_empty() {
                return existing.clone();
            }
        }
        let mut attempt: i64 = 0;
        loop {
            let candidate = derive_mistral_tool_call_id(id, attempt);
            let owner = reverse_map.iter().find(|(k, _)| *k == candidate).map(|(_, v)| v.clone());
            match owner {
                Some(o) if o != id => {
                    attempt += 1;
                }
                _ => {
                    id_map.push((id.to_string(), candidate.clone()));
                    reverse_map.push((candidate.clone(), id.to_string()));
                    return candidate;
                }
            }
        }
    }))
}

// ── Wire payload (camelCase → snake_case remap) ─────────────────────────────

fn remap_mistral_property(record: &mut Map<String, Value>, source: &str, target: &str) {
    let value = match record.get(source) {
        Some(value) => value.clone(),
        None => return,
    };
    record.insert(target.to_string(), value);
    record.shift_remove(source);
}

fn is_mistral_record(value: &Value) -> bool {
    value.is_object()
}

pub fn to_mistral_wire_payload(payload: &Map<String, Value>) -> Map<String, Value> {
    let mut wire = payload.clone();
    for (source, target) in [
        ("topP", "top_p"),
        ("maxTokens", "max_tokens"),
        ("randomSeed", "random_seed"),
        ("responseFormat", "response_format"),
        ("toolChoice", "tool_choice"),
        ("presencePenalty", "presence_penalty"),
        ("frequencyPenalty", "frequency_penalty"),
        ("parallelToolCalls", "parallel_tool_calls"),
        ("reasoningEffort", "reasoning_effort"),
        ("promptMode", "prompt_mode"),
        ("promptCacheKey", "prompt_cache_key"),
        ("safePrompt", "safe_prompt"),
    ] {
        remap_mistral_property(&mut wire, source, target);
    }
    if let Some(Value::Array(messages)) = wire.get("messages").cloned() {
        let mapped: Vec<Value> = messages
            .iter()
            .map(|message| match message {
                Value::Object(obj) => Value::Object(to_mistral_wire_message(obj)),
                other => other.clone(),
            })
            .collect();
        wire.insert("messages".to_string(), Value::Array(mapped));
    }

    if let Some(response_format) = wire.get("response_format").cloned() {
        if is_mistral_record(&response_format) {
            let mut wire_response_format = response_format.as_object().unwrap().clone();
            remap_mistral_property(&mut wire_response_format, "jsonSchema", "json_schema");
            if let Some(json_schema) = wire_response_format.get("json_schema").cloned() {
                if is_mistral_record(&json_schema) {
                    let mut wire_json_schema = json_schema.as_object().unwrap().clone();
                    remap_mistral_property(&mut wire_json_schema, "schemaDefinition", "schema");
                    wire_response_format.insert("json_schema".to_string(), Value::Object(wire_json_schema));
                }
            }
            wire.insert("response_format".to_string(), Value::Object(wire_response_format));
        }
    }
    wire
}

fn to_mistral_wire_message(message: &Map<String, Value>) -> Map<String, Value> {
    let mut wire = message.clone();
    remap_mistral_property(&mut wire, "toolCalls", "tool_calls");
    remap_mistral_property(&mut wire, "toolCallId", "tool_call_id");
    if let Some(Value::Array(content)) = wire.get("content").cloned() {
        let mapped: Vec<Value> = content
            .iter()
            .map(|chunk| match chunk {
                Value::Object(obj) => Value::Object(to_mistral_wire_content_chunk(obj)),
                other => other.clone(),
            })
            .collect();
        wire.insert("content".to_string(), Value::Array(mapped));
    }
    wire
}

fn to_mistral_wire_content_chunk(chunk: &Map<String, Value>) -> Map<String, Value> {
    let mut wire = chunk.clone();
    for (source, target) in [
        ("imageUrl", "image_url"),
        ("documentUrl", "document_url"),
        ("documentName", "document_name"),
        ("fileId", "file_id"),
        ("referenceIds", "reference_ids"),
        ("inputAudio", "input_audio"),
    ] {
        remap_mistral_property(&mut wire, source, target);
    }
    wire
}

// ── Chat payload builder ─────────────────────────────────────────────────────

fn should_use_prompt_caching(options: Option<&Map<String, Value>>) -> bool {
    let retention_ok = match options.and_then(|o| o.get("cacheRetention")) {
        None | Some(Value::Null) => true, // undefined/null ≠ "none"
        Some(Value::String(s)) => s != "none",
        Some(_) => true,
    };
    retention_ok && options.and_then(|o| o.get("sessionId")).map(js_truthy).unwrap_or(false)
}

fn get_mistral_cached_prompt_tokens(usage: &Map<String, Value>, prompt_tokens: f64) -> f64 {
    let nested = |outer: &str, inner: &str| -> Option<Value> {
        usage
            .get(outer)
            .and_then(|o| o.get(inner))
            .filter(|v| !v.is_null())
            .cloned()
    };
    let raw = nested("promptTokensDetails", "cachedTokens")
        .or_else(|| nested("prompt_tokens_details", "cached_tokens"))
        .or_else(|| nested("promptTokenDetails", "cachedTokens"))
        .or_else(|| nested("prompt_token_details", "cached_tokens"))
        .or_else(|| usage.get("numCachedTokens").filter(|v| !v.is_null()).cloned())
        .or_else(|| usage.get("num_cached_tokens").filter(|v| !v.is_null()).cloned());
    let cached = match raw {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).unwrap_or(0.0),
        _ => 0.0,
    };
    js_min_two(prompt_tokens, js_max_with_zero(cached))
}

fn js_min_two(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

pub fn map_chat_stop_reason(reason: &Value) -> (String, Option<String>) {
    if reason.is_null() {
        return ("stop".to_string(), None);
    }
    match reason {
        Value::String(s) => match s.as_str() {
            "stop" => ("stop".to_string(), None),
            "length" | "model_length" => ("length".to_string(), None),
            "tool_calls" => ("toolUse".to_string(), None),
            "error" => (
                "error".to_string(),
                Some("Provider stopped with: error (server error)".to_string()),
            ),
            other => ("error".to_string(), Some(format!("Provider stopped with: {other}"))),
        },
        other => (
            "error".to_string(),
            Some(format!("Provider stopped with: {}", js_value_to_string(other))),
        ),
    }
}

fn map_tool_choice(choice: &Value) -> Result<Value, MistralError> {
    match choice {
        Value::String(s) if matches!(s.as_str(), "auto" | "none" | "any" | "required") => {
            Ok(json!(s.as_str()))
        }
        Value::Object(obj) => {
            let name = match obj.get("function").filter(|f| !f.is_null()).and_then(|f| f.get("name")) {
                Some(name) => name.clone(),
                None => return Err(MistralError::plain(MSG_TOOLCHOICE_FN_NAME)),
            };
            Ok(json!({ "type": "function", "function": { "name": name } }))
        }
        _ => Err(MistralError::plain(MSG_TOOLCHOICE_FN_NAME)),
    }
}

fn strict_error_to_mistral(error: StrictError) -> MistralError {
    match error {
        StrictError::Unsupported(message) | StrictError::Other(message) => {
            MistralError::plain(message)
        }
    }
}

/// `toFunctionTools` — strict resolve + parameters strict + stripSymbolKeys
/// (mistral-conversations.ts:749-762).
fn to_function_tools(tools: &[crate::types::Tool]) -> Result<Value, MistralError> {
    let mut out = Vec::new();
    for tool in tools {
        let strict = resolve_json_schema_strict_sampling(tool, true, None)
            .map_err(strict_error_to_mistral)?;
        let parameters = get_json_schema_tool_parameters(tool, strict)
            .map_err(strict_error_to_mistral)?;
        out.push(json!({
            "type": "function",
            "function": {
                "name": tool.name,
                "description": tool.description,
                "parameters": strip_symbol_keys(&parameters),
                "strict": strict.unwrap_or(false),
            },
        }));
    }
    Ok(Value::Array(out))
}

fn strip_symbol_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip_symbol_keys).collect()),
        Value::Object(obj) => {
            let mut out = Map::new();
            for (key, entry) in obj {
                out.insert(key.clone(), strip_symbol_keys(entry));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `buildToolResultText` (mistral-conversations.ts:874-893) — trim JS.
fn build_tool_result_text(text: &str, has_images: bool, supports_images: bool, is_error: bool) -> String {
    let trimmed = js_trim(text);
    let error_prefix = if is_error { "[tool error] " } else { "" };
    if !trimmed.is_empty() {
        let image_suffix = if has_images && !supports_images {
            "\n[tool image omitted: model does not support images]"
        } else {
            ""
        };
        return format!("{error_prefix}{trimmed}{image_suffix}");
    }
    if has_images {
        if supports_images {
            return if is_error {
                "[tool error] (see attached image)".to_string()
            } else {
                "(see attached image)".to_string()
            };
        }
        return if is_error {
            "[tool error] (image omitted: model does not support images)".to_string()
        } else {
            "(image omitted: model does not support images)".to_string()
        };
    }
    if is_error {
        "[tool error] (no tool output)".to_string()
    } else {
        "(no tool output)".to_string()
    }
}

fn to_chat_messages(messages: &[Message], supports_images: bool) -> Vec<Value> {
    let mut result: Vec<Value> = Vec::new();
    for (index, msg) in messages.iter().enumerate() {
        match msg {
            Message::System(system) => {
                let text = if index == 0 {
                    get_system_message_text(system)
                } else {
                    render_system_message_update(system)
                };
                if !text.is_empty() {
                    result.push(json!({
                        "role": "system",
                        "content": sanitize_surrogates(&text),
                    }));
                }
            }
            Message::User(user) => match &user.content {
                crate::types::UserContent::Str(text) => {
                    result.push(json!({
                        "role": "user",
                        "content": sanitize_surrogates(text),
                    }));
                }
                crate::types::UserContent::Blocks(blocks) => {
                    let had_images = blocks.iter().any(|b| matches!(b, crate::types::TextOrImage::Image(_)));
                    let content: Vec<Value> = blocks
                        .iter()
                        .filter(|b| matches!(b, crate::types::TextOrImage::Text(_)) || supports_images)
                        .map(|b| match b {
                            crate::types::TextOrImage::Text(t) => {
                                json!({ "type": "text", "text": sanitize_surrogates(&t.text) })
                            }
                            crate::types::TextOrImage::Image(i) => json!({
                                "type": "image_url",
                                "imageUrl": format!("data:{};base64,{}", i.mime_type, i.data),
                            }),
                        })
                        .collect();
                    if !content.is_empty() {
                        result.push(json!({ "role": "user", "content": content }));
                        continue;
                    }
                    if had_images && !supports_images {
                        result.push(json!({
                            "role": "user",
                            "content": "(image omitted: model does not support images)",
                        }));
                    }
                }
                crate::types::UserContent::Null => {}
            },
            Message::Assistant(assistant) => {
                let mut content_parts: Vec<Value> = Vec::new();
                let mut tool_calls: Vec<Value> = Vec::new();
                for block in &assistant.content {
                    match block {
                        AssistantBlock::Text(t) => {
                            if !js_trim(&t.text).is_empty() {
                                content_parts.push(json!({
                                    "type": "text",
                                    "text": sanitize_surrogates(&t.text),
                                }));
                            }
                        }
                        AssistantBlock::Thinking(t) => {
                            if !js_trim(&t.thinking).is_empty() {
                                content_parts.push(json!({
                                    "type": "thinking",
                                    "thinking": [{ "type": "text", "text": sanitize_surrogates(&t.thinking) }],
                                }));
                            }
                        }
                        AssistantBlock::ToolCall(call) => {
                            // JSON.stringify(block.arguments || {}) — falsy
                            // → {}.
                            let arguments_json = if js_truthy(&call.arguments) {
                                crate::utf16_json::js_json_stringify_utf16(&call.arguments)
                            } else {
                                "{}".to_string()
                            };
                            let mut function = Map::new();
                            if let Some(name_value) = &call.name {
                                function.insert("name".to_string(), name_value.clone());
                            }
                            function.insert("arguments".to_string(), json!(arguments_json));
                            tool_calls.push(json!({
                                "id": call.id,
                                "type": "function",
                                "function": Value::Object(function),
                                "index": 0,
                            }));
                        }
                    }
                }
                let mut assistant_message = Map::new();
                assistant_message.insert("role".to_string(), json!("assistant"));
                assistant_message.insert("prefix".to_string(), Value::Bool(false));
                if !content_parts.is_empty() {
                    assistant_message.insert("content".to_string(), Value::Array(content_parts));
                }
                if !tool_calls.is_empty() {
                    assistant_message.insert("toolCalls".to_string(), Value::Array(tool_calls));
                }
                if assistant_message.get("content").is_some()
                    || assistant_message.get("toolCalls").is_some()
                {
                    result.push(Value::Object(assistant_message));
                }
            }
            Message::ToolResult(tool) => {
                let blocks: Vec<&crate::types::TextOrImage> = match &tool.content {
                    crate::types::ToolResultContent::Blocks(b) => b.iter().collect(),
                    crate::types::ToolResultContent::Null => Vec::new(),
                };
                // textResult = filter text → map sanitize → join "\n".
                let text_parts: Vec<String> = blocks
                    .iter()
                    .filter(|b| matches!(b, crate::types::TextOrImage::Text(_)))
                    .map(|b| match b {
                        crate::types::TextOrImage::Text(t) => sanitize_surrogates(&t.text),
                        _ => String::new(),
                    })
                    .collect();
                let text_result = text_parts.join("\n");
                let has_images = blocks.iter().any(|b| matches!(b, crate::types::TextOrImage::Image(_)));
                let mut tool_content = vec![json!({
                    "type": "text",
                    "text": build_tool_result_text(&text_result, has_images, supports_images, tool.is_error),
                })];
                for part in &blocks {
                    if !supports_images {
                        continue;
                    }
                    if let crate::types::TextOrImage::Image(i) = part {
                        tool_content.push(json!({
                            "type": "image_url",
                            "imageUrl": format!("data:{};base64,{}", i.mime_type, i.data),
                        }));
                    }
                }
                let mut tool_message = Map::new();
                tool_message.insert("role".to_string(), json!("tool"));
                tool_message.insert("toolCallId".to_string(), json!(tool.tool_call_id));
                if let Some(name_value) = &tool.tool_name {
                    tool_message.insert("name".to_string(), name_value.clone());
                }
                tool_message.insert("content".to_string(), Value::Array(tool_content));
                result.push(Value::Object(tool_message));
            }
        }
    }
    result
}

/// `buildChatPayload` (mistral-conversations.ts:519-541).
fn build_chat_payload(
    model: &Model,
    context_messages: &[Message],
    transformed: &[Message],
    options: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, MistralError> {
    let get = |key: &str| options.and_then(|o| o.get(key));
    let supports_images = model
        .input
        .iter()
        .any(|m| matches!(m, crate::types::ModelInputModality::Image));
    let mut payload = Map::new();
    payload.insert("model".to_string(), json!(model.id));
    payload.insert("stream".to_string(), Value::Bool(true));
    payload.insert("messages".to_string(), Value::Array(to_chat_messages(transformed, supports_images)));

    let current_tools = get_current_tools(context_messages);
    if !current_tools.is_empty() {
        payload.insert("tools".to_string(), to_function_tools(&current_tools)?);
    }
    if let Some(temperature) = get("temperature") {
        payload.insert("temperature".to_string(), temperature.clone());
    }
    if let Some(max_tokens) = get("maxTokens") {
        payload.insert("maxTokens".to_string(), max_tokens.clone());
    }
    // `if (options?.toolChoice)` — truthy.
    if get("toolChoice").map(js_truthy).unwrap_or(false) {
        payload.insert("toolChoice".to_string(), map_tool_choice(get("toolChoice").unwrap())?);
    }
    if get("promptMode").map(js_truthy).unwrap_or(false) {
        payload.insert("promptMode".to_string(), get("promptMode").unwrap().clone());
    }
    if get("reasoningEffort").map(js_truthy).unwrap_or(false) {
        payload.insert("reasoningEffort".to_string(), get("reasoningEffort").unwrap().clone());
    }
    if should_use_prompt_caching(options) {
        payload.insert(
            "promptCacheKey".to_string(),
            get("sessionId").cloned().unwrap_or(Value::Null),
        );
    }
    Ok(payload)
}

// ── Headers builder ──────────────────────────────────────────────────────────

fn build_mistral_headers(
    model: &Model,
    api_key: &str,
    options: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Result<WireHeaders, MistralError> {
    let identity_headers = get_identity_headers(&model.provider, &model.base_url, identity, runtime);
    let mut init: Vec<(String, String)> = identity_headers;
    init.push(("accept".to_string(), "text/event-stream".to_string()));
    init.push(("authorization".to_string(), format!("Bearer {api_key}")));
    init.push(("content-type".to_string(), "application/json".to_string()));
    let mut headers = WireHeaders::from_init(init)?;

    for overrides in [
        model.headers.as_ref(),
        options.and_then(|o| o.get("headers")).and_then(Value::as_object),
    ] {
        let Some(overrides) = overrides else { continue };
        for (name, value) in overrides {
            if value.is_null() {
                headers.delete(name);
            } else {
                headers.set_raw(name, value)?;
            }
        }
    }

    let has_explicit_affinity = [
        model.headers.as_ref(),
        options.and_then(|o| o.get("headers")).and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    .any(|overrides| overrides.keys().any(|name| name.to_lowercase() == "x-affinity"));
    if should_use_prompt_caching(options) && !has_explicit_affinity {
        let session_id = options
            .and_then(|o| o.get("sessionId"))
            .cloned()
            .unwrap_or(Value::Null);
        headers.set_raw("x-affinity", &session_id)?;
    }
    Ok(headers)
}

// ── SSE frame scanner (boundary + parse LAZY per tick) ───────────────────────

fn find_mistral_event_boundary(units: &[u16]) -> Option<(usize, usize)> {
    const ALTS: [&[u16]; 8] = [
        &[0xD, 0xA, 0xD, 0xA],
        &[0xD, 0xA, 0xD],
        &[0xD, 0xA, 0xA],
        &[0xD, 0xD, 0xA],
        &[0xA, 0xD, 0xA],
        &[0xD, 0xD],
        &[0xA, 0xD],
        &[0xA, 0xA],
    ];
    for start in 0..units.len() {
        for alt in ALTS {
            if units[start..].starts_with(alt) {
                return Some((start, alt.len()));
            }
        }
    }
    None
}

fn scan_frames(body: &str) -> (Vec<String>, Option<String>) {
    let units = utf16_units(body);
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while let Some((rel_index, len)) = find_mistral_event_boundary(&units[offset..]) {
        frames.push(String::from_utf16_lossy(&units[offset..offset + rel_index]));
        offset += rel_index + len;
    }
    let trailing = if offset < units.len() {
        Some(String::from_utf16_lossy(&units[offset..]))
    } else {
        None
    };
    (frames, trailing)
}

enum ParsedFrame {
    Skip,
    /// `data: [DONE]` — generator return.
    Done,
    Event(Value),
    Failure(MistralError),
}

fn parse_mistral_event(raw: &str) -> ParsedFrame {
    // split(/\r\n|\r|\n/) → filter startsWith("data:") → slice(5)
    // .trimStart() → join("\n") → trim().
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let units = utf16_units(raw);
    let mut index = 0usize;
    while index < units.len() {
        if units[index..].starts_with(&[0xD, 0xA]) {
            parts.push(std::mem::take(&mut current));
            index += 2;
        } else if units[index] == 0xD || units[index] == 0xA {
            parts.push(std::mem::take(&mut current));
            index += 1;
        } else {
            current.push(char::from_u32(units[index] as u32).unwrap_or('\u{FFFD}'));
            index += 1;
        }
    }
    parts.push(current);
    let data_parts: Vec<String> = parts
        .iter()
        .filter(|line| line.starts_with("data:"))
        .map(|line| js_trim_start(&String::from_utf16_lossy(&utf16_units(line)[5..])).to_string())
        .collect();
    let data = js_trim(&data_parts.join("\n")).to_string();
    if data.is_empty() {
        return ParsedFrame::Skip;
    }
    if data == "[DONE]" {
        return ParsedFrame::Done;
    }
    let parsed: Value = match serde_json::from_str(&data) {
        Ok(parsed) => parsed,
        Err(e) => return ParsedFrame::Failure(MistralError::plain(jsc_json_parse_message(&e, &data))),
    };
    let Some(obj) = parsed.as_object() else {
        return ParsedFrame::Failure(MistralError::plain(MSG_INVALID_EVENT));
    };
    if !obj.get("choices").map(Value::is_array).unwrap_or(false) {
        return ParsedFrame::Failure(MistralError::plain(MSG_INVALID_EVENT));
    }
    ParsedFrame::Event(parsed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
}

struct ConsumeState {
    current_block: Option<(usize, BlockKind)>,
    tool_calls: Vec<(JsKey, usize, ToolCallArgumentsStream)>,
}

fn content_len(output: &Value) -> usize {
    output.get("content").and_then(Value::as_array).map(Vec::len).unwrap_or(0)
}

fn push_block(output: &mut Value, block: Value) -> usize {
    output
        .as_object_mut()
        .unwrap()
        .entry("content")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .unwrap()
        .push(block);
    content_len(output) - 1
}

fn finish_current_block(output: &Value, sched: &mut EventScheduler, state: &ConsumeState, tick: i64) {
    let Some((index, kind)) = state.current_block else { return };
    let blocks = output.get("content").and_then(Value::as_array);
    let content = blocks
        .and_then(|b| b.get(index))
        .and_then(|b| b.get(if kind == BlockKind::Text { "text" } else { "thinking" }))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => js_value_to_string(other),
        })
        .unwrap_or_default();
    sched.push(
        if kind == BlockKind::Text {
            SchedEv::TextEnd { content_index: index, content }
        } else {
            SchedEv::ThinkingEnd { content_index: index, content }
        },
        tick,
    );
}

fn open_or_extend_text_block(
    output: &mut Value,
    sched: &mut EventScheduler,
    state: &mut ConsumeState,
    tick: i64,
    text_delta: &str,
) {
    let needs_new = !matches!(state.current_block, Some((_, BlockKind::Text)));
    if needs_new {
        finish_current_block(output, sched, state, tick);
        let index = push_block(output, json!({ "type": "text", "text": "" }));
        state.current_block = Some((index, BlockKind::Text));
        sched.push(SchedEv::TextStart { content_index: index }, tick);
    }
    let (index, _) = state.current_block.unwrap();
    append_block_field(output, index, "text", text_delta);
    sched.push(SchedEv::TextDelta { content_index: index, delta: json!(text_delta) }, tick);
}

fn open_or_extend_thinking_block(
    output: &mut Value,
    sched: &mut EventScheduler,
    state: &mut ConsumeState,
    tick: i64,
    thinking_delta: &str,
) {
    let needs_new = !matches!(state.current_block, Some((_, BlockKind::Thinking)));
    if needs_new {
        finish_current_block(output, sched, state, tick);
        let index = push_block(output, json!({ "type": "thinking", "thinking": "" }));
        state.current_block = Some((index, BlockKind::Thinking));
        sched.push(SchedEv::ThinkingStart { content_index: index }, tick);
    }
    let (index, _) = state.current_block.unwrap();
    append_block_field(output, index, "thinking", thinking_delta);
    sched.push(
        SchedEv::ThinkingDelta { content_index: index, delta: thinking_delta.to_string() },
        tick,
    );
}

fn append_block_field(output: &mut Value, index: usize, key: &str, appendix: &str) {
    if let Some(block) = output
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|a| a.get_mut(index))
        .and_then(Value::as_object_mut)
    {
        let existing = match block.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(other) => js_value_to_string(other),
            None => String::new(),
        };
        block.insert(key.to_string(), Value::String(format!("{existing}{appendix}")));
    }
}

fn process_frame(
    chunk: &Value,
    output: &mut Value,
    sched: &mut EventScheduler,
    model: &Model,
    state: &mut ConsumeState,
    tick: i64,
    _clock_ms: f64,
) -> Result<(), MistralError> {
    let chunk_obj = chunk.as_object();
    {
        let current_truthy = output.get("responseId").map(js_truthy).unwrap_or(false);
        if !current_truthy {
            match chunk_obj.and_then(|c| c.get("id")) {
                Some(Value::Null) => {
                    if chunk_obj.is_some_and(|c| c.contains_key("id")) {
                        output
                            .as_object_mut()
                            .unwrap()
                            .insert("responseId".to_string(), Value::Null);
                    } else {
                        output.as_object_mut().unwrap().remove("responseId");
                    }
                }
                Some(id_value) => {
                    output
                        .as_object_mut()
                        .unwrap()
                        .insert("responseId".to_string(), id_value.clone());
                }
                None => {
                    output.as_object_mut().unwrap().remove("responseId");
                }
            }
        }
    }

    // ── if (chunk.usage) — truthy ──
    if chunk.get("usage").map(js_truthy).unwrap_or(false) {
        let usage = chunk.get("usage").unwrap().as_object().cloned().unwrap_or_default();
        // promptTokens = chunk.usage.prompt_tokens || 0 — RAW truthy (JsNum).
        let prompt_tokens = JsNum::from_truthy_or_zero(usage.get("prompt_tokens"));
        let cached_prompt_tokens = get_mistral_cached_prompt_tokens(&usage, prompt_tokens.to_number());
        let input = js_max_with_zero(js_sub(&prompt_tokens, &JsNum::Num(cached_prompt_tokens)).to_number());
        let output_tokens = JsNum::from_truthy_or_zero(usage.get("completion_tokens"));
        let cache_read = JsNum::Num(cached_prompt_tokens);
        let total_tokens = match usage.get("total_tokens") {
            Some(v) if js_truthy(v) => JsNum::from_value(v),
            _ => js_add(
                &js_add(&js_add(&JsNum::Num(input), &output_tokens), &cache_read),
                &JsNum::Num(0.0),
            ),
        };
        if let Some(usage_obj) = output
            .as_object_mut()
            .unwrap()
            .get_mut("usage")
            .and_then(Value::as_object_mut)
        {
            usage_obj.insert("input".to_string(), JsNum::Num(input).to_value());
            usage_obj.insert("output".to_string(), output_tokens.to_value());
            usage_obj.insert("cacheRead".to_string(), cache_read.to_value());
            usage_obj.insert("cacheWrite".to_string(), json!(0));
            usage_obj.insert("totalTokens".to_string(), total_tokens.to_value());
        }
        let cost = calculate_cost_from_tokens(
            &AnyModel::Chat(Box::new(model.clone())),
            &JsNum::Num(input),
            &output_tokens,
            &cache_read,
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

    let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|c| c.first()).cloned()
    else {
        return Ok(());
    };
    if !js_truthy(&choice) {
        return Ok(());
    }
    let choice_obj = choice.as_object();
    let finish_reason = choice_obj.and_then(|c| c.get("finish_reason")).cloned();
    if finish_reason.as_ref().map(js_truthy).unwrap_or(false) {
        let reason = finish_reason.as_ref().unwrap();
        let (stop_reason, error_message) = map_chat_stop_reason(reason);
        output
            .as_object_mut()
            .unwrap()
            .insert("rawStopReason".to_string(), reason.clone());
        output
            .as_object_mut()
            .unwrap()
            .insert("stopReason".to_string(), json!(stop_reason));
        if let Some(message) = error_message {
            output
                .as_object_mut()
                .unwrap()
                .insert("errorMessage".to_string(), json!(message));
        }
    }

    let delta = match choice_obj.and_then(|c| c.get("delta")) {
        None => return Err(MistralError::plain(MSG_DELTA_UNDEFINED)),
        Some(Value::Null) => return Err(MistralError::plain(MSG_DELTA_NULL)),
        Some(delta) => delta.clone(),
    };
    let delta_obj = delta.as_object();
    let content = delta_obj.and_then(|d| d.get("content"));
    let content_defined = match content {
        None | Some(Value::Null) => false,
        Some(_) => true,
    };
    if content_defined {
        let content_value = content.unwrap();
        // contentItems = typeof === "string" ? [content] : content
        let items: Vec<Value> = match content_value {
            Value::String(s) => vec![json!(s.as_str())],
            Value::Array(items) => items.clone(),
            other => return Err(MistralError::plain(msg_not_iterable(other))),
        };
        for item in &items {
            if let Value::String(text) = item {
                let text_delta = sanitize_surrogates(text);
                if text_delta.is_empty() {
                    continue;
                }
                open_or_extend_text_block(output, sched, state, tick, &text_delta);
                continue;
            }
            if item.is_null() {
                return Err(MistralError::plain(MSG_ITEM_NULL_TYPE));
            }
            let item_type = item.get("type").cloned().unwrap_or(Value::Null);
            if item_type == json!("thinking") {
                // (item.thinking ?? []).map(part => part.text ?? "")
                //   .filter(text => text.length > 0).join("")
                let thinking = item.get("thinking").filter(|v| !v.is_null());
                let joined = match thinking {
                    None => String::new(),
                    Some(Value::Array(parts)) => {
                        let mut texts: Vec<String> = Vec::new();
                        for part in parts {
                            if part.is_null() {
                                return Err(MistralError::plain(MSG_PART_NULL_TEXT));
                            }
                            let text = part.get("text").filter(|v| !v.is_null()).cloned();
                            let keep = match &text {
                                None => false,
                                Some(Value::String(s)) => !s.is_empty(),
                                Some(Value::Array(a)) => !a.is_empty(),
                                Some(_) => false,
                            };
                            if keep {
                                texts.push(match text.unwrap() {
                                    Value::String(s) => s,
                                    Value::Array(a) => a
                                        .iter()
                                        .map(|v| js_value_to_string(v))
                                        .collect::<Vec<_>>()
                                        .join(","),
                                    other => js_value_to_string(&other),
                                });
                            }
                        }
                        texts.join("")
                    }
                    Some(_) => return Err(MistralError::plain(MSG_THINKING_MAP)),
                };
                let thinking_delta = sanitize_surrogates(&joined);
                if thinking_delta.is_empty() {
                    continue;
                }
                open_or_extend_thinking_block(output, sched, state, tick, &thinking_delta);
                continue;
            }
            if item_type == json!("text") {
                let text_value = item.get("text").filter(|v| !v.is_null()).cloned();
                let text_delta = match text_value {
                    None => String::new(),
                    Some(Value::String(s)) => sanitize_surrogates(&s),
                    Some(_) => return Err(MistralError::plain(MSG_SANITIZE_REPLACE)),
                };
                if text_delta.is_empty() {
                    continue;
                }
                open_or_extend_text_block(output, sched, state, tick, &text_delta);
            }
        }
    }

    // ── toolCalls = delta.tool_calls || [] ──
    let tool_calls_value = delta_obj.and_then(|d| d.get("tool_calls")).cloned();
    let tool_call_items: Vec<Value> = match tool_calls_value {
        None => Vec::new(),
        Some(ref v) if !js_truthy(v) => Vec::new(),
        Some(Value::String(_)) => {
            if state.current_block.is_some() {
                finish_current_block(output, sched, state, tick);
                state.current_block = None;
            }
            return Err(MistralError::plain(MSG_TOOLCALL_FN_NAME));
        }
        Some(Value::Array(items)) => items.clone(),
        Some(other) => return Err(MistralError::plain(msg_not_iterable(&other))),
    };
    for tool_call in &tool_call_items {
        if state.current_block.is_some() {
            finish_current_block(output, sched, state, tick);
            state.current_block = None;
        }
        let tool_call_obj = match tool_call {
            Value::Object(obj) => obj.clone(),
            Value::Null => return Err(MistralError::plain(MSG_TOOLCALL_NULL_ID)),
            // primitive → property access = undefined (id falsy → derive)
            // → key ok → toolCall.function.name → TypeError.
            _ => return Err(MistralError::plain(MSG_TOOLCALL_FN_NAME)),
        };
        let id_value = tool_call_obj.get("id").cloned();
        let call_id = match &id_value {
            Some(id) if js_truthy(id) && id.as_str() != Some("null") => id.clone(),
            _ => {
                // deriveMistralToolCallId(`toolcall:${toolCall.index ?? 0}`, 0)
                let index_display = match tool_call_obj.get("index").filter(|v| !v.is_null()) {
                    Some(index) => js_value_to_string(index),
                    None => "0".to_string(),
                };
                json!(derive_mistral_tool_call_id(&format!("toolcall:{index_display}"), 0))
            }
        };
        let key = match tool_call_obj.get("index").filter(|v| !v.is_null()) {
            Some(Value::Number(n)) => JsKey::from_number(n.as_f64().unwrap_or(f64::NAN)),
            Some(index) => JsKey::Str(js_value_to_string(index)),
            None => JsKey::Str(js_value_to_string(&call_id)),
        };
        let open_position = state.tool_calls.iter().position(|(k, _, _)| *k == key);
        let open_index = match open_position {
            Some(position) => state.tool_calls[position].1,
            None => {
                let name = match tool_call_obj
                    .get("function")
                    .filter(|f| !f.is_null())
                    .and_then(|f| f.get("name"))
                {
                    Some(name) => name.clone(),
                    None => return Err(MistralError::plain(MSG_TOOLCALL_FN_NAME)),
                };
                let mut block = Map::new();
                block.insert("type".to_string(), json!("toolCall"));
                block.insert("id".to_string(), call_id.clone());
                if !name.is_null() {
                    block.insert("name".to_string(), name);
                }
                block.insert("arguments".to_string(), json!({}));
                let index = push_block(output, Value::Object(block));
                state.tool_calls.push((key.clone(), index, ToolCallArgumentsStream::new()));
                sched.push(SchedEv::ToolcallStart { content_index: index }, tick);
                index
            }
        };
        // argsDelta = typeof arguments === "string" ? s :
        //   JSON.stringify(arguments || {}) — null/0/false → "{}";
        // [] → "[]"; 5 → "5".
        let args_delta = match tool_call_obj.get("function").filter(|f| !f.is_null()).and_then(|f| f.get("arguments")) {
            Some(Value::String(s)) => s.clone(),
            Some(args) if js_truthy(args) => crate::utf16_json::js_json_stringify_utf16(args),
            _ => "{}".to_string(),
        };
        let position = state.tool_calls.iter().position(|(k, _, _)| *k == key).unwrap();
        let snapshot = state.tool_calls[position].2.append(&args_delta);
        if let Some(block) = output
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|a| a.get_mut(open_index))
            .and_then(Value::as_object_mut)
        {
            block.insert("arguments".to_string(), snapshot);
        }
        sched.push(
            SchedEv::ToolcallDelta { content_index: open_index, delta: json!(args_delta.as_str()) },
            tick,
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct MistralStreamResult {
    pub events: Vec<Value>,
}

/// `createOutput` (mistral-conversations.ts:215-233).
fn create_output(model: &Model, clock_ms: f64) -> Value {
    json!({
        "role": "assistant",
        "content": [],
        "api": model.api,
        "provider": model.provider,
        "model": model.id,
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
        },
        "stopReason": "pending",
        "timestamp": clock_ms,
    })
}

fn request_mistral_stream(
    model: &Model,
    payload: &Map<String, Value>,
    api_key: &str,
    options: Option<&Map<String, Value>>,
    transport: &dyn MistralHttp,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Result<MistralFetchResponse, TimedFailure> {
    let sync_fail = |error: MistralError| TimedFailure { error, tick: SYNC_TRANSPORT_ERR_TICK };
    if options.and_then(|o| o.get("fetch")).map(js_truthy).unwrap_or(false) {
        let value = options.and_then(|o| o.get("fetch")).unwrap();
        return Err(sync_fail(MistralError::plain(format!(
            "{} (got {})",
            MSG_FETCH_NON_FN,
            js_value_to_string(value)
        ))));
    }
    let mut base = parse_url(&model.base_url).map_err(sync_fail)?;
    let trimmed = base.path.trim_end_matches('/');
    base.set_pathname(&format!("{trimmed}/"));
    let url = base.resolve_relative("v1/chat/completions").map_err(sync_fail)?;
    let headers =
        build_mistral_headers(model, api_key, options, identity, runtime).map_err(sync_fail)?;
    let body = crate::utf16_json::js_json_stringify_utf16(&Value::Object(to_mistral_wire_payload(payload)));
    let init = MistralFetchInit {
        url: url.serialize(),
        method: "POST".to_string(),
        headers: headers.entries_sorted(),
        body,
    };
    match transport.fetch(&init) {
        Ok(response) => {
            if !(200..300).contains(&response.status) {
                // throw new MistralHttpError(status, body, statusText) —
                // message = statusText || `Request failed with status N`.
                let message = if response.status_text.is_empty() {
                    format!("Request failed with status {}", response.status)
                } else {
                    response.status_text.clone()
                };
                return Err(TimedFailure {
                    error: MistralError::Http {
                        status_code: response.status as f64,
                        body: response.body.clone(),
                        message,
                    },
                    tick: NONOK_ERR_TICK,
                });
            }
            Ok(response)
        }
        Err(error) => Err(TimedFailure {
            error: MistralError::plain(error.message),
            tick: STUB_ERR_TICK,
        }),
    }
}

pub fn stream(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn MistralHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> MistralStreamResult {
    let options_map = options.and_then(Value::as_object);
    let mut event_stream = AssistantMessageEventStream::new(clock_ms, 0.0);
    let mut sched = EventScheduler::new();
    sched.schedule_generator(INITIAL_TICK);

    let supports_mid_convo = model
        .compat
        .as_ref()
        .and_then(|c| c.get("supportsMidConvoSystemMessages"))
        .map(js_truthy)
        .unwrap_or(false);
    let normalized = resolve_transcript(context_messages, supports_mid_convo);

    let mut output = create_output(model, clock_ms);
    let mut state = ConsumeState { current_block: None, tool_calls: Vec::new() };

    let mut run_inner = || -> Result<(), TimedFailure> {
        let get = |key: &str| options_map.and_then(|o| o.get(key));

        let api_key_value = get("apiKey").cloned().unwrap_or(Value::Null);
        if !js_truthy(&api_key_value) {
            return Err(TimedFailure {
                error: MistralError::plain(format!("No API key for provider: {}", model.provider)),
                tick: CONSTRUCTION_ERR_TICK,
            });
        }
        let api_key = js_value_to_string(&api_key_value);
        let identity = get("identity").and_then(crate::identity::identity_from_value);
        let normalizer = create_mistral_tool_call_id_normalizer();
        let transformed = transform_messages(
            &normalized,
            &model.provider,
            &model.api,
            &model.id,
            model
                .input
                .iter()
                .any(|m| matches!(m, crate::types::ModelInputModality::Image)),
            normalizer,
            clock_ms,
        );
        let payload = build_chat_payload(model, &normalized, &transformed, options_map)
            .map_err(|error| TimedFailure { error, tick: CONSTRUCTION_ERR_TICK })?;

        let response = request_mistral_stream(
            model,
            &payload,
            &api_key,
            options_map,
            transport,
            identity.as_ref(),
            runtime,
        )?;

        sched.advance(START_TICK, &output, &mut event_stream);
        sched.push(SchedEv::Start, START_TICK);

        // ── consumeChatStream: frame per tick (parse LAZY) ──
        let (frames, trailing) = scan_frames(&response.body);
        let mut f_last: Option<i64> = None;
        let mut next_data_tick = FRAME_BASE_TICK;
        let mut terminated_by_done = false;
        for frame in &frames {
            match parse_mistral_event(frame) {
                ParsedFrame::Skip => continue,
                ParsedFrame::Done => {
                    terminated_by_done = true;
                    break;
                }
                ParsedFrame::Failure(error) => {
                    let tick = f_last.map_or(FRAME_BASE_TICK, |f| f + FRAME_STRIDE);
                    return Err(TimedFailure { error, tick });
                }
                ParsedFrame::Event(event) => {
                    let tick = next_data_tick;
                    next_data_tick = tick + FRAME_STRIDE;
                    f_last = Some(tick);
                    sched.advance(tick, &output, &mut event_stream);
                    process_frame(&event, &mut output, &mut sched, model, &mut state, tick, clock_ms)
                        .map_err(|error| TimedFailure { error, tick: tick + PROCESSING_THROW_EXTRA })?;
                }
            }
        }

        let tail_tick: i64 = if terminated_by_done {
            f_last.map_or(DONE_NO_FRAMES_TICK, |f| f + DONE_RETURN_EXTRA)
        } else {
            match &trailing {
                None => f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + EOF_RETURN_EXTRA),
                Some(rest) if js_trim(rest).is_empty() => {
                    f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + EOF_RETURN_EXTRA)
                }
                Some(rest) => match parse_mistral_event(rest) {
                    ParsedFrame::Done | ParsedFrame::Skip => {
                        f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + EOF_RETURN_EXTRA)
                    }
                    ParsedFrame::Failure(error) => {
                        let tick = f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + TRAILING_THROW_EXTRA);
                        return Err(TimedFailure { error, tick });
                    }
                    ParsedFrame::Event(event) => {
                        let event_tick =
                            f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + TRAILING_DATA_EVENT_EXTRA);
                        sched.advance(event_tick, &output, &mut event_stream);
                        process_frame(&event, &mut output, &mut sched, model, &mut state, event_tick, clock_ms)
                            .map_err(|error| TimedFailure { error, tick: event_tick + PROCESSING_THROW_EXTRA })?;
                        f_last.map_or(EOF_NO_FRAMES_TICK, |f| f + TRAILING_DATA_RETURN_EXTRA)
                    }
                },
            }
        };

        sched.advance(tail_tick, &output, &mut event_stream);
        finish_current_block(&output, &mut sched, &state, tail_tick);
        for (_, index, stream_args) in &state.tool_calls {
            let finished = stream_args.finish();
            if let Some(block) = output
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .and_then(|a| a.get_mut(*index))
                .and_then(Value::as_object_mut)
            {
                if let Some(obj) = finished.as_object() {
                    for (key, value) in obj {
                        block.insert(key.clone(), value.clone());
                    }
                }
            }
            sched.push(SchedEv::ToolcallEnd { content_index: *index }, tail_tick);
        }
        let stop_reason = output.get("stopReason").and_then(Value::as_str).unwrap_or("pending");
        if stop_reason == "pending" {
            return Err(TimedFailure {
                error: MistralError::plain(MSG_PENDING),
                tick: tail_tick + 1,
            });
        }
        if stop_reason == "aborted" || stop_reason == "error" {
            // throw new Error(output.errorMessage || "An unknown error
            // occurred") — truthy check.
            let message = match output.get("errorMessage") {
                Some(m) if js_truthy(m) => js_value_to_string(m),
                _ => MSG_UNKNOWN_TAIL.to_string(),
            };
            return Err(TimedFailure {
                error: MistralError::plain(message),
                tick: tail_tick + 1,
            });
        }
        sched.advance(tail_tick + 1, &output, &mut event_stream);
        sched.push(
            SchedEv::Done { reason: stop_reason.to_string() },
            tail_tick + 1,
        );
        Ok(())
    };

    match run_inner() {
        Ok(()) => {}
        Err(failure) => {
            sched.advance(failure.tick, &output, &mut event_stream);
            output
                .as_object_mut()
                .unwrap()
                .insert("stopReason".to_string(), json!("error"));
            output
                .as_object_mut()
                .unwrap()
                .insert("errorMessage".to_string(), json!(failure.error.format()));
            sched.push(
                SchedEv::Error { reason: "error".to_string() },
                failure.tick,
            );
        }
    }
    sched.finish(&output, &mut event_stream);
    event_stream.end(None);
    MistralStreamResult { events: event_stream.drain() }
}

pub fn stream_simple(
    model: &Model,
    context_messages: &[Message],
    options: Option<&Value>,
    transport: &dyn MistralHttp,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<MistralStreamResult, String> {
    let get = |key: &str| options.and_then(Value::as_object).and_then(|o| o.get(key));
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

    // clampedReasoning = options?.reasoning ? clampThinkingLevel(...) :
    //   undefined — indexOf STRICT: non-string → -1 → fallback [0] ?? "off".
    let reasoning_raw = get("reasoning").filter(|v| js_truthy(v));
    let clamped: Option<ModelThinkingLevel> = reasoning_raw.map(|value| {
        let level = match value {
            Value::String(s) => ModelThinkingLevel::from_name(s),
            _ => None, // indexOf non-string → -1
        };
        match level {
            Some(level) => crate::models::clamp_thinking_level(model, level),
            None => {
                let supported = crate::models::get_supported_thinking_levels(model);
                supported.first().copied().unwrap_or(ModelThinkingLevel::Off)
            }
        }
    });
    // reasoning = clamped === "off" ? undefined : clamped.
    let reasoning = clamped.filter(|level| *level != ModelThinkingLevel::Off);
    // effortMap = model.reasoning ? model.thinkingLevelMap : undefined.
    let effort_map = if model.reasoning { model.thinking_level_map.as_ref() } else { None };
    // reasoningEffort = effortMap ? (reasoning ? (effortMap[reasoning] ??
    //   "high") : (effortMap.off ?? undefined)) : undefined.
    let reasoning_effort: Option<Value> = effort_map.map(|map| {
        match &reasoning {
            Some(level) => {
                let name = level.as_str();
                map.get(name).filter(|v| !v.is_null()).cloned().unwrap_or(json!("high"))
            }
            None => map.get("off").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
        }
    });

    if model.reasoning && effort_map.is_none() && reasoning.is_some() {
        base.insert("promptMode".to_string(), json!("reasoning"));
    }
    if let Some(effort) = reasoning_effort {
        if !effort.is_null() {
            base.insert("reasoningEffort".to_string(), effort);
        }
    }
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

    #[test]
    fn remap_order_tool_message() {
        let mut payload = Map::new();
        payload.insert("model".to_string(), json!("m"));
        payload.insert("stream".to_string(), json!(true));
        payload.insert("maxTokens".to_string(), json!(5));
        let mut message = Map::new();
        message.insert("role".to_string(), json!("tool"));
        message.insert("toolCallId".to_string(), json!("c1"));
        message.insert("name".to_string(), json!("read"));
        message.insert("content".to_string(), json!([]));
        payload.insert("messages".to_string(), json!([Value::Object(message)]));
        let wire = to_mistral_wire_payload(&payload);
        let keys: Vec<String> = wire.keys().cloned().collect();
        assert_eq!(keys, vec!["model", "stream", "messages", "max_tokens"]);
        let tool = &wire["messages"][0];
        let tool_keys: Vec<String> = tool.as_object().unwrap().keys().cloned().collect();
        assert_eq!(tool_keys, vec!["role", "name", "content", "tool_call_id"]);
    }

    #[test]
    fn derive_tool_call_id() {
        assert_eq!(derive_mistral_tool_call_id("abcdefghi", 0), "abcdefghi");
        let derived = derive_mistral_tool_call_id("abcdefghij", 0);
        assert_ne!(derived, "abcdefghij");
        assert!(utf16_units(&derived).len() <= MISTRAL_TOOL_CALL_ID_LENGTH);
        let derived2 = derive_mistral_tool_call_id("ab🎯cd//ef", 0);
        assert!(derived2.is_ascii() || derived2.chars().all(|c| c.is_ascii_alphanumeric()));
        // attempt > 0 → seed "seed:attempt".
        let a1 = derive_mistral_tool_call_id("x y z", 1);
        let a2 = derive_mistral_tool_call_id("x y z", 2);
        assert_ne!(a1, a2);
    }

    #[test]
    fn normalizer_collision_retry() {
        let normalize = create_mistral_tool_call_id_normalizer();
        let first = match &normalize {
            crate::transform_messages::NormalizeToolCallId::Fn(f) => f.clone(),
            _ => panic!("Fn"),
        };
        let x1 = first("call_x");
        let x2 = first("call_x");
        assert_eq!(x1, x2);
        let y = first("call_y");
        assert!(!y.is_empty());
    }

    #[test]
    fn boundary_variants_leftmost_first() {
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\r\n\r\nb")), Some((1, 4)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\r\n\rb")), Some((1, 3)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\r\n\nb")), Some((1, 3)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\r\r\nb")), Some((1, 3)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\n\r\nb")), Some((1, 3)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\r\rb")), Some((1, 2)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\n\rb")), Some((1, 2)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("a\n\nb")), Some((1, 2)));
        assert_eq!(find_mistral_event_boundary(&utf16_units("plain")), None);
    }

    #[test]
    fn parse_event_matrix() {
        assert!(matches!(parse_mistral_event(""), ParsedFrame::Skip));
        assert!(matches!(parse_mistral_event("event: x\nid: 1"), ParsedFrame::Skip));
        // [DONE].
        assert!(matches!(parse_mistral_event("data: [DONE]"), ParsedFrame::Done));
        assert!(matches!(parse_mistral_event("data:  [DONE]  "), ParsedFrame::Done));
        match parse_mistral_event("data:  {\"choices\":[]}   ") {
            ParsedFrame::Event(v) => assert!(v.get("choices").unwrap().is_array()),
            _ => panic!("event"),
        }
        match parse_mistral_event("data: 5") {
            ParsedFrame::Failure(e) => assert_eq!(e.format(), MSG_INVALID_EVENT),
            _ => panic!("failure"),
        }
        match parse_mistral_event("data: {\"choices\":{}}") {
            ParsedFrame::Failure(e) => assert_eq!(e.format(), MSG_INVALID_EVENT),
            _ => panic!("failure"),
        }
        match parse_mistral_event("data: [1,2") {
            ParsedFrame::Failure(e) => {
                assert_eq!(e.format(), "JSON Parse error: Expected ']'")
            }
            _ => panic!("failure"),
        }
    }

    // ── mapChatStopReason + mapToolChoice + cache tokens ────────────────────

    #[test]
    fn stop_reason_matrix() {
        assert_eq!(map_chat_stop_reason(&Value::Null), ("stop".into(), None));
        assert_eq!(map_chat_stop_reason(&json!("stop")), ("stop".into(), None));
        assert_eq!(map_chat_stop_reason(&json!("length")), ("length".into(), None));
        assert_eq!(map_chat_stop_reason(&json!("model_length")), ("length".into(), None));
        assert_eq!(map_chat_stop_reason(&json!("tool_calls")), ("toolUse".into(), None));
        assert_eq!(
            map_chat_stop_reason(&json!("error")),
            ("error".into(), Some("Provider stopped with: error (server error)".into()))
        );
        assert_eq!(
            map_chat_stop_reason(&json!("weird")),
            ("error".into(), Some("Provider stopped with: weird".into()))
        );
        // non-string → ToString template raw.
        assert_eq!(
            map_chat_stop_reason(&json!(5)),
            ("error".into(), Some("Provider stopped with: 5".into()))
        );
    }

    #[test]
    fn tool_choice_matrix() {
        assert_eq!(map_tool_choice(&json!("auto")).unwrap(), json!("auto"));
        assert_eq!(map_tool_choice(&json!("required")).unwrap(), json!("required"));
        assert_eq!(
            map_tool_choice(&json!({"type": "function", "function": {"name": "f"}})).unwrap(),
            json!({"type": "function", "function": {"name": "f"}})
        );
        assert_eq!(
            map_tool_choice(&json!({"function": {"name": 5}})).unwrap(),
            json!({"type": "function", "function": {"name": 5}})
        );
        for bad in [
            json!({"function": null}),
            json!({}),
            json!("banana"),
            json!(5),
            json!(true),
        ] {
            assert_eq!(map_tool_choice(&bad).unwrap_err().format(), MSG_TOOLCHOICE_FN_NAME);
        }
    }

    #[test]
    fn cached_prompt_tokens_gates() {
        let usage_num = || json!({"prompt_tokens": 10}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage_num(), 10.0), 0.0);
        // numCachedTokens number finite → clamp min(prompt, max(0, cached)).
        let usage = json!({"numCachedTokens": 6}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 6.0);
        let usage = json!({"numCachedTokens": 99}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 10.0);
        let usage = json!({"numCachedTokens": -5}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 0.0);
        let usage = json!({"numCachedTokens": "3"}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 0.0);
        // Infinity → non-finite → 0.
        let usage = json!({"num_cached_tokens": f64::INFINITY}).as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 0.0);
        let usage = json!({"numCachedTokens": 2}).as_object().unwrap().clone();
        assert!(get_mistral_cached_prompt_tokens(&usage, f64::NAN).is_nan());
        let usage = json!({"promptTokensDetails": {"cachedTokens": 4}, "numCachedTokens": 8})
            .as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 4.0);
        let usage = json!({"promptTokensDetails": null, "numCachedTokens": 3})
            .as_object().unwrap().clone();
        assert_eq!(get_mistral_cached_prompt_tokens(&usage, 10.0), 3.0);
    }

    // ── formatMistralError + URL ────────────────────────────────────────────

    #[test]
    fn format_error_http() {
        let e = MistralError::Http {
            status_code: 429.0,
            body: "  rate limited  ".to_string(),
            message: "ignored".to_string(),
        };
        assert_eq!(e.format(), "Mistral API error (429): rate limited");
        let e = MistralError::Http {
            status_code: 500.0,
            body: "  \n  ".to_string(),
            message: "boom".to_string(),
        };
        assert_eq!(e.format(), "Mistral API error (500): boom");
        let e = MistralError::Http {
            status_code: 503.0,
            body: "x".repeat(4200) + "TAIL",
            message: "m".to_string(),
        };
        let formatted = e.format();
        assert!(formatted.starts_with("Mistral API error (503): "));
        assert!(formatted.contains("... [truncated 204 chars]"));
        assert!(!formatted.contains("TAIL"));
    }

    #[test]
    fn url_parse_resolve() {
        // baseUrl + strip trailing slashes + resolve relative.
        let mut base = parse_url("https://api.mistral.ai/v1").unwrap();
        base.set_pathname(format!("{}/", base.path.trim_end_matches('/')).as_str());
        let url = base.resolve_relative("v1/chat/completions").unwrap();
        assert_eq!(url.serialize(), "https://api.mistral.ai/v1/v1/chat/completions");
        let base = parse_url("https://u:p@X.com:8443/v1//?q=1#f").unwrap();
        assert_eq!(base.host, "x.com");
        assert_eq!(base.query.as_deref(), Some("q=1"));
        let mut base = base;
        base.set_pathname("/v1/");
        let url = base.resolve_relative("v1/chat/completions").unwrap();
        assert_eq!(url.serialize(), "https://u:p@x.com:8443/v1/v1/chat/completions");
        let base = parse_url("https://x:443/y").unwrap();
        assert_eq!(base.serialize(), "https://x/y");
        assert_eq!(
            parse_url("not a url").unwrap_err().format(),
            "\"not a url\" cannot be parsed as a URL."
        );
        assert!(parse_url("").is_err());
        assert!(parse_url("opaque:x/y").is_err());
    }

    struct ScriptedTransport {
        steps: std::sync::Mutex<std::collections::VecDeque<Value>>,
        pub calls: std::sync::Mutex<Vec<Value>>,
    }
    impl ScriptedTransport {
        fn new(script: Value) -> Self {
            ScriptedTransport {
                steps: std::sync::Mutex::new(
                    script.as_array().cloned().unwrap_or_default().into(),
                ),
                calls: std::sync::Mutex::new(Vec::new()),
            }
        }
    }
    impl MistralHttp for ScriptedTransport {
        fn fetch(&self, init: &MistralFetchInit) -> Result<MistralFetchResponse, MistralFetchError> {
            self.calls.lock().unwrap().push(json!({
                "url": init.url, "method": init.method,
                "headers": init.headers, "body": init.body,
            }));
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| MistralFetchError { message: "script exhausted".to_string() })?;
            if let Some(error) = step.get("error").filter(|e| !e.is_null()) {
                return Err(MistralFetchError {
                    message: error.as_str().unwrap_or_default().to_string(),
                });
            }
            Ok(MistralFetchResponse {
                status: step.get("status").and_then(Value::as_u64).unwrap_or(200) as u16,
                status_text: step.get("statusText").and_then(Value::as_str).unwrap_or("").to_string(),
                body: step.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
            })
        }
    }

    fn mistral_model() -> Model {
        serde_json::from_value(json!({
            "id": "mistral-large-latest", "name": "M", "api": "mistral-conversations",
            "provider": "mistral", "baseUrl": "https://api.mistral.ai/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500
        }))
        .unwrap()
    }

    fn run_stream(script: Value, options: Value) -> (Vec<Value>, Vec<Value>) {
        let model = mistral_model();
        let transport = ScriptedTransport::new(script);
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"role": "user", "content": "hi", "timestamp": 1}
        ]))
        .unwrap();
        let result = crate::mistral_conversations::stream(
            &model,
            &messages,
            Some(&options),
            &transport,
            1_793_100_000_000.0,
            &RuntimeInfo::default(),
        );
        let calls = transport.calls.lock().unwrap().clone();
        (result.events, calls)
    }

    #[test]
    fn stream_nokey_error_construction() {
        let (events, calls) = run_stream(json!([]), json!({}));
        assert_eq!(calls.len(), 0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "error");
        assert_eq!(
            events[0]["error"]["errorMessage"],
            "No API key for provider: mistral"
        );
        assert_eq!(events[0]["error"]["stopReason"], "error");
    }

    #[test]
    fn stream_text_frames_schedule() {
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\n",
            json!({"id": "evt-1", "choices": [{"delta": {"content": "a"}}]}),
            json!({"id": "evt-1", "choices": [{"delta": {"content": "b"}}]}),
            json!({"id": "evt-1", "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15},
                   "choices": [{"finish_reason": "stop", "delta": {}}]}),
        );
        let (events, calls) = run_stream(json!([{"status": 200, "body": body}]), json!({"apiKey": "k"}));
        let types: Vec<&str> = events.iter().filter_map(|e| e.get("type").and_then(Value::as_str)).collect();
        assert_eq!(types, ["start", "text_start", "text_delta", "text_delta", "text_end", "done"]);
        assert_eq!(events[1]["partial"]["content"][0]["text"], "a");
        assert_eq!(events[2]["partial"]["content"][0]["text"], "ab");
        assert!(events[0]["partial"].get("responseId").is_none());
        assert_eq!(events[1]["partial"]["responseId"], "evt-1");
        // usage.
        assert_eq!(events[5]["message"]["usage"]["input"].as_f64(), Some(10.0));
        assert_eq!(events[5]["message"]["usage"]["output"].as_f64(), Some(5.0));
        assert_eq!(events[5]["message"]["usage"]["totalTokens"].as_f64(), Some(15.0));
        assert_eq!(events[5]["message"]["stopReason"], "stop");
        assert_eq!(calls[0]["url"], "https://api.mistral.ai/v1/v1/chat/completions");
        let headers = calls[0]["headers"].as_array().unwrap();
        let names: Vec<&str> = headers.iter().map(|h| h[0].as_str().unwrap()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert!(names.contains(&"authorization"));
    }

    #[test]
    fn stream_done_early_pending_throw() {
        let body = format!(
            "data: {}\n\ndata: [DONE]\n\ndata: {}\n\n",
            json!({"id": "e1", "choices": [{"delta": {"content": "a"}}]}),
            json!({"id": "e1", "choices": [{"finish_reason": "stop", "delta": {}}]}),
        );
        let (events, _) = run_stream(json!([{"status": 200, "body": body}]), json!({"apiKey": "k"}));
        let types: Vec<&str> = events.iter().filter_map(|e| e.get("type").and_then(Value::as_str)).collect();
        assert_eq!(types, ["start", "text_start", "text_delta", "text_end", "error"]);
        assert_eq!(events[4]["error"]["errorMessage"], MSG_PENDING);
    }

    #[test]
    fn stream_non_ok_http_error() {
        let (events, _) = run_stream(
            json!([{"status": 429, "statusText": "Too Many Requests", "body": "{\"message\":\"rate\"}"}]),
            json!({"apiKey": "k"}),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0]["error"]["errorMessage"],
            "Mistral API error (429): {\"message\":\"rate\"}"
        );
    }

    #[test]
    fn stream_stub_throw() {
        let (events, _) = run_stream(json!([{"error": "quota exceeded"}]), json!({"apiKey": "k"}));
        assert_eq!(events[0]["error"]["errorMessage"], "quota exceeded");
    }

    #[test]
    fn stream_toolchoice_invalid_construction() {
        let (events, calls) = run_stream(json!([]), json!({"apiKey": "k", "toolChoice": "banana"}));
        assert_eq!(calls.len(), 0);
        assert_eq!(events[0]["error"]["errorMessage"], MSG_TOOLCHOICE_FN_NAME);
    }

    #[test]
    fn stream_fetch_non_function() {
        let (events, _) = run_stream(json!([]), json!({"apiKey": "k", "fetch": 5}));
        let message = events[0]["error"]["errorMessage"].as_str().unwrap();
        assert_eq!(message, "fetch is not a function (got 5)");
    }

    #[test]
    fn stream_header_bytestring_invalid() {
        let (events, _) = run_stream(
            json!([]),
            json!({"apiKey": "k", "sessionId": "\u{0100}bad"}),
        );
        assert_eq!(
            events[0]["error"]["errorMessage"],
            "Header 'x-affinity' has invalid value: '\u{0100}bad'"
        );
    }

    #[test]
    fn stream_prompt_caching_headers() {
        let (_, calls) = run_stream(
            json!([{"status": 200, "body": ""}]),
            json!({"apiKey": "k", "sessionId": "sess-1"}),
        );
        let headers = calls[0]["headers"].as_array().unwrap();
        assert!(headers.contains(&json!(["x-affinity", "sess-1"])));
        let (_, calls) = run_stream(
            json!([{"status": 200, "body": ""}]),
            json!({"apiKey": "k", "sessionId": "sess-1", "headers": {"X-Affinity": "explicit"}}),
        );
        let headers = calls[0]["headers"].as_array().unwrap();
        assert!(headers.contains(&json!(["x-affinity", "explicit"])));
        let (_, calls) = run_stream(
            json!([{"status": 200, "body": ""}]),
            json!({"apiKey": "k", "sessionId": "sess-1", "cacheRetention": "none",
                   "headers": {"X-Custom": "c"}}),
        );
        let headers = calls[0]["headers"].as_array().unwrap();
        assert!(!headers.iter().any(|h| h[0] == "x-affinity"));
        assert!(headers.contains(&json!(["x-custom", "c"])));
    }

    #[test]
    fn stream_usage_coercion() {
        let body = format!(
            "data: {}\n\n",
            json!({"id": "e1", "usage": {"prompt_tokens": "5", "completion_tokens": "3",
                   "total_tokens": 0, "num_cached_tokens": 2},
                   "choices": [{"finish_reason": "stop", "delta": {}}]}),
        );
        let (events, _) = run_stream(json!([{"status": 200, "body": body}]), json!({"apiKey": "k"}));
        let usage = &events[1]["message"]["usage"];
        assert_eq!(usage["input"].as_f64(), Some(3.0));
        assert_eq!(usage["output"], "3"); // RAW string
        assert_eq!(usage["cacheRead"].as_f64(), Some(2.0));
        assert_eq!(usage["totalTokens"], "3320");

        let body = format!(
            "data: {}\n\n",
            json!({"id": "e1", "usage": {"prompt_tokens": "abc", "completion_tokens": null},
                   "choices": [{"finish_reason": "stop", "delta": {}}]}),
        );
        let (events, _) = run_stream(json!([{"status": 200, "body": body}]), json!({"apiKey": "k"}));
        let usage = &events[1]["message"]["usage"];
        assert_eq!(usage["input"], Value::Null); // NaN → null
        assert_eq!(usage["cacheRead"], Value::Null);
        assert_eq!(usage["totalTokens"], Value::Null);
        assert_eq!(usage["cost"]["total"], Value::Null);
    }

    #[test]
    fn stream_tool_calls_keys() {
        let body = format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"id": "e1", "choices": [{"delta": {"tool_calls": [
                {"id": "null", "index": 0, "function": {"name": "f", "arguments": "{}"}},
                {"id": "null", "index": "0", "function": {"name": "g", "arguments": "{}"}},
            ]}}]}),
            json!({"id": "e1", "choices": [{"finish_reason": "tool_calls", "delta": {}}]}),
        );
        let (events, _) = run_stream(json!([{"status": 200, "body": body}]), json!({"apiKey": "k"}));
        let calls: Vec<&Value> = events
            .iter()
            .filter(|e| e["type"] == "toolcall_start")
            .collect();
        assert_eq!(calls.len(), 2);
        let id0 = events
            .iter()
            .find(|e| e["type"] == "toolcall_end")
            .unwrap()["toolCall"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(utf16_units(&id0).len(), 9);
    }

    #[test]
    fn stream_simple_sync_paths() {
        let model = mistral_model();
        let transport = ScriptedTransport::new(json!([{"status": 200, "body": ""}]));
        let messages: Vec<Message> =
            serde_json::from_value(json!([{"role": "user", "content": "hi", "timestamp": 1}])).unwrap();
        let error = crate::mistral_conversations::stream_simple(
            &model, &messages, Some(&json!({})), &transport, 0.0, &RuntimeInfo::default(),
        )
        .unwrap_err();
        assert_eq!(error, "No API key for provider: mistral");
        assert!(transport.calls.lock().unwrap().is_empty());

        let transport = ScriptedTransport::new(json!([{"status": 200, "body": ""}]));
        crate::mistral_conversations::stream_simple(
            &model, &messages, Some(&json!({"apiKey": "k", "reasoning": "medium"})),
            &transport, 1_793_100_000_000.0, &RuntimeInfo::default(),
        )
        .unwrap();
        let calls = transport.calls.lock().unwrap();
        let body: Value = serde_json::from_str(calls[0]["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["prompt_mode"], "reasoning");
        assert!(body.get("reasoning_effort").is_none());
        let transport = ScriptedTransport::new(json!([{"status": 200, "body": ""}]));
        crate::mistral_conversations::stream_simple(
            &model, &messages, Some(&json!({"apiKey": "k", "reasoning": "off"})),
            &transport, 1_793_100_000_000.0, &RuntimeInfo::default(),
        )
        .unwrap();
        let calls = transport.calls.lock().unwrap();
        let body: Value = serde_json::from_str(calls[0]["body"].as_str().unwrap()).unwrap();
        assert!(body.get("prompt_mode").is_none());
    }

    #[test]
    fn stream_simple_effort_map() {
        let model: Model = serde_json::from_value(json!({
            "id": "mistral-large-latest", "name": "M", "api": "mistral-conversations",
            "provider": "mistral", "baseUrl": "https://api.mistral.ai/v1",
            "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 500,
            "thinkingLevelMap": {"minimal": "none", "low": "low", "medium": "medium",
                                  "high": "high", "off": null}
        }))
        .unwrap();
        let transport = ScriptedTransport::new(json!([{"status": 200, "body": ""}]));
        let messages: Vec<Message> =
            serde_json::from_value(json!([{"role": "user", "content": "hi", "timestamp": 1}])).unwrap();
        crate::mistral_conversations::stream_simple(
            &model,
            &messages,
            Some(&json!({"apiKey": "k", "reasoning": "high"})),
            &transport,
            1_793_100_000_000.0,
            &RuntimeInfo::default(),
        )
        .unwrap();
        let calls = transport.calls.lock().unwrap();
        let body: Value = serde_json::from_str(calls[0]["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("prompt_mode").is_none());
    }
}
