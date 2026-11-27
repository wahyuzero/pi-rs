use serde_json::{Map, Value};

use crate::jssemantics::js_number_to_string;

/// `DiagnosticErrorInfo` (diagnostics.ts:4-10).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticErrorInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Value>,
}

/// `AssistantMessageDiagnostic` (diagnostics.ts:12-17). `details` =
/// JsonObject TS → `serde_json::Map<String, Value>`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessageDiagnostic {
    #[serde(rename = "type")]
    pub kind: String,
    pub timestamp: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DiagnosticErrorInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Map<String, Value>>,
}

fn js_string_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n
            .as_f64()
            .map(js_number_to_string)
            .unwrap_or_else(|| "NaN".to_string()),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|el| match el {
                Value::Null => String::new(),
                other => js_string_value(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

pub fn format_thrown_value(value: &Value) -> String {
    if let Some(message) = value.get("message").and_then(Value::as_str) {
        let name = value.get("name").and_then(Value::as_str).unwrap_or("");
        return if message.is_empty() {
            name.to_string()
        } else {
            message.to_string()
        };
    }
    js_string_value(value)
}

pub fn extract_diagnostic_error(error: &Value) -> DiagnosticErrorInfo {
    let is_error_shape = error.get("message").and_then(Value::as_str).is_some();
    if !is_error_shape {
        return DiagnosticErrorInfo {
            name: Some("ThrownValue".to_string()),
            message: format_thrown_value(error),
            stack: None,
            code: None,
        };
    }
    let name = error
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(String::from);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .map(String::from)
        .or(name.clone())
        .unwrap_or_default();
    let raw_code = error.get("code");
    let code = match raw_code {
        Some(Value::String(_)) | Some(Value::Number(_)) => raw_code.cloned(),
        _ => None,
    };
    DiagnosticErrorInfo {
        name,
        message,
        stack: error.get("stack").and_then(Value::as_str).map(String::from),
        code,
    }
}

pub fn create_assistant_message_diagnostic(
    kind: &str,
    error: &Value,
    details: Option<Map<String, Value>>,
    now: f64,
) -> AssistantMessageDiagnostic {
    AssistantMessageDiagnostic {
        kind: kind.to_string(),
        timestamp: now,
        error: Some(extract_diagnostic_error(error)),
        details,
    }
}

pub fn append_assistant_message_diagnostic(
    mut diagnostics: Vec<AssistantMessageDiagnostic>,
    diagnostic: AssistantMessageDiagnostic,
) -> Vec<AssistantMessageDiagnostic> {
    diagnostics.push(diagnostic);
    diagnostics
}
