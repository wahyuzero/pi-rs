use crate::jscompat::{
    has_key, is_object, json_stringify_pretty, js_num_string, new_object,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum LlmContent {
    Text { text: Value },
    Image { data: String, mime_type: String },
}

impl LlmContent {
    pub fn to_value(&self) -> Value {
        let mut obj = new_object();
        match self {
            LlmContent::Text { text } => {
                obj.insert("type".to_string(), Value::String("text".to_string()));
                obj.insert("text".to_string(), text.clone());
            }
            LlmContent::Image { data, mime_type } => {
                obj.insert("type".to_string(), Value::String("image".to_string()));
                obj.insert("data".to_string(), Value::String(data.clone()));
                obj.insert("mimeType".to_string(), Value::String(mime_type.clone()));
            }
        }
        Value::Object(obj)
    }
}

fn interpolate(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_num_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(other) => {
            if is_object(other) {
                "[object Object]".to_string()
            } else {
                String::new()
            }
        }
    }
}

/// `blockToLlmContent` (content.ts:79) — switch `block.type`.
fn block_to_llm_content(block: &Value) -> LlmContent {
    let block_type = block.get("type");
    match block_type.and_then(Value::as_str) {
        Some("text") => LlmContent::Text {
            text: block.get("text").cloned().unwrap_or(Value::Null),
        },
        Some("image") => LlmContent::Image {
            data: block
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            mime_type: block
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        },
        Some("audio") => LlmContent::Text {
            text: Value::String(format!("[audio {} omitted]", interpolate(block.get("mimeType")))),
        },
        Some("resource_link") => LlmContent::Text {
            text: Value::String(format!(
                "{}: {}",
                interpolate(block.get("name")),
                interpolate(block.get("uri"))
            )),
        },
        Some("resource") => {
            let resource = block.get("resource").cloned().unwrap_or(Value::Null);
            if has_key(&resource, "text") {
                return LlmContent::Text {
                    text: resource.get("text").cloned().unwrap_or(Value::Null),
                };
            }
            let mime_type = resource.get("mimeType").and_then(Value::as_str);
            if mime_type.is_some_and(|m| m.starts_with("image/")) {
                return LlmContent::Image {
                    data: resource
                        .get("blob")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    mime_type: mime_type.unwrap_or_default().to_string(),
                };
            }
            LlmContent::Text {
                text: Value::String(format!(
                    "[binary resource {} ({}) omitted]",
                    interpolate(resource.get("uri")),
                    mime_type
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "unknown type".to_string())
                )),
            }
        }
        _ => LlmContent::Text {
            text: Value::String(format!(
                "[unsupported MCP content {}]",
                interpolate(block_type)
            )),
        },
    }
}

pub fn to_llm_content(result: &Value) -> Vec<LlmContent> {
    let empty = Vec::new();
    let content_input = match result.get("content") {
        Some(Value::Null) | None => &empty,
        Some(Value::Array(items)) => items,
        Some(_) => &empty,
    };
    let mut content: Vec<LlmContent> = content_input.iter().map(block_to_llm_content).collect();
    if content.is_empty() && has_key(result, "structuredContent") {
        let structured = result.get("structuredContent").cloned().unwrap_or(Value::Null);
        content.push(LlmContent::Text {
            text: Value::String(json_stringify_pretty(&structured)),
        });
    }
    content
}
