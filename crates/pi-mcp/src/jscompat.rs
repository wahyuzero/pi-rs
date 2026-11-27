use serde_json::{Map, Number, Value};

pub use js_semantics::{is_js_ws as is_js_regex_whitespace, js_trim};

pub fn js_num_string(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        return format!("{}", n as i64);
    }
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    format!("{}", n)
}

pub fn js_number_value(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        Value::Number(Number::from(n as i64))
    } else {
        Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
    }
}

pub fn is_number(v: &Value) -> bool {
    matches!(v, Value::Number(_))
}

pub fn is_object(v: &Value) -> bool {
    matches!(v, Value::Object(_))
}

pub fn has_key(v: &Value, key: &str) -> bool {
    matches!(v, Value::Object(m) if m.contains_key(key))
}

pub fn new_object() -> Map<String, Value> {
    Map::new()
}

pub fn js_to_number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Null => 0.0,
        Value::String(s) => js_semantics::js_string_to_number_jsc(s),
        _ => f64::NAN,
    }
}

/// `buffer.toString("utf8")` — UTF-8 lossy (byte invalid -> U+FFFD).
pub fn utf8_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn json_stringify(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".to_string())
}

pub fn json_stringify_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".to_string())
}

pub fn set_if_some(obj: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(v) = value {
        obj.insert(key.to_string(), v);
    }
}

pub fn set_or_remove(obj: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(v) => {
            obj.insert(key.to_string(), v);
        }
        None => {
            obj.remove(key);
        }
    }
}

pub fn spread_into(target: &mut Map<String, Value>, src: &Value) {
    if let Value::Object(m) = src {
        for (k, v) in m {
            target.insert(k.clone(), v.clone());
        }
    }
}
