use serde_json::Value;

pub use js_semantics::{
    is_js_ws as is_js_whitespace, js_number_to_string, js_trim, js_trim_start, js_truthy,
    utf16_len as js_string_length, js_value_to_string as js_string_of,
};

pub fn js_utf16_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub fn strip_trailing_cr(s: &str) -> &str {
    s.strip_suffix('\r').unwrap_or(s)
}

pub fn js_json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{0009}' => out.push_str("\\t"),
            '\u{000A}' => out.push_str("\\n"),
            '\u{000C}' => out.push_str("\\f"),
            '\u{000D}' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn js_json_number(n: &serde_json::Number) -> String {
    js_number_to_string(n.as_f64().unwrap_or(f64::NAN))
}

pub fn js_json_stringify(v: &Value) -> String {
    let mut out = String::new();
    write_json(v, &mut out);
    return out;

    fn write_json(v: &Value, out: &mut String) {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(true) => out.push_str("true"),
            Value::Bool(false) => out.push_str("false"),
            Value::Number(n) => out.push_str(&js_json_number(n)),
            Value::String(s) => out.push_str(&js_json_quote(s)),
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json(item, out);
                }
                out.push(']');
            }
            Value::Object(entries) => {
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&js_json_quote(key));
                    out.push(':');
                    write_json(value, out);
                }
                out.push('}');
            }
        }
    }
}

fn number_token_len(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if bytes.get(j) == Some(&b'-') {
        j += 1;
    }
    match bytes.get(j) {
        Some(b'0') => j += 1,
        Some(c) if c.is_ascii_digit() => {
            while bytes.get(j).map_or(false, |b| b.is_ascii_digit()) {
                j += 1;
            }
        }
        _ => return None,
    }
    if bytes.get(j) == Some(&b'.') {
        j += 1;
        let start = j;
        while bytes.get(j).map_or(false, |b| b.is_ascii_digit()) {
            j += 1;
        }
        if j == start {
            return None;
        }
    }
    if matches!(bytes.get(j), Some(b'e') | Some(b'E')) {
        j += 1;
        if matches!(bytes.get(j), Some(b'+') | Some(b'-')) {
            j += 1;
        }
        let start = j;
        while bytes.get(j).map_or(false, |b| b.is_ascii_digit()) {
            j += 1;
        }
        if j == start {
            return None;
        }
    }
    Some(j - i)
}

fn rewrite_out_of_range_numbers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                out.push(b'"');
                i += 1;
                while i < bytes.len() {
                    out.push(bytes[i]);
                    if bytes[i] == b'\\' {
                        if i + 1 < bytes.len() {
                            i += 1;
                            out.push(bytes[i]);
                        }
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b if b == b'-' || b.is_ascii_digit() => {
                if let Some(len) = number_token_len(bytes, i) {
                    let token = &text[i..i + len];
                    match token.parse::<f64>() {
                        Ok(f) if f.is_infinite() => out.extend_from_slice(b"null"),
                        _ => out.extend_from_slice(token.as_bytes()),
                    }
                    i += len;
                } else {
                    out.push(b);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

fn fold_numbers_to_f64(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) => Value::from(f),
            None => Value::Null,
        },
        Value::Array(items) => Value::Array(items.into_iter().map(fold_numbers_to_f64).collect()),
        Value::Object(entries) => {
            Value::Object(entries.into_iter().map(|(k, v)| (k, fold_numbers_to_f64(v))).collect())
        }
        other => other,
    }
}

pub fn js_json_parse(text: &str) -> Result<Value, String> {
    let patched = rewrite_out_of_range_numbers(text);
    let value: Value =
        serde_json::from_str(&patched).map_err(|_| "Unexpected token in JSON".to_string())?;
    Ok(fold_numbers_to_f64(value))
}

pub fn decode_uri_component(s: &str) -> Result<String, String> {
    let mut bytes: Vec<u8> = Vec::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        let h1 = chars.next().and_then(|c| c.to_digit(16));
        let h2 = chars.next().and_then(|c| c.to_digit(16));
        match (h1, h2) {
            (Some(a), Some(b)) => bytes.push((a * 16 + b) as u8),
            _ => return Err("URI malformed".to_string()),
        }
    }
    String::from_utf8(bytes).map_err(|_| "URI malformed".to_string())
}

pub fn is_identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

pub fn is_identifier_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if is_identifier_start(c) => {}
        _ => return false,
    }
    chars.all(is_identifier_continue)
}

pub fn js_is_safe_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

/// `Number.isInteger`.
pub fn js_is_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_stringify_js() {
        let v: Value = serde_json::from_str(
            r#"{"b":1.5,"a":[true,false,null,"q\"x\\y",""],"n":1e21,"i":3}"#,
        )
        .unwrap();
        assert_eq!(
            js_json_stringify(&v),
            r#"{"b":1.5,"a":[true,false,null,"q\"x\\y",""],"n":1e+21,"i":3}"#
        );
        assert_eq!(js_json_stringify(&Value::from("a\u{0}b")), "\"a\\u0000b\"");
        assert_eq!(js_json_stringify(&Value::from("a\u{1f}b")), "\"a\\u001fb\"");
    }

    #[test]
    fn utf16_order() {
        assert_eq!(js_utf16_compare("\u{FFFD}", "\u{10000}"), std::cmp::Ordering::Greater);
    }

    #[test]
    fn json_parse_semantics_number_js() {
        let v = js_json_parse(r#"{"a":1e999}"#).unwrap();
        assert_eq!(v["a"], Value::Null);
        assert_eq!(js_json_stringify(&v), r#"{"a":null}"#);
        let v = js_json_parse("-1e999").unwrap();
        assert_eq!(v, Value::Null);
        let v = js_json_parse("9007199254740993").unwrap();
        assert_eq!(v.as_f64(), Some(9_007_199_254_740_992.0));
        let v = js_json_parse("123456789012345678901234567890").unwrap();
        assert_eq!(v.as_f64(), Some(1.2345678901234568e29));
        // Underflow → 0 (JS: JSON.parse("1e-999") === 0).
        let v = js_json_parse("1e-999").unwrap();
        assert_eq!(v.as_f64(), Some(0.0));
        let v = js_json_parse("1e-999999").unwrap();
        assert_eq!(v.as_f64(), Some(0.0));
    }

    #[test]
    fn json_parse_number_in_string_untouched() {
        let v = js_json_parse(r#"{"s":"1e999","t":"9007199254740993","esc":"a\"1e999"}"#).unwrap();
        assert_eq!(v["s"], Value::String("1e999".into()));
        assert_eq!(v["t"], Value::String("9007199254740993".into()));
        assert_eq!(v["esc"], Value::String("a\"1e999".into()));
    }

    #[test]
    fn json_parse_normal_and_malformed() {
        let v = js_json_parse(r#"{"timeout_ms":30000,"ok":true,"n":1.5,"neg":-7}"#).unwrap();
        assert_eq!(v["timeout_ms"].as_f64(), Some(30000.0));
        assert_eq!(v["ok"], Value::Bool(true));
        assert_eq!(v["n"].as_f64(), Some(1.5));
        assert_eq!(v["neg"].as_f64(), Some(-7.0));
        let v = js_json_parse(r#"[{"x":1e999},2]"#).unwrap();
        assert_eq!(v[0]["x"], Value::Null);
        assert_eq!(v[1].as_f64(), Some(2.0));
        assert_eq!(js_json_parse("{bad").unwrap_err(), "Unexpected token in JSON");
        assert_eq!(js_json_parse("").unwrap_err(), "Unexpected token in JSON");
        assert_eq!(js_json_parse("1e").unwrap_err(), "Unexpected token in JSON");
    }
}
