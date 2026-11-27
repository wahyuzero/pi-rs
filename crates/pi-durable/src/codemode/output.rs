use serde_json::{Map, Value};

use pi_ai::jssemantics::{js_json_stringify, js_number_to_string, js_truthy, js_value_to_string, utf16_len, utf16_to_string, utf16_units};

use crate::truncate::js_to_fixed_1;

pub enum WritePayload {
    Text(String),
    Bytes(Vec<u8>),
}

pub type OutputFile<'a> = &'a mut dyn FnMut(&str, WritePayload) -> Result<String, String>;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: f64,
    pub max_lines: f64,
}

/// Budget token default output script. (output.ts:22)
pub const DEFAULT_MAX_OUTPUT_TOKENS: f64 = 10_000.0;
const LINE_MARGIN: f64 = 100.0;
const CHARS_PER_TOKEN: f64 = 4.0;

fn image_extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        _ => ".bin",
    }
}

pub(crate) fn forgiving_base64(input: &str) -> Result<Vec<u8>, String> {
    const FAIL: &str = "The string contains invalid characters.";
    let data: Vec<char> = input
        .chars()
        .filter(|c| !matches!(c, '\u{0009}' | '\u{000A}' | '\u{000D}' | '\u{0020}'))
        .collect();
    let mut data = data.as_slice();
    if data.len() % 4 == 0 {
        let mut pad = 0;
        while pad < 2 && data.last() == Some(&'=') {
            data = &data[..data.len() - 1];
            pad += 1;
        }
    } else if data.len() % 4 == 1 {
        return Err(FAIL.to_string());
    }
    let mut acc: u32 = 0;
    let mut acc_bits: u32 = 0;
    let mut out = Vec::new();
    for c in data {
        let v: u32 = match c {
            'A'..='Z' => (*c as u32) - 'A' as u32,
            'a'..='z' => (*c as u32) - 'a' as u32 + 26,
            '0'..='9' => (*c as u32) - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            _ => return Err(FAIL.to_string()),
        };
        acc = (acc << 6) | v;
        acc_bits += 6;
        if acc_bits >= 8 {
            acc_bits -= 8;
            out.push(((acc >> acc_bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn split_newlines(units: &[u16]) -> Vec<&[u16]> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, unit) in units.iter().enumerate() {
        if *unit == 0x000A {
            parts.push(&units[start..index]);
            start = index + 1;
        }
    }
    parts.push(&units[start..]);
    parts
}

fn slice_lines<'a>(lines: &[&'a [u16]], start: f64, end: Option<f64>) -> Vec<&'a [u16]> {
    let len = lines.len() as f64;
    let norm = |value: f64, is_end: bool| -> usize {
        if value.is_nan() {
            return if is_end { len as usize } else { 0 };
        }
        let truncated = value.trunc();
        if truncated < 0.0 {
            let from_end = len + truncated;
            if from_end < 0.0 {
                0
            } else {
                from_end as usize
            }
        } else if truncated > len {
            if is_end {
                len as usize
            } else {
                len as usize
            }
        } else {
            truncated as usize
        }
    };
    let start = norm(start, false);
    let end = norm(end.unwrap_or(f64::INFINITY), true);
    if start >= end {
        return Vec::new();
    }
    lines[start..end].to_vec()
}

fn join_element(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        other => js_value_to_string(other),
    }
}

fn string_coercion(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(other) => js_value_to_string(other),
    }
}

const ITEM_TYPE_NULL: &str = "null is not an object (evaluating 'item.type')";
const LAST_PART_UNDEFINED: &str = "undefined is not an object (evaluating 'lastPart.endsWith')";
const LAST_PART_NULL: &str = "null is not an object (evaluating 'lastPart.endsWith')";
const LAST_PART_NOT_FN: &str = "lastPart.endsWith is not a function. (In 'lastPart.endsWith(`\n`)', 'lastPart.endsWith' is undefined)";

pub fn value_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".to_string(),
        Some(other) => js_json_stringify(other),
    }
}

fn text_item(text: Option<Value>) -> Value {
    let mut map = Map::new();
    map.insert("type".into(), Value::String("text".into()));
    if let Some(text) = text {
        map.insert("text".into(), text);
    }
    Value::Object(map)
}

pub fn format_items(output: &[Value]) -> Result<Vec<Value>, String> {
    for item in output {
        if item.is_null() {
            return Err(ITEM_TYPE_NULL.to_string());
        }
    }
    let total = output
        .iter()
        .filter(|item| {
            item.get("type").and_then(Value::as_str) == Some("text")
                && !js_truthy(item.get("console").unwrap_or(&Value::Null))
        })
        .count();
    let mut items: Vec<Value> = Vec::new();
    let mut console_lines: Vec<Value> = Vec::new();
    let mut index = 0usize;
    for item in output {
        let kind = item.get("type").and_then(Value::as_str);
        if kind == Some("image") {
            items.push(item.clone());
        } else if js_truthy(item.get("console").unwrap_or(&Value::Null)) {
            console_lines.push(item.get("text").cloned().unwrap_or(Value::Null));
        } else {
            index += 1;
            let text = item.get("text").cloned();
            let text = if total > 1 {
                Some(Value::String(format!(
                    "==> text {}/{} <==\n{}",
                    js_number_to_string(index as f64),
                    js_number_to_string(total as f64),
                    string_coercion(text.as_ref()),
                )))
            } else {
                text
            };
            items.push(text_item(text));
        }
    }
    if !console_lines.is_empty() {
        let joined = console_lines
            .iter()
            .map(join_element)
            .collect::<Vec<_>>()
            .join("\n");
        items.push(text_item(Some(Value::String(format!(
            "<console_output>\n{joined}\n</console_output>"
        )))));
    }
    Ok(items)
}

enum LastPart {
    Str(String),
    Undefined,
    Other(Value),
}

pub fn join_adjacent_text(items: &[Value]) -> Result<Vec<Value>, String> {
    let mut joined: Vec<Value> = Vec::new();
    let mut parts: Vec<Value> = Vec::new();
    let mut last_part = LastPart::Str(String::new());
    let flush = |joined: &mut Vec<Value>, parts: &mut Vec<Value>, last_part: &mut LastPart| {
        if !parts.is_empty() {
            let text = parts
                .iter()
                .map(join_element)
                .collect::<Vec<_>>()
                .join("");
            joined.push(text_item(Some(Value::String(text))));
        }
        parts.clear();
        *last_part = LastPart::Str(String::new());
    };
    for item in items {
        if item.is_null() {
            return Err(ITEM_TYPE_NULL.to_string());
        }
        let kind = item.get("type").and_then(Value::as_str);
        if kind != Some("text") {
            flush(&mut joined, &mut parts, &mut last_part);
            joined.push(item.clone());
            continue;
        }
        let need_separator = match &last_part {
            LastPart::Str(s) => !s.is_empty() && !s.ends_with('\n'),
            LastPart::Undefined => return Err(LAST_PART_UNDEFINED.to_string()),
            LastPart::Other(Value::Null) => return Err(LAST_PART_NULL.to_string()),
            LastPart::Other(_) => return Err(LAST_PART_NOT_FN.to_string()),
        };
        if need_separator {
            parts.push(Value::String("\n".into()));
            last_part = LastPart::Str("\n".to_string());
        }
        parts.push(item.get("text").cloned().unwrap_or(Value::Null));
        match item.get("text") {
            Some(Value::String(s)) if !s.is_empty() => last_part = LastPart::Str(s.clone()),
            Some(Value::String(_)) => {}
            Some(other) => last_part = LastPart::Other(other.clone()),
            None => last_part = LastPart::Undefined,
        }
    }
    flush(&mut joined, &mut parts, &mut last_part);
    Ok(joined)
}

pub fn output_truncate(
    items: &[Value],
    max_tokens: f64,
    limits: Limits,
    write: OutputFile,
) -> Result<(Vec<Value>, Option<String>), String> {
    for item in items {
        if item.is_null() {
            return Err(ITEM_TYPE_NULL.to_string());
        }
    }
    let texts: Vec<Value> = items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .map(|item| item.get("text").cloned().unwrap_or(Value::Null))
        .collect();
    let combined = texts
        .iter()
        .map(join_element)
        .collect::<Vec<_>>()
        .join("\n");
    let units = utf16_units(&combined);
    let combined_len = units.len();
    // `Math.min(maxTokens * 4, Math.floor(limits.maxBytes / 4))`.
    let budget = (max_tokens * CHARS_PER_TOKEN).min((limits.max_bytes / 4.0).floor());
    let line_budget = ((limits.max_lines - LINE_MARGIN) / 2.0).floor();
    let lines = split_newlines(&units).len();
    if texts.is_empty()
        || (combined_len as f64 <= budget && (lines as f64) <= 2.0 * line_budget)
    {
        return Ok((items.to_vec(), None));
    }
    let head_chars = (budget / 2.0).floor();
    let tail_chars = budget - head_chars;
    let head_end = (head_chars.max(0.0) as usize).min(combined_len);
    let head_units = &units[..head_end];
    let head_lines = slice_lines(&split_newlines(head_units), 0.0, Some(line_budget));
    let head = head_lines
        .iter()
        .map(|line| utf16_to_string(line))
        .collect::<Vec<_>>()
        .join("\n");
    let tail = if tail_chars > 0.0 {
        let start = (combined_len as f64 - tail_chars).max(0.0) as usize;
        let tail_units = &units[start.min(combined_len)..];
        let tail_lines_all = split_newlines(tail_units);
        let tail_lines = slice_lines(&tail_lines_all, -line_budget, None);
        tail_lines
            .iter()
            .map(|line| utf16_to_string(line))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };
    let removed = combined_len - utf16_len(&head) - utf16_len(&tail);
    let mut text = format!(
        "Warning: truncated output (original token count: {})\nTotal output lines: {}\n\n{}…{} tokens truncated…{}",
        js_number_to_string((combined_len as f64 / CHARS_PER_TOKEN).ceil()),
        js_number_to_string(lines as f64),
        head,
        js_number_to_string((removed as f64 / CHARS_PER_TOKEN).ceil()),
        tail
    );
    let mut full_output_path = None;
    match write("output.txt", WritePayload::Text(combined)) {
        Ok(path) => {
            text.push_str(&format!(
                "\n\n[Full output: {path} (read with offset/limit)]"
            ));
            full_output_path = Some(path);
        }
        Err(error) => {
            text.push_str(&format!(
                "\n\n[Could not save the full output: {error}]"
            ));
        }
    }
    let mut out = vec![text_item(Some(Value::String(text)))];
    out.extend(
        items
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("image"))
            .cloned(),
    );
    Ok((out, full_output_path))
}

#[derive(PartialEq)]
enum DataKey {
    Undefined,
    Null,
    Str(String),
    Num(f64),
    Bool(bool),
    Identity,
}

impl DataKey {
    fn of(value: Option<&Value>) -> Self {
        match value {
            None => DataKey::Undefined,
            Some(Value::Null) => DataKey::Null,
            Some(Value::String(s)) => DataKey::Str(s.clone()),
            Some(Value::Number(n)) => DataKey::Num(n.as_f64().unwrap_or(f64::NAN)),
            Some(Value::Bool(b)) => DataKey::Bool(*b),
            Some(_) => DataKey::Identity,
        }
    }
}

pub fn save_images(items: &[Value], write: OutputFile) -> Result<Vec<Value>, String> {
    let mut labels: Vec<(DataKey, String)> = Vec::new();
    let mut result: Vec<Value> = Vec::new();
    for item in items {
        if item.is_null() {
            return Err(ITEM_TYPE_NULL.to_string());
        }
        let kind = item.get("type").and_then(Value::as_str);
        if kind != Some("image") {
            result.push(item.clone());
            continue;
        }
        let data_key = DataKey::of(item.get("data"));
        let pending = match data_key {
            DataKey::Identity => None,
            _ => labels.iter().find(|(key, _)| *key == data_key),
        };
        let label_text = match pending {
            Some((_, text)) => text.clone(),
            None => {
                let index = labels.len() + 1;
                let text = image_label(item, index, write)?;
                labels.push((data_key, text.clone()));
                text
            }
        };
        result.push(text_item(Some(Value::String(label_text))));
        result.push(item.clone());
    }
    Ok(result)
}

fn image_label(item: &Value, index: usize, write: OutputFile) -> Result<String, String> {
    let data = string_coercion(item.get("data"));
    let mime_display = string_coercion(item.get("mimeType"));
    let bytes = forgiving_base64(&data)?;
    let kind = format!("{}, {} bytes", mime_display, js_number_to_string(bytes.len() as f64));
    let name = format!("image-{}{}", index, image_extension(&mime_display));
    match write(&name, WritePayload::Bytes(bytes)) {
        Ok(path) => Ok(format!("[Image saved to {path} ({kind})]")),
        Err(error) => Ok(format!("[Image ({kind}) could not be saved: {error}]")),
    }
}

pub fn format_error(result: &Value, calls: &[Value]) -> String {
    let error = result.get("error").cloned().unwrap_or(Value::Null);
    let kind = error.get("kind").and_then(Value::as_str);
    let message_value = error.get("message").cloned().unwrap_or(Value::Null);
    let message_text = join_element(&message_value); // `${error.message}` — ToString; undefined → ""
    let head = match kind {
        Some("script") => {
            // `error.stack ?? \`${error.name ?? "Error"}: ${error.message}\``
            match error.get("stack") {
                Some(stack) if !stack.is_null() => js_value_to_string(stack),
                _ => {
                    let name_value = error.get("name").cloned().unwrap_or(Value::Null);
                    let name = match name_value {
                        Value::Null => "Error".to_string(),
                        other => js_value_to_string(&other),
                    };
                    format!("{name}: {message_text}")
                }
            }
        }
        Some("timeout") => format!("Script timed out: {message_text}"),
        Some("aborted") => format!("Script aborted: {message_text}"),
        _ => format!("Script sandbox failed: {message_text}"),
    };
    let summary = if calls.is_empty() {
        "No tool calls were made.".to_string()
    } else {
        let list = calls
            .iter()
            .map(|call| {
                let name = join_element(&call.get("name").cloned().unwrap_or(Value::Null));
                let status = join_element(&call.get("status").cloned().unwrap_or(Value::Null));
                format!("{name} ({status})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("Tool calls made before the failure (they are not undone): {list}")
    };
    format!("{head}\n\n{summary}")
}

pub fn format_result(
    result: &Value,
    generated_images: f64,
    wall_ms: f64,
    max_output_tokens: f64,
    limits: Limits,
    write: OutputFile,
    calls: &[Value],
) -> Result<Value, String> {
    let output: Vec<Value> = match result.get("output") {
        Some(Value::Array(items)) => items.clone(),
        None | Some(Value::Null) => {
            return Err("Spread syntax requires ...iterable not be null or undefined".to_string())
        }
        Some(Value::String(text)) => {
            text.chars().map(|c| Value::String(c.to_string())).collect()
        }
        Some(_) => {
            return Err("Spread syntax requires ...iterable[Symbol.iterator] to be a function".to_string())
        }
    };
    let ok = js_truthy(result.get("ok").unwrap_or(&Value::Null));
    let mut output = output;
    if ok && !matches!(result.get("value"), None) {
        output.push(text_item(Some(Value::String(value_text(result.get("value"))))));
    }
    let mut items = format_items(&output)?;
    if !ok {
        items.push(text_item(Some(Value::String(format!(
            "Script error:\n{}",
            format_error(result, calls)
        )))));
    }
    let generated = generated_images;
    let has_image = items
        .iter()
        .any(|item| item.get("type").and_then(Value::as_str) == Some("image"));
    if generated > 0.0 && !has_image {
        let plural = if generated == 1.0 { "" } else { "s" };
        items.push(text_item(Some(Value::String(format!(
            "Note: models.generateImages() returned {} image{} that the script did not show. Show each image block of result.output with image(block).",
            js_number_to_string(generated),
            plural
        )))));
    }
    let joined = join_adjacent_text(&items)?;
    let (truncated_items, full_output_path) = output_truncate(&joined, max_output_tokens, limits, write)?;
    let saved = save_images(&truncated_items, write)?;
    let content = join_adjacent_text(&saved)?;
    let header = format!(
        "{}\nWall time {} seconds\nOutput:\n",
        if ok { "Script completed" } else { "Script failed" },
        js_to_fixed_1(wall_ms / 1000.0)
    );
    let mut content_all = vec![text_item(Some(Value::String(header)))];
    content_all.extend(content);
    let mut out = Map::new();
    out.insert("content".into(), Value::Array(content_all));
    if let Some(path) = full_output_path {
        out.insert("fullOutputPath".into(), Value::String(path));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_write(_: &str, _: WritePayload) -> Result<String, String> {
        Ok("/tmp/x".into())
    }

    #[test]
    fn value_text_domain_full() {
        assert_eq!(value_text(Some(&Value::String("abc".into()))), "abc");
        assert_eq!(value_text(Some(&Value::Null)), "null");
        assert_eq!(value_text(None), "undefined");
        assert_eq!(value_text(Some(&serde_json::json!({"a":1}))), r#"{"a":1}"#);
        assert_eq!(value_text(Some(&serde_json::json!(1.5))), "1.5");
    }

    #[test]
    fn format_items_console_block_and_header() {
        let items = format_items(&[
            serde_json::json!({"type":"text","console":true,"text":"log1"}),
            serde_json::json!({"type":"text","text":"a"}),
            serde_json::json!({"type":"text","text":"b"}),
        ])
        .unwrap();
        assert_eq!(items[0]["text"], "==> text 1/2 <==\na");
        assert_eq!(items[1]["text"], "==> text 2/2 <==\nb");
        assert_eq!(items[2]["text"], "<console_output>\nlog1\n</console_output>");
    }

    #[test]
    fn format_items_template_undefined_and_null() {
        let items = format_items(&[
            serde_json::json!({"type":"text"}),
            serde_json::json!({"type":"text","text":null}),
            serde_json::json!({"type":"text","text":42}),
        ])
        .unwrap();
        assert_eq!(items[0]["text"], "==> text 1/3 <==\nundefined");
        assert_eq!(items[1]["text"], "==> text 2/3 <==\nnull");
        assert_eq!(items[2]["text"], "==> text 3/3 <==\n42");
    }

    #[test]
    fn format_items_element_null_item_type() {
        let err = format_items(&[serde_json::json!(null)]).unwrap_err();
        assert_eq!(err, ITEM_TYPE_NULL);
        let err = format_items(&[
            serde_json::json!({"type":"text","text":"a"}),
            serde_json::json!(null),
        ])
        .unwrap_err();
        assert_eq!(err, ITEM_TYPE_NULL);
    }

    #[test]
    fn join_adjacent_text_last_part_typeerror_per_receiver() {
        // Receiver undefined (text absent, ≥2 item) — gF1/gF6 + spread string.
        let err = join_adjacent_text(&[
            serde_json::json!({"type":"text"}),
            serde_json::json!({"type":"text"}),
        ])
        .unwrap_err();
        assert_eq!(err, LAST_PART_UNDEFINED);
        let err = join_adjacent_text(&[
            serde_json::json!({"type":"text","text":null}),
            serde_json::json!({"type":"text","text":"<console_output>\nc\n</console_output>"}),
        ])
        .unwrap_err();
        assert_eq!(err, LAST_PART_NULL);
        let err = join_adjacent_text(&[
            serde_json::json!({"type":"text","text":5}),
            serde_json::json!({"type":"text","text":"c"}),
        ])
        .unwrap_err();
        assert_eq!(err, LAST_PART_NOT_FN);
        let err =
            join_adjacent_text(&[serde_json::json!(null)]).unwrap_err();
        assert_eq!(err, ITEM_TYPE_NULL);
        let ok = join_adjacent_text(&[serde_json::json!({"type":"text"})]).unwrap();
        assert_eq!(ok, vec![serde_json::json!({"type":"text","text":""})]);
        let ok = join_adjacent_text(&[
            serde_json::json!({"type":"text","text":"p"}),
            serde_json::json!({"type":"text","text":"q"}),
        ])
        .unwrap();
        assert_eq!(ok, vec![serde_json::json!({"type":"text","text":"p\nq"})]);
    }

    #[test]
    fn save_images_data_coercion_and_key_typed() {
        let mut write = noop_write;
        let err = save_images(
            &[serde_json::json!({"type":"image"})],
            &mut write,
        )
        .unwrap_err();
        assert_eq!(err, "The string contains invalid characters.");
        // data null → "null" → 3 byte; mimeType absent → "undefined" (#32).
        let mut write = noop_write;
        let out = save_images(
            &[serde_json::json!({"type":"image","data":null})],
            &mut write,
        )
        .unwrap();
        assert_eq!(out[0]["text"], "[Image saved to /tmp/x (undefined, 3 bytes)]");
        let mut write = noop_write;
        let out = save_images(
            &[
                serde_json::json!({"type":"image","data":42}),
                serde_json::json!({"type":"image","data":"42"}),
            ],
            &mut write,
        )
        .unwrap();
        assert_eq!(out[0]["text"], "[Image saved to /tmp/x (undefined, 1 bytes)]");
        assert_eq!(out[2]["text"], "[Image saved to /tmp/x (undefined, 1 bytes)]");
        let mut write = noop_write;
        let out = save_images(
            &[
                serde_json::json!({"type":"image","data":[]}),
                serde_json::json!({"type":"image","data":[]}),
            ],
            &mut write,
        )
        .unwrap();
        assert_eq!(out[0]["text"], "[Image saved to /tmp/x (undefined, 0 bytes)]");
        assert_eq!(out[2]["text"], "[Image saved to /tmp/x (undefined, 0 bytes)]");
        let mut write = noop_write;
        let err =
            save_images(&[serde_json::json!(null)], &mut write).unwrap_err();
        assert_eq!(err, ITEM_TYPE_NULL);
    }

    #[test]
    fn format_result_join_both_label_image_joined() {
        let result = serde_json::json!({"ok":true,"output":[
            {"type":"text","text":"x"},
            {"type":"image","data":"aGVsbG8=","mimeType":"image/png"},
        ]});
        let mut write = noop_write;
        let out = format_result(
            &result, 0.0, 10.0, 10000.0,
            Limits { max_bytes: 4194304.0, max_lines: 100000.0 },
            &mut write, &[],
        )
        .unwrap();
        assert_eq!(
            out["content"][1]["text"],
            "x\n[Image saved to /tmp/x (image/png, 5 bytes)]"
        );
        assert_eq!(out["content"][2]["type"], "image");
    }

    #[test]
    fn output_truncate_element_null_item_type() {
        let mut write = noop_write;
        let err = output_truncate(
            &[serde_json::json!(null)], 10000.0,
            Limits { max_bytes: 4194304.0, max_lines: 100000.0 },
            &mut write,
        )
        .unwrap_err();
        assert_eq!(err, ITEM_TYPE_NULL);
    }

    #[test]
    fn forgiving_base64_cases() {
        assert_eq!(forgiving_base64("QUJD").unwrap(), b"ABC");
        assert_eq!(forgiving_base64("QUJ D").unwrap().len(), 3);
        assert_eq!(forgiving_base64("QUJDRQ==").unwrap().len(), 4);
        assert_eq!(
            forgiving_base64("!!").unwrap_err(),
            "The string contains invalid characters."
        );
        assert_eq!(
            forgiving_base64("A").unwrap_err(),
            "The string contains invalid characters."
        );
        assert_eq!(
            forgiving_base64("QUJD=").unwrap_err(),
            "The string contains invalid characters."
        );
    }

    #[test]
    fn format_error_header_per_kind() {
        let calls = vec![serde_json::json!({"name": "read", "status": "ok"})];
        let e = serde_json::json!({"ok":false,"error":{"kind":"timeout","message":"late"}});
        assert_eq!(
            format_error(&e, &calls),
            "Script timed out: late\n\nTool calls made before the failure (they are not undone): read (ok)"
        );
        let e2 = serde_json::json!({"ok":false,"error":{"kind":"script","name":"RangeError","message":"boom"}});
        assert_eq!(
            format_error(&e2, &[]).split("\n\n").next().unwrap(),
            "RangeError: boom"
        );
        let empty = format_error(&e2, &[]);
        assert!(empty.ends_with("No tool calls were made."));
    }

    #[test]
    fn format_result_header_completed() {
        let result = serde_json::json!({"ok":true,"value":"v","output":[{"type":"text","text":"out"}],"calls":[],"storeWrites":{"set":{},"delete":[]}});
        let mut write = noop_write;
        let out = format_result(&result, 0.0, 1234.0, 10000.0, Limits { max_bytes: 4194304.0, max_lines: 100000.0 }, &mut write, &[]).unwrap();
        assert_eq!(out["content"][0]["text"], "Script completed\nWall time 1.2 seconds\nOutput:\n");
        assert_eq!(out["content"][1]["text"], "==> text 1/2 <==\nout\n==> text 2/2 <==\nv");
        assert!(out.get("fullOutputPath").is_none());
    }

    #[test]
    fn truncate_header_line_and_note_image() {
        let result = serde_json::json!({"ok":false,"error":{"kind":"aborted","message":"x"},"output":[]});
        let mut write = noop_write;
        let out = format_result(&result, 2.0, 0.0, 10000.0, Limits { max_bytes: 4194304.0, max_lines: 100000.0 }, &mut write, &[]).unwrap();
        assert_eq!(out["content"][0]["text"], "Script failed\nWall time 0.0 seconds\nOutput:\n");
        let text = out["content"][1]["text"].as_str().unwrap();
        assert!(text.starts_with("Script error:\nScript aborted: x"));
        assert!(text.contains("\nNote: models.generateImages() returned 2 images that the script did not show."));
    }

    #[test]
    fn format_result_destructure_spread_classes() {
        let mut write = noop_write;
        let limits = Limits { max_bytes: 4194304.0, max_lines: 100000.0 };
        let err = format_result(
            &serde_json::json!({"ok": true}),
            0.0, 10.0, 10000.0, limits.clone(), &mut write, &[],
        ).unwrap_err();
        assert_eq!(err, "Spread syntax requires ...iterable not be null or undefined");
        let err = format_result(
            &serde_json::json!({"ok": true, "output": null}),
            0.0, 10.0, 10000.0, limits, &mut write, &[],
        ).unwrap_err();
        assert_eq!(err, "Spread syntax requires ...iterable not be null or undefined");
        let err = format_result(
            &serde_json::json!({"ok": true, "output": 5}),
            0.0, 10.0, 10000.0, Limits { max_bytes: 4194304.0, max_lines: 100000.0 },
            &mut write, &[],
        ).unwrap_err();
        assert_eq!(err, "Spread syntax requires ...iterable[Symbol.iterator] to be a function");
        let out = format_result(
            &serde_json::json!({"ok": true, "output": "a"}),
            0.0, 10.0, 10000.0, Limits { max_bytes: 4194304.0, max_lines: 100000.0 },
            &mut write, &[],
        ).unwrap();
        assert_eq!(out["content"][0]["text"], "Script completed\nWall time 0.0 seconds\nOutput:\n");
        assert_eq!(out["content"][1]["text"], "");
    }
}
