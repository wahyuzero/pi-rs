use serde_json::Value;

use crate::jssemantics::utf16_len;
use crate::text::owned_slice;

/// `MAX_PROVIDER_ERROR_BODY_CHARS` (error-body.ts:18).
pub const MAX_PROVIDER_ERROR_BODY_CHARS: f64 = 4000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedProviderError {
    pub status: Option<f64>,
    pub body: Option<String>,
    pub message: String,
    pub message_carries_body: bool,
}

pub fn js_num_to_value(n: f64) -> Value {
    match serde_json::Number::from_f64(n) {
        Some(number) => Value::Number(number),
        None => Value::Null,
    }
}

impl NormalizedProviderError {
    pub fn to_value(&self) -> Value {
        let mut clean = serde_json::Map::new();
        if let Some(status) = self.status {
            clean.insert("status".to_string(), js_num_to_value(status));
        }
        if let Some(body) = &self.body {
            clean.insert("body".to_string(), Value::String(body.clone()));
        }
        clean.insert("message".to_string(), Value::String(self.message.clone()));
        clean.insert("messageCarriesBody".to_string(), Value::Bool(self.message_carries_body));
        Value::Object(clean)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SdkError {
    NonErrorUndefined,
    NonError(Value),
    Error {
        message: String,
        status_code: Option<Value>,
        status: Option<Value>,
        body: Option<Value>,
        error: Option<Value>,
        metadata: Option<Value>, // $metadata
        response: Option<Value>, // $response
    },
}

impl SdkError {
    pub fn from_descriptor(descriptor: &Value) -> SdkError {
        if let Some(thrown) = descriptor.get("throw") {
            if thrown.get("__undefined").map(crate::jssemantics::js_truthy).unwrap_or(false) {
                return SdkError::NonErrorUndefined;
            }
            return SdkError::NonError(thrown.clone());
        }
        SdkError::Error {
            message: match descriptor.get("message") {
                None | Some(Value::Null) => String::new(),
                Some(value) => crate::jssemantics::js_value_to_string(value),
            },
            status_code: descriptor.get("statusCode").cloned(),
            status: descriptor.get("status").cloned(),
            body: descriptor.get("body").cloned(),
            error: descriptor.get("error").cloned(),
            metadata: descriptor.get("metadata").cloned(),
            response: descriptor.get("response").cloned(),
        }
    }
}

/// `normalizeProviderError` (error-body.ts:40-56).
pub fn normalize_provider_error(error: &SdkError) -> NormalizedProviderError {
    let SdkError::Error { message, status_code, status, body, error: error_field, metadata, response } = error
    else {
        return NormalizedProviderError {
            status: None,
            body: None,
            message: match error {
                SdkError::NonErrorUndefined => "undefined".to_string(),
                SdkError::NonError(v) => safe_json_stringify(v),
                _ => unreachable!(),
            },
            message_carries_body: false,
        };
    };
    let status = extract_status(status_code.as_ref(), status.as_ref(), metadata.as_ref(), response.as_ref());
    let body = extract_body(body.as_ref(), error_field.as_ref(), response.as_ref());
    let message_carries_body = match &body {
        None => true,
        Some(body) => message.contains(body.as_str()),
    };
    NormalizedProviderError { status, body, message: message.clone(), message_carries_body }
}

fn extract_status(
    status_code: Option<&Value>,
    status: Option<&Value>,
    metadata: Option<&Value>,
    response: Option<&Value>,
) -> Option<f64> {
    if is_number(status_code) {
        return status_code.and_then(Value::as_f64);
    }
    if is_number(status) {
        return status.and_then(Value::as_f64);
    }
    if is_number(metadata.and_then(|m| m.get("httpStatusCode"))) {
        return metadata.and_then(|m| m.get("httpStatusCode")).and_then(Value::as_f64);
    }
    if is_number(response.and_then(|r| r.get("statusCode"))) {
        return response.and_then(|r| r.get("statusCode")).and_then(Value::as_f64);
    }
    None
}

fn is_number(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Number(_)))
}

fn extract_body(body: Option<&Value>, error_field: Option<&Value>, response: Option<&Value>) -> Option<String> {
    let body_text = pick_body_text(body, error_field, response)?;
    let trimmed = crate::jssemantics::js_trim(&body_text);
    if utf16_len(trimmed) == 0 {
        return None;
    }
    Some(truncate_error_text(trimmed, MAX_PROVIDER_ERROR_BODY_CHARS))
}

fn pick_body_text(body: Option<&Value>, error_field: Option<&Value>, response: Option<&Value>) -> Option<String> {
    if let Some(Value::String(s)) = body {
        return Some(s.clone());
    }
    if let Some(error_value) = error_field {
        if is_plain_non_empty_object(error_value) {
            return Some(safe_json_stringify(error_value));
        }
    }
    let response_body = response.and_then(|r| r.get("body"));
    if let Some(Value::String(s)) = response_body {
        return Some(s.clone());
    }
    if is_readable_stream_like(response_body) {
        return None;
    }
    if is_plain_non_empty_object(response_body?) {
        return Some(safe_json_stringify(response_body.unwrap()));
    }
    None
}

fn is_readable_stream_like(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Object(map)) => {
            matches!(map.get("pipe"), Some(Value::String(s)) if s == "__fn__")
        }
        _ => false,
    }
}

fn is_plain_non_empty_object(value: &Value) -> bool {
    match value {
        Value::Object(map) => !map.is_empty(),
        _ => false,
    }
}

pub fn format_provider_error(norm: &NormalizedProviderError, prefix: Option<&str>) -> String {
    if norm.message_carries_body || norm.status.is_none() || norm.body.is_none() {
        return match (prefix, norm.status) {
            (Some(prefix), Some(status)) => format!(
                "{prefix} ({}): {}",
                crate::jssemantics::js_number_to_string(status),
                norm.message
            ),
            _ => norm.message.clone(),
        };
    }
    let status = crate::jssemantics::js_number_to_string(norm.status.unwrap_or(f64::NAN));
    match prefix {
        Some(prefix) => format!("{prefix} ({status}): {}", norm.body.clone().unwrap_or_default()),
        None => format!("{status}: {}", norm.body.clone().unwrap_or_default()),
    }
}

pub fn truncate_error_text(text: &str, max_chars: f64) -> String {
    if utf16_len(text) as f64 <= max_chars {
        return text.to_string();
    }
    let max = max_chars as usize;
    format!(
        "{}... [truncated {} chars]",
        owned_slice(text, 0, max as i64),
        utf16_len(text) - max
    )
}

pub fn safe_json_stringify(value: &Value) -> String {
    crate::utf16_json::js_json_stringify_utf16(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_and_body_openai_shape() {
        let err = SdkError::from_descriptor(&json!({
            "message": "bad", "status": 400, "error": {"foo": "bar"}
        }));
        let norm = normalize_provider_error(&err);
        assert_eq!(norm.status, Some(400.0));
        assert_eq!(norm.body.as_deref(), Some("{\"foo\":\"bar\"}"));
        assert!(!norm.message_carries_body);
        assert_eq!(format_provider_error(&norm, None), "400: {\"foo\":\"bar\"}");
        assert_eq!(format_provider_error(&norm, Some("openai")), "openai (400): {\"foo\":\"bar\"}");
    }

    #[test]
    fn non_error_undefined_and_plain() {
        let norm = normalize_provider_error(&SdkError::NonErrorUndefined);
        assert_eq!(norm.message, "undefined");
        let norm = normalize_provider_error(&SdkError::NonError(json!({"what": 1})));
        assert_eq!(norm.message, "{\"what\":1}");
        assert!(!norm.message_carries_body);
        let norm = normalize_provider_error(&SdkError::NonError(Value::Null));
        assert_eq!(norm.message, "null");
    }

    #[test]
    fn message_non_string_coerced_tostring() {
        let norm = |v: serde_json::Value| {
            normalize_provider_error(&SdkError::from_descriptor(&json!({ "message": v })))
        };
        assert_eq!(norm(json!(42)).message, "42");
        assert_eq!(norm(json!(true)).message, "true");
        assert_eq!(norm(Value::Null).message, "");
        assert_eq!(norm(json!([1, 2])).message, "1,2");
        assert_eq!(norm(json!([5])).message, "5");
        assert_eq!(norm(json!([])).message, "");
        assert_eq!(norm(json!({})).message, "[object Object]");
    }

    #[test]
    fn truncate_utf16() {
        assert_eq!(truncate_error_text("abcdefgh", 4.0), "abcd... [truncated 4 chars]");
        assert_eq!(truncate_error_text("abcd", 4.0), "abcd");
        assert_eq!(truncate_error_text("😀😀😀", 4.0), "😀😀... [truncated 2 chars]");
    }

    #[test]
    fn truncate_boundary_zero_and_exact_unit() {
        assert_eq!(truncate_error_text("abcde", 0.0), "... [truncated 5 chars]");
        assert_eq!(truncate_error_text("", 0.0), "");
        assert_eq!(truncate_error_text("😀", 2.0), "😀");
    }
}
