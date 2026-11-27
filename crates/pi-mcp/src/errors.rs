use crate::jscompat::{json_stringify, js_num_string};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum McpFailure {
    Error { message: String, sys_code: Option<String> },
    TypeError { message: String },
    Mcp { code: f64, message: String, data: Option<Value> },
    /// `McpConnectionClosedError` — default "MCP connection closed".
    ConnectionClosed { message: String },
    Timeout { timeout_ms: f64 },
    /// `McpAbortError` — name "AbortError", default "MCP request aborted".
    Abort { message: String },
    /// `McpHttpError` (streamable-http.ts).
    Http { status: f64, message: String, body: String },
    AuthRequired { body: String, www_authenticate: Option<String> },
    /// `McpSessionExpiredError` — status 404.
    SessionExpired { body: String },
    /// `OAuthError` (oauth/errors.ts) — `super(message || code)`.
    OAuth { code: String, message: String, error_uri: Option<String> },
    IssuerMismatch { expected: Option<String>, received: Option<String> },
    /// `OAuthInsecureEndpointError`.
    InsecureEndpoint { endpoint: String },
    /// `OAuthRegistrationError`.
    Registration { status: f64, body: String },
    /// `McpOAuthAuthorizationRequiredError`.
    OAuthAuthorizationRequired,
}

impl McpFailure {
    pub fn error(message: impl Into<String>) -> Self {
        McpFailure::Error { message: message.into(), sys_code: None }
    }

    pub fn type_error(message: impl Into<String>) -> Self {
        McpFailure::TypeError { message: message.into() }
    }

    pub fn mcp(code: f64, message: impl Into<String>) -> Self {
        McpFailure::Mcp { code, message: message.into(), data: None }
    }

    pub fn mcp_with_data(code: f64, message: impl Into<String>, data: Option<Value>) -> Self {
        McpFailure::Mcp { code, message: message.into(), data }
    }

    pub fn connection_closed_default() -> Self {
        McpFailure::ConnectionClosed { message: "MCP connection closed".to_string() }
    }

    pub fn connection_closed(message: impl Into<String>) -> Self {
        McpFailure::ConnectionClosed { message: message.into() }
    }

    pub fn timeout(timeout_ms: f64) -> Self {
        McpFailure::Timeout { timeout_ms }
    }

    pub fn abort_default() -> Self {
        McpFailure::Abort { message: "MCP request aborted".to_string() }
    }

    pub fn abort(message: impl Into<String>) -> Self {
        McpFailure::Abort { message: message.into() }
    }

    pub fn http(status: f64, message: impl Into<String>) -> Self {
        McpFailure::Http { status, message: message.into(), body: String::new() }
    }

    pub fn http_with_body(status: f64, message: impl Into<String>, body: impl Into<String>) -> Self {
        McpFailure::Http { status, message: message.into(), body: body.into() }
    }

    pub fn auth_required(body: String, www_authenticate: Option<String>) -> Self {
        McpFailure::AuthRequired { body, www_authenticate }
    }

    pub fn session_expired(body: impl Into<String>) -> Self {
        McpFailure::SessionExpired { body: body.into() }
    }

    pub fn oauth(code: impl Into<String>, message: impl Into<String>, error_uri: Option<String>) -> Self {
        let message = message.into();
        let code = code.into();
        McpFailure::OAuth {
            message: if message.is_empty() { code.clone() } else { message },
            code,
            error_uri,
        }
    }

    pub fn issuer_mismatch(expected: Option<String>, received: Option<String>) -> Self {
        McpFailure::IssuerMismatch { expected, received }
    }

    pub fn insecure_endpoint(endpoint: impl Into<String>) -> Self {
        McpFailure::InsecureEndpoint { endpoint: endpoint.into() }
    }

    pub fn registration(status: f64, body: impl Into<String>) -> Self {
        McpFailure::Registration { status, body: body.into() }
    }

    pub fn oauth_authorization_required() -> Self {
        McpFailure::OAuthAuthorizationRequired
    }

    pub fn name(&self) -> &'static str {
        match self {
            McpFailure::Error { .. } => "Error",
            McpFailure::TypeError { .. } => "TypeError",
            McpFailure::Mcp { .. } => "McpError",
            McpFailure::ConnectionClosed { .. } => "McpConnectionClosedError",
            McpFailure::Timeout { .. } => "McpTimeoutError",
            McpFailure::Abort { .. } => "AbortError",
            McpFailure::Http { .. } => "McpHttpError",
            McpFailure::AuthRequired { .. } => "McpAuthRequiredError",
            McpFailure::SessionExpired { .. } => "McpSessionExpiredError",
            McpFailure::OAuth { .. } => "OAuthError",
            McpFailure::IssuerMismatch { .. } => "OAuthIssuerMismatchError",
            McpFailure::InsecureEndpoint { .. } => "OAuthInsecureEndpointError",
            McpFailure::Registration { .. } => "OAuthRegistrationError",
            McpFailure::OAuthAuthorizationRequired => "McpOAuthAuthorizationRequiredError",
        }
    }

    pub fn message(&self) -> String {
        match self {
            McpFailure::Error { message, .. } => message.clone(),
            McpFailure::TypeError { message } => message.clone(),
            McpFailure::Mcp { message, .. } => message.clone(),
            McpFailure::ConnectionClosed { message } => message.clone(),
            McpFailure::Timeout { timeout_ms } => {
                format!("MCP request timed out after {}ms", js_num_string(*timeout_ms))
            }
            McpFailure::Abort { message } => message.clone(),
            McpFailure::Http { message, .. } => message.clone(),
            McpFailure::AuthRequired { .. } => "MCP server requires authentication".to_string(),
            McpFailure::SessionExpired { .. } => "MCP session expired".to_string(),
            McpFailure::OAuth { message, .. } => message.clone(),
            McpFailure::IssuerMismatch { expected, received } => {
                let format = |issuer: &Option<String>| match issuer {
                    None => "none".to_string(),
                    Some(value) => json_stringify(&Value::String(value.clone())),
                };
                format!(
                    "OAuth issuer mismatch: expected {}, received {}",
                    format(expected),
                    format(received)
                )
            }
            McpFailure::InsecureEndpoint { endpoint } => {
                format!("Refusing to send OAuth credentials to non-HTTPS endpoint {endpoint}")
            }
            McpFailure::Registration { status, body } => {
                format!(
                    "OAuth dynamic client registration failed with status {}: {}",
                    js_num_string(*status),
                    body
                )
            }
            McpFailure::OAuthAuthorizationRequired => {
                "MCP OAuth authorization requires user interaction".to_string()
            }
        }
    }

    pub fn status(&self) -> Option<f64> {
        match self {
            McpFailure::Http { status, .. } => Some(*status),
            McpFailure::AuthRequired { .. } => Some(401.0),
            McpFailure::SessionExpired { .. } => Some(404.0),
            McpFailure::Registration { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn body(&self) -> Option<&str> {
        match self {
            McpFailure::Http { body, .. }
            | McpFailure::AuthRequired { body, .. }
            | McpFailure::SessionExpired { body }
            | McpFailure::Registration { body, .. } => Some(body),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".to_string(), Value::String(self.name().to_string()));
        obj.insert("message".to_string(), Value::String(self.message()));
        match self {
            McpFailure::Mcp { code, data, .. } => {
                obj.insert("code".to_string(), crate::jscompat::js_number_value(*code));
                if let Some(d) = data {
                    obj.insert("data".to_string(), d.clone());
                }
            }
            McpFailure::Timeout { timeout_ms } => {
                obj.insert("timeoutMs".to_string(), crate::jscompat::js_number_value(*timeout_ms));
            }
            McpFailure::Http { status, body, .. } => {
                obj.insert("status".to_string(), crate::jscompat::js_number_value(*status));
                obj.insert("body".to_string(), Value::String(body.clone()));
            }
            McpFailure::AuthRequired { body, www_authenticate } => {
                obj.insert("status".to_string(), crate::jscompat::js_number_value(401.0));
                obj.insert("body".to_string(), Value::String(body.clone()));
                obj.insert(
                    "wwwAuthenticate".to_string(),
                    www_authenticate
                        .clone()
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                );
            }
            McpFailure::SessionExpired { body } => {
                obj.insert("status".to_string(), crate::jscompat::js_number_value(404.0));
                obj.insert("body".to_string(), Value::String(body.clone()));
            }
            McpFailure::OAuth { code, error_uri, .. } => {
                obj.insert("code".to_string(), Value::String(code.clone()));
                if let Some(uri) = error_uri {
                    obj.insert("errorUri".to_string(), Value::String(uri.clone()));
                }
            }
            McpFailure::IssuerMismatch { expected, received } => {
                obj.insert(
                    "expected".to_string(),
                    expected.clone().map(Value::String).unwrap_or(Value::Null),
                );
                obj.insert(
                    "received".to_string(),
                    received.clone().map(Value::String).unwrap_or(Value::Null),
                );
            }
            McpFailure::InsecureEndpoint { endpoint } => {
                obj.insert("endpoint".to_string(), Value::String(endpoint.clone()));
            }
            McpFailure::Registration { status, body } => {
                obj.insert("status".to_string(), crate::jscompat::js_number_value(*status));
                obj.insert("body".to_string(), Value::String(body.clone()));
            }
            _ => {}
        }
        Value::Object(obj)
    }

    pub fn is_retryable_network(&self) -> bool {
        match self {
            McpFailure::Http { status, .. } => is_transient_status(*status),
            McpFailure::TypeError { .. } => true,
            McpFailure::Error { sys_code: Some(code), .. } => {
                code.starts_with('E') || code.starts_with("UND_ERR")
            }
            _ => false,
        }
    }
}

/// `isTransientStatus` — 408, 429, >= 500.
pub fn is_transient_status(status: f64) -> bool {
    status == 408.0 || status == 429.0 || status >= 500.0
}

pub fn to_error(value: &McpFailure) -> McpFailure {
    value.clone()
}

pub fn response_error_from(failure: &McpFailure) -> McpFailure {
    match failure {
        McpFailure::Mcp { .. } => failure.clone(),
        other => McpFailure::mcp(-32603.0, other.message()),
    }
}
