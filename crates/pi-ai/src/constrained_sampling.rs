use std::sync::Arc;

use serde_json::{Map, Value};

use crate::jssemantics::{js_truthy, js_trim, utf16_len};
use crate::text::js_slice;
use crate::types::{ConstrainedSamplingConfig, ConstrainedSamplingFalseOrConfig, Tool};

const MAX_SCHEMA_DEPTH: usize = 100_000;
const INLINE_MAX_SCHEMA_DEPTH: usize = 512;
const DEEP_SCHEMA_STACK_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum StrictError {
    Unsupported(String),
    Other(String),
}

impl StrictError {
    pub fn message(&self) -> &str {
        match self {
            StrictError::Unsupported(m) | StrictError::Other(m) => m,
        }
    }
}

pub type IsUnsupportedKeyword = Arc<dyn Fn(&str, &Value) -> bool + Send + Sync>;

const UNSUPPORTED_STRICT_SCHEMA_KEYS: &[&str] = &[
    "$ref",
    "$defs",
    "definitions",
    "allOf",
    "oneOf",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
    "unevaluatedProperties",
    "propertyNames",
    "contains",
    "prefixItems",
    "not",
    "if",
    "then",
    "else",
];

fn is_json_schema_object(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

fn measure_depth(value: &Value) -> usize {
    let mut max = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((v, depth)) = stack.pop() {
        match v {
            Value::Array(items) => {
                if items.len() > max {
                    max = items.len().max(depth + 1);
                }
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            Value::Object(map) => {
                if map.len() > max {
                    max = map.len().max(depth + 1);
                }
                for child in map.values() {
                    stack.push((child, depth + 1));
                }
            }
            _ => {}
        }
        if depth > max {
            max = depth;
        }
    }
    max
}

/// `isStructuredSchema` (constrained-sampling.ts:38-47).
fn is_structured_schema(schema: &Value) -> bool {
    if !is_json_schema_object(schema) {
        return false;
    }
    let obj = schema.as_object().unwrap();
    let has_structured_type = match obj.get("type") {
        Some(Value::String(s)) => s == "object" || s == "array",
        Some(Value::Array(items)) => items
            .iter()
            .any(|t| t.as_str() == Some("object") || t.as_str() == Some("array")),
        _ => false,
    };
    has_structured_type || obj.contains_key("properties") || obj.contains_key("items")
}

fn schema_allows_null(schema: &Value, depth: usize) -> bool {
    if depth > MAX_SCHEMA_DEPTH {
        return false;
    }
    if !is_json_schema_object(schema) {
        return false;
    }
    let obj = schema.as_object().unwrap();
    match obj.get("type") {
        Some(Value::String(s)) if s == "null" => return true,
        Some(Value::Array(items)) if items.iter().any(|t| t.is_null()) => return true,
        _ => {}
    }
    if matches!(obj.get("const"), Some(Value::Null)) {
        return true;
    }
    if let Some(Value::Array(items)) = obj.get("enum") {
        if items.iter().any(Value::is_null) {
            return true;
        }
    }
    if let Some(Value::Array(variants)) = obj.get("anyOf") {
        return variants.iter().any(|v| schema_allows_null(v, depth + 1));
    }
    false
}

fn make_json_schema_node_strict(
    schema: &mut Value,
    is_unsupported: Option<&IsUnsupportedKeyword>,
    depth: usize,
) -> Result<(), StrictError> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(StrictError::Other("schema recursion limit exceeded".to_string()));
    }
    let obj = match schema {
        Value::Object(map) => map,
        _ => return Err(StrictError::Unsupported("boolean schemas are unsupported".to_string())),
    };
    for key in UNSUPPORTED_STRICT_SCHEMA_KEYS {
        if obj.contains_key(*key) {
            return Err(StrictError::Unsupported(format!("{key} schemas are unsupported")));
        }
    }
    if let Some(check) = is_unsupported {
        for (key, value) in obj.iter() {
            if check(key, value) {
                return Err(StrictError::Unsupported(format!(
                    "{key}: {} is unsupported",
                    crate::utf16_json::js_json_stringify_utf16(value)
                )));
            }
        }
    }

    if obj.contains_key("anyOf") {
        match obj.get_mut("anyOf") {
            Some(Value::Array(items)) if !items.is_empty() => {
                for variant in items.iter_mut() {
                    if is_structured_schema(variant) {
                        return Err(StrictError::Unsupported(
                            "object and array unions are unsupported".to_string(),
                        ));
                    }
                    make_json_schema_node_strict(variant, is_unsupported, depth + 1)?;
                }
            }
            _ => {
                return Err(StrictError::Unsupported(
                    "anyOf must contain at least one schema".to_string(),
                ))
            }
        }
    }

    if obj.contains_key("items") {
        if matches!(obj.get("items"), Some(Value::Array(_))) {
            return Err(StrictError::Unsupported("tuple schemas are unsupported".to_string()));
        }
        if let Some(item) = obj.get_mut("items") {
            make_json_schema_node_strict(item, is_unsupported, depth + 1)?;
        }
    }

    let is_object_schema = obj.get("type").and_then(Value::as_str) == Some("object");
    if obj.contains_key("properties") && !is_object_schema {
        return Err(StrictError::Unsupported("properties require type object".to_string()));
    }
    if !is_object_schema {
        return Ok(());
    }
    if let Some(ap) = obj.get("additionalProperties") {
        if !matches!(ap, Value::Bool(false)) {
            return Err(StrictError::Unsupported(
                "schema-valued or true additionalProperties is unsupported".to_string(),
            ));
        }
    }
    if obj.contains_key("properties") && !is_json_schema_object(obj.get("properties").unwrap()) {
        return Err(StrictError::Unsupported(
            "object properties must be a schema map".to_string(),
        ));
    }
    if let Some(req) = obj.get("required") {
        let ok = match req {
            Value::Array(items) => items.iter().all(|k| k.is_string()),
            _ => false,
        };
        if !ok {
            return Err(StrictError::Unsupported(
                "object required must be a string array".to_string(),
            ));
        }
    }

    let had_properties = obj.contains_key("properties");
    let property_names: Vec<String> = obj
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let required: Vec<String> = match obj.get("required") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    if required.iter().any(|key| !property_names.contains(key)) {
        return Err(StrictError::Unsupported(
            "required contains an unknown property".to_string(),
        ));
    }
    if had_properties {
        let properties = obj
            .get_mut("properties")
            .and_then(Value::as_object_mut)
            .unwrap();
        for key in property_names.iter() {
            let Some(child) = properties.get_mut(key) else {
                continue;
            };
            make_json_schema_node_strict(child, is_unsupported, depth + 1)?;
            let wrap = !required.contains(key) && !schema_allows_null(child, depth + 1);
            if wrap {
                let property = std::mem::take(child);
                let mut null_schema = Map::new();
                null_schema.insert("type".to_string(), Value::String("null".to_string()));
                *child = Value::Object({
                    let mut wrapper = Map::new();
                    wrapper.insert(
                        "anyOf".to_string(),
                        Value::Array(vec![property, Value::Object(null_schema)]),
                    );
                    wrapper
                });
            }
        }
    }
    obj.insert("required".to_string(), Value::Array(property_names.into_iter().map(Value::String).collect()));
    obj.insert("additionalProperties".to_string(), Value::Bool(false));
    Ok(())
}

pub fn make_strict_json_schema(
    schema: &Value,
    is_unsupported: Option<&IsUnsupportedKeyword>,
) -> Result<Value, StrictError> {
    let cloned: Value = schema.clone(); // structuredClone
    if !is_json_schema_object(&cloned) {
        return Err(StrictError::Unsupported("root schema must have type object".to_string()));
    }
    if measure_depth(&cloned) > INLINE_MAX_SCHEMA_DEPTH {
        let check = is_unsupported.cloned();
        let for_thread = cloned.clone();
        let spawned = std::thread::Builder::new()
            .stack_size(DEEP_SCHEMA_STACK_BYTES)
            .spawn(move || make_strict_owned(for_thread, check));
        match spawned {
            Ok(handle) => {
                return handle.join().unwrap_or_else(|_| {
                    Err(StrictError::Other("schema worker failed".to_string()))
                })
            }
            Err(_) => return make_strict_owned(cloned, is_unsupported.cloned()),
        }
    }
    make_strict_owned(cloned, is_unsupported.cloned())
}

fn make_strict_owned(
    mut cloned: Value,
    is_unsupported: Option<IsUnsupportedKeyword>,
) -> Result<Value, StrictError> {
    let check_ref = is_unsupported.as_ref();
    make_json_schema_node_strict(&mut cloned, check_ref, 0)?;
    if cloned.get("type").and_then(Value::as_str) != Some("object") {
        return Err(StrictError::Unsupported("root schema must have type object".to_string()));
    }
    Ok(cloned)
}

/// `getJsonSchemaToolParameters` (constrained-sampling.ts:142-144).
pub fn get_json_schema_tool_parameters(
    tool: &Tool,
    strict: Option<bool>,
) -> Result<Value, StrictError> {
    if strict == Some(true) {
        make_strict_json_schema(&tool.parameters, None)
    } else {
        Ok(tool.parameters.clone())
    }
}

/// `GrammarConstrainedSampling` (constrained-sampling.ts:146-151).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GrammarConstrainedSampling {
    pub format: &'static str, // "lark" | "regex"
    pub definition: String,
    #[serde(rename = "inputProperty")]
    pub input_property: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GrammarToolInputJsonBuffer {
    pub input: String,
    pub started: bool,
    pub closed: bool,
}

/// `getGrammarToolInput` (constrained-sampling.ts:158-168).
pub fn get_grammar_tool_input(
    tool_name: &str,
    arguments: &Map<String, Value>,
    input_property: &str,
) -> Result<String, String> {
    match arguments.get(input_property) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(format!(
            "Grammar tool call \"{tool_name}\" requires argument \"{input_property}\" to be a string."
        )),
    }
}

fn json_stringify_interior(s: &str) -> String {
    let j = crate::utf16_json::js_json_stringify_utf16(&Value::String(s.to_string()));
    j[1..j.len() - 1].to_string()
}

/// `appendGrammarToolInputJsonDelta` (constrained-sampling.ts:174-185).
pub fn append_grammar_tool_input_json_delta(
    buffer: &mut GrammarToolInputJsonBuffer,
    input_property: &str,
    input_delta: &str,
) -> Result<Option<String>, String> {
    if buffer.closed {
        return Err(format!(
            "grammar tool input for property \"{input_property}\" changed after it was closed"
        ));
    }
    if input_delta.is_empty() {
        return Ok(None);
    }
    buffer.input.push_str(input_delta);
    let piece = format!(
        "{}{}",
        grammar_tool_input_json_start(buffer, input_property),
        json_stringify_interior(input_delta)
    );
    Ok(Some(piece))
}

/// `closeGrammarToolInputJson` (constrained-sampling.ts:192-208).
pub fn close_grammar_tool_input_json(
    buffer: &mut GrammarToolInputJsonBuffer,
    input_property: &str,
    final_input: Option<&str>,
) -> Result<Option<String>, String> {
    if buffer.closed {
        if final_input.is_none() || final_input == Some(buffer.input.as_str()) {
            return Ok(None);
        }
        return Err(format!(
            "grammar tool input for property \"{input_property}\" changed after it was closed"
        ));
    }
    if let Some(final_input) = final_input {
        if !final_input.starts_with(&buffer.input) {
            return Err(format!(
                "grammar tool input for property \"{input_property}\" changed non-monotonically"
            ));
        }
    }
    // `finalInput.slice(buffer.input.length)` — slice UTF-16 (js_slice).
    let rest = match final_input {
        Some(f) => js_slice(f, utf16_len(&buffer.input) as i64, None),
        None => String::new(),
    };
    if let Some(f) = final_input {
        buffer.input = f.to_string();
    }
    buffer.closed = true;
    Ok(Some(format!(
        "{}{}\"}}",
        grammar_tool_input_json_start(buffer, input_property),
        json_stringify_interior(&rest)
    )))
}

fn grammar_tool_input_json_start(buffer: &mut GrammarToolInputJsonBuffer, input_property: &str) -> String {
    if buffer.started {
        return String::new();
    }
    buffer.started = true;
    format!("{{{}:\"", crate::utf16_json::js_json_stringify_utf16(&Value::String(input_property.to_string())))
}

/// `inferGrammarInputProperty` (constrained-sampling.ts:217-234).
fn infer_grammar_input_property(tool: &Tool) -> Result<String, String> {
    let schema = &tool.parameters;
    let obj = match schema {
        Value::Object(map) => map,
        _ => return Err("grammar constrained sampling requires an object parameter schema".to_string()),
    };
    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err("grammar constrained sampling requires an object parameter schema".to_string());
    }
    let required_ok = match obj.get("required") {
        Some(Value::Array(items)) => items.len() == 1 && items[0].is_string(),
        _ => false,
    };
    if !required_ok {
        return Err(
            "grammar constrained sampling requires exactly one required string property".to_string(),
        );
    }
    let input_property = obj.get("required").unwrap().as_array().unwrap()[0]
        .as_str()
        .unwrap()
        .to_string();
    // `if (!schema.properties?.[inputProperty])` — falsy JS (js_truthy).
    let property = match obj.get("properties") {
        Some(Value::Object(props)) => props.get(&input_property),
        _ => None,
    };
    let property = match property {
        Some(v) if js_truthy(v) => v,
        _ => {
            return Err(format!(
                "grammar constrained sampling requires a properties entry for {input_property}"
            ))
        }
    };
    // `schema.properties[inputProperty]?.type !== "string"` — non-object → undefined.
    if property.get("type").and_then(Value::as_str) != Some("string") {
        return Err(format!(
            "grammar constrained sampling property {input_property} must have type string"
        ));
    }
    Ok(input_property)
}

pub fn resolve_json_schema_strict_sampling(
    tool: &Tool,
    supports_strict_mode: bool,
    is_unsupported: Option<&IsUnsupportedKeyword>,
) -> Result<Option<bool>, StrictError> {
    let config = match &tool.constrained_sampling {
        Some(ConstrainedSamplingFalseOrConfig::Config(ConstrainedSamplingConfig::JsonSchema { strict })) => strict,
        _ => return Ok(None), // !config || config.type !== "json_schema"
    };
    if supports_strict_mode {
        match make_strict_json_schema(&tool.parameters, is_unsupported) {
            Ok(_) => return Ok(Some(true)),
            Err(StrictError::Unsupported(message)) => {
                if config.as_str() != "require" {
                    return Ok(None);
                }
                return Err(StrictError::Other(format!(
                    "Tool \"{}\" requires JSON-schema constrained sampling, but {message}.",
                    tool.name
                )));
            }
            Err(other) => return Err(other),
        }
    }
    if config.as_str() == "require" {
        return Err(StrictError::Other(format!(
            "Tool \"{}\" requires JSON-schema constrained sampling, but strict tools are unsupported.",
            tool.name
        )));
    }
    Ok(None)
}

/// `resolveGrammarConstrainedSampling` (constrained-sampling.ts:266-299).
pub fn resolve_grammar_constrained_sampling(
    tool: &Tool,
    supports_openai_grammar_tools: bool,
) -> Result<Option<GrammarConstrainedSampling>, String> {
    let variants = match &tool.constrained_sampling {
        Some(ConstrainedSamplingFalseOrConfig::Config(ConstrainedSamplingConfig::Grammar {
            variants,
        })) => variants,
        _ => return Ok(None), // !config || config.type !== "grammar"
    };
    if !supports_openai_grammar_tools {
        return Ok(None);
    }
    // `typeof x === "string" && x.trim().length > 0` — js_trim + UTF-16 length.
    let is_definition = |v: Option<&Value>| -> Option<String> {
        match v {
            Some(Value::String(s)) if !js_trim(s).is_empty() => Some(s.clone()),
            _ => None,
        }
    };
    let lark = is_definition(variants.get("openai_lark"));
    let regex = is_definition(variants.get("openai_regex"));
    let (format, definition) = match (lark, regex) {
        (Some(lark_def), _) => ("lark", lark_def),
        (None, Some(regex_def)) => ("regex", regex_def),
        (None, None) => {
            return Err(format!(
                "Tool \"{}\" cannot use grammar constrained sampling: no supported grammar variant was provided.",
                tool.name
            ))
        }
    };
    let input_property = infer_grammar_input_property(tool)
        .map_err(|message| {
            format!("Tool \"{0}\" cannot use grammar constrained sampling: {message}.", tool.name)
        })?;
    Ok(Some(GrammarConstrainedSampling { format, definition, input_property }))
}

pub fn create_grammar_tool_input_properties(
    tools: Option<&[Tool]>,
    supports_openai_grammar_tools: bool,
) -> Result<Vec<(String, String)>, String> {
    let mut properties: Vec<(String, String)> = Vec::new();
    for tool in tools.unwrap_or(&[]) {
        if let Some(grammar) = resolve_grammar_constrained_sampling(tool, supports_openai_grammar_tools)? {
            if let Some(slot) = properties.iter_mut().find(|(k, _)| *k == tool.name) {
                slot.1 = grammar.input_property;
            } else {
                properties.push((tool.name.clone(), grammar.input_property));
            }
        }
    }
    Ok(properties)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_object_simple() {
        let out = make_strict_json_schema(
            &json!({"type":"object","properties":{"a":{"type":"string"},"b":{"type":"number"}},"required":["a"]}),
            None,
        )
        .unwrap();
        assert_eq!(out["additionalProperties"], json!(false));
        assert_eq!(out["required"], json!(["a", "b"]));
        assert_eq!(out["properties"]["b"]["anyOf"][1], json!({"type":"null"}));
        assert_eq!(out["properties"]["a"], json!({"type":"string"}));
    }

    #[test]
    fn unsupported_keys_verbatim() {
        let err = make_strict_json_schema(&json!({"type":"object","$ref":"#"}), None).unwrap_err();
        assert_eq!(err.message(), "$ref schemas are unsupported");
        let err = make_strict_json_schema(&json!(true), None).unwrap_err();
        assert_eq!(err.message(), "root schema must have type object");
        let err = make_strict_json_schema(&json!({"type":"object","properties":{"a":true}}), None)
            .unwrap_err();
        assert_eq!(err.message(), "boolean schemas are unsupported");
        let err = make_strict_json_schema(&json!({"type":"object","additionalProperties":true}), None)
            .unwrap_err();
        assert_eq!(err.message(), "schema-valued or true additionalProperties is unsupported");
        let err = make_strict_json_schema(&json!({"type":"object","additionalProperties":null}), None)
            .unwrap_err();
        assert_eq!(err.message(), "schema-valued or true additionalProperties is unsupported");
    }

    #[test]
    fn grammar_buffer_flow() {
        let mut buf = GrammarToolInputJsonBuffer::default();
        assert_eq!(
            append_grammar_tool_input_json_delta(&mut buf, "code", "he\"llo").unwrap().unwrap(),
            "{\"code\":\"he\\\"llo"
        );
        assert_eq!(
            close_grammar_tool_input_json(&mut buf, "code", Some("he\"llo!")).unwrap().unwrap(),
            "!\"}"
        );
        assert!(close_grammar_tool_input_json(&mut buf, "code", Some("x")).is_err());
    }

    fn build_chain(levels: usize, deepest: Value) -> Value {
        let mut schema = deepest;
        for _ in 1..levels {
            let mut props = serde_json::Map::new();
            props.insert("a".to_string(), schema);
            let mut obj = serde_json::Map::new();
            obj.insert("type".to_string(), Value::String("object".to_string()));
            obj.insert("properties".to_string(), Value::Object(props));
            schema = Value::Object(obj);
        }
        schema
    }

    #[test]
    fn deep_600_level_path_thread_and_answer_correct() {
        std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(move || {
                let schema = build_chain(
                    600,
                    json!({
                        "type": "object",
                        "properties": {"x": {"type": "string"}, "y": {"type": "string"}},
                        "required": ["x"]
                    }),
                );
                assert_eq!(measure_depth(&schema), 1201);
                let seen_thread: Arc<std::sync::Mutex<Option<std::thread::ThreadId>>> =
                    Arc::new(std::sync::Mutex::new(None));
                let check: IsUnsupportedKeyword = {
                    let seen = Arc::clone(&seen_thread);
                    Arc::new(move |_key: &str, _value: &Value| {
                        let mut slot = seen.lock().unwrap();
                        if slot.is_none() {
                            *slot = Some(std::thread::current().id());
                        }
                        false
                    })
                };
                let out = make_strict_json_schema(&schema, Some(&check)).unwrap();
                let seen = seen_thread
                    .lock()
                    .unwrap()
                    .expect("check was never called");
                assert_ne!(seen, std::thread::current().id());
                assert_eq!(out["additionalProperties"], json!(false));
                assert_eq!(out["required"], json!(["a"]));
                assert_eq!(out["properties"]["a"]["anyOf"][1], json!({"type": "null"}));
                let mut node = &out;
                for _ in 0..599 {
                    node = &node["properties"]["a"]["anyOf"][0];
                }
                assert_eq!(node["required"], json!(["x", "y"]));
                assert_eq!(node["properties"]["y"]["anyOf"][1], json!({"type": "null"}));
                assert_eq!(node["properties"]["x"], json!({"type": "string"}));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn deep_guard_100k_fail_closed() {
        std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(move || {
                let ok_schema = build_chain(100_001, json!({"type": "object", "properties": {}}));
                assert_eq!(measure_depth(&ok_schema), 200_001);
                let out = make_strict_json_schema(&ok_schema, None).unwrap();
                assert_eq!(out["additionalProperties"], json!(false));
                let deep_schema = build_chain(100_002, json!({"type": "object", "properties": {}}));
                assert_eq!(measure_depth(&deep_schema), 200_003);
                let err = make_strict_json_schema(&deep_schema, None).unwrap_err();
                assert_eq!(
                    err,
                    StrictError::Other("schema recursion limit exceeded".to_string())
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
