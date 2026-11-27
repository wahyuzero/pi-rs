use std::cell::RefCell;
use std::rc::Rc;

use crate::errors::{response_error_from, McpFailure};
use crate::jscompat::{is_object, js_number_value, new_object, spread_into};
use crate::protocol::jsonrpc::{
    is_finite_number, is_json_rpc_notification, is_json_rpc_request, is_json_rpc_response,
    mcp_abort_error, mcp_connection_closed_error, mcp_connection_closed_error_with,
    mcp_timeout_error, JsonRpcErrorObject, JsonRpcId, JsonRpcMessage, JsonRpcResponse,
    CODE_INVALID_REQUEST, CODE_INTERNAL_ERROR, CODE_METHOD_NOT_FOUND,
};
use crate::protocol::types::{is_supported_protocol_version, LATEST_PROTOCOL_VERSION};
use crate::transports::transport::{IncomingEvent, McpTransport, McpTransportSendOptions};
use serde_json::Value;

/// `DEFAULT_REQUEST_TIMEOUT_MS` (client.ts:38).
pub const DEFAULT_REQUEST_TIMEOUT_MS: f64 = 30_000.0;
/// `MAX_LIST_PAGES` (client.ts:39).
pub const MAX_LIST_PAGES: f64 = 1_000.0;

/// `ClientState` (client.ts:41).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientState {
    Idle,
    Connecting,
    Connected,
    Closed,
}

impl ClientState {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClientState::Idle => "idle",
            ClientState::Connecting => "connecting",
            ClientState::Connected => "connected",
            ClientState::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AbortState {
    pub aborted: bool,
    pub reason: Option<String>,
}

impl AbortState {
    pub fn new() -> Rc<RefCell<AbortState>> {
        Rc::new(RefCell::new(AbortState::default()))
    }
}

#[derive(Clone)]
pub enum RootsSource {
    List(Value),
    Function(Rc<RefCell<Option<Value>>>),
}

/// `McpClientOptions` (client.ts:47).
#[derive(Clone, Default)]
pub struct McpClientOptions {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub capabilities: Option<Value>,
    pub protocol_version: Option<String>,
    pub request_timeout_ms: Option<f64>,
    pub roots: Option<RootsSource>,
}

/// `McpRequestOptions` (client.ts:54).
#[derive(Clone, Default)]
pub struct McpRequestOptions {
    pub signal: Option<Rc<RefCell<AbortState>>>,
    pub timeout_ms: Option<f64>,
    pub on_progress: bool,
}

struct PendingRequest {
    timeout_ms: f64,
    timer_slot: Option<u64>,
    cancellable: bool,
    progress_token: Option<JsonRpcId>,
}

struct TimerSlot {
    slot: u64,
    state: TimerSlotState,
    id: JsonRpcId,
    timeout_ms: f64,
    cancellable: bool,
}

enum TimerSlotState {
    Pending,
    Cleared,
    Fired,
}

/// Handler request server (`RequestHandler`, client.ts:45).
pub type RequestHandler =
    Box<dyn FnMut(Option<&Value>, &Rc<RefCell<AbortState>>) -> Result<Value, McpFailure>>;

pub type NotificationListener = Box<dyn FnMut(Option<&Value>)>;

/// Listener error (`ErrorListener`).
pub type ErrorListener = Box<dyn FnMut(&McpFailure)>;

/// Listener close (`CloseListener`).
pub type CloseListener = Box<dyn FnMut()>;

/// `McpClient` (client.ts:155).
pub struct McpClient {
    pub options: McpClientOptions,
    state: ClientState,
    transport: Option<Box<dyn McpTransport>>,
    next_request_id: f64,
    server_info: Option<Value>,
    server_capabilities: Option<Value>,
    instructions: Option<String>,
    protocol_version: Option<String>,
    /// `pending` — insertion order Map JS.
    pending: Vec<(JsonRpcId, PendingRequest)>,
    outcomes: Vec<(JsonRpcId, Result<Value, McpFailure>)>,
    progress_requests: Vec<(JsonRpcId, JsonRpcId)>,
    incoming: Vec<(JsonRpcId, Rc<RefCell<AbortState>>)>,
    request_handlers: Vec<(String, RequestHandler)>,
    notification_listeners: Vec<(String, Vec<NotificationListener>)>,
    error_listeners: Vec<ErrorListener>,
    close_listeners: Vec<CloseListener>,
    timer_slots: Vec<TimerSlot>,
    next_timer_slot: u64,
}

impl McpClient {
    pub fn new(options: McpClientOptions) -> Self {
        let mut client = McpClient {
            options,
            state: ClientState::Idle,
            transport: None,
            next_request_id: 1.0,
            server_info: None,
            server_capabilities: None,
            instructions: None,
            protocol_version: None,
            pending: Vec::new(),
            outcomes: Vec::new(),
            progress_requests: Vec::new(),
            incoming: Vec::new(),
            request_handlers: Vec::new(),
            notification_listeners: Vec::new(),
            error_listeners: Vec::new(),
            close_listeners: Vec::new(),
            timer_slots: Vec::new(),
            next_timer_slot: 1,
        };
        client.request_handlers.push((
            "ping".to_string(),
            Box::new(|_params, _signal| Ok(Value::Object(new_object()))),
        ));
        if client.options.roots.is_some() {
            let roots_source = client.options.roots.clone();
            client.request_handlers.push((
                "roots/list".to_string(),
                Box::new(move |_params, _signal| {
                    // `{ roots: [...(typeof roots === "function" ? await roots() : roots)] }`
                    let value = match &roots_source {
                        Some(RootsSource::List(v)) => v.clone(),
                        Some(RootsSource::Function(cell)) => {
                            cell.borrow().clone().unwrap_or(Value::Array(Vec::new()))
                        }
                        None => Value::Array(Vec::new()),
                    };
                    let items = match value {
                        Value::Array(items) => items,
                        other => vec![other],
                    };
                    let mut result = new_object();
                    result.insert("roots".to_string(), Value::Array(items));
                    Ok(Value::Object(result))
                }),
            ));
        }
        client
    }

    pub fn connection_state(&self) -> ClientState {
        self.state
    }

    pub fn server_info(&self) -> Option<&Value> {
        self.server_info.as_ref()
    }

    pub fn server_capabilities(&self) -> Option<&Value> {
        self.server_capabilities.as_ref()
    }

    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    pub fn protocol_version(&self) -> Option<&str> {
        self.protocol_version.as_deref()
    }

    pub fn set_request_handler(&mut self, method: &str, handler: RequestHandler) {
        match self.request_handlers.iter_mut().find(|(m, _)| m == method) {
            Some(entry) => entry.1 = handler,
            None => self.request_handlers.push((method.to_string(), handler)),
        }
    }

    /// `onNotification` (client.ts:271) — Set per method (insertion order).
    pub fn on_notification(&mut self, method: &str, listener: NotificationListener) {
        match self
            .notification_listeners
            .iter_mut()
            .find(|(m, _)| m == method)
        {
            Some((_, listeners)) => listeners.push(listener),
            None => self
                .notification_listeners
                .push((method.to_string(), vec![listener])),
        }
    }

    /// `onError` (client.ts:281).
    pub fn on_error(&mut self, listener: ErrorListener) {
        self.error_listeners.push(listener);
    }

    /// `onClose` (client.ts:287).
    pub fn on_close(&mut self, listener: CloseListener) {
        self.close_listeners.push(listener);
    }

    // ------------------------------------------------------------------
    // connect / request / notify
    // ------------------------------------------------------------------

    /// `connect` (client.ts:204) — `Cannot connect MCP client in ${state} state`.
    pub fn connect(&mut self, transport: Box<dyn McpTransport>) -> Result<Value, McpFailure> {
        if self.state != ClientState::Idle {
            return Err(McpFailure::error(format!(
                "Cannot connect MCP client in {} state",
                self.state.as_str()
            )));
        }
        self.state = ClientState::Connecting;
        self.transport = Some(transport);
        match self.connect_inner() {
            Ok(result) => Ok(result),
            Err(error) => {
                // `await this.close().catch(() => {})`
                let _ = self.close();
                Err(error)
            }
        }
    }

    fn connect_inner(&mut self) -> Result<Value, McpFailure> {
        self.require_transport(true)?;
        self.transport
            .as_mut()
            .expect("transport available")
            .start()?;
        let mut capabilities = new_object();
        if let Some(caps) = &self.options.capabilities {
            if is_object(caps) {
                spread_into(&mut capabilities, caps);
            }
        }
        if self.options.roots.is_some() && !capabilities.contains_key("roots") {
            capabilities.insert("roots".to_string(), Value::Object(new_object()));
        }
        let mut client_info = new_object();
        client_info.insert("name".to_string(), Value::String(self.options.name.clone()));
        client_info
            .insert("version".to_string(), Value::String(self.options.version.clone()));
        if let Some(title) = &self.options.title {
            client_info.insert("title".to_string(), Value::String(title.clone()));
        }
        let mut params = new_object();
        params.insert(
            "protocolVersion".to_string(),
            Value::String(
                self.options
                    .protocol_version
                    .clone()
                    .unwrap_or_else(|| LATEST_PROTOCOL_VERSION.to_string()),
            ),
        );
        params.insert("capabilities".to_string(), Value::Object(capabilities));
        params.insert("clientInfo".to_string(), Value::Object(client_info));
        let value = self.run_request(
            "initialize",
            Some(Value::Object(params)),
            McpRequestOptions::default(),
            true,
        )?;
        let result = validate_initialize_result(&value)?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !is_supported_protocol_version(&protocol_version) {
            return Err(McpFailure::error(format!(
                "MCP server selected unsupported protocol version {protocol_version}"
            )));
        }
        self.protocol_version = Some(protocol_version.clone());
        self.server_info = result.get("serverInfo").cloned();
        self.server_capabilities = result.get("capabilities").cloned();
        self.instructions = result.get("instructions").and_then(Value::as_str).map(str::to_string);
        if let Some(transport) = self.transport.as_mut() {
            transport.set_protocol_version(&protocol_version);
        }
        self.notify_internal("notifications/initialized", None, true)?;
        self.state = ClientState::Connected;
        Ok(result)
    }

    fn run_request(
        &mut self,
        method: &str,
        params: Option<Value>,
        options: McpRequestOptions,
        allow_connecting: bool,
    ) -> Result<Value, McpFailure> {
        let id = self.issue_request(method, params, options, allow_connecting)?;
        match self.pump_until_outcome(&id) {
            Some(outcome) => outcome,
            None => Err(McpFailure::error("request still pending")),
        }
    }

    pub fn request(
        &mut self,
        method: &str,
        params: Option<Value>,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        self.run_request(method, params, options, false)
    }

    /// `notify` (client.ts:260).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), McpFailure> {
        self.notify_internal(method, params, false)
    }

    pub fn issue_request(
        &mut self,
        method: &str,
        params: Option<Value>,
        options: McpRequestOptions,
        allow_connecting: bool,
    ) -> Result<JsonRpcId, McpFailure> {
        self.require_transport(allow_connecting)?;
        if let Some(signal) = &options.signal {
            if signal.borrow().aborted {
                return Err(mcp_abort_error());
            }
        }
        let id = JsonRpcId::Num(self.next_request_id);
        self.next_request_id += 1.0;
        let progress_token = if options.on_progress { Some(id.clone()) } else { None };
        let request_params = match &progress_token {
            None => params,
            Some(token) => {
                // `{ ...params, _meta: { ...(isObject(params?._meta) ? params._meta : {}), progressToken } }`
                let mut merged = new_object();
                if let Some(params) = &params {
                    if is_object(params) {
                        spread_into(&mut merged, params);
                    }
                }
                let mut meta = new_object();
                if let Some(params) = &params {
                    if let Some(existing) = params.get("_meta") {
                        if is_object(existing) {
                            spread_into(&mut meta, existing);
                        }
                    }
                }
                meta.insert("progressToken".to_string(), token.to_value());
                merged.insert("_meta".to_string(), Value::Object(meta));
                Some(Value::Object(merged))
            }
        };
        let message = JsonRpcMessage::Request {
            id: id.clone(),
            method: method.to_string(),
            params: request_params,
        };
        let timeout_ms = options
            .timeout_ms
            .or(self.options.request_timeout_ms)
            .unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
        self.pending.push((
            id.clone(),
            PendingRequest {
                timeout_ms,
                timer_slot: None,
                cancellable: method != "initialize",
                progress_token: progress_token.clone(),
            },
        ));
        if let Some(token) = &progress_token {
            self.progress_requests.push((token.clone(), id.clone()));
        }
        self.arm_timeout(&id);
        // transport.send(...).catch(error => this.cancelPending(id, error, false))
        let send_result = self
            .transport
            .as_mut()
            .expect("transport available")
            .send(&message, &McpTransportSendOptions::none());
        if let Err(error) = send_result {
            self.cancel_pending(&id, error, false, None);
        }
        Ok(id)
    }

    fn notify_internal(
        &mut self,
        method: &str,
        params: Option<Value>,
        allow_connecting: bool,
    ) -> Result<(), McpFailure> {
        self.require_transport(allow_connecting)?;
        let message = JsonRpcMessage::Notification { method: method.to_string(), params };
        self.transport
            .as_mut()
            .expect("transport available")
            .send(&message, &McpTransportSendOptions::none())
    }

    /// `requireTransport` (client.ts:458) — `MCP client is ${state}`.
    fn require_transport(&self, allow_connecting: bool) -> Result<(), McpFailure> {
        let transport_ready = self.transport.is_some()
            && (self.state == ClientState::Connected
                || (allow_connecting && self.state == ClientState::Connecting));
        if transport_ready {
            Ok(())
        } else {
            Err(mcp_connection_closed_error_with(format!(
                "MCP client is {}",
                self.state.as_str()
            )))
        }
    }

    pub fn pump_once(&mut self) -> bool {
        let Some(event) = self.transport.as_mut().and_then(|t| t.poll_event()) else {
            return false;
        };
        match event {
            IncomingEvent::Message(message) => self.handle_message(message),
            IncomingEvent::Error(error) => self.emit_error(error),
            IncomingEvent::Close => self.handle_transport_close(),
        }
        true
    }

    pub fn pump(&mut self) {
        while self.pump_once() {}
    }

    pub fn pump_until_outcome(&mut self, id: &JsonRpcId) -> Option<Result<Value, McpFailure>> {
        loop {
            if let Some(outcome) = self.take_outcome(id) {
                return Some(outcome);
            }
            if !self.pump_once() {
                return self.take_outcome(id);
            }
        }
    }

    pub fn take_outcome(&mut self, id: &JsonRpcId) -> Option<Result<Value, McpFailure>> {
        let index = self.outcomes.iter().position(|(key, _)| key.same(id))?;
        Some(self.outcomes.remove(index).1)
    }

    // ------------------------------------------------------------------
    // Timer virtual (setTimeout/clearTimeout)
    // ------------------------------------------------------------------

    fn arm_timeout(&mut self, id: &JsonRpcId) {
        let Some((_, entry)) = self.pending.iter_mut().find(|(key, _)| key.same(id)) else {
            return;
        };
        if let Some(old_slot) = entry.timer_slot.take() {
            if let Some(timer) = self
                .timer_slots
                .iter_mut()
                .find(|t| t.slot == old_slot && matches!(t.state, TimerSlotState::Pending))
            {
                timer.state = TimerSlotState::Cleared;
            }
        }
        let timeout_ms = entry.timeout_ms;
        if !timeout_ms.is_finite() || timeout_ms <= 0.0 {
            return;
        }
        let slot = self.next_timer_slot;
        self.next_timer_slot += 1;
        let cancellable = entry.cancellable;
        entry.timer_slot = Some(slot);
        self.timer_slots.push(TimerSlot {
            slot,
            state: TimerSlotState::Pending,
            id: id.clone(),
            timeout_ms,
            cancellable,
        });
    }

    pub fn pending_timer_slots(&self) -> Vec<u64> {
        self.timer_slots
            .iter()
            .filter(|t| matches!(t.state, TimerSlotState::Pending))
            .map(|t| t.slot)
            .collect()
    }

    pub fn fire_timer(&mut self, slot: u64) {
        let Some(timer) = self.timer_slots.iter_mut().find(|t| {
            t.slot == slot && matches!(t.state, TimerSlotState::Pending)
        }) else {
            return;
        };
        timer.state = TimerSlotState::Fired;
        let id = timer.id.clone();
        let timeout_ms = timer.timeout_ms;
        let cancellable = timer.cancellable;
        self.cancel_pending(
            &id,
            mcp_timeout_error(timeout_ms),
            cancellable,
            Some("Request timed out".to_string()),
        );
    }

    pub fn fire_all_timers(&mut self) {
        for slot in self.pending_timer_slots() {
            self.fire_timer(slot);
        }
    }

    // ------------------------------------------------------------------
    // Abort
    // ------------------------------------------------------------------

    /// Listener "abort" (client.ts:424) —
    /// `cancelPending(id, new McpAbortError(), method !== "initialize", String(options.signal?.reason ?? "Aborted"))`.
    pub fn abort_request_signal(&mut self, id: &JsonRpcId, reason: Option<String>) {
        let notify_server = {
            let Some((_, entry)) = self.pending.iter().find(|(key, _)| key.same(id)) else {
                return;
            };
            entry.cancellable
        };
        let reason = reason.unwrap_or_else(|| "Aborted".to_string());
        self.cancel_pending(id, mcp_abort_error(), notify_server, Some(reason));
    }

    // ------------------------------------------------------------------
    // close
    // ------------------------------------------------------------------

    /// `close` (client.ts:388).
    pub fn close(&mut self) -> Result<(), McpFailure> {
        let transport = self.transport.take();
        self.mark_closed(mcp_connection_closed_error());
        match transport {
            Some(mut transport) => transport.close(),
            None => Ok(()),
        }
    }

    /// `handleMessage` (client.ts:465).
    fn handle_message(&mut self, message: JsonRpcMessage) {
        if is_json_rpc_response(&message.to_value()) {
            if let JsonRpcMessage::Response(response) = message {
                self.handle_response(response);
            }
            return;
        }
        if is_json_rpc_request(&message.to_value()) {
            if let JsonRpcMessage::Request { id, method, params } = message {
                self.handle_request(id, method, params);
            }
            return;
        }
        if is_json_rpc_notification(&message.to_value()) {
            if let JsonRpcMessage::Notification { method, params } = message {
                self.handle_notification(&method, params.as_ref());
            }
            return;
        }
        self.emit_error(McpFailure::mcp(CODE_INVALID_REQUEST, "Received invalid JSON-RPC message"));
    }

    /// `handleResponse` (client.ts:481).
    fn handle_response(&mut self, response: JsonRpcResponse) {
        let id = response.id().clone();
        if !self.pending.iter().any(|(key, _)| key.same(&id)) {
            self.emit_error(McpFailure::error(format!(
                "Received response for unknown MCP request {}",
                id.to_js_string()
            )));
            return;
        }
        self.remove_pending(&id);
        let outcome = match response {
            JsonRpcResponse::Success { result, .. } => Ok(result),
            JsonRpcResponse::Error { error, .. } => {
                Err(McpFailure::mcp_with_data(error.code, error.message, error.data))
            }
        };
        self.outcomes.push((id, outcome));
    }

    fn handle_request(&mut self, id: JsonRpcId, method: String, params: Option<Value>) {
        if self.transport.is_none() {
            return;
        }
        let handler_index = self.request_handlers.iter().position(|(m, _)| *m == method);
        let Some(index) = handler_index else {
            let response = JsonRpcMessage::Response(JsonRpcResponse::Error {
                id: id.clone(),
                error: JsonRpcErrorObject {
                    code: CODE_METHOD_NOT_FOUND,
                    message: format!("Method not found: {method}"),
                    data: None,
                },
            });
            if let Err(error) = self
                .transport
                .as_mut()
                .expect("transport available")
                .send(&response, &McpTransportSendOptions::none())
            {
                self.emit_error(error);
            }
            return;
        };
        let signal = AbortState::new();
        self.incoming.push((id.clone(), signal.clone()));
        let placeholder: RequestHandler = Box::new(|_, _| Ok(Value::Object(new_object())));
        let mut handler = std::mem::replace(&mut self.request_handlers[index].1, placeholder);
        let result = handler(params.as_ref(), &signal);
        self.request_handlers[index].1 = handler;
        let response = match &result {
            Ok(value) => JsonRpcMessage::Response(JsonRpcResponse::Success {
                id: id.clone(),
                result: match value {
                    Value::Null => Value::Object(new_object()),
                    other => other.clone(),
                },
            }),
            Err(error) => JsonRpcMessage::Response(JsonRpcResponse::Error {
                id: id.clone(),
                error: response_error_object(error),
            }),
        };
        if let Err(send_error) = self
            .transport
            .as_mut()
            .expect("transport available")
            .send(&response, &McpTransportSendOptions::none())
        {
            self.emit_error(send_error);
        }
        self.incoming.retain(|(key, _)| !key.same(&id));
    }

    fn handle_notification(&mut self, method: &str, params: Option<&Value>) {
        if method == "notifications/progress" {
            self.handle_progress(params);
        } else if method == "notifications/cancelled" {
            self.handle_cancelled(params);
        }
        let count = self
            .notification_listeners
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, listeners)| listeners.len())
            .unwrap_or(0);
        for index in 0..count {
            let listener = match self
                .notification_listeners
                .iter_mut()
                .find(|(m, _)| m == method)
            {
                Some((_, listeners)) => &mut listeners[index],
                None => continue,
            };
            // try { listener(params) } catch (error) { this.emitError(error) }
            listener(params);
        }
    }

    fn handle_progress(&mut self, params: Option<&Value>) {
        let Some(params) = params else { return };
        if !is_object(params)
            || !params.get("progressToken").map(JsonRpcId::is_valid).unwrap_or(false)
            || !params.get("progress").map(is_finite_number).unwrap_or(false)
        {
            return;
        }
        let Some(token) = JsonRpcId::from_value(params.get("progressToken").unwrap_or(&Value::Null))
        else {
            return;
        };
        let Some(request_id) = self
            .progress_requests
            .iter()
            .find(|(key, _)| key.same(&token))
            .map(|(_, value)| value.clone())
        else {
            return;
        };
        if !self.pending.iter().any(|(key, _)| key.same(&request_id)) {
            return;
        }
        self.arm_timeout(&request_id);
    }

    /// `handleCancelled` (client.ts:549) — abort handler server-request.
    fn handle_cancelled(&mut self, params: Option<&Value>) {
        let Some(params) = params else { return };
        if is_object(params) && params.get("requestId").map(JsonRpcId::is_valid).unwrap_or(false) {
            if let Some(request_id) =
                JsonRpcId::from_value(params.get("requestId").unwrap_or(&Value::Null))
            {
                if let Some((_, signal)) = self
                    .incoming
                    .iter_mut()
                    .find(|(key, _)| key.same(&request_id))
                {
                    let reason = params.get("reason").and_then(Value::as_str).map(str::to_string);
                    let mut state = signal.borrow_mut();
                    state.aborted = true;
                    state.reason = reason;
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Pending helpers
    // ------------------------------------------------------------------

    pub fn cancel_pending(
        &mut self,
        id: &JsonRpcId,
        error: McpFailure,
        notify_server: bool,
        reason: Option<String>,
    ) {
        if !self.pending.iter().any(|(key, _)| key.same(id)) {
            return;
        }
        self.remove_pending(id);
        // entry.reject(error)
        self.outcomes.push((id.clone(), Err(error)));
        if notify_server && self.transport.is_some() {
            // `{ requestId: id, ...(reason ? { reason } : {}) }`
            let mut request_id_params = new_object();
            request_id_params.insert("requestId".to_string(), id.to_value());
            if let Some(reason) = reason {
                if !reason.is_empty() {
                    request_id_params.insert("reason".to_string(), Value::String(reason));
                }
            }
            let message = JsonRpcMessage::Notification {
                method: "notifications/cancelled".to_string(),
                params: Some(Value::Object(request_id_params)),
            };
            if let Err(send_error) = self
                .transport
                .as_mut()
                .expect("transport available")
                .send(&message, &McpTransportSendOptions::none())
            {
                self.emit_error(send_error);
            }
        }
    }

    fn remove_pending(&mut self, id: &JsonRpcId) {
        let entry = match self.pending.iter().find(|(key, _)| key.same(id)) {
            Some((_, entry)) => (entry.timer_slot, entry.progress_token.clone()),
            None => return,
        };
        if let Some(slot) = entry.0 {
            if let Some(timer) = self
                .timer_slots
                .iter_mut()
                .find(|t| t.slot == slot && matches!(t.state, TimerSlotState::Pending))
            {
                timer.state = TimerSlotState::Cleared;
            }
        }
        if let Some(token) = entry.1 {
            self.progress_requests.retain(|(key, target)| {
                !(key.same(&token) && target.same(id))
            });
        }
        self.pending.retain(|(key, _)| !key.same(id));
    }

    fn reject_pending(&mut self, error: McpFailure) {
        let ids: Vec<JsonRpcId> = self.pending.iter().map(|(key, _)| key.clone()).collect();
        for id in ids {
            self.remove_pending(&id);
            self.outcomes.push((id, Err(error.clone())));
        }
    }

    // ------------------------------------------------------------------
    // Close & error
    // ------------------------------------------------------------------

    /// `handleTransportClose` (client.ts:592).
    fn handle_transport_close(&mut self) {
        self.mark_closed(mcp_connection_closed_error());
    }

    fn mark_closed(&mut self, error: McpFailure) {
        let was_closed = self.state == ClientState::Closed;
        self.state = ClientState::Closed;
        self.reject_pending(error);
        for (_, signal) in self.incoming.iter() {
            signal.borrow_mut().aborted = true;
        }
        self.incoming.clear();
        if was_closed {
            return;
        }
        for index in 0..self.close_listeners.len() {
            let listener = &mut self.close_listeners[index];
            listener();
        }
    }

    fn emit_error(&mut self, error: McpFailure) {
        for index in 0..self.error_listeners.len() {
            let listener = &mut self.error_listeners[index];
            listener(&error);
        }
    }

    /// `ping` (client.ts:292).
    pub fn ping(&mut self, options: McpRequestOptions) -> Result<Value, McpFailure> {
        self.request("ping", None, options)
    }

    pub fn list_tools(&mut self, options: McpRequestOptions) -> Result<Value, McpFailure> {
        let items = self.list_all("tools/list", "tools", is_tool, options)?;
        Ok(Value::Array(items))
    }

    /// `listResources` (client.ts:301) — listAll + toResource.
    pub fn list_resources(&mut self, options: McpRequestOptions) -> Result<Value, McpFailure> {
        let items = self.list_all("resources/list", "resources", is_resource, options)?;
        Ok(Value::Array(items.iter().map(to_resource).collect()))
    }

    pub fn list_resources_page(
        &mut self,
        cursor: Option<String>,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        let page = self.list_page("resources/list", "resources", is_resource, cursor, options)?;
        Ok(wrap_page(page, "resources", to_resource))
    }

    /// `listResourceTemplates` (client.ts:312).
    pub fn list_resource_templates(
        &mut self,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        let items = self.list_all(
            "resources/templates/list",
            "resourceTemplates",
            is_resource_template,
            options,
        )?;
        Ok(Value::Array(items.iter().map(to_resource_template).collect()))
    }

    /// `listResourceTemplatesPage` (client.ts:322).
    pub fn list_resource_templates_page(
        &mut self,
        cursor: Option<String>,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        let page = self.list_page(
            "resources/templates/list",
            "resourceTemplates",
            is_resource_template,
            cursor,
            options,
        )?;
        Ok(wrap_page(page, "resourceTemplates", to_resource_template))
    }

    /// `readResource` (client.ts:337).
    pub fn read_resource(
        &mut self,
        uri: &str,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        let mut params = new_object();
        params.insert("uri".to_string(), Value::String(uri.to_string()));
        let value = self.request("resources/read", Some(Value::Object(params)), options)?;
        validate_read_resource_result(&value)
    }

    /// `listPage` (client.ts:341).
    fn list_page(
        &mut self,
        method: &str,
        key: &str,
        is_item: fn(&Value) -> bool,
        cursor: Option<String>,
        options: McpRequestOptions,
    ) -> Result<ListPage, McpFailure> {
        let params = cursor.map(|cursor| {
            let mut params = new_object();
            params.insert("cursor".to_string(), Value::String(cursor));
            Value::Object(params)
        });
        let value = self.request(method, params, options)?;
        validate_list_page(method, key, &value, is_item)
    }

    fn list_all(
        &mut self,
        method: &str,
        key: &str,
        is_item: fn(&Value) -> bool,
        options: McpRequestOptions,
    ) -> Result<Vec<Value>, McpFailure> {
        let mut items: Vec<Value> = Vec::new();
        let mut cursors: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut page_number = 0.0;
        while page_number < MAX_LIST_PAGES {
            let page = self.list_page(method, key, is_item, cursor, options.clone())?;
            items.extend(page.items.iter().cloned());
            let Some(next_cursor) = page.next_cursor else {
                return Ok(items);
            };
            if cursors.contains(&next_cursor) {
                return Err(McpFailure::error(format!(
                    "MCP {method} returned duplicate cursor: {next_cursor}"
                )));
            }
            cursors.push(next_cursor.clone());
            cursor = Some(next_cursor);
            page_number += 1.0;
        }
        Err(McpFailure::error(format!(
            "MCP {method} exceeded {} pages",
            js_number_value(MAX_LIST_PAGES).as_i64().unwrap_or(1000)
        )))
    }

    /// `callTool` (client.ts:378).
    pub fn call_tool(
        &mut self,
        name: &str,
        args: Option<Value>,
        options: McpRequestOptions,
    ) -> Result<Value, McpFailure> {
        let mut params = new_object();
        params.insert("name".to_string(), Value::String(name.to_string()));
        if let Some(args) = args {
            params.insert("arguments".to_string(), args);
        }
        let value = self.request("tools/call", Some(Value::Object(params)), options)?;
        validate_call_tool_result(&value)
    }
}

struct ListPage {
    items: Vec<Value>,
    next_cursor: Option<String>,
}

/// `{ resources|resourceTemplates: [...], ...pageCursor(page) }`.
fn wrap_page(
    page: ListPage,
    key: &str,
    transform: fn(&Value) -> Value,
) -> Value {
    let mut result = new_object();
    result.insert(
        key.to_string(),
        Value::Array(page.items.iter().map(transform).collect()),
    );
    if let Some(cursor) = page.next_cursor {
        result.insert("nextCursor".to_string(), Value::String(cursor));
    }
    Value::Object(result)
}

/// `validateInitializeResult` (client.ts:74).
fn validate_initialize_result(value: &Value) -> Result<Value, McpFailure> {
    let server_info_ok = value.get("serverInfo").map(|info| {
        is_object(info)
            && info.get("name").map(Value::is_string).unwrap_or(false)
            && info.get("version").map(Value::is_string).unwrap_or(false)
    }).unwrap_or(false);
    let instructions_ok = match value.get("instructions") {
        Some(v) => v.is_string(),
        None => true,
    };
    if !is_object(value)
        || !value.get("protocolVersion").map(Value::is_string).unwrap_or(false)
        || !value.get("capabilities").map(is_object).unwrap_or(false)
        || !server_info_ok
        || !instructions_ok
    {
        return Err(McpFailure::mcp(CODE_INVALID_REQUEST, "Invalid MCP initialize result"));
    }
    Ok(value.clone())
}

/// `invalid(message)` (client.ts:89).
fn invalid(message: impl Into<String>) -> McpFailure {
    McpFailure::mcp(CODE_INVALID_REQUEST, message)
}

/// `validateListPage` (client.ts:94).
fn validate_list_page(
    method: &str,
    key: &str,
    value: &Value,
    is_item: fn(&Value) -> bool,
) -> Result<ListPage, McpFailure> {
    if !is_object(value) || !value.get(key).map(Value::is_array).unwrap_or(false) {
        return Err(invalid(format!("Invalid MCP {method} result")));
    }
    for item in value.get(key).unwrap().as_array().unwrap() {
        if !is_object(item) || !is_item(item) {
            return Err(invalid(format!("Invalid entry in MCP {method} result")));
        }
    }
    let next_cursor = match value.get("nextCursor") {
        // `=== null || === ""` -> undefined; undefined -> undefined.
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        // nextCursor !== undefined && typeof nextCursor !== "string" -> error.
        Some(_) => return Err(invalid(format!("Invalid MCP {method} cursor"))),
    };
    Ok(ListPage {
        items: value.get(key).unwrap().as_array().unwrap().clone(),
        next_cursor,
    })
}

/// `isTool` (client.ts:111).
fn is_tool(tool: &Value) -> bool {
    tool.get("name").map(Value::is_string).unwrap_or(false)
        && tool.get("inputSchema").map(is_object).unwrap_or(false)
}

fn is_resource(resource: &Value) -> bool {
    resource.get("uri").map(Value::is_string).unwrap_or(false)
        && match resource.get("name") {
            None => true,
            Some(name) => name.is_string(),
        }
}

/// `isResourceTemplate` (client.ts:115).
fn is_resource_template(template: &Value) -> bool {
    template.get("uriTemplate").map(Value::is_string).unwrap_or(false)
        && match template.get("name") {
            None => true,
            Some(name) => name.is_string(),
        }
}

/// `toResource` (client.ts:118) — `{ ...item, name: item.name ?? item.uri }`.
fn to_resource(item: &Value) -> Value {
    let mut result = new_object();
    spread_into(&mut result, item);
    let name = match item.get("name") {
        Some(Value::Null) | None => item.get("uri").cloned().unwrap_or(Value::Null),
        Some(name) => name.clone(),
    };
    result.insert("name".to_string(), name);
    Value::Object(result)
}

/// `toResourceTemplate` (client.ts:122).
fn to_resource_template(item: &Value) -> Value {
    let mut result = new_object();
    spread_into(&mut result, item);
    let name = match item.get("name") {
        Some(Value::Null) | None => item.get("uriTemplate").cloned().unwrap_or(Value::Null),
        Some(name) => name.clone(),
    };
    result.insert("name".to_string(), name);
    Value::Object(result)
}

/// `validateReadResourceResult` (client.ts:130).
fn validate_read_resource_result(value: &Value) -> Result<Value, McpFailure> {
    if !is_object(value) || !value.get("contents").map(Value::is_array).unwrap_or(false) {
        return Err(invalid("Invalid MCP resources/read result"));
    }
    for contents in value.get("contents").unwrap().as_array().unwrap() {
        if !is_object(contents)
            || !contents.get("uri").map(Value::is_string).unwrap_or(false)
            || !(contents.get("text").map(Value::is_string).unwrap_or(false)
                || contents.get("blob").map(Value::is_string).unwrap_or(false))
        {
            return Err(invalid("Invalid contents in MCP resources/read result"));
        }
    }
    Ok(value.clone())
}

fn validate_call_tool_result(value: &Value) -> Result<Value, McpFailure> {
    if !is_object(value)
        || (value.get("content").is_some() && !value.get("content").map(Value::is_array).unwrap_or(false))
    {
        return Err(McpFailure::mcp(CODE_INVALID_REQUEST, "Invalid MCP tools/call result"));
    }
    if value.get("content").is_none() {
        let mut result = new_object();
        spread_into(&mut result, value);
        result.insert("content".to_string(), Value::Array(Vec::new()));
        return Ok(Value::Object(result));
    }
    Ok(value.clone())
}

fn response_error_object(error: &McpFailure) -> JsonRpcErrorObject {
    match error {
        McpFailure::Mcp { code, message, data } => JsonRpcErrorObject {
            code: *code,
            message: message.clone(),
            data: data.clone(),
        },
        other => {
            let normalized = response_error_from(other);
            match normalized {
                McpFailure::Mcp { code, message, data } => {
                    JsonRpcErrorObject { code, message, data }
                }
                _ => JsonRpcErrorObject {
                    code: CODE_INTERNAL_ERROR,
                    message: other.message(),
                    data: None,
                },
            }
        }
    }
}
