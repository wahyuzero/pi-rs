use serde_json::Value;

use crate::errors::{ChordError, ChordErrorCode, ChordFailure};

use js_semantics::{js_truthy, js_value_to_string};

/// `PROTOCOL_VERSION` (wire.ts:24).
pub const PROTOCOL_VERSION: f64 = 4.0;

pub const FRAME_SCHEMA: &str = r#"{"anyOf":[{"type":"object","required":["t","name","kind","codeVersion"],"properties":{"t":{"type":"string","const":"hello"},"protocol":{"type":"integer","minimum":1},"name":{"type":"string","minLength":1},"kind":{"anyOf":[{"type":"string","const":"host"},{"type":"string","const":"client"}]},"codeVersion":{"type":"integer","minimum":0},"acks":{"type":"boolean"}}},{"type":"object","required":["t","n"],"properties":{"t":{"type":"string","const":"ack"},"n":{"type":"integer","minimum":1}}},{"type":"object","required":["t","id","at","token","input"],"properties":{"t":{"type":"string","const":"hold"},"id":{"type":"integer","minimum":1},"at":{"type":"string","minLength":1},"token":{"type":"object","required":["name","scope","version","input","variants"],"properties":{"name":{"type":"string","minLength":1},"scope":{"anyOf":[{"type":"string","const":"remote"},{"type":"string","const":"local"}]},"version":{"type":"integer"},"input":{"type":"object","properties":{}},"host":{"anyOf":[{"type":"object","required":["name"],"properties":{"name":{"type":"string","minLength":1}},"additionalProperties":false},{"type":"object","required":["prefix","key"],"properties":{"prefix":{"type":"string","minLength":1},"key":{"type":"string","minLength":1}},"additionalProperties":false}]},"variants":{"type":"object","patternProperties":{"^.*$":{"type":"object","patternProperties":{"^.*$":{"anyOf":[{"type":"object","required":["kind"],"properties":{"kind":{"type":"string","const":"method"},"args":{"type":"object","properties":{}},"result":{"type":"object","properties":{}}}},{"type":"object","required":["kind","schema"],"properties":{"kind":{"type":"string","const":"state"},"schema":{"type":"object","properties":{}}}},{"type":"object","required":["kind","id"],"properties":{"kind":{"type":"string","const":"opaque"},"id":{"type":"string"}}}]}}}}}}},"input":{},"principal":{},"origin":{"type":"string","minLength":1},"state":{"type":"boolean","const":false},"again":{"type":"boolean","const":true}}},{"type":"object","required":["t","id"],"properties":{"t":{"type":"string","const":"release"},"id":{"type":"integer","minimum":1}}},{"type":"object","required":["t","id","members","contract","state"],"properties":{"t":{"type":"string","const":"shape"},"id":{"type":"integer","minimum":1},"variant":{"type":"string"},"members":{"type":"array","items":{"type":"string"}},"contract":{"type":"string"},"state":{"type":"array","items":{"type":"string","minLength":1}}}},{"type":"object","required":["t","id","error"],"properties":{"t":{"type":"string","const":"gone"},"id":{"type":"integer","minimum":1},"error":{"type":"object","required":["code","message"],"properties":{"code":{"enum":["aborted","contract_mismatch","forbidden","gone","invalid","not_in_variant","not_ready","released","superseded","unavailable","upgrade_conflict","upgrade_required"]},"message":{"type":"string"},"reason":{"type":"string"}}}}},{"type":"object","required":["t","id","hold","member"],"properties":{"t":{"type":"string","const":"call"},"id":{"type":"integer","minimum":1},"hold":{"type":"integer","minimum":1},"member":{"type":"string","minLength":1},"args":{},"root":{"type":"object","required":["rootId","codeVersion"],"properties":{"rootId":{"type":"string","minLength":1},"codeVersion":{"type":"integer","minimum":1}}}}},{"type":"object","required":["t","id"],"properties":{"t":{"type":"string","const":"result"},"id":{"type":"integer","minimum":1},"value":{},"error":{"type":"object","required":["code","message"],"properties":{"code":{"enum":["aborted","contract_mismatch","forbidden","gone","invalid","not_in_variant","not_ready","released","superseded","unavailable","upgrade_conflict","upgrade_required"]},"message":{"type":"string"},"reason":{"type":"string"}}}}},{"type":"object","required":["t","id"],"properties":{"t":{"type":"string","const":"cancel"},"id":{"type":"integer","minimum":1}}},{"type":"object","required":["t","hold"],"properties":{"t":{"type":"string","const":"sub"},"hold":{"type":"integer","minimum":1}}},{"type":"object","required":["t","hold"],"properties":{"t":{"type":"string","const":"unsub"},"hold":{"type":"integer","minimum":1}}},{"type":"object","required":["t","hold","m"],"properties":{"t":{"type":"string","const":"resync"},"hold":{"type":"integer","minimum":1},"m":{"type":"string","minLength":1}}},{"type":"object","required":["t","hold","m","as"],"properties":{"t":{"type":"string","const":"state"},"hold":{"type":"integer","minimum":1},"m":{"type":"string","minLength":1},"as":{"anyOf":[{"type":"string","const":"snap"},{"type":"string","const":"reset"},{"type":"string","const":"ops"},{"type":"string","const":"error"}]},"value":{},"ops":{"type":"array","items":{"type":"array","items":{}}},"error":{"type":"object","required":["code","message"],"properties":{"code":{"enum":["aborted","contract_mismatch","forbidden","gone","invalid","not_in_variant","not_ready","released","superseded","unavailable","upgrade_conflict","upgrade_required"]},"message":{"type":"string"},"reason":{"type":"string"}}}}},{"type":"object","required":["t","n"],"properties":{"t":{"type":"string","const":"ping"},"n":{"type":"integer"}}},{"type":"object","required":["t","n"],"properties":{"t":{"type":"string","const":"pong"},"n":{"type":"integer"}}},{"type":"object","required":["t"],"properties":{"t":{"type":"string","const":"bye"},"reason":{"type":"string"}}},{"type":"object","required":["t","rootId"],"properties":{"t":{"type":"string","const":"root_end"},"rootId":{"type":"string","minLength":1}}},{"type":"object","required":["t","pattern"],"properties":{"t":{"type":"string","const":"invalidate"},"pattern":{"type":"object","patternProperties":{"^.*$":{}}}}},{"type":"object","required":["t","reload","codeVersion","plugins","options"],"properties":{"t":{"type":"string","const":"prepare"},"reload":{"type":"integer","minimum":1},"codeVersion":{"type":"integer","minimum":1},"plugins":{"type":"array","items":{"type":"string"}},"options":{"type":"object","properties":{"remove":{"type":"array","items":{"type":"string"}},"gateDeadline":{"type":"number"},"retireDeadline":{"type":"number"}}}}},{"type":"object","required":["t","reload"],"properties":{"t":{"type":"string","const":"vote"},"reload":{"type":"integer","minimum":1},"error":{"type":"object","required":["code","message"],"properties":{"code":{"enum":["aborted","contract_mismatch","forbidden","gone","invalid","not_in_variant","not_ready","released","superseded","unavailable","upgrade_conflict","upgrade_required"]},"message":{"type":"string"},"reason":{"type":"string"}}},"report":{"type":"object","required":["codeVersion","previous","changed","removed","prepared","gated"],"properties":{"codeVersion":{"type":"integer"},"previous":{"type":"integer"},"changed":{"type":"array","items":{"type":"string"}},"removed":{"type":"array","items":{"type":"string"}},"prepared":{"type":"array","items":{"type":"string"}},"gated":{"type":"array","items":{"type":"string"}}}}}},{"type":"object","required":["t","reload"],"properties":{"t":{"type":"string","const":"commit"},"reload":{"type":"integer","minimum":1}}},{"type":"object","required":["t","codeVersion"],"properties":{"t":{"type":"string","const":"retire"},"codeVersion":{"type":"integer","minimum":1}}},{"type":"object","required":["t","reload"],"properties":{"t":{"type":"string","const":"abort"},"reload":{"type":"integer","minimum":1}}}]}"#;

/// `PlacementSchema` (contract.ts:139) — verbatim.
pub const PLACEMENT_SCHEMA: &str = r#"{"anyOf":[{"type":"object","required":["name"],"properties":{"name":{"type":"string","minLength":1}},"additionalProperties":false},{"type":"object","required":["prefix","key"],"properties":{"prefix":{"type":"string","minLength":1},"key":{"type":"string","minLength":1}},"additionalProperties":false}]}"#;

pub const DESCRIPTION_SCHEMA: &str = r#"{"type":"object","required":["name","scope","version","input","variants"],"properties":{"name":{"type":"string","minLength":1},"scope":{"anyOf":[{"type":"string","const":"remote"},{"type":"string","const":"local"}]},"version":{"type":"integer"},"input":{"type":"object","properties":{}},"host":{"anyOf":[{"type":"object","required":["name"],"properties":{"name":{"type":"string","minLength":1}},"additionalProperties":false},{"type":"object","required":["prefix","key"],"properties":{"prefix":{"type":"string","minLength":1},"key":{"type":"string","minLength":1}},"additionalProperties":false}]},"variants":{"type":"object","patternProperties":{"^.*$":{"type":"object","patternProperties":{"^.*$":{"anyOf":[{"type":"object","required":["kind"],"properties":{"kind":{"type":"string","const":"method"},"args":{"type":"object","properties":{}},"result":{"type":"object","properties":{}}}},{"type":"object","required":["kind","schema"],"properties":{"kind":{"type":"string","const":"state"},"schema":{"type":"object","properties":{}}}},{"type":"object","required":["kind","id"],"properties":{"kind":{"type":"string","const":"opaque"},"id":{"type":"string"}}}]}}}}}}}"#;

pub fn frame_schema() -> Value {
    serde_json::from_str(FRAME_SCHEMA).expect("schema data verbatim")
}

pub fn placement_schema() -> Value {
    serde_json::from_str(PLACEMENT_SCHEMA).expect("schema data verbatim")
}

pub fn description_schema() -> Value {
    serde_json::from_str(DESCRIPTION_SCHEMA).expect("schema data verbatim")
}

pub type Frame = Value;

pub fn is_frame(value: &Value) -> bool {
    crate::typebox::check(&frame_schema(), value)
}

/// `WireError` (wire.ts:40).
#[derive(Clone, Debug, PartialEq)]
pub struct WireError {
    pub code: String,
    pub message: String,
    pub reason: Option<String>,
}

impl WireError {
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("code".to_string(), Value::String(self.code.clone()));
        map.insert("message".to_string(), Value::String(self.message.clone()));
        if let Some(reason) = &self.reason {
            map.insert("reason".to_string(), Value::String(reason.clone()));
        }
        Value::Object(map)
    }

    pub fn from_json(value: &Value) -> Option<WireError> {
        let map = value.as_object()?;
        Some(WireError {
            code: map.get("code")?.as_str()?.to_string(),
            message: map.get("message")?.as_str()?.to_string(),
            reason: map.get("reason").and_then(|r| r.as_str()).map(String::from),
        })
    }
}

pub fn to_wire_error(error: &ChordFailure) -> WireError {
    match error {
        ChordFailure::Chord(err) => WireError {
            code: err.code.as_str().to_string(),
            message: err.message_text(),
            reason: err.reason.clone(),
        },
        other => WireError {
            code: "unavailable".to_string(),
            message: other.message(),
            reason: None,
        },
    }
}

pub fn from_wire_error(error: &WireError) -> ChordError {
    let message = strip_code_prefix(&error.message);
    let reason = error.reason.clone().filter(|reason| !reason.is_empty());
    match ChordErrorCode::from_name(&error.code) {
        Some(code) => ChordError::new(code, message, reason, None),
        None => ChordError::new(ChordErrorCode::Unavailable, message, reason, None)
            .with_code_display(error.code.clone()),
    }
}

#[derive(Debug)]
pub struct WireErrorJson {
    pub failure: ChordFailure,
    pub code_echo: Value,
    pub reason_echo: Value,
    pub retryable: bool,
}

fn jsc_not_an_object(subject: &str, path: &str) -> ChordFailure {
    ChordFailure::Type(format!("{} is not an object (evaluating '{}')", subject, path))
}

const REPLACE_CALL_SOURCE: &str = "error.message.replace(/^[a-z_]+(\\/[a-z_]+)?: /, \"\")";

pub fn from_wire_error_json(error: Option<&Value>) -> Result<WireErrorJson, ChordFailure> {
    let Some(error) = error else {
        return Err(jsc_not_an_object("undefined", "error.code"));
    };
    let Some(map) = error.as_object() else {
        if error.is_null() {
            return Err(jsc_not_an_object("null", "error.code"));
        }
        return Err(jsc_not_an_object("undefined", "error.message.replace"));
    };
    let message = match map.get("message") {
        None => return Err(jsc_not_an_object("undefined", "error.message.replace")),
        Some(Value::Null) => return Err(jsc_not_an_object("null", "error.message.replace")),
        Some(Value::String(text)) => text.clone(),
        Some(_) => {
            return Err(ChordFailure::Type(format!(
                "error.message.replace is not a function. (In '{}', 'error.message.replace' is undefined)",
                REPLACE_CALL_SOURCE
            )));
        }
    };
    let stripped = strip_code_prefix(&message);
    let code_value = map.get("code");
    let code_echo = code_value.cloned().unwrap_or(Value::Null);
    let reason_value = map.get("reason");
    let reason_echo = reason_value.cloned().unwrap_or(Value::Null);
    // `options?.reason ? \`/${options.reason}\` : ""` (errors.ts:36) — truthy JS.
    let reason_display =
        reason_value.filter(|value| js_truthy(value)).map(js_value_to_string);
    let (failure, retryable) = match code_value {
        Some(Value::String(name)) => match ChordErrorCode::from_name(name) {
            Some(code) => {
                (
                    ChordFailure::Chord(ChordError::new(code, stripped, reason_display, None)),
                    code.retryable(),
                )
            }
            None => (
                ChordFailure::Chord(
                    ChordError::new(ChordErrorCode::Unavailable, stripped, reason_display, None)
                        .with_code_display(name.clone()),
                ),
                false,
            ),
        },
        _ => {
            let display = match code_value {
                None => "undefined".to_string(),
                Some(value) => js_value_to_string(value),
            };
            (
                ChordFailure::Chord(
                    ChordError::new(ChordErrorCode::Unavailable, stripped, reason_display, None)
                        .with_code_display(display),
                ),
                false,
            )
        }
    };
    Ok(WireErrorJson { failure, code_echo, reason_echo, retryable })
}

fn strip_code_prefix(message: &str) -> String {
    let mut rest = message;
    let mut matched = 0usize;
    for segment in 0..2 {
        let bytes = rest.as_bytes();
        let mut at = 0usize;
        while at < bytes.len() && (bytes[at].is_ascii_lowercase() || bytes[at] == b'_') {
            at += 1;
        }
        if at == 0 {
            break;
        }
        matched += at;
        rest = &rest[at..];
        if segment == 0 && rest.starts_with('/') {
            let after = &rest[1..];
            let bytes = after.as_bytes();
            let mut at2 = 0usize;
            while at2 < bytes.len() && (bytes[at2].is_ascii_lowercase() || bytes[at2] == b'_') {
                at2 += 1;
            }
            if at2 > 0 {
                matched += 1 + at2;
                rest = &after[at2..];
            }
        }
        break;
    }
    if rest.starts_with(": ") && matched > 0 {
        rest[2..].to_string()
    } else {
        message.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::ChordFailure;
    use serde_json::json;

    #[test]
    fn error_frame_without_payload_throws() {
        let thrown = from_wire_error_json(None).unwrap_err();
        assert_eq!(
            thrown.message(),
            "undefined is not an object (evaluating 'error.code')"
        );
        assert!(matches!(thrown, ChordFailure::Type(_)));
    }

    #[test]
    fn non_object_error_throws() {
        assert_eq!(
            from_wire_error_json(Some(&Value::Null)).unwrap_err().message(),
            "null is not an object (evaluating 'error.code')"
        );
        assert_eq!(
            from_wire_error_json(Some(&json!(5))).unwrap_err().message(),
            "undefined is not an object (evaluating 'error.message.replace')"
        );
        assert_eq!(
            from_wire_error_json(Some(&json!({}))).unwrap_err().message(),
            "undefined is not an object (evaluating 'error.message.replace')"
        );
    }

    #[test]
    fn code_absent_shown_undefined() {
        let out = from_wire_error_json(Some(&json!({"message":"boom"}))).unwrap();
        assert_eq!(out.failure.message(), "undefined: boom");
        assert_eq!(out.code_echo, Value::Null);
        assert!(!out.retryable);
    }

    #[test]
    fn code_foreign_and_reason_empty() {
        let out =
            from_wire_error_json(Some(&json!({"code":"weird_code","message":"gone/x: deep"})))
                .unwrap();
        assert_eq!(out.failure.message(), "weird_code: deep");
        let out = from_wire_error_json(Some(&json!({
            "code":"gone","message":"boom","reason":""
        })))
        .unwrap();
        assert_eq!(out.failure.message(), "gone: boom");
    }

    #[test]
    fn path_normal_enum() {
        let out = from_wire_error_json(Some(&json!({
            "code":"invalid","message":"invalid/args: real message","reason":"args"
        })))
        .unwrap();
        assert_eq!(out.failure.message(), "invalid/args: real message");
        assert_eq!(out.code_echo, json!("invalid"));
        assert_eq!(out.reason_echo, json!("args"));
        assert!(matches!(out.failure, ChordFailure::Chord(_)));
    }
}
