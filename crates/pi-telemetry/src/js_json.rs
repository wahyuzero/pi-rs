use std::cmp::Ordering;

use crate::js_map::JsMap;

pub use js_semantics::{js_number_to_string, js_string_to_number as js_number_from_string};

pub fn js_json_number(v: f64) -> String {
    if v.is_finite() {
        js_number_to_string(v)
    } else {
        "null".to_string()
    }
}

pub fn json_quote(s: &str) -> String {
    serde_json::to_string(s).expect("quoted JSON string")
}

pub fn js_str_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.encode_utf16();
    let mut bi = b.encode_utf16();
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
            }
        }
    }
}

pub fn js_num_cmp(a: f64, b: f64) -> Ordering {
    if a < b {
        Ordering::Less
    } else if a > b {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

pub fn is_js_array_index(key: &str) -> Option<u64> {
    if key.is_empty() || !key.is_ascii() {
        return None;
    }
    let idx: u64 = key.parse().ok()?;
    if idx.to_string() == key && idx < 4_294_967_295 {
        Some(idx)
    } else {
        None
    }
}

pub fn js_normalize_key_order<V>(map: JsMap<V>) -> JsMap<V> {
    let mut indexed: Vec<(u64, String, V)> = Vec::new();
    let mut others: Vec<(String, V)> = Vec::new();
    for (key, value) in map {
        match is_js_array_index(&key) {
            Some(idx) => indexed.push((idx, key, value)),
            None => others.push((key, value)),
        }
    }
    indexed.sort_by_key(|(idx, _, _)| *idx);
    let mut out = JsMap::new();
    for (_, key, value) in indexed {
        out.insert(key, value);
    }
    for (key, value) in others {
        out.insert(key, value);
    }
    out
}

pub fn js_carrier_template_str(v: Option<&serde_json::Value>) -> String {
    match v {
        None => "undefined".to_string(),
        Some(serde_json::Value::Null) => "null".to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Number(n)) => n
            .as_f64()
            .map(js_number_to_string)
            .unwrap_or_else(|| n.to_string()),
        Some(_) => "[object Object]".to_string(),
    }
}

pub fn js_json_attr_value(v: &crate::AttributeValue) -> String {
    js_json_attr_in_array(v, false)
}

fn js_json_attr_in_array(v: &crate::AttributeValue, in_array: bool) -> String {
    match v {
        crate::AttributeValue::Undefined => {
            if in_array {
                "null".to_string()
            } else {
                "undefined".to_string()
            }
        }
        crate::AttributeValue::Str(s) => json_quote(s),
        crate::AttributeValue::Num(n) => js_json_number(*n),
        crate::AttributeValue::Bool(b) => b.to_string(),
        crate::AttributeValue::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| js_json_attr_in_array(item, true))
                .collect();
            format!("[{}]", parts.join(","))
        }
    }
}
