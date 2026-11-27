use crate::errors::McpFailure;
use crate::jscompat::{has_key, is_number, is_object, js_num_string, js_number_value, js_trim};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum JsonRpcId {
    Str(String),
    Num(f64),
}

impl JsonRpcId {
    /// `isJsonRpcId` (jsonrpc.ts:89).
    pub fn is_valid(value: &Value) -> bool {
        match value {
            Value::String(_) => true,
            Value::Number(n) => n.as_f64().is_some_and(|f| f.is_finite()),
            _ => false,
        }
    }

    pub fn from_value(value: &Value) -> Option<JsonRpcId> {
        match value {
            Value::String(s) => Some(JsonRpcId::Str(s.clone())),
            Value::Number(n) if n.as_f64().is_some_and(|f| f.is_finite()) => {
                Some(JsonRpcId::Num(n.as_f64().unwrap()))
            }
            _ => None,
        }
    }

    /// `String(id)` — "1", "1.5", "abc".
    pub fn to_js_string(&self) -> String {
        match self {
            JsonRpcId::Str(s) => s.clone(),
            JsonRpcId::Num(n) => js_num_string(*n),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            JsonRpcId::Str(s) => Value::String(s.clone()),
            JsonRpcId::Num(n) => js_number_value(*n),
        }
    }

    pub fn same(&self, other: &JsonRpcId) -> bool {
        self == other
    }
}

pub const JSON_RPC_ERROR_CODES: [(&str, f64); 5] = [
    ("parseError", -32700.0),
    ("invalidRequest", -32600.0),
    ("methodNotFound", -32601.0),
    ("invalidParams", -32602.0),
    ("internalError", -32603.0),
];

pub const CODE_PARSE_ERROR: f64 = -32700.0;
pub const CODE_INVALID_REQUEST: f64 = -32600.0;
pub const CODE_METHOD_NOT_FOUND: f64 = -32601.0;
pub const CODE_INVALID_PARAMS: f64 = -32602.0;
pub const CODE_INTERNAL_ERROR: f64 = -32603.0;

#[derive(Clone, Debug, PartialEq)]
pub struct JsonRpcErrorObject {
    pub code: f64,
    pub message: String,
    pub data: Option<Value>,
}

impl JsonRpcErrorObject {
    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("code".to_string(), js_number_value(self.code));
        obj.insert("message".to_string(), Value::String(self.message.clone()));
        if let Some(data) = &self.data {
            obj.insert("data".to_string(), data.clone());
        }
        Value::Object(obj)
    }
}

/// `JsonRpcResponse` (success | error).
#[derive(Clone, Debug, PartialEq)]
pub enum JsonRpcResponse {
    Success { id: JsonRpcId, result: Value },
    Error { id: JsonRpcId, error: JsonRpcErrorObject },
}

impl JsonRpcResponse {
    pub fn id(&self) -> &JsonRpcId {
        match self {
            JsonRpcResponse::Success { id, .. } | JsonRpcResponse::Error { id, .. } => id,
        }
    }
}

/// `JsonRpcMessage` — request | notification | response.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonRpcMessage {
    Request { id: JsonRpcId, method: String, params: Option<Value> },
    Notification { method: String, params: Option<Value> },
    Response(JsonRpcResponse),
}

impl JsonRpcMessage {
    pub fn method(&self) -> Option<&str> {
        match self {
            JsonRpcMessage::Request { method, .. } | JsonRpcMessage::Notification { method, .. } => {
                Some(method)
            }
            JsonRpcMessage::Response(_) => None,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("jsonrpc".to_string(), Value::String("2.0".to_string()));
        match self {
            JsonRpcMessage::Request { id, method, params } => {
                obj.insert("id".to_string(), id.to_value());
                obj.insert("method".to_string(), Value::String(method.clone()));
                if let Some(p) = params {
                    obj.insert("params".to_string(), p.clone());
                }
            }
            JsonRpcMessage::Notification { method, params } => {
                obj.insert("method".to_string(), Value::String(method.clone()));
                if let Some(p) = params {
                    obj.insert("params".to_string(), p.clone());
                }
            }
            JsonRpcMessage::Response(JsonRpcResponse::Success { id, result }) => {
                obj.insert("id".to_string(), id.to_value());
                obj.insert("result".to_string(), result.clone());
            }
            JsonRpcMessage::Response(JsonRpcResponse::Error { id, error }) => {
                obj.insert("id".to_string(), id.to_value());
                obj.insert("error".to_string(), error.to_value());
            }
        }
        Value::Object(obj)
    }
}

/// `isJsonRpcRequest` (jsonrpc.ts:93).
pub fn is_json_rpc_request(message: &Value) -> bool {
    is_object(message)
        && message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && message.get("id").is_some_and(JsonRpcId::is_valid)
        && message.get("method").is_some_and(Value::is_string)
}

pub fn is_json_rpc_notification(message: &Value) -> bool {
    is_object(message)
        && message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && !has_key(message, "id")
        && message.get("method").is_some_and(Value::is_string)
}

/// `isJsonRpcResponse` (jsonrpc.ts:103) — result XOR error; error.code number,
/// error.message string.
pub fn is_json_rpc_response(message: &Value) -> bool {
    if !is_object(message)
        || message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || !message.get("id").is_some_and(JsonRpcId::is_valid)
    {
        return false;
    }
    if has_key(message, "result") {
        return !has_key(message, "error");
    }
    let error = match message.get("error") {
        Some(e) if is_object(e) => e,
        _ => return false,
    };
    is_number(error.get("code").unwrap_or(&Value::Null))
        && error.get("message").is_some_and(Value::is_string)
}

pub fn parse_json_rpc_message(value: &Value) -> Result<JsonRpcMessage, McpFailure> {
    if is_json_rpc_request(value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let id = JsonRpcId::from_value(value.get("id").unwrap_or(&Value::Null))
            .unwrap_or(JsonRpcId::Num(0.0));
        let params = value.get("params").cloned();
        return Ok(JsonRpcMessage::Request { id, method, params });
    }
    if is_json_rpc_notification(value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let params = value.get("params").cloned();
        return Ok(JsonRpcMessage::Notification { method, params });
    }
    if is_json_rpc_response(value) {
        let id = JsonRpcId::from_value(value.get("id").unwrap_or(&Value::Null))
            .unwrap_or(JsonRpcId::Num(0.0));
        if has_key(value, "result") {
            let result = value.get("result").cloned().unwrap_or(Value::Null);
            return Ok(JsonRpcMessage::Response(JsonRpcResponse::Success { id, result }));
        }
        let error_value = value.get("error").unwrap_or(&Value::Null);
        let error = JsonRpcErrorObject {
            code: error_value.get("code").and_then(Value::as_f64).unwrap_or(0.0),
            message: error_value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            data: error_value.get("data").cloned(),
        };
        return Ok(JsonRpcMessage::Response(JsonRpcResponse::Error { id, error }));
    }
    Err(McpFailure::mcp(CODE_INVALID_REQUEST, "Invalid JSON-RPC message"))
}

pub fn mcp_error(code: f64, message: impl Into<String>) -> McpFailure {
    McpFailure::mcp(code, message)
}

/// `McpConnectionClosedError` — default "MCP connection closed".
pub fn mcp_connection_closed_error() -> McpFailure {
    McpFailure::connection_closed_default()
}

pub fn mcp_connection_closed_error_with(message: impl Into<String>) -> McpFailure {
    McpFailure::connection_closed(message)
}

/// `McpTimeoutError` — `MCP request timed out after ${timeoutMs}ms`.
pub fn mcp_timeout_error(timeout_ms: f64) -> McpFailure {
    McpFailure::timeout(timeout_ms)
}

/// `McpAbortError` — name "AbortError".
pub fn mcp_abort_error() -> McpFailure {
    McpFailure::abort_default()
}

pub fn strip_trailing_cr(text: &str) -> &str {
    text.strip_suffix('\r').unwrap_or(text)
}

pub fn is_finite_number(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|f| f.is_finite()),
        _ => false,
    }
}

pub fn is_blank_line(text: &str) -> bool {
    js_trim(text).is_empty()
}
