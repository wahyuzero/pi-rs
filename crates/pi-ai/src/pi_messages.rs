use serde_json::{Map, Value};

use crate::event_stream::AssistantMessageEventStream;
use crate::headers::provider_headers_to_record;
use crate::identity::{get_identity_headers, RuntimeInfo};
use crate::jssemantics::{js_trim, js_truthy, js_value_to_string};
use crate::openai_codex_responses::jsc_json_parse_message;
use crate::streaming_json::ToolCallArgumentsStream;
use crate::types::Model;

pub(crate) const MAX_CONTENT_INDEX: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
enum SlotKey {
    Index(usize),
    Named(String),
}

#[derive(Debug, PartialEq)]
enum SlotResolve {
    /// Canonical index ≤ MAX_CONTENT_INDEX → slot array (sparse).
    Index(usize),
    Named(String),
    OutOfRange,
}

fn canonical_array_index(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    if n >= 0xFFFF_FFFF {
        return None;
    }
    if n.to_string() != key {
        return None;
    }
    Some(n as usize)
}

fn slot_resolve(event: &Value) -> SlotResolve {
    let key = match event.get("contentIndex") {
        None => "undefined".to_string(),
        Some(v) => js_value_to_string(v),
    };
    match canonical_array_index(&key) {
        Some(i) if i <= MAX_CONTENT_INDEX => SlotResolve::Index(i),
        Some(_) => SlotResolve::OutOfRange,
        None => SlotResolve::Named(key),
    }
}

#[derive(Default)]
struct ContentSlots {
    array: Vec<Option<Value>>,
    named: std::collections::HashMap<String, Value>,
}

impl ContentSlots {
    fn get_mut(&mut self, key: &SlotKey) -> Option<&mut Value> {
        match key {
            SlotKey::Index(i) => self.array.get_mut(*i).and_then(Option::as_mut),
            SlotKey::Named(k) => self.named.get_mut(k),
        }
    }
    fn set(&mut self, key: SlotKey, value: Value) {
        match key {
            SlotKey::Index(i) => {
                if self.array.len() <= i {
                    self.array.resize(i + 1, None);
                }
                self.array[i] = Some(value);
            }
            SlotKey::Named(k) => {
                self.named.insert(k, value);
            }
        }
    }
}

fn tool_arguments_map_key(raw: Option<&Value>) -> String {
    static IDENT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    match raw {
        None => "u".to_string(),
        Some(Value::Number(_)) => format!("n{}", js_value_to_string(raw.unwrap())),
        Some(Value::String(s)) => format!("s{s}"),
        Some(Value::Bool(b)) => format!("b{b}"),
        Some(Value::Null) => "z".to_string(),
        Some(_) => format!(
            "x{}",
            IDENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
    }
}

const INITIAL_TICK: i64 = 1;
const START_TICK: i64 = 7;
const FRAME_STRIDE: i64 = 3;
const WAKE_LATENCY: i64 = 3;
const QUEUED_FIRST_EXTRA: i64 = 2;
const FETCH_THROW_ERR_TICK: i64 = 2;
const NON_OK_ERR_TICK: i64 = 4;
const FIRST_PARSE_THROW_ERR_TICK: i64 = 5;
const CONVERT_THROW_EXTRA: i64 = 2;
const NO_TERMINAL_EXTRA: i64 = 2;
const TRAILING_DATA_EVENT_EXTRA: i64 = 4;

// ── Boundary transport ──────────────────────────────────────────────────────

pub struct PiMessagesHttpInit {
    pub url: String,
    pub headers: Vec<(String, Value)>,
    pub body: String,
}

pub struct PiMessagesHttpResponse {
    pub status: u16,
    pub status_text: String,
    pub body: String,
}

pub trait PiMessagesHttp {
    fn fetch(&self, init: &PiMessagesHttpInit) -> Result<PiMessagesHttpResponse, String>;
}

enum PiEv {
    /// {...fields, partial: output} — spread frame + partial.
    WithPartial(Map<String, Value>),
    TerminalDone { reason: Option<Value> },
    /// error: {type: "error", reason, error: output}.
    TerminalError { reason: Option<Value> },
    ToolcallEnd { slot: SlotKey, raw_content_index: Option<Value> },
    ErrorRaw(Value),
}

impl PiEv {
    fn build(self, output: &Value, named: &std::collections::HashMap<String, Value>) -> Value {
        match self {
            PiEv::TerminalDone { reason } => {
                let mut event = Map::new();
                event.insert("type".to_string(), Value::String("done".to_string()));
                if let Some(reason) = reason {
                    event.insert("reason".to_string(), reason);
                }
                event.insert("message".to_string(), output.clone());
                Value::Object(event)
            }
            PiEv::TerminalError { reason } => {
                let mut event = Map::new();
                event.insert("type".to_string(), Value::String("error".to_string()));
                if let Some(reason) = reason {
                    event.insert("reason".to_string(), reason);
                }
                event.insert("error".to_string(), output.clone());
                Value::Object(event)
            }
            PiEv::WithPartial(mut fields) => {
                fields.insert("partial".to_string(), output.clone());
                Value::Object(fields)
            }
            PiEv::ToolcallEnd { slot, raw_content_index } => {
                let tool_call = match &slot {
                    SlotKey::Index(i) => output
                        .get("content")
                        .and_then(Value::as_array)
                        .and_then(|c| c.get(*i))
                        .cloned()
                        .unwrap_or(Value::Null),
                    SlotKey::Named(k) => named.get(k).cloned().unwrap_or(Value::Null),
                };
                let mut event = Map::new();
                event.insert("type".to_string(), Value::String("toolcall_end".to_string()));
                if let Some(raw) = raw_content_index {
                    event.insert("contentIndex".to_string(), raw);
                }
                event.insert("toolCall".to_string(), tool_call);
                event.insert("partial".to_string(), output.clone());
                Value::Object(event)
            }
            PiEv::ErrorRaw(event) => event,
        }
    }
}

struct PiPump {
    deliveries: Vec<(PiEv, i64)>,
    wake_open: Option<i64>,
    next_queued_tick: Option<i64>,
}

impl PiPump {
    fn new() -> PiPump {
        PiPump { deliveries: Vec::new(), wake_open: None, next_queued_tick: None }
    }

    fn push(&mut self, ev: PiEv, t: i64) {
        if let Some(w) = self.wake_open {
            let at = match self.next_queued_tick {
                Some(x) => x,
                None => {
                    let x = w + QUEUED_FIRST_EXTRA;
                    self.next_queued_tick = Some(x);
                    x
                }
            };
            self.deliveries.push((ev, at));
            self.next_queued_tick = Some(at + 1);
        } else if t >= INITIAL_TICK {
            let at = t + WAKE_LATENCY;
            self.wake_open = Some(at);
            self.deliveries.push((ev, at));
        } else {
            let at = match self.next_queued_tick {
                Some(x) => x,
                None => {
                    self.next_queued_tick = Some(2);
                    2
                }
            };
            self.deliveries.push((ev, at));
            self.next_queued_tick = Some(at + 1);
        }
    }

    fn materialize(
        &mut self,
        up_to: i64,
        partial: &Value,
        named: &std::collections::HashMap<String, Value>,
        es: &mut AssistantMessageEventStream,
    ) {
        let output = partial.clone();
        let named = named.clone();
        let mut index = 0;
        while index < self.deliveries.len() {
            let (tick, ev) = {
                let (ev, tick) = &self.deliveries[index];
                if *tick > up_to {
                    break;
                }
                (*tick, PiRec::clone_ev(ev))
            };
            es.push(ev.build(&output, &named));
            index += 1;
            if Some(tick) == self.wake_open {
                self.wake_open = None;
            }
        }
        self.deliveries.drain(..index);
        if self.wake_open.is_none() {
            self.next_queued_tick = None;
        }
    }
}

struct PiRec;
impl PiRec {
    fn clone_ev(ev: &PiEv) -> PiEv {
        match ev {
            PiEv::TerminalDone { reason } => PiEv::TerminalDone { reason: reason.clone() },
            PiEv::TerminalError { reason } => PiEv::TerminalError { reason: reason.clone() },
            PiEv::WithPartial(fields) => PiEv::WithPartial(fields.clone()),
            PiEv::ToolcallEnd { slot, raw_content_index } => PiEv::ToolcallEnd {
                slot: slot.clone(),
                raw_content_index: raw_content_index.clone(),
            },
            PiEv::ErrorRaw(event) => PiEv::ErrorRaw(event.clone()),
        }
    }
}

// ── Parse SSE ───────────────────────────────────────────────────────────────

fn jsc_parse_message_pi(err: &serde_json::Error, data: &str) -> String {
    let mapped = jsc_json_parse_message(err, data);
    if mapped == "SyntaxError: JSON Parse error"
        && err.to_string().contains("key must be a string")
    {
        return "JSON Parse error: Expected '}'".to_string();
    }
    mapped
}

fn parse_pi_messages_event(raw: &str) -> Result<Option<Value>, String> {
    let data = raw
        .split('\n')
        .find(|line| line.starts_with("data:"))
        .map(|line| js_trim(&line[5..]))
        .unwrap_or_default();
    if data.is_empty() || data == "[DONE]" {
        return Ok(None);
    }
    let first_error = match serde_json::from_str::<Value>(&data) {
        Ok(value) => return Ok(Some(fold_parsed(value))),
        Err(e) => e,
    };
    let candidates = [
        rewrite_out_of_range_numbers(&data),
        crate::utf16_json::rewrite_lone_surrogate_escapes(&data),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
            return Ok(Some(fold_parsed(value)));
        }
    }
    if let Some(wf) = crate::utf16_json::rewrite_lone_surrogate_escapes(&data) {
        if let Some(combined) = rewrite_out_of_range_numbers(&wf) {
            if let Ok(value) = serde_json::from_str::<Value>(&combined) {
                return Ok(Some(fold_parsed(value)));
            }
        }
    }
    Err(jsc_parse_message_pi(&first_error, &data))
}

fn fold_parsed(mut value: Value) -> Value {
    crate::int_fold::fold_json_parse_integers(&mut value);
    value
}

fn rewrite_out_of_range_numbers(text: &str) -> Option<String> {
    fn number_token_len(bytes: &[u8], start: usize) -> Option<usize> {
        let mut i = start;
        if bytes[i] == b'-' {
            i += 1;
        }
        let digits_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            return None;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let exp_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_start {
                return None;
            }
        }
        Some(i - start)
    }
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                out.push(b'"');
                i += 1;
                while i < bytes.len() {
                    out.push(bytes[i]);
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        out.push(bytes[i]);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b if b == b'-' || b.is_ascii_digit() => {
                match number_token_len(bytes, i) {
                    Some(len) => {
                        let token = std::str::from_utf8(&bytes[i..i + len]).expect("token ASCII");
                        match token.parse::<f64>() {
                            Ok(v) if v.is_finite() => out.extend_from_slice(token.as_bytes()),
                            _ => {
                                out.extend_from_slice(b"null");
                                changed = true;
                            }
                        }
                        i += len;
                    }
                    None => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                let ch_len = if b < 0x80 { 1 } else { utf8_char_len(b) };
                let end = (i + ch_len).min(bytes.len());
                out.extend_from_slice(&bytes[i..end]);
                i = end;
            }
        }
    }
    changed.then(|| String::from_utf8(out).expect("input UTF-8 + copy verbatim"))
}

fn utf8_char_len(lead: u8) -> usize {
    match lead {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

fn scan_frames(body: &str) -> (Vec<String>, String) {
    let normalized = body.replace("\r\n", "\n");
    let mut frames = Vec::new();
    let mut rest = normalized.as_str();
    while let Some(split) = rest.find("\n\n") {
        frames.push(rest[..split].to_string());
        rest = &rest[split + 2..];
    }
    (frames, rest.to_string())
}

// ── Error body / response error ─────────────────────────────────────────────

/// `truncateDiagnosticString` (:124-127) — cap 8192 UTF-16 + "…".
fn truncate_diagnostic_string(value: &str) -> String {
    let max_length = 8192.0;
    if crate::jssemantics::utf16_len(value) as f64 > max_length {
        format!("{}…", crate::text::owned_slice(value, 0, max_length as i64))
    } else {
        value.to_string()
    }
}

/// `parsePiMessagesErrorBody` (:114-122).
fn parse_pi_messages_error_body(body: &str) -> Option<Value> {
    let parsed = match serde_json::from_str::<Value>(body) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let error = parsed.get("error")?;
    if error.is_object() {
        return Some(parsed);
    }
    None
}

/// `formatPiMessagesResponseError` (:129-139).
fn format_pi_messages_response_error(
    status: u16,
    status_text: &str,
    body: &str,
    error_body: Option<&Value>,
) -> String {
    let error = error_body.and_then(|parsed| parsed.get("error"));
    let message = error
        .and_then(|e| e.get("message"))
        .filter(|m| m.is_string())
        .and_then(Value::as_str);
    let code = error.and_then(|e| e.get("code")).filter(|c| c.is_string()).and_then(Value::as_str);
    let suffix = message.unwrap_or(body);
    let code_suffix = code.map(|c| format!(" ({c})")).unwrap_or_default();
    format!("{status} {status_text}: {suffix}{code_suffix}")
}

pub(crate) struct ResponseDiagnostic {
    pub message: String,
    pub code: Option<String>,
    pub details: Map<String, Value>,
}

pub(crate) struct TimedFailure {
    pub message: String,
    pub tick: i64,
    pub response_diagnostic: Option<ResponseDiagnostic>,
}

impl TimedFailure {
    fn plain(message: String, tick: i64) -> TimedFailure {
        TimedFailure { message, tick, response_diagnostic: None }
    }
}

/// `createPiMessagesResponseError` (:141-160).
fn create_pi_messages_response_error(
    model: &Model,
    url: &str,
    status: u16,
    status_text: &str,
    body: &str,
    now: f64,
) -> TimedFailure {
    let error_body = parse_pi_messages_error_body(body);
    let code = error_body
        .as_ref()
        .and_then(|parsed| parsed.get("error"))
        .and_then(|error| error.get("code"))
        .filter(|c| c.is_string())
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = format_pi_messages_response_error(status, status_text, body, error_body.as_ref());
    let mut details = Map::new();
    details.insert("version".to_string(), serde_json::json!(1));
    details.insert("provider".to_string(), Value::String(model.provider.clone()));
    details.insert("model".to_string(), Value::String(model.id.clone()));
    details.insert("url".to_string(), Value::String(url.to_string()));
    details.insert("status".to_string(), serde_json::json!(status));
    details.insert("statusText".to_string(), Value::String(status_text.to_string()));
    // ...(errorBody?.error === undefined ? {} : {error: errorBody.error})
    if let Some(error_value) = error_body.as_ref().and_then(|parsed| parsed.get("error")) {
        details.insert("error".to_string(), error_value.clone());
    }
    // ...(errorBody ? {} : {body: truncateDiagnosticString(body)})
    if error_body.is_none() {
        details.insert("body".to_string(), Value::String(truncate_diagnostic_string(body)));
    }
    details.insert("timestampMs".to_string(), crate::error_body::js_num_to_value(now));
    TimedFailure {
        message: message.clone(),
        tick: NON_OK_ERR_TICK,
        response_diagnostic: Some(ResponseDiagnostic { message, code, details }),
    }
}

/// `createEmptyUsage` (:162-171).
fn create_empty_usage() -> Value {
    serde_json::json!({
        "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0,
        "totalTokens": 0,
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
    })
}

fn append_rewrite_diagnostic(partial: &mut Map<String, Value>, rewrite: Option<&Value>, now: f64) {
    let Some(rewrite) = rewrite.filter(|r| js_truthy(r)).and_then(|r| r.as_object()) else {
        return;
    };
    let mut diagnostic = Map::new();
    diagnostic.insert("type".to_string(), Value::String("pi_messages_rewrite".to_string()));
    diagnostic.insert("timestamp".to_string(), crate::error_body::js_num_to_value(now));
    diagnostic.insert("details".to_string(), Value::Object(rewrite.clone()));
    let mut updated = partial
        .get("diagnostics")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    updated.push(Value::Object(diagnostic));
    partial.insert("diagnostics".to_string(), Value::Array(updated));
}

fn resolve_cache_retention(options: Option<&Value>) -> Option<String> {
    let cache_retention = options.and_then(|o| o.get("cacheRetention")).filter(|v| js_truthy(v));
    if let Some(value) = cache_retention {
        return Some(js_value_to_string(value));
    }
    let env = options.and_then(|o| o.get("env")).and_then(Value::as_object);
    let value = crate::azure_openai_config::get_provider_env_value("PI_CACHE_RETENTION", env);
    if value.as_deref() == Some("long") {
        return Some("long".to_string());
    }
    None
}

// ── Converter (createEventConverter :184-283) ───────────────────────────────

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn convert_event(
    event: &Value,
    tick: i64,
    pump: &mut PiPump,
    partial: &mut Map<String, Value>,
    slots: &mut ContentSlots,
    tool_arguments: &mut std::collections::HashMap<String, ToolCallArgumentsStream>,
    now: f64,
) -> Result<(), String> {
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let frame_has = |key: &str| event.as_object().map(|o| o.contains_key(key)).unwrap_or(false);
    let delta_type_error = |prop: &str| -> String {
        format!(
            "undefined is not an object (evaluating 'partial.content[event.contentIndex].{prop}')"
        )
    };
    const ASSIGN_ERROR: &str = "Object.assign requires that input parameter not be null or undefined";
    match event_type {
        "done" | "error" => {
            let is_done = event_type == "done";
            match event.get("reason") {
                Some(v) => partial.insert("stopReason".to_string(), v.clone()),
                None => partial.remove("stopReason"),
            };
            match event.get("usage") {
                Some(v) => partial.insert("usage".to_string(), v.clone()),
                None => partial.remove("usage"),
            };
            for key in ["errorMessage", "responseId", "responseModel", "providerThinkingLevel"] {
                let value = event.get(key);
                match value {
                    Some(v) => {
                        partial.insert(key.to_string(), v.clone());
                    }
                    None => {
                        partial.remove(key);
                    }
                }
            }
            append_rewrite_diagnostic(partial, event.get("rewrite"), now);
            let reason = event.get("reason").cloned();
            pump.push(
                if is_done {
                    PiEv::TerminalDone { reason }
                } else {
                    PiEv::TerminalError { reason }
                },
                tick,
            );
            Ok(())
        }
        "start" => {
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "text_start" => {
            if let Some(slot) = optional_slot(event) {
                slots.set(slot, serde_json::json!({"type": "text", "text": ""}));
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "text_delta" => {
            let slot = match slot_resolve(event) {
                SlotResolve::OutOfRange => return Err(delta_type_error("text")),
                resolve => slot_of(resolve),
            };
            let Some(block) = slots.get_mut(&slot) else {
                return Err(delta_type_error("text"));
            };
            let existing = block.get("text");
            let appended = js_plus(existing, event.get("delta"));
            if let Some(block_obj) = block.as_object_mut() {
                block_obj.insert("text".to_string(), appended);
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "text_end" => {
            let slot = match slot_resolve(event) {
                SlotResolve::OutOfRange => return Err(ASSIGN_ERROR.to_string()),
                resolve => slot_of(resolve),
            };
            let Some(block) = slots.get_mut(&slot) else {
                return Err(ASSIGN_ERROR.to_string());
            };
            if let Some(block_obj) = block.as_object_mut() {
                match event.get("content") {
                    Some(v) => {
                        block_obj.insert("text".to_string(), v.clone());
                    }
                    None => {
                        block_obj.remove("text");
                    }
                }
                match event.get("contentSignature") {
                    Some(v) => {
                        block_obj.insert("textSignature".to_string(), v.clone());
                    }
                    None => {
                        block_obj.remove("textSignature");
                    }
                }
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "thinking_start" => {
            if let Some(slot) = optional_slot(event) {
                slots.set(slot, serde_json::json!({"type": "thinking", "thinking": ""}));
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "thinking_delta" => {
            let slot = match slot_resolve(event) {
                SlotResolve::OutOfRange => return Err(delta_type_error("thinking")),
                resolve => slot_of(resolve),
            };
            let Some(block) = slots.get_mut(&slot) else {
                return Err(delta_type_error("thinking"));
            };
            let existing = block.get("thinking");
            let appended = js_plus(existing, event.get("delta"));
            if let Some(block_obj) = block.as_object_mut() {
                block_obj.insert("thinking".to_string(), appended);
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "thinking_end" => {
            let slot = match slot_resolve(event) {
                SlotResolve::OutOfRange => return Err(ASSIGN_ERROR.to_string()),
                resolve => slot_of(resolve),
            };
            let Some(block) = slots.get_mut(&slot) else {
                return Err(ASSIGN_ERROR.to_string());
            };
            if let Some(block_obj) = block.as_object_mut() {
                match event.get("content") {
                    Some(v) => {
                        block_obj.insert("thinking".to_string(), v.clone());
                    }
                    None => {
                        block_obj.remove("thinking");
                    }
                }
                match event.get("contentSignature") {
                    Some(v) => {
                        block_obj.insert("thinkingSignature".to_string(), v.clone());
                    }
                    None => {
                        block_obj.remove("thinkingSignature");
                    }
                }
                match event.get("redacted") {
                    Some(v) => {
                        block_obj.insert("redacted".to_string(), v.clone());
                    }
                    None => {
                        block_obj.remove("redacted");
                    }
                }
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "toolcall_start" => {
            let slot = optional_slot(event);
            if let Some(slot) = &slot {
                let mut block = Map::new();
                block.insert("type".to_string(), Value::String("toolCall".to_string()));
                if frame_has("id") {
                    block.insert("id".to_string(), event.get("id").cloned().unwrap_or(Value::Null));
                }
                if frame_has("toolName") {
                    block.insert(
                        "name".to_string(),
                        event.get("toolName").cloned().unwrap_or(Value::Null),
                    );
                }
                block.insert("arguments".to_string(), Value::Object(Map::new()));
                slots.set(slot.clone(), Value::Object(block));
            }
            tool_arguments.insert(
                tool_arguments_map_key(event.get("contentIndex")),
                ToolCallArgumentsStream::new(),
            );
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "toolcall_delta" => {
            let raw_key = tool_arguments_map_key(event.get("contentIndex"));
            let Some(args) = tool_arguments.get_mut(&raw_key) else {
                sync_content(partial, slots);
                pump.push(PiEv::WithPartial(spread_frame(event)), tick);
                return Ok(());
            };
            let parsed = match event.get("delta") {
                Some(Value::String(s)) => args.append(s),
                Some(Value::Null) => {
                    return Err("null is not an object (evaluating 'text.length')".to_string())
                }
                None => {
                    return Err("undefined is not an object (evaluating 'text.length')".to_string())
                }
                Some(other) => args.append_non_string(other),
            };
            // content[ci].arguments = … — property access via slot.
            if let Some(slot) = optional_slot(event) {
                if let Some(block) = slots.get_mut(&slot) {
                    if let Some(block_obj) = block.as_object_mut() {
                        block_obj.insert("arguments".to_string(), parsed);
                    }
                }
            }
            sync_content(partial, slots);
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
        "toolcall_end" => {
            let slot = match slot_resolve(event) {
                SlotResolve::OutOfRange => return Err(ASSIGN_ERROR.to_string()),
                resolve => slot_of(resolve),
            };
            let Some(block) = slots.get_mut(&slot) else {
                return Err(ASSIGN_ERROR.to_string());
            };
            if let Some(tool_call) = event.get("toolCall").filter(|v| v.is_object()) {
                let block_obj = block.as_object_mut().expect("slot *_start = object");
                for (key, value) in tool_call.as_object().expect("filtered object").iter() {
                    block_obj.insert(key.clone(), value.clone());
                }
            }
            tool_arguments.remove(&tool_arguments_map_key(event.get("contentIndex")));
            sync_content(partial, slots);
            pump.push(
                PiEv::ToolcallEnd {
                    slot,
                    raw_content_index: event.get("contentIndex").cloned(),
                },
                tick,
            );
            Ok(())
        }
        _ => {
            pump.push(PiEv::WithPartial(spread_frame(event)), tick);
            Ok(())
        }
    }
}

fn slot_of(resolve: SlotResolve) -> SlotKey {
    match resolve {
        SlotResolve::Index(i) => SlotKey::Index(i),
        SlotResolve::Named(k) => SlotKey::Named(k),
        SlotResolve::OutOfRange => SlotKey::Named(String::new()),
    }
}

fn optional_slot(event: &Value) -> Option<SlotKey> {
    match slot_resolve(event) {
        SlotResolve::OutOfRange => None,
        resolve => Some(slot_of(resolve)),
    }
}

fn spread_frame(event: &Value) -> Map<String, Value> {
    event.as_object().cloned().unwrap_or_default()
}

fn sync_content(partial: &mut Map<String, Value>, slots: &ContentSlots) {
    let arr: Vec<Value> = slots
        .array
        .iter()
        .map(|slot| slot.clone().unwrap_or(Value::Null))
        .collect();
    partial.insert("content".to_string(), Value::Array(arr));
}

fn js_plus(a: Option<&Value>, b: Option<&Value>) -> Value {
    let to_concat = |v: Option<&Value>| -> String {
        match v {
            None => "undefined".to_string(),
            Some(value) => js_value_to_string(value),
        }
    };
    let b_string = to_concat(b);
    let a_string = to_concat(a);
    if a.map(Value::is_string).unwrap_or(false) || b.map(Value::is_string).unwrap_or(false) {
        return Value::String(format!("{a_string}{b_string}"));
    }
    let a_num = crate::jssemantics::js_string_to_number(&a_string);
    let b_num = crate::jssemantics::js_string_to_number(&b_string);
    crate::error_body::js_num_to_value(a_num + b_num)
}

fn strip_duration(event: &mut Value) {
    for key in ["partial", "message", "error"] {
        if let Some(inner) = event.get_mut(key) {
            if let Some(obj) = inner.as_object_mut() {
                obj.remove("durationMs");
            }
        }
    }
}

fn terminated_by(event: &Value) -> bool {
    matches!(event.get("type").and_then(Value::as_str), Some("done") | Some("error"))
}

fn trailing_nonempty(trailing: &str) -> Option<Result<Option<Value>, String>> {
    if js_trim(trailing).is_empty() {
        return None;
    }
    Some(parse_pi_messages_event(trailing))
}

pub fn stream(
    model: &Model,
    context: Option<&Value>,
    options: Option<&Value>,
    transport: &dyn PiMessagesHttp,
    clock_ms: f64,
    now: f64,
) -> Vec<Value> {
    let mut event_stream = AssistantMessageEventStream::new(clock_ms, 0.0);
    let options_map = options.and_then(Value::as_object);

    // ── partial converter state ──
    let mut partial = Map::new();
    partial.insert("role".to_string(), Value::String("assistant".to_string()));
    partial.insert("content".to_string(), Value::Array(Vec::new()));
    partial.insert("api".to_string(), Value::String(model.api.clone()));
    partial.insert("provider".to_string(), Value::String(model.provider.clone()));
    partial.insert("model".to_string(), Value::String(model.id.clone()));
    partial.insert("usage".to_string(), create_empty_usage());
    partial.insert("stopReason".to_string(), Value::String("pending".to_string()));
    partial.insert("timestamp".to_string(), crate::error_body::js_num_to_value(clock_ms));
    let mut slots = ContentSlots::default();
    let mut tool_arguments: std::collections::HashMap<String, ToolCallArgumentsStream> = Default::default();
    let mut pump = PiPump::new();

    // ── prolog sync (tick 0) ──
    let failure: Option<TimedFailure> = 'walk: {
        let api_key_value = options_map.and_then(|o| o.get("apiKey")).cloned().unwrap_or(Value::Null);
        if !js_truthy(&api_key_value) {
            break 'walk Some(TimedFailure::plain(
                format!("No API key provided for provider \"{}\"", model.provider),
                0,
            ));
        }
        let api_key = js_value_to_string(&api_key_value);
        let base = format!("{}/messages", model.base_url.trim_end_matches('/'));
        let mut parsed = match crate::azure_openai_config::url::parse(&base) {
            Some(parsed) => parsed,
            None => {
                break 'walk Some(TimedFailure::plain(
                    format!("\"{base}\" cannot be parsed as a URL."),
                    0,
                ));
            }
        };
        if options_map.and_then(|o| o.get("debug")).map(js_truthy).unwrap_or(false) {
            parsed.has_query = true;
            parsed.query = Some("debug=1".to_string());
        }
        let url = parsed.to_href();

        let mut payload = Map::new();
        payload.insert("model".to_string(), Value::String(model.id.clone()));
        if let Some(context) = context {
            payload.insert("context".to_string(), context.clone());
        }
        let mut payload_options = Map::new();
        for key in ["temperature", "maxTokens", "reasoning", "sessionId", "toolChoice"] {
            if let Some(value) = options_map.and_then(|o| o.get(key)) {
                payload_options.insert(key.to_string(), value.clone());
            }
        }
        if let Some(retention) = resolve_cache_retention(options) {
            payload_options.insert("cacheRetention".to_string(), Value::String(retention));
        }
        payload.insert("options".to_string(), Value::Object(payload_options));
        let payload_value = Value::Object(payload);
        let body = crate::utf16_json::js_json_stringify_utf16(&payload_value);

        let identity = options_map
            .and_then(|o| o.get("identity"))
            .and_then(crate::identity::identity_from_value);
        let identity_headers = get_identity_headers(
            &model.provider,
            &model.base_url,
            identity.as_ref(),
            &RuntimeInfo::default(),
        );
        let mut identity_map = Map::new();
        for (name, value) in identity_headers {
            identity_map.insert(name, Value::String(value));
        }
        let mut defaults = Map::new();
        defaults.insert("authorization".to_string(), Value::String(format!("Bearer {api_key}")));
        defaults.insert("accept".to_string(), Value::String("text/event-stream".to_string()));
        defaults.insert("content-type".to_string(), Value::String("application/json".to_string()));
        let options_headers = options_map.and_then(|o| o.get("headers")).and_then(Value::as_object);
        let sources = [Some(&identity_map), Some(&defaults), options_headers];
        let record = provider_headers_to_record(&sources).unwrap_or_default();
        let headers: Vec<(String, Value)> = record.into_iter().collect();

        let response = match transport.fetch(&PiMessagesHttpInit { url: url.clone(), headers, body }) {
            Ok(response) => response,
            Err(message) => {
                break 'walk Some(TimedFailure::plain(message, FETCH_THROW_ERR_TICK));
            }
        };
        if !(200..=299).contains(&response.status) {
            break 'walk Some(create_pi_messages_response_error(
                model,
                &url,
                response.status,
                &response.status_text,
                &response.body,
                now,
            ));
        }

        // ── readPiMessagesEvents + convertEvent ──
        let (frames, trailing) = scan_frames(&response.body);
        let mut f_last: Option<i64> = None;
        let mut next_tick = START_TICK;
        let mut terminated = false;
        let mut walk_failed: Option<TimedFailure> = None;
        'frames: for frame in &frames {
            let event = match parse_pi_messages_event(frame) {
                Ok(None) => continue,
                Ok(Some(event)) => event,
                Err(message) => {
                    let tick = f_last.map_or(FIRST_PARSE_THROW_ERR_TICK, |f| f + 1);
                    walk_failed = Some(TimedFailure::plain(message, tick));
                    break 'frames;
                }
            };
            let tick = next_tick;
            next_tick = tick + FRAME_STRIDE;
            f_last = Some(tick);
            let snapshot = Value::Object(partial.clone());
            let named_snapshot = slots.named.clone();
            pump.materialize(tick, &snapshot, &named_snapshot, &mut event_stream);
            if let Err(message) = convert_event(
                &event,
                tick,
                &mut pump,
                &mut partial,
                &mut slots,
                &mut tool_arguments,
                now,
            ) {
                walk_failed = Some(TimedFailure::plain(message, tick + CONVERT_THROW_EXTRA));
                break 'frames;
            }
            if terminated_by(&event) {
                terminated = true;
                break;
            }
        }
        if walk_failed.is_none() && !terminated {
            match trailing_nonempty(&trailing) {
                None | Some(Ok(None)) => {
                    let tick = f_last.map_or(FIRST_PARSE_THROW_ERR_TICK, |f| f + NO_TERMINAL_EXTRA);
                    walk_failed = Some(TimedFailure::plain(
                        format!("{} stream ended without a terminal event", model.provider),
                        tick,
                    ));
                }
                Some(Err(message)) => {
                    let tick = f_last.map_or(FIRST_PARSE_THROW_ERR_TICK, |f| f + 1);
                    walk_failed = Some(TimedFailure::plain(message, tick));
                }
                Some(Ok(Some(event))) => {
                    let tick =
                        f_last.map_or(FIRST_PARSE_THROW_ERR_TICK, |f| f + TRAILING_DATA_EVENT_EXTRA);
                    let snapshot = Value::Object(partial.clone());
                    let named_snapshot = slots.named.clone();
                    pump.materialize(tick, &snapshot, &named_snapshot, &mut event_stream);
                    if let Err(message) = convert_event(
                        &event,
                        tick,
                        &mut pump,
                        &mut partial,
                        &mut slots,
                        &mut tool_arguments,
                        now,
                    ) {
                        walk_failed = Some(TimedFailure::plain(message, tick + CONVERT_THROW_EXTRA));
                    } else if !terminated_by(&event) {
                        let tick =
                            f_last.map_or(FIRST_PARSE_THROW_ERR_TICK, |f| f + NO_TERMINAL_EXTRA);
                        walk_failed = Some(TimedFailure::plain(
                            format!("{} stream ended without a terminal event", model.provider),
                            tick,
                        ));
                    }
                }
            }
        }
        if let Some(f) = walk_failed {
            break 'walk Some(f);
        }
        None
    };

    match failure {
        None => {
            let snapshot = Value::Object(partial.clone());
            let named_snapshot = slots.named.clone();
            pump.materialize(i64::MAX, &snapshot, &named_snapshot, &mut event_stream);
        }
        Some(failure) => {
            let frozen = Value::Object(partial.clone());
            let frozen_named = slots.named.clone();
            pump.materialize(failure.tick, &frozen, &frozen_named, &mut event_stream);
            let aborted = false;
            let reason = if aborted { "aborted" } else { "error" };
            let mut message = Map::new();
            message.insert("role".to_string(), Value::String("assistant".to_string()));
            message.insert("content".to_string(), Value::Array(Vec::new()));
            message.insert("api".to_string(), Value::String(model.api.clone()));
            message.insert("provider".to_string(), Value::String(model.provider.clone()));
            message.insert("model".to_string(), Value::String(model.id.clone()));
            message.insert("usage".to_string(), create_empty_usage());
            message.insert("stopReason".to_string(), Value::String(reason.to_string()));
            message.insert("errorMessage".to_string(), Value::String(failure.message.clone()));
            message.insert("timestamp".to_string(), crate::error_body::js_num_to_value(now));
            // if (!aborted && error instanceof PiMessagesResponseError) →
            // appendAssistantMessageDiagnostic(... "pi_messages_response_failure").
            if let Some(diagnostic) = &failure.response_diagnostic {
                let mut error_descriptor = Map::new();
                error_descriptor
                    .insert("name".to_string(), Value::String("PiMessagesResponseError".to_string()));
                error_descriptor.insert("message".to_string(), Value::String(diagnostic.message.clone()));
                error_descriptor.insert("stack".to_string(), Value::String(String::new()));
                if let Some(code) = &diagnostic.code {
                    error_descriptor.insert("code".to_string(), Value::String(code.clone()));
                }
                let diag = crate::diagnostics::create_assistant_message_diagnostic(
                    "pi_messages_response_failure",
                    &Value::Object(error_descriptor),
                    Some(diagnostic.details.clone()),
                    now,
                );
                let mut diag_value = serde_json::to_value(&diag).unwrap_or(Value::Null);
                if let Some(diag_obj) = diag_value.as_object_mut() {
                    if let Some(error_field) = diag_obj.get_mut("error") {
                        if let Some(error_obj) = error_field.as_object_mut() {
                            error_obj.remove("stack");
                        }
                    }
                }
                message.insert("diagnostics".to_string(), Value::Array(vec![diag_value]));
            }
            let event = serde_json::json!({
                "type": "error",
                "reason": reason,
                "error": Value::Object(message),
            });
            pump.push(PiEv::ErrorRaw(event), failure.tick);
            pump.materialize(i64::MAX, &frozen, &frozen_named, &mut event_stream);
        }
    }

    event_stream
        .drain()
        .into_iter()
        .map(|mut ev| {
            strip_duration(&mut ev);
            ev
        })
        .collect()
}

pub fn stream_simple(
    model: &Model,
    context: Option<&Value>,
    options: Option<&Value>,
    transport: &dyn PiMessagesHttp,
    clock_ms: f64,
    now: f64,
) -> Vec<Value> {
    stream(model, context, options, transport, clock_ms, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scan_frames_split() {
        let (frames, trailing) = scan_frames("a\n\nb\r\n\r\nc\n\nx");
        assert_eq!(frames, vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        assert_eq!(trailing, "x");
    }

    #[test]
    fn parse_event_sentinel_and_empty() {
        assert_eq!(parse_pi_messages_event("data: [DONE]").unwrap(), None);
        assert_eq!(parse_pi_messages_event("data: ").unwrap(), None);
        assert_eq!(parse_pi_messages_event("no-data-line").unwrap(), None);
        let value = parse_pi_messages_event("data: {\"type\": \"start\"}").unwrap().unwrap();
        assert_eq!(value["type"], "start");
    }

    #[test]
    fn format_response_error_with_and_without_body() {
        let raw = "{\"error\": {\"message\": \"rate\", \"code\": \"R1\"}}";
        let with_error = format_pi_messages_response_error(
            429,
            "Too Many Requests",
            raw,
            parse_pi_messages_error_body(raw).as_ref(),
        );
        assert_eq!(with_error, "429 Too Many Requests: rate (R1)");
        let no_body = format_pi_messages_response_error(500, "Internal", "plain", None);
        assert_eq!(no_body, "500 Internal: plain");
    }

    #[test]
    fn js_plus_concat_and_numeric() {
        assert_eq!(js_plus(Some(&json!("")), Some(&json!("a"))), json!("a"));
        assert_eq!(js_plus(Some(&json!("x")), None), json!("xundefined"));
        assert_eq!(js_plus(Some(&json!(5)), Some(&json!(2))), json!(7.0));
        assert_eq!(js_plus(Some(&json!(5)), Some(&json!("a"))), json!("5a"));
        assert_eq!(js_plus(Some(&json!(null)), Some(&json!("x"))), json!("nullx"));
        assert_eq!(js_plus(None, Some(&json!("x"))), json!("undefinedx"));
        assert_eq!(js_plus(Some(&json!("x")), Some(&json!(null))), json!("xnull"));
    }

    #[test]
    fn canonical_array_index_rules() {
        assert_eq!(canonical_array_index("0"), Some(0));
        assert_eq!(canonical_array_index("5"), Some(5));
        assert_eq!(canonical_array_index("100000"), Some(100_000));
        assert_eq!(canonical_array_index("05"), None);
        assert_eq!(canonical_array_index(""), None);
        assert_eq!(canonical_array_index(" 5"), None);
        assert_eq!(canonical_array_index("5.0"), None);
        assert_eq!(canonical_array_index("-1"), None);
        assert_eq!(canonical_array_index("Infinity"), None);
        assert_eq!(canonical_array_index("4294967295"), None);
    }

    #[test]
    fn slot_resolve_named_and_guard() {
        use serde_json::json;
        assert_eq!(
            slot_resolve(&json!({"type": "text_start", "contentIndex": 2.5})),
            SlotResolve::Named("2.5".to_string())
        );
        assert_eq!(
            slot_resolve(&json!({"type": "text_start", "contentIndex": -1})),
            SlotResolve::Named("-1".to_string())
        );
        assert_eq!(
            slot_resolve(&json!({"type": "text_start", "contentIndex": 5.0})),
            SlotResolve::Index(5)
        );
        assert_eq!(
            slot_resolve(&json!({"type": "text_start", "contentIndex": "05"})),
            SlotResolve::Named("05".to_string())
        );
        assert_eq!(
            slot_resolve(&json!({"type": "text_start"})),
            SlotResolve::Named("undefined".to_string())
        );
        // Guard #29b: canonical > MAX → OutOfRange.
        assert_eq!(
            slot_resolve(&json!({"type": "text_start", "contentIndex": 100001})),
            SlotResolve::OutOfRange
        );
    }

    #[test]
    fn test_rewrite_out_of_range_numbers() {
        assert_eq!(
            rewrite_out_of_range_numbers(r#"{"a": 1e999, "b": "1e999", "c": 5}"#),
            Some(r#"{"a": null, "b": "1e999", "c": 5}"#.to_string())
        );
        assert_eq!(rewrite_out_of_range_numbers(r#"{"a": 1}"#), None);
    }

    #[test]
    fn content_index_magnitude_guard() {
        assert_eq!(MAX_CONTENT_INDEX, 100_000);
    }

    #[test]
    fn pump_wake_and_queue_scheduling() {
        let mut pump = PiPump::new();
        pump.push(PiEv::ErrorRaw(json!({"a": 1})), 7); // WAKE → 10
        pump.push(PiEv::ErrorRaw(json!({"b": 2})), 8); // queue → 12
        let ticks: Vec<i64> = pump.deliveries.iter().map(|(_, t)| *t).collect();
        assert_eq!(ticks, vec![10, 12]);
    }

    #[test]
    fn pump_initial_sync_throw() {
        let mut pump = PiPump::new();
        pump.push(PiEv::ErrorRaw(json!({"x": 1})), 0);
        let ticks: Vec<i64> = pump.deliveries.iter().map(|(_, t)| *t).collect();
        assert_eq!(ticks, vec![2]);
    }
}
