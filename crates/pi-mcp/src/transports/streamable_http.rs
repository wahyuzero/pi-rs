use std::collections::VecDeque;

use crate::auth_provider::{AuthProvider, UnauthorizedContext};
use crate::errors::McpFailure;
use crate::jscompat::{is_js_regex_whitespace, js_num_string, js_trim, new_object, utf8_lossy};
use crate::protocol::jsonrpc::{
    is_json_rpc_request, is_json_rpc_response, parse_json_rpc_message, JsonRpcErrorObject,
    JsonRpcId, JsonRpcMessage, JsonRpcResponse, CODE_INTERNAL_ERROR,
};
use crate::transports::transport::{
    EventQueue, IncomingEvent, McpTransport, McpTransportSendOptions, DEFAULT_MAX_MESSAGE_BYTES,
};
use crate::url::Url;
use serde_json::Value;

/// `MAX_ERROR_BODY_BYTES` (streamable-http.ts:20) — 8 KiB.
pub const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
/// `ERROR_MESSAGE_BODY_CHARS` (streamable-http.ts:21).
pub const ERROR_MESSAGE_BODY_CHARS: usize = 500;
const DEFAULT_RECONNECT_INITIAL_DELAY_MS: f64 = 1_000.0;
const DEFAULT_RECONNECT_MAX_DELAY_MS: f64 = 30_000.0;
const DEFAULT_RECONNECT_MAX_RETRIES: f64 = 5.0;

/// `SseEvent` (streamable-http.ts:26).
#[derive(Clone, Debug, PartialEq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
}

impl SseEvent {
    pub fn to_value(&self) -> Value {
        // `...(eventName ? { event } : {}), data, ...(eventId ? { id } : {})`
        let mut obj = new_object();
        if let Some(event) = &self.event {
            obj.insert("event".to_string(), Value::String(event.clone()));
        }
        obj.insert("data".to_string(), Value::String(self.data.clone()));
        if let Some(id) = &self.id {
            obj.insert("id".to_string(), Value::String(id.clone()));
        }
        Value::Object(obj)
    }
}

pub struct ConsumeSseHandlers<'a> {
    pub max_event_bytes: Option<f64>,
    pub on_event: &'a mut dyn FnMut(SseEvent),
    pub on_id: Option<&'a mut dyn FnMut(&str)>,
    pub on_retry: Option<&'a mut dyn FnMut(f64)>,
}

pub struct StreamingUtf8 {
    carry: Vec<u8>,
}

impl Default for StreamingUtf8 {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingUtf8 {
    pub fn new() -> Self {
        StreamingUtf8 { carry: Vec::new() }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> String {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
        self.carry.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.carry) {
                Ok(text) => {
                    out.push_str(text);
                    self.carry.clear();
                    return out;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    out.push_str(&String::from_utf8_lossy(&self.carry[..valid]));
                    match error.error_len() {
                        Some(invalid_len) => {
                            out.push('\u{FFFD}');
                            self.carry.drain(..valid + invalid_len);
                        }
                        None => {
                            self.carry.drain(..valid);
                            return out;
                        }
                    }
                }
            }
        }
    }

    pub fn finish(&mut self) -> String {
        let out = String::from_utf8_lossy(&self.carry).into_owned();
        self.carry.clear();
        out
    }
}

/// `consumeSseStream` (streamable-http.ts:41) — parser SSE byte-stream.
pub fn consume_sse_stream<I>(chunks: I, handlers: &mut ConsumeSseHandlers) -> Result<(), McpFailure>
where
    I: Iterator<Item = Vec<u8>>,
{
    let max_event_bytes = handlers.max_event_bytes.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES);
    let mut decoder = StreamingUtf8::new();
    let mut buffered = String::new();
    let mut event_name: Option<String> = None;
    let mut event_id: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();
    let mut data_bytes = 0.0f64;

    macro_rules! dispatch {
        () => {
            if data_lines.is_empty() {
                let _ = event_name.take();
                let _ = event_id.take();
            } else {
                let data = std::mem::take(&mut data_lines).join("\n");
                (handlers.on_event)(SseEvent {
                    event: event_name.clone(),
                    data,
                    id: event_id.clone(),
                });
                let _ = event_name.take();
                let _ = event_id.take();
                let _ = std::mem::take(&mut data_bytes);
            }
        };
    }

    macro_rules! process_line {
        ($raw:expr) => {{
            let raw_line: &str = $raw;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                dispatch!();
            } else if !line.starts_with(':') {
                let colon = line.find(':');
                let (field, raw_value) = match colon {
                    Some(i) => (&line[..i], &line[i + 1..]),
                    None => (line, ""),
                };
                let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);
                if field == "data" {
                    data_bytes +=
                        (value.len() as f64) + if !data_lines.is_empty() { 1.0 } else { 0.0 };
                    if data_bytes > max_event_bytes {
                        return Err(McpFailure::error(format!(
                            "MCP SSE event exceeds {} bytes",
                            js_num_string(max_event_bytes)
                        )));
                    }
                    data_lines.push(value.to_string());
                } else if field == "event" {
                    event_name = Some(value.to_string());
                } else if field == "id" && !value.contains('\0') {
                    event_id = Some(value.to_string());
                    if let Some(on_id) = handlers.on_id.as_mut() {
                        on_id(value);
                    }
                } else if field == "retry"
                    && !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                {
                    if let Some(on_retry) = handlers.on_retry.as_mut() {
                        on_retry(value.parse::<f64>().unwrap_or(f64::NAN));
                    }
                }
            }
        }};
    }

    for chunk in chunks {
        buffered.push_str(&decoder.feed(&chunk));
        loop {
            let Some(newline) = buffered.find('\n') else {
                break;
            };
            let line = buffered[..newline].to_string();
            buffered = buffered[newline + 1..].to_string();
            process_line!(&line);
        }
        if buffered.len() as f64 > max_event_bytes {
            return Err(McpFailure::error(format!(
                "MCP SSE event exceeds {} bytes",
                js_num_string(max_event_bytes)
            )));
        }
    }
    buffered.push_str(&decoder.finish());
    if !buffered.is_empty() {
        let tail = buffered.clone();
        process_line!(&tail);
    }
    dispatch!();
    Ok(())
}

/// `StreamableHttpReconnectOptions` (streamable-http.ts:111).
#[derive(Clone, Debug, Default)]
pub struct StreamableHttpReconnectOptions {
    pub initial_delay_ms: Option<f64>,
    pub max_delay_ms: Option<f64>,
    pub max_retries: Option<f64>,
}

/// `StreamableHttpTransportOptions` (streamable-http.ts:120).
#[derive(Clone, Debug, Default)]
pub struct StreamableHttpTransportOptions {
    pub url: String,
    pub headers: Option<Vec<(String, String)>>,
    pub open_get_stream: Option<bool>,
    pub max_message_bytes: Option<f64>,
    pub reconnect: Option<StreamableHttpReconnectOptions>,
}

/// Init fetch (`RequestInit` minimal) — header lowercase; body string.
#[derive(Clone, Debug, Default)]
pub struct HttpFetchInit {
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout_ms: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct HttpResponseBody {
    pub chunks: VecDeque<Vec<u8>>,
    pub cancelled: bool,
}

impl HttpResponseBody {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        HttpResponseBody { chunks: VecDeque::from(vec![bytes]), cancelled: false }
    }

    pub fn from_chunks(chunks: Vec<Vec<u8>>) -> Self {
        HttpResponseBody { chunks: VecDeque::from(chunks), cancelled: false }
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }
}

/// `Response` minimal — status, header lowercase, body.
#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: HttpResponseBody,
}

impl HttpResponse {
    pub fn new(status: u16, headers: Vec<(String, String)>, body: HttpResponseBody) -> Self {
        HttpResponse {
            status,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect(),
            body,
        }
    }

    pub fn ok(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    pub fn header(&self, name: &str) -> Option<String> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == lower)
            .map(|(_, v)| v.clone())
    }

    pub fn text(&mut self) -> String {
        let mut bytes = Vec::new();
        while let Some(chunk) = self.body.chunks.pop_front() {
            bytes.extend_from_slice(&chunk);
        }
        self.body.cancelled = true;
        utf8_lossy(&bytes)
    }

    /// `response.json()` — parse body.
    pub fn json(&mut self) -> Result<Value, McpFailure> {
        let text = self.text();
        serde_json::from_str(&text).map_err(|_| McpFailure::error("Unexpected token in JSON"))
    }

    pub fn cancel(&mut self) {
        self.body.chunks.clear();
        self.body.cancelled = true;
    }
}

pub trait McpFetch {
    fn fetch(&mut self, url: &Url, init: &HttpFetchInit) -> Result<HttpResponse, McpFailure>;
}

fn content_type(response: &mut HttpResponse) -> Option<String> {
    response.header("content-type").map(|v| {
        // `split(";", 1)[0]?.trim().toLowerCase()`
        js_trim(v.split(';').next().unwrap_or("")).to_ascii_lowercase()
    })
}

pub fn needs_authorization(response: &mut HttpResponse) -> bool {
    if response.status == 401 {
        return true;
    }
    if response.status != 403 {
        return false;
    }
    let header = response.header("www-authenticate").unwrap_or_default().to_ascii_lowercase();
    matches_insufficient_scope(&header)
}

fn matches_insufficient_scope(header: &str) -> bool {
    let mut search_from = 0;
    while let Some(pos) = header[search_from..].find("error=") {
        let start = search_from + pos;
        let preceded_ok = match header[..start].chars().next_back() {
            None => true,
            Some(prev) => prev == ',' || is_js_regex_whitespace(prev),
        };
        if preceded_ok {
            let mut rest = &header[start + "error=".len()..];
            if let Some(unquoted) = rest.strip_prefix('"') {
                rest = unquoted;
            }
            if rest.starts_with("insufficient_scope") {
                return true;
            }
        }
        search_from = start + "error=".len();
        if search_from >= header.len() {
            break;
        }
    }
    false
}

/// `describeHttpFailure` (streamable-http.ts:181).
fn describe_http_failure(status: f64, body: &str) -> String {
    let text = js_trim(body);
    let snippet = if text.chars().count() > ERROR_MESSAGE_BODY_CHARS {
        let head: String = text.chars().take(ERROR_MESSAGE_BODY_CHARS - 3).collect();
        format!("{head}...")
    } else {
        text.to_string()
    };
    if snippet.is_empty() {
        format!("MCP HTTP request failed with status {}", js_num_string(status))
    } else {
        format!("MCP HTTP request failed with status {}: {}", js_num_string(status), snippet)
    }
}

#[derive(Clone, Debug, Default)]
struct StreamCursor {
    last_event_id: Option<String>,
    retry_ms: Option<f64>,
    received: bool,
}

/// `StreamableHttpTransport` (streamable-http.ts:194).
pub struct StreamableHttpTransport {
    pub url: Url,
    pub options: StreamableHttpTransportOptions,
    fetcher: Box<dyn McpFetch>,
    auth: Option<Box<dyn AuthProvider>>,
    started: bool,
    closed: bool,
    session_id: Option<String>,
    protocol_version: Option<String>,
    get_stream_started: bool,
    last_token: Option<String>,
    events: EventQueue,
}

impl StreamableHttpTransport {
    pub fn new(
        options: StreamableHttpTransportOptions,
        fetcher: Box<dyn McpFetch>,
        auth: Option<Box<dyn AuthProvider>>,
    ) -> Result<Self, McpFailure> {
        let url = Url::parse_js(&options.url)?;
        Ok(StreamableHttpTransport {
            url,
            options,
            fetcher,
            auth,
            started: false,
            closed: false,
            session_id: None,
            protocol_version: None,
            get_stream_started: false,
            last_token: None,
            events: EventQueue::new(),
        })
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// `start` (streamable-http.ts:221).
    pub fn start(&mut self) -> Result<(), McpFailure> {
        if self.started {
            return Err(McpFailure::error("MCP Streamable HTTP transport already started"));
        }
        if self.closed {
            return Err(McpFailure::connection_closed_default());
        }
        self.started = true;
        Ok(())
    }

    pub fn set_protocol_version(&mut self, version: &str) {
        self.protocol_version = Some(version.to_string());
    }

    /// `send` (streamable-http.ts:231).
    pub fn send(
        &mut self,
        message: &JsonRpcMessage,
        options: &McpTransportSendOptions,
    ) -> Result<(), McpFailure> {
        if !self.started || self.closed {
            return Err(McpFailure::connection_closed_default());
        }
        let mut init = HttpFetchInit {
            method: "POST".to_string(),
            headers: vec![
                ("accept".to_string(), "application/json, text/event-stream".to_string()),
                ("content-type".to_string(), "application/json".to_string()),
            ],
            body: Some(crate::jscompat::json_stringify(&message.to_value())),
            timeout_ms: None,
        };
        let mut response = self.authorized_fetch(&mut init, options.aborted)?;
        self.check_response(&mut response)?;
        self.capture_session(&response);

        if !is_json_rpc_request(&message.to_value()) {
            response.cancel();
            if message.method() == Some("notifications/initialized") {
                self.start_get_stream();
            }
            return Ok(());
        }
        let method = message.method().unwrap_or_default().to_string();
        if response.status == 202 || response.status == 204 {
            return Err(McpFailure::http(
                response.status as f64,
                format!("MCP server accepted request {method} without a response"),
            ));
        }
        let type_ = content_type(&mut response);
        if type_.as_deref() == Some("application/json") {
            let body = response.json()?;
            let items: Vec<Value> = match body {
                Value::Array(items) => items,
                other => vec![other],
            };
            for item in &items {
                let message = parse_json_rpc_message(item)?;
                self.events.push_message(message);
            }
            return Ok(());
        }
        if type_.as_deref() == Some("text/event-stream") && !response.body.is_empty() {
            let body = std::mem::take(&mut response.body);
            let request_id = match message {
                JsonRpcMessage::Request { id, .. } => id.clone(),
                _ => JsonRpcId::Num(0.0),
            };
            self.consume_response_stream(body, request_id);
            return Ok(());
        }
        response.cancel();
        Err(McpFailure::http(
            response.status as f64,
            format!(
                "Unsupported MCP response content type: {}",
                type_.unwrap_or_else(|| "missing".to_string())
            ),
        ))
    }

    pub fn close(&mut self) -> Result<(), McpFailure> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        if self.started && self.session_id.is_some() {
            let headers = self.build_headers(Vec::new(), self.last_token.clone());
            let init = HttpFetchInit {
                method: "DELETE".to_string(),
                headers,
                body: None,
                timeout_ms: Some(1_000.0),
            };
            if let Ok(mut response) = self.fetcher.fetch(&self.url, &init) {
                response.cancel();
            }
        }
        self.events.push_close();
        Ok(())
    }

    fn authorized_fetch(
        &mut self,
        init: &mut HttpFetchInit,
        signal_aborted: bool,
    ) -> Result<HttpResponse, McpFailure> {
        let mut attempt = 0.0;
        loop {
            let (extra_headers, _token) = self.headers(&init.headers)?;
            init.headers = extra_headers;
            if signal_aborted {
                return Err(McpFailure::abort_default());
            }
            let response = self.fetcher.fetch(&self.url, init);
            let has_unauthorized_hook = self
                .auth
                .as_ref()
                .map(|a| a.has_on_unauthorized())
                .unwrap_or(false);
            let needs = match &response {
                Ok(response) => has_unauthorized_hook && needs_authorization(&mut response.clone()),
                Err(_) => false,
            };
            if attempt > 0.0 || !has_unauthorized_hook || !needs {
                return response;
            }
            let mut response = response.expect("response available");
            let context = UnauthorizedContext {
                status: response.status,
                www_authenticate: response.header("www-authenticate"),
                server_url: self.url.href(),
                token: self.last_token.clone(),
            };
            let outcome = self
                .auth
                .as_mut()
                .expect("auth available")
                .on_unauthorized(&context);
            // finally { await discard(response) }
            response.cancel();
            outcome?;
            attempt += 1.0;
        }
    }

    fn headers(
        &mut self,
        extra: &[(String, String)],
    ) -> Result<(Vec<(String, String)>, Option<String>), McpFailure> {
        let token = match self.auth.as_mut() {
            Some(auth) => auth.token()?,
            None => None,
        };
        self.last_token = token.clone();
        Ok((self.build_headers(extra.to_vec(), token.clone()), token))
    }

    fn build_headers(
        &self,
        extra: Vec<(String, String)>,
        token: Option<String>,
    ) -> Vec<(String, String)> {
        let mut headers: Vec<(String, String)> = self
            .options
            .headers
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        for (name, value) in extra {
            set_header(&mut headers, &name.to_ascii_lowercase(), &value);
        }
        if let Some(session) = &self.session_id {
            set_header(&mut headers, "mcp-session-id", session);
        }
        if let Some(version) = &self.protocol_version {
            set_header(&mut headers, "mcp-protocol-version", version);
        }
        if let Some(token) = token {
            set_header(&mut headers, "authorization", &format!("Bearer {token}"));
        }
        headers
    }

    /// `captureSession` (streamable-http.ts:334).
    fn capture_session(&mut self, response: &HttpResponse) {
        if let Some(session) = response.header("mcp-session-id") {
            if !session.is_empty() {
                self.session_id = Some(session);
            }
        }
    }

    /// `checkResponse` (streamable-http.ts:339).
    fn check_response(&mut self, response: &mut HttpResponse) -> Result<(), McpFailure> {
        if response.ok() {
            return Ok(());
        }
        let body = truncate_chars(&response.text(), MAX_ERROR_BODY_BYTES);
        if response.status == 401 {
            return Err(McpFailure::auth_required(body, response.header("www-authenticate")));
        }
        if response.status == 404 && self.session_id.is_some() {
            return Err(McpFailure::session_expired(body));
        }
        Err(McpFailure::http_with_body(
            response.status as f64,
            describe_http_failure(response.status as f64, &body),
            body,
        ))
    }

    fn consume_sse(
        &mut self,
        body: HttpResponseBody,
        cursor: &mut StreamCursor,
        mut on_message: Option<&mut dyn FnMut(&JsonRpcMessage)>,
    ) -> Result<(), McpFailure> {
        let mut received_events: Vec<SseEvent> = Vec::new();
        {
            let mut on_id = |id: &str| {
                cursor.last_event_id = Some(id.to_string());
            };
            let mut on_retry = |delay_ms: f64| {
                cursor.retry_ms = Some(delay_ms);
            };
            let max_event_bytes = self.options.max_message_bytes.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES);
            let mut handlers = ConsumeSseHandlers {
                max_event_bytes: Some(max_event_bytes),
                on_event: &mut |event| received_events.push(event),
                on_id: Some(&mut on_id),
                on_retry: Some(&mut on_retry),
            };
            consume_sse_stream(body.chunks.into_iter(), &mut handlers)?;
        }
        for event in received_events {
            cursor.received = true;
            if js_trim(&event.data).is_empty()
                || (event.event.is_some() && event.event.as_deref() != Some("message"))
            {
                continue;
            }
            let parsed: Result<JsonRpcMessage, McpFailure> =
                serde_json::from_str::<Value>(&event.data)
                    .map_err(|_| McpFailure::error("Unexpected token in JSON"))
                    .and_then(|value| parse_json_rpc_message(&value));
            match parsed {
                Ok(message) => {
                    if let Some(on_message) = on_message.as_mut() {
                        on_message(&message);
                    }
                    self.events.push_message(message);
                }
                Err(error) => self.events.push_error(error),
            }
        }
        Ok(())
    }

    fn consume_response_stream(&mut self, body: HttpResponseBody, request_id: JsonRpcId) {
        let mut cursor = StreamCursor::default();
        let mut answered = false;
        let mut stream: Option<HttpResponseBody> = Some(body);
        let mut failure: Option<McpFailure> = None;
        let mut attempt: f64 = 0.0;
        loop {
            if let Some(body) = stream.take() {
                let mut answered_marker = |message: &JsonRpcMessage| {
                    if let JsonRpcMessage::Response(response) = message {
                        if is_json_rpc_response(&message.to_value())
                            && response.id().same(&request_id)
                        {
                            answered = true;
                        }
                    }
                };
                match self.consume_sse(body, &mut cursor, Some(&mut answered_marker)) {
                    Ok(()) => failure = None,
                    Err(error) => failure = Some(error),
                }
            }
            if answered || self.closed {
                return;
            }
            if let Some(error) = &failure {
                if !error.is_retryable_network() {
                    break;
                }
            }
            if cursor.last_event_id.is_none() || attempt >= self.max_retries() {
                break;
            }
            if cursor.received {
                attempt = 0.0;
            }
            cursor.received = false;
            let delay = self.reconnect_delay(attempt, cursor.retry_ms);
            attempt += 1.0;
            if self.closed {
                return;
            }
            let _ = delay;
            match self.open_sse_stream(cursor.last_event_id.clone()) {
                Ok(Some(body)) => stream = Some(body),
                Ok(None) => stream = None,
                Err(error) => {
                    failure = Some(error.clone());
                    if !error.is_retryable_network() {
                        break;
                    }
                    stream = None;
                }
            }
        }
        if self.closed {
            return;
        }
        let reason = match &failure {
            None => "stream ended without a response".to_string(),
            Some(error) => error.message(),
        };
        self.events.push_message(JsonRpcMessage::Response(JsonRpcResponse::Error {
            id: request_id,
            error: JsonRpcErrorObject {
                code: CODE_INTERNAL_ERROR,
                message: format!("MCP response stream failed: {reason}"),
                data: None,
            },
        }));
    }

    /// `startGetStream` (streamable-http.ts:423).
    fn start_get_stream(&mut self) {
        if self.options.open_get_stream == Some(false)
            || self.get_stream_started
            || self.closed
        {
            return;
        }
        self.get_stream_started = true;
        self.run_get_stream();
    }

    fn run_get_stream(&mut self) {
        let mut cursor = StreamCursor::default();
        let mut attempt: f64 = 0.0;
        while !self.closed {
            match self.open_sse_stream(cursor.last_event_id.clone()) {
                Ok(Some(stream)) => {
                    let opened_at = 0.0;
                    match self.consume_sse(stream, &mut cursor, None) {
                        Ok(()) => {}
                        Err(error) => {
                            if self.closed {
                                return;
                            }
                            if !error.is_retryable_network() {
                                self.emit_error(error);
                                return;
                            }
                        }
                    }
                    if cursor.received || 0.0 - opened_at > self.max_delay() {
                        attempt = 0.0;
                    }
                }
                Ok(None) => return,
                Err(error) => {
                    if self.closed {
                        return;
                    }
                    if !error.is_retryable_network() {
                        self.emit_error(error);
                        return;
                    }
                }
            }
            cursor.received = false;
            if attempt >= self.max_retries() {
                self.emit_error(McpFailure::error(
                    "MCP server-to-client stream dropped and could not be reopened",
                ));
                return;
            }
            let delay = self.reconnect_delay(attempt, cursor.retry_ms);
            attempt += 1.0;
            let _ = delay;
            if self.closed {
                return;
            }
        }
    }

    fn open_sse_stream(
        &mut self,
        last_event_id: Option<String>,
    ) -> Result<Option<HttpResponseBody>, McpFailure> {
        let mut extra: Vec<(String, String)> =
            vec![("accept".to_string(), "text/event-stream".to_string())];
        if let Some(last_event_id) = last_event_id {
            extra.push(("last-event-id".to_string(), last_event_id));
        }
        let mut init = HttpFetchInit {
            method: "GET".to_string(),
            headers: extra,
            body: None,
            timeout_ms: None,
        };
        let mut response = self.authorized_fetch(&mut init, false)?;
        if response.status == 405 {
            response.cancel();
            return Ok(None);
        }
        self.check_response(&mut response)?;
        self.capture_session(&response);
        let type_ = content_type(&mut response);
        if type_.as_deref() != Some("text/event-stream") || response.body.is_empty() {
            let status = response.status;
            response.cancel();
            return Err(McpFailure::http(
                status as f64,
                format!(
                    "Unsupported MCP GET response content type: {}",
                    type_.unwrap_or_else(|| "missing".to_string())
                ),
            ));
        }
        Ok(Some(std::mem::take(&mut response.body)))
    }

    fn reconnect_delay(&self, attempt: f64, server_delay_ms: Option<f64>) -> f64 {
        if let Some(server_delay_ms) = server_delay_ms {
            return server_delay_ms;
        }
        let initial = self
            .options
            .reconnect
            .as_ref()
            .and_then(|r| r.initial_delay_ms)
            .unwrap_or(DEFAULT_RECONNECT_INITIAL_DELAY_MS);
        (initial * 2.0f64.powf(attempt)).min(self.max_delay())
    }

    fn max_delay(&self) -> f64 {
        self.options
            .reconnect
            .as_ref()
            .and_then(|r| r.max_delay_ms)
            .unwrap_or(DEFAULT_RECONNECT_MAX_DELAY_MS)
    }

    fn max_retries(&self) -> f64 {
        self.options
            .reconnect
            .as_ref()
            .and_then(|r| r.max_retries)
            .unwrap_or(DEFAULT_RECONNECT_MAX_RETRIES)
    }

    pub fn poll_event(&mut self) -> Option<IncomingEvent> {
        self.events.next()
    }

    fn emit_error(&mut self, error: McpFailure) {
        self.events.push_error(error);
    }
}

impl McpTransport for StreamableHttpTransport {
    fn start(&mut self) -> Result<(), McpFailure> {
        StreamableHttpTransport::start(self)
    }

    fn send(
        &mut self,
        message: &JsonRpcMessage,
        options: &McpTransportSendOptions,
    ) -> Result<(), McpFailure> {
        StreamableHttpTransport::send(self, message, options)
    }

    fn close(&mut self) -> Result<(), McpFailure> {
        StreamableHttpTransport::close(self)
    }

    fn set_protocol_version(&mut self, version: &str) {
        StreamableHttpTransport::set_protocol_version(self, version)
    }

    fn poll_event(&mut self) -> Option<IncomingEvent> {
        StreamableHttpTransport::poll_event(self)
    }
}

fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    match headers.iter_mut().find(|(k, _)| k == name) {
        Some(entry) => entry.1 = value.to_string(),
        None => headers.push((name.to_string(), value.to_string())),
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}
