use serde_json::{json, Map, Value};

#[derive(Debug)]
pub enum NormalizeOutcome {
    Same,
    Different(Value),
}

pub trait ToolImagesHost {
    fn process_image(
        &mut self,
        bytes_len: usize,
        mime_type: Option<&Value>,
        options: &Value,
    ) -> Result<Option<Value>, String>;
}

pub fn node_base64_byte_len(s: &str) -> usize {
    let mut valid = 0usize;
    for c in s.chars() {
        match c {
            '=' => break,
            'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' | '-' | '_' => valid += 1,
            _ => {}
        }
    }
    valid * 3 / 4
}

fn block_is_image(block: &Value) -> Result<bool, String> {
    match block {
        Value::Null => Err("null is not an object (evaluating 'block.type')".to_string()),
        v => Ok(v.get("type").and_then(Value::as_str) == Some("image")),
    }
}

pub fn normalize_tool_result_images(
    host: &mut dyn ToolImagesHost,
    content: Option<&Value>,
    options: &Value,
) -> Result<NormalizeOutcome, String> {
    let items = match content {
        None | Some(Value::Null) => {
            return Err(
                "undefined is not an object (evaluating 'content.some')".to_string(),
            )
        }
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err(CONTENT_SOME_NOT_A_FUNCTION.to_string()),
    };
    let mut has_image = false;
    for b in &items {
        if block_is_image(b)? {
            has_image = true;
            break;
        }
    }
    if !has_image {
        return Ok(NormalizeOutcome::Same);
    }
    let auto = options
        .get("autoResizeImages")
        .map(js_semantics::js_truthy)
        .unwrap_or(true);
    let mut normalized: Vec<Value> = Vec::with_capacity(items.len());
    let mut changed = false;
    for block in &items {
        if !block_is_image(block)? {
            normalized.push(block.clone());
            continue;
        }
        let bytes_len = match block.get("data") {
            Some(Value::String(s)) => node_base64_byte_len(s),
            Some(Value::Array(arr)) => arr.len(),
            None => return Err(format!("{BUFFER_FROM_FIRST_ARG} Received undefined")),
            Some(Value::Null) => return Err(format!("{BUFFER_FROM_FIRST_ARG} Received null")),
            Some(Value::Number(n)) => {
                return Err(format!(
                    "{BUFFER_FROM_FIRST_ARG} Received type number ({})",
                    js_semantics::js_number_to_string(n.as_f64().unwrap_or(f64::NAN))
                ))
            }
            Some(Value::Bool(b)) => {
                return Err(format!(
                    "{BUFFER_FROM_FIRST_ARG} Received type boolean ({b})"
                ))
            }
            Some(_) => {
                return Err(format!(
                    "{BUFFER_FROM_FIRST_ARG} Received an instance of Object"
                ))
            }
        };
        let mime_type = block.get("mimeType");
        let mut opts = Map::new();
        opts.insert("autoResizeImages".into(), json!(auto));
        if let Some(ro) = options.get("resizeOptions") {
            if js_semantics::js_truthy(ro) {
                opts.insert("resizeOptions".into(), ro.clone());
            }
        }
        let processed = host.process_image(bytes_len, mime_type, &Value::Object(opts))?;
        let processed = match processed {
            None => return Err("undefined is not an object (evaluating 'processed.ok')".to_string()),
            Some(Value::Null) => {
                return Err("null is not an object (evaluating 'processed.ok')".to_string())
            }
            Some(p) => p,
        };
        let ok = processed.get("ok").map(js_semantics::js_truthy).unwrap_or(false);
        if !ok {
            normalized.push(block.clone());
            continue;
        }
        let hints_len: Option<usize> = match processed.get("hints") {
            None => {
                return Err(
                    "undefined is not an object (evaluating 'processed.hints.length')".to_string(),
                )
            }
            Some(Value::Null) => {
                return Err(
                    "null is not an object (evaluating 'processed.hints.length')".to_string(),
                )
            }
            Some(Value::Array(a)) => Some(a.len()),
            Some(Value::String(s)) => Some(js_semantics::utf16_len(s)),
            Some(_) => None,
        };
        let new_data = processed.get("data");
        let new_mime = processed.get("mimeType");
        let same_data = matches!((new_data, block.get("data")),
            (Some(Value::String(a)), Some(Value::String(b))) if a == b);
        let same_mime = matches!((new_mime, block.get("mimeType")),
            (Some(Value::String(a)), Some(Value::String(b))) if a == b);
        if same_data && same_mime && hints_len == Some(0) {
            normalized.push(block.clone());
            continue;
        }
        let mut image = Map::new();
        image.insert("type".into(), json!("image"));
        if let Some(d) = new_data {
            image.insert("data".into(), d.clone());
        }
        if let Some(m) = new_mime {
            image.insert("mimeType".into(), m.clone());
        }
        normalized.push(Value::Object(image));
        if matches!(hints_len, Some(n) if n > 0) {
            let joined = match processed.get("hints") {
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| match v {
                        Value::Null => String::new(),
                        other => js_semantics::js_value_to_string(other),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => return Err(HINTS_JOIN_NOT_A_FUNCTION.to_string()),
            };
            normalized.push(json!({"type": "text", "text": joined}));
        }
        changed = true;
    }
    if changed {
        Ok(NormalizeOutcome::Different(Value::Array(normalized)))
    } else {
        Ok(NormalizeOutcome::Same)
    }
}

const CONTENT_SOME_NOT_A_FUNCTION: &str = "content.some is not a function. (In 'content.some((block) => block.type === \"image\")', 'content.some' is undefined)";
const BUFFER_FROM_FIRST_ARG: &str =
    "The first argument must be of type string, Buffer, ArrayBuffer, Array, or Array-like Object.";
const HINTS_JOIN_NOT_A_FUNCTION: &str =
    "processed.hints.join is not a function. (In 'processed.hints.join(`\n`)', 'processed.hints.join' is undefined)";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FixedHost(Vec<Value>);

    impl ToolImagesHost for FixedHost {
        fn process_image(
            &mut self,
            _bytes_len: usize,
            _mime: Option<&Value>,
            _options: &Value,
        ) -> Result<Option<Value>, String> {
            if self.0.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.0.remove(0)))
            }
        }
    }

    #[test]
    fn base64_byte_len_cases() {
        assert_eq!(node_base64_byte_len("aGVsbG8="), 5);
        assert_eq!(node_base64_byte_len("aGVsbG8"), 5);
        assert_eq!(node_base64_byte_len("aGVsbG"), 4);
        assert_eq!(node_base64_byte_len("YQ=="), 1);
        assert_eq!(node_base64_byte_len("YQ"), 1);
        assert_eq!(node_base64_byte_len(""), 0);
    }

    #[test]
    fn no_image_same_identity() {
        let mut h = FixedHost(vec![]);
        let out = normalize_tool_result_images(
            &mut h,
            Some(&json!([{"type": "text", "text": "x"}])),
            &json!({}),
        )
        .unwrap();
        assert!(matches!(out, NormalizeOutcome::Same));
    }

    #[test]
    fn unchanged_image_keeps_identity() {
        let mut h = FixedHost(vec![json!({"ok": true, "data": "DAT", "mimeType": "image/png", "hints": []})]);
        let out = normalize_tool_result_images(
            &mut h,
            Some(&json!([{"type": "image", "data": "DAT", "mimeType": "image/png"}])),
            &json!({"autoResizeImages": true}),
        )
        .unwrap();
        assert!(matches!(out, NormalizeOutcome::Same));
    }

    #[test]
    fn queue_exhausted_throws_processed_ok() {
        let mut h = FixedHost(vec![]);
        let err = normalize_tool_result_images(
            &mut h,
            Some(&json!([{"type": "image", "data": "DAT", "mimeType": "image/png"}])),
            &json!({}),
        )
        .unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'processed.ok')");
    }
}
