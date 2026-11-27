use serde::Deserialize;
use serde_json::Value;

use crate::partial_json;

const MAX_JSON_DEPTH: usize = 100_000;
const INLINE_MAX_JSON_DEPTH: usize = 512;
const DEEP_PARSE_STACK_BYTES: usize = 512 * 1024 * 1024;

fn json_max_depth(json: &str, cap: usize) -> usize {
    let mut depth = 0usize;
    let mut max = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for unit in json.encode_utf16() {
        if in_string {
            if escaped {
                escaped = false;
            } else if unit == 0x5c {
                escaped = true;
            } else if unit == 0x22 {
                in_string = false;
            }
            continue;
        }
        match unit {
            0x22 => in_string = true,
            0x7b | 0x5b => {
                depth += 1;
                if depth > max {
                    max = depth;
                    if max > cap {
                        return max;
                    }
                }
            }
            0x7d | 0x5d => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

const VALID_JSON_ESCAPES: &[char] = &['"', '\\', '/', 'b', 'f', 'n', 'r', 't'];

/// `isControlCharacter` (json-parse.ts:6-9) — codePointAt(0) ≤ 0x1f.
fn is_control_character(unit: u16) -> bool {
    unit <= 0x1f
}

fn escape_control_character(unit: u16) -> String {
    match unit {
        0x08 => "\\b".to_string(),
        0x0C => "\\f".to_string(),
        0x0A => "\\n".to_string(),
        0x0D => "\\r".to_string(),
        0x09 => "\\t".to_string(),
        _ => format!("\\u{:0>4x}", unit),
    }
}

pub fn repair_json(json: &str) -> String {
    let units = crate::jssemantics::utf16_units(json);
    let mut repaired: Vec<u16> = Vec::with_capacity(units.len());
    let mut in_string = false;

    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];

        if !in_string {
            repaired.push(unit);
            if unit == 0x22 {
                in_string = true;
            }
            index += 1;
            continue;
        }

        if unit == 0x22 {
            repaired.push(unit);
            in_string = false;
            index += 1;
            continue;
        }

        if unit == 0x5c {
            let next = units.get(index + 1).copied();
            let Some(next) = next else {
                repaired.push(0x5c);
                repaired.push(0x5c);
                index += 1;
                continue;
            };

            if next == 0x75 {
                let digits: Vec<u16> = units
                    .get(index + 2..index + 6)
                    .unwrap_or(&[])
                    .to_vec();
                let is_hex4 = digits.len() == 4
                    && digits
                        .iter()
                        .all(|d| matches!(d, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66));
                if is_hex4 {
                    repaired.extend_from_slice(&[0x5c, 0x75]);
                    repaired.extend_from_slice(&digits);
                    index += 6;
                    continue;
                }
            }

            let next_char = char::from_u32(next as u32).unwrap_or('\u{FFFD}');
            if VALID_JSON_ESCAPES.contains(&next_char) {
                repaired.push(0x5c);
                repaired.push(next);
                index += 2;
                continue;
            }

            repaired.push(0x5c);
            repaired.push(0x5c);
            index += 1;
            continue;
        }

        if is_control_character(unit) {
            let escaped = escape_control_character(unit);
            repaired.extend(crate::jssemantics::utf16_units(&escaped));
        } else {
            repaired.push(unit);
        }
        index += 1;
    }

    crate::jssemantics::utf16_to_string(&repaired)
}

pub fn js_json_parse(json: &str) -> Result<Value, String> {
    let depth = json_max_depth(json, MAX_JSON_DEPTH);
    if depth > MAX_JSON_DEPTH {
        return Err("SyntaxError: recursion limit exceeded".to_string());
    }
    let parse = |json: &str| -> Result<Value, String> {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        deserializer.disable_recursion_limit();
        let value = Value::deserialize(&mut deserializer).map_err(|e| format!("SyntaxError: {}", e))?;
        deserializer.end().map_err(|e| format!("SyntaxError: {}", e))?;
        Ok(value)
    };
    if depth <= INLINE_MAX_JSON_DEPTH {
        return parse(json);
    }
    let owned = json.to_string();
    let spawned = std::thread::Builder::new()
        .stack_size(DEEP_PARSE_STACK_BYTES)
        .spawn(move || parse(&owned));
    match spawned {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|_| Err("SyntaxError: JSON parse worker failed".to_string())),
        Err(_) => parse(json),
    }
}

pub fn parse_json_with_repair(json: &str) -> Result<Value, String> {
    match js_json_parse(json) {
        Ok(value) => Ok(value),
        Err(original) => {
            let repaired = repair_json(json);
            if repaired != json {
                js_json_parse(&repaired)
            } else {
                Err(original)
            }
        }
    }
}

pub fn parse_tool_call_arguments(json: Option<&str>) -> Value {
    let Some(json) = json else {
        return serde_json::json!({ "arguments": {} });
    };
    if crate::jssemantics::js_trim(json).is_empty() {
        return serde_json::json!({ "arguments": {} });
    }
    let parsed = parse_json_with_repair(json).and_then(|value| {
        // typeof parsed !== "object" || parsed === null || Array.isArray
        if !value.is_object() {
            return Err("Tool arguments must be a JSON object".to_string());
        }
        Ok(value)
    });
    match parsed {
        Ok(arguments) => serde_json::json!({ "arguments": arguments }),
        Err(message) => serde_json::json!({
            "arguments": {},
            "argumentsError": format!("{}\n\nReceived arguments:\n{}", message, json),
        }),
    }
}

pub fn parse_streaming_json(partial_json_text: Option<&str>) -> Value {
    let Some(text) = partial_json_text else {
        return serde_json::json!({});
    };
    if crate::jssemantics::js_trim(text).is_empty() {
        return serde_json::json!({});
    }

    if let Ok(value) = parse_json_with_repair(text) {
        return value;
    }
    let unwrap_null = |(value, kind): (Value, partial_json::TopKind)| match kind {
        partial_json::TopKind::NonFinite => value,
        partial_json::TopKind::Literal => {
            if value.is_null() {
                serde_json::json!({})
            } else {
                value
            }
        }
    };
    match partial_json::parse_with_kind(text, partial_json::allow::ALL) {
        Ok(value) => unwrap_null(value),
        Err(_) => match partial_json::parse_with_kind(&repair_json(text), partial_json::allow::ALL) {
            Ok(value) => unwrap_null(value),
            Err(_) => serde_json::json!({}),
        },
    }
}
