use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OutputItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub console: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

impl OutputItem {
    pub fn text(text: impl Into<String>) -> OutputItem {
        OutputItem { kind: "text".into(), text: Some(text.into()), console: None, data: None, mime_type: None }
    }

    /// `{ type: "text", text, console: true }`.
    pub fn console(text: impl Into<String>) -> OutputItem {
        OutputItem { kind: "text".into(), text: Some(text.into()), console: Some(true), data: None, mime_type: None }
    }

    /// `{ type: "image", data, mimeType }`.
    pub fn image(data: impl Into<String>, mime_type: impl Into<String>) -> OutputItem {
        OutputItem { kind: "image".into(), text: None, console: None, data: Some(data.into()), mime_type: Some(mime_type.into()) }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("OutputItem always serializes")
    }
}

/// `CodemodeCallStatus`.
pub const CALL_STATUS_OK: &str = "ok";
pub const CALL_STATUS_ERROR: &str = "error";
pub const CALL_STATUS_CANCELLED: &str = "cancelled";

#[derive(Debug, Clone, Serialize)]
pub struct Call {
    pub name: String,
    pub status: String,
    #[serde(rename = "durationMs")]
    pub duration_ms: f64,
}

impl Call {
    pub fn cancelled(name: impl Into<String>) -> Call {
        Call { name: name.into(), status: CALL_STATUS_CANCELLED.into(), duration_ms: 0.0 }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("Call always serializes")
    }
}

/// `CodemodeErrorKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Script,
    Timeout,
    Aborted,
    Sandbox,
}

impl ErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorKind::Script => "script",
            ErrorKind::Timeout => "timeout",
            ErrorKind::Aborted => "aborted",
            ErrorKind::Sandbox => "sandbox",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CodemodeError {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
}

impl CodemodeError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> CodemodeError {
        CodemodeError { kind: kind.as_str().into(), name: None, message: Some(Value::String(message.into())), stack: None }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("CodemodeError always serializes")
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StoreWrites {
    pub set: Map<String, Value>,
    pub delete: Vec<String>,
}

impl StoreWrites {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("StoreWrites always serializes")
    }
}

#[derive(Debug, Clone)]
pub struct During {
    pub seq: Value,
    pub issued: Value,
    pub has_seq: bool,
    pub has_issued: bool,
}

impl During {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        if self.has_seq {
            m.insert("seq".into(), self.seq.clone());
        }
        if self.has_issued {
            m.insert("issued".into(), self.issued.clone());
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone)]
pub enum CodemodeResult {
    Ok {
        value: Option<Value>,
        output: Vec<Value>,
        calls: Vec<Call>,
        store_writes: StoreWrites,
        during: Option<During>,
    },
    Err {
        error: CodemodeError,
        output: Vec<Value>,
        calls: Vec<Call>,
        during: Option<During>,
    },
}

impl CodemodeResult {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        match self {
            CodemodeResult::Ok { value, output, calls, store_writes, during } => {
                m.insert("ok".into(), Value::Bool(true));
                if let Some(v) = value {
                    m.insert("value".into(), v.clone());
                }
                m.insert("output".into(), Value::Array(output.clone()));
                m.insert("calls".into(), Value::Array(calls.iter().map(Call::to_value).collect()));
                m.insert("storeWrites".into(), store_writes.to_value());
                if let Some(d) = during {
                    m.insert("during".into(), d.to_value());
                }
            }
            CodemodeResult::Err { error, output, calls, during } => {
                m.insert("ok".into(), Value::Bool(false));
                m.insert("error".into(), error.to_value());
                m.insert("output".into(), Value::Array(output.clone()));
                m.insert("calls".into(), Value::Array(calls.iter().map(Call::to_value).collect()));
                if let Some(d) = during {
                    m.insert("during".into(), d.to_value());
                }
            }
        }
        Value::Object(m)
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, CodemodeResult::Ok { .. })
    }
}

#[derive(Debug, Clone)]
pub struct HostCall {
    pub id: Value,
    pub target: Value,
    pub name: Value,
    pub args: Option<Value>,
}

impl HostCall {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), self.id.clone());
        m.insert("target".into(), self.target.clone());
        m.insert("name".into(), self.name.clone());
        if let Some(a) = &self.args {
            m.insert("args".into(), a.clone());
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Ok { value: Option<Value> },
    Err { message: Option<Value>, properties: Option<Value> },
}

/// `CodemodeDeclaredTool` (start-mode): `{ name, jsName?, description? }`.
#[derive(Debug, Clone, Default)]
pub struct DeclaredTool {
    pub name: String,
    pub js_name: Option<String>,
    pub description: Option<String>,
}

/// `CodemodeDeclaredGlobal` (start-mode): `{ name, spread? }`.
#[derive(Debug, Clone, Default)]
pub struct DeclaredGlobal {
    pub name: String,
    pub spread: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jscompat::js_json_stringify;

    #[test]
    fn result_matches_object_shape() {
        let mut set = Map::new();
        set.insert("k".into(), Value::from(1));
        let ok = CodemodeResult::Ok {
            value: None,
            output: vec![OutputItem::console("hai").to_value(), OutputItem::image("QUJD", "image/png").to_value()],
            calls: vec![Call { name: "t".into(), status: CALL_STATUS_OK.into(), duration_ms: 0.0 }],
            store_writes: StoreWrites { set, delete: vec!["x".into()] },
            during: Some(During { seq: Value::from(0), issued: Value::from(2), has_seq: true, has_issued: true }),
        };
        assert_eq!(
            js_json_stringify(&ok.to_value()),
            r#"{"ok":true,"output":[{"type":"text","text":"hai","console":true},{"type":"image","data":"QUJD","mimeType":"image/png"}],"calls":[{"name":"t","status":"ok","durationMs":0}],"storeWrites":{"set":{"k":1},"delete":["x"]},"during":{"seq":0,"issued":2}}"#
        );
        let err = CodemodeResult::Err {
            error: CodemodeError { kind: "timeout".into(), name: None, message: Some(Value::String("boom".into())), stack: None },
            output: vec![],
            calls: vec![],
            during: None,
        };
        assert_eq!(js_json_stringify(&err.to_value()), r#"{"ok":false,"error":{"kind":"timeout","message":"boom"},"output":[],"calls":[]}"#);
        let crash = CodemodeResult::Err {
            error: CodemodeError { kind: "sandbox".into(), name: None, message: None, stack: None },
            output: vec![],
            calls: vec![],
            during: None,
        };
        assert_eq!(js_json_stringify(&crash.to_value()), r#"{"ok":false,"error":{"kind":"sandbox"},"output":[],"calls":[]}"#);
    }
}
