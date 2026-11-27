use serde_json::{json, Map, Value};

use pi_ai::jssemantics::{js_number_to_string, js_trim};

use crate::harness::define::{define_extension, define_tool};
use crate::search::{rank_documents, SearchDocument};

pub const TOOL_SEARCH_TOOL_NAME: &str = "tool_search";
/// Limit default. (tool-search.ts:12)
pub const DEFAULT_TOOL_SEARCH_LIMIT: f64 = 8.0;

pub fn tool_search_description() -> String {
    format!(
        "# Tool discovery\n\nSearches over deferred tool metadata with BM25 and exposes matching tools for the next model call.\n\nSome of the tools, such as tools of MCP servers, may not have been provided to you upfront, and you should use this tool (`{}`) to search for the required tools. For MCP tool discovery, always use `{}`.",
        TOOL_SEARCH_TOOL_NAME,
        TOOL_SEARCH_TOOL_NAME
    )
}

pub fn tool_search_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": "Search query for deferred tools."},
            "limit": {"type": "number", "description": "Maximum number of tools to return. Defaults to 8."},
        },
        "required": ["query"],
    })
}

pub trait ToolSearchHost {
    fn deferred_tools(&self) -> Vec<Value>;
}

fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

pub fn schema_text(schema: Option<&Value>, parts: &mut Vec<String>) {
    let Some(schema) = schema else { return };
    if !is_object(schema) {
        return;
    }
    if let Some(Value::String(description)) = schema.get("description") {
        parts.push(description.clone());
    }
    if let Some(properties) = schema.get("properties") {
        if is_object(properties) {
            if let Value::Object(map) = properties {
                for (name, property) in map {
                    parts.push(name.clone());
                    schema_text(Some(property), parts);
                }
            }
        }
    }
    schema_text(schema.get("items"), parts);
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(variants)) = schema.get(key) {
            for variant in variants {
                schema_text(Some(variant), parts);
            }
        }
    }
}

pub fn search_text(tool: Option<&Value>) -> Result<String, String> {
    let tool_name = match tool {
        None => return Err("undefined is not an object (evaluating 'tool.name')".to_string()),
        Some(Value::Null) => {
            return Err("null is not an object (evaluating 'tool.name')".to_string())
        }
        Some(Value::Object(map)) => map.get("name"),
        Some(_) => None,
    };
    let name = match tool_name {
        None | Some(Value::Null) | Some(Value::Bool(_)) | Some(Value::Number(_))
        | Some(Value::Array(_)) | Some(Value::Object(_)) => {
            return Err(match tool_name {
                None => "undefined is not an object (evaluating 'tool.name.replaceAll')".to_string(),
                Some(Value::Null) => {
                    "null is not an object (evaluating 'tool.name.replaceAll')".to_string()
                }
                Some(_) => "tool.name.replaceAll is not a function. (In 'tool.name.replaceAll(\"_\", \" \")', 'tool.name.replaceAll' is undefined)".to_string(),
            });
        }
        Some(Value::String(s)) => s.clone(),
    };
    let description = match tool {
        Some(Value::Object(map)) => map.get("description"),
        _ => None,
    };
    let mut parts: Vec<SearchPart> = vec![
        SearchPart::Text(name.clone()),
        SearchPart::Text(name.replace('_', " ")),
        match description {
            None => SearchPart::Undefined,
            Some(v) => SearchPart::Raw(v.clone()),
        },
    ];
    schema_text_parts(tool.and_then(|t| t.get("parameters")), &mut parts);
    let mut kept: Vec<String> = Vec::new();
    for part in &parts {
        let text = match part {
            SearchPart::Text(text) => text.clone(),
            SearchPart::Raw(Value::String(text)) => text.clone(),
            SearchPart::Undefined => {
                return Err("undefined is not an object (evaluating 'part.trim')".to_string())
            }
            SearchPart::Raw(Value::Null) => {
                return Err("null is not an object (evaluating 'part.trim')".to_string())
            }
            SearchPart::Raw(_) => {
                return Err(
                    "part.trim is not a function. (In 'part.trim()', 'part.trim' is undefined)"
                        .to_string(),
                )
            }
        };
        if !js_trim(&text).is_empty() {
            kept.push(text);
        }
    }
    Ok(kept.join(" "))
}

enum SearchPart {
    Text(String),
    Undefined,
    Raw(Value),
}

fn schema_text_parts(schema: Option<&Value>, parts: &mut Vec<SearchPart>) {
    let mut strings: Vec<String> = Vec::new();
    schema_text(schema, &mut strings);
    parts.extend(strings.into_iter().map(SearchPart::Text));
}

fn invalid_tool_search() -> String {
    "invalid input for tool_search.ops".to_string()
}

fn is_js_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

pub fn tool_search_execute(host: &dyn ToolSearchHost, args: &Value) -> Result<Value, String> {
    let query = match args.get("query") {
        Some(Value::String(q)) => q.clone(),
        _ => return Err(invalid_tool_search()),
    };
    if js_trim(&query).is_empty() {
        return Err("query must not be empty".to_string());
    }
    let max = match args.get("limit") {
        None | Some(Value::Null) => DEFAULT_TOOL_SEARCH_LIMIT, // `?? DEFAULT` — nullish
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(other) => {
            let _ = other;
            return Err("limit must be a positive integer".to_string());
        }
    };
    if !is_js_integer(max) || max <= 0.0 {
        return Err("limit must be a positive integer".to_string());
    }
    let candidates = host.deferred_tools();
    let documents: Vec<SearchDocument> = candidates
        .iter()
        .map(|tool| {
            Ok(SearchDocument {
                name: tool.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                text: search_text(Some(tool))?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let loaded = rank_documents(&query, &documents, max);
    let text = if loaded.is_empty() {
        "No matching tools found.".to_string()
    } else {
        let lines: Vec<String> = loaded
            .iter()
            .map(|name| {
                let description = candidates
                    .iter()
                    .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name.as_str()))
                    .and_then(|tool| tool.get("description"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let first_line = split_crlf_lf_first(js_trim(description).to_string());
                format!("- {name}: {first_line}")
            })
            .collect();
        let count = js_number_to_string(loaded.len() as f64);
        let plural = if loaded.len() == 1 { "" } else { "s" };
        format!(
            "Loaded {count} tool{plural}. They are available from your next call:\n{}",
            lines.join("\n")
        )
    };
    let mut out = Map::new();
    out.insert(
        "output".into(),
        json!([{"type": "text", "text": text}]),
    );
    out.insert("details".into(), json!({"loaded": loaded}));
    if !loaded.is_empty() {
        out.insert(
            "control".into(),
            json!({"addTools": loaded}),
        );
    }
    Ok(Value::Object(out))
}

fn split_crlf_lf_first(text: String) -> String {
    let mut first = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            break;
        }
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            break;
        }
        first.push(c);
    }
    first
}

pub fn tool_search_registration_value() -> Value {
    json!({
        "name": TOOL_SEARCH_TOOL_NAME,
        "description": tool_search_description(),
        "parameters": tool_search_schema(),
        "callers": ["model"],
        "replay": "safe",
    })
}

pub fn tool_search_extension_value() -> Value {
    json!({"name": "tool-search", "tools": [tool_search_registration_value()]})
}

pub fn create_tool_search_tool() -> Value {
    define_tool(tool_search_registration_value())
}

/// `createToolSearchExtension()` = `defineExtension({name, tools})`.
pub fn create_tool_search_extension() -> Value {
    define_extension(tool_search_extension_value())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Host(Vec<Value>);
    impl ToolSearchHost for Host {
        fn deferred_tools(&self) -> Vec<Value> {
            self.0.clone()
        }
    }

    #[test]
    fn query_empty_and_limit_wrong() {
        let host = Host(vec![]);
        let err = tool_search_execute(&host, &json!({"query": "   "})).unwrap_err();
        assert_eq!(err, "query must not be empty");
        let err = tool_search_execute(&host, &json!({"query": "q", "limit": 0})).unwrap_err();
        assert_eq!(err, "limit must be a positive integer");
        let err = tool_search_execute(&host, &json!({"query": "q", "limit": 1.5})).unwrap_err();
        assert_eq!(err, "limit must be a positive integer");
    }

    #[test]
    fn without_match_message_and_without_control() {
        let host = Host(vec![]);
        let out = tool_search_execute(&host, &json!({"query": "zzz"})).unwrap();
        assert_eq!(out["output"][0]["text"], "No matching tools found.");
        assert!(out.get("control").is_none());
        assert_eq!(out["details"]["loaded"], json!([]));
    }

    #[test]
    fn schema_shape_typebox() {
        let schema = tool_search_schema();
        assert_eq!(schema["required"], json!(["query"]));
        assert!(schema["properties"].get("limit").is_some());
        assert!(schema["properties"]["limit"].get("required").is_none());
    }
}
