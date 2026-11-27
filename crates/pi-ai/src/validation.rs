use serde_json::{json, Map, Value};

use crate::jssemantics::{
    js_number_to_string, js_string_to_number, js_trim, utf16_len, write_json_string,
};
use crate::types::{Tool, ToolCall};

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationError(pub String);

impl ValidationError {
    pub fn message(&self) -> &str {
        &self.0
    }
}

// ─── JSON pretty-print (JSON.stringify(value, null, 2)) ─────────────────────

pub fn js_json_stringify_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_json_pretty(value, 0, &mut out);
    out
}

fn write_json_pretty(value: &Value, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth + 1);
    let close = "  ".repeat(depth);
    match value {
        Value::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad);
                write_json_pretty(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&close);
            out.push(']');
        }
        Value::Array(_) => out.push_str("[]"),
        Value::Object(map) if !map.is_empty() => {
            out.push_str("{\n");
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad);
                write_json_string(key, out);
                out.push_str(": ");
                write_json_pretty(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&close);
            out.push('}');
        }
        Value::Object(_) => out.push_str("{}"),
        other => write_json_scalar(other, out),
    }
}

fn write_json_scalar(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                out.push_str(&js_number_to_string(f));
            }
        }
        Value::String(s) => write_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_scalar(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_json_scalar(item, out);
            }
            out.push('}');
        }
    }
}

// ─── StringToNumber ECMAScript (Number(string)) ──────────────────────────────

fn get_schema_types(schema: &Map<String, Value>) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(t)) => vec![t.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// `matchesJsonType` (validation.ts:30-49).
fn matches_json_type(value: &Value, ty: &str) -> bool {
    match ty {
        "number" => value.is_number(),
        "integer" => value
            .as_f64()
            .map(|n| n.is_finite() && n.fract() == 0.0)
            .unwrap_or(false),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "null" => value.is_null(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

fn js_strict_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
        _ => false,
    }
}

fn coerce_primitive_by_type(value: &Value, ty: &str) -> Option<Value> {
    match ty {
        "number" => match value {
            Value::Null => Some(json!(0)),
            Value::String(s) if !js_trim(s).is_empty() => {
                let parsed = js_string_to_number(s);
                if parsed.is_finite() {
                    Some(json!(parsed))
                } else {
                    None
                }
            }
            Value::Bool(b) => Some(json!(if *b { 1 } else { 0 })),
            _ => None,
        },
        "integer" => match value {
            Value::Null => Some(json!(0)),
            Value::String(s) if !js_trim(s).is_empty() => {
                let parsed = js_string_to_number(s);
                if parsed.is_finite() && parsed.fract() == 0.0 {
                    Some(json!(parsed))
                } else {
                    None
                }
            }
            Value::Bool(b) => Some(json!(if *b { 1 } else { 0 })),
            _ => None,
        },
        "boolean" => match value {
            Value::Null => Some(json!(false)),
            Value::String(s) if s == "true" => Some(json!(true)),
            Value::String(s) if s == "false" => Some(json!(false)),
            Value::Number(n) if n.as_f64() == Some(1.0) => Some(json!(true)),
            Value::Number(n) if n.as_f64() == Some(0.0) => Some(json!(false)),
            _ => None,
        },
        "string" => match value {
            Value::Null => Some(json!("")),
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(f64::NAN);
                Some(json!(js_number_to_string(f)))
            }
            Value::Bool(b) => Some(json!(if *b { "true" } else { "false" })),
            _ => None,
        },
        "null" => match value {
            Value::String(s) if s.is_empty() => Some(Value::Null),
            Value::Number(n) if n.as_f64() == Some(0.0) => Some(Value::Null),
            Value::Bool(false) => Some(Value::Null),
            _ => None,
        },
        _ => None,
    }
}

fn apply_schema_object_coercion(value: &mut Value, schema: &Value) {
    let properties = schema.get("properties").and_then(Value::as_object).cloned();
    if let Some(ref properties) = properties {
        for (key, property_schema) in properties {
            if value.get(key).is_none() {
                continue;
            }
            if let Some(slot) = value.get_mut(key) {
                coerce_with_json_schema(slot, property_schema);
            }
        }
    }
    if let Some(additional) = schema.get("additionalProperties") {
        if additional.is_object() {
            let defined_keys: Vec<String> = properties
                .as_ref()
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default();
            if let Value::Object(map) = value {
                let extra_keys: Vec<String> = map
                    .keys()
                    .filter(|k| !defined_keys.contains(k))
                    .cloned()
                    .collect();
                for key in extra_keys {
                    if let Some(slot) = map.get_mut(&key) {
                        coerce_with_json_schema(slot, additional);
                    }
                }
            }
        }
    }
}

fn apply_schema_array_coercion(value: &mut Value, schema: &Value) {
    let items = schema.get("items");
    match items {
        Some(Value::Array(item_schemas)) => {
            let item_schemas = item_schemas.clone();
            if let Value::Array(list) = value {
                for (index, item_schema) in item_schemas.iter().enumerate() {
                    let Some(slot) = list.get_mut(index) else {
                        continue;
                    };
                    coerce_with_json_schema(slot, item_schema);
                }
            }
        }
        Some(item_schema @ Value::Object(_)) => {
            let item_schema = item_schema.clone();
            if let Value::Array(list) = value {
                for slot in list.iter_mut() {
                    coerce_with_json_schema(slot, &item_schema);
                }
            }
        }
        _ => {}
    }
}

fn coerce_with_union_schema(value: &Value, schemas: &[Value]) -> Option<Value> {
    for schema in schemas {
        if schema_check(schema, value) == Some(true) {
            return None;
        }
    }
    for schema in schemas {
        let mut candidate = value.clone();
        coerce_with_json_schema(&mut candidate, schema);
        if schema_check(schema, &candidate) == Some(true) {
            return Some(candidate);
        }
    }
    None
}

fn coerce_with_json_schema(value: &mut Value, schema: &Value) -> bool {
    let mut replaced = false;

    if let Some(all_of) = schema.get("allOf").and_then(Value::as_array) {
        let all_of = all_of.clone();
        for nested in &all_of {
            if coerce_with_json_schema(value, nested) {
                replaced = true;
            }
        }
    }

    for key in ["anyOf", "oneOf"] {
        if let Some(list) = schema.get(key).and_then(Value::as_array) {
            let list = list.clone();
            if let Some(candidate) = coerce_with_union_schema(value, &list) {
                *value = candidate;
                replaced = true;
            }
        }
    }

    let schema_types = schema
        .as_object()
        .map(get_schema_types)
        .unwrap_or_default();
    let matches_union_member =
        schema_types.len() > 1 && schema_types.iter().any(|t| matches_json_type(value, t));
    if !schema_types.is_empty() && !matches_union_member {
        for ty in &schema_types {
            if let Some(candidate) = coerce_primitive_by_type(value, ty) {
                *value = candidate;
                replaced = true;
                break;
            }
        }
    }

    if schema_types.iter().any(|t| t == "object") && value.is_object() {
        apply_schema_object_coercion(value, schema);
    }

    if schema_types.iter().any(|t| t == "array") && value.is_array() {
        apply_schema_array_coercion(value, schema);
    }

    replaced
}

fn normalize_optional_nulls(value: &mut Value, schema: &Value) {
    if value.is_array() {
        let items = schema.get("items").cloned();
        if let (Value::Array(list), Some(items)) = (value, items) {
            match items {
                Value::Array(item_schemas) => {
                    for (index, item_schema) in item_schemas.iter().enumerate() {
                        if let Some(slot) = list.get_mut(index) {
                            normalize_optional_nulls(slot, item_schema);
                        }
                    }
                }
                other => {
                    for slot in list.iter_mut() {
                        normalize_optional_nulls(slot, &other);
                    }
                }
            }
        }
        return;
    }
    if !value.is_object() {
        return;
    }
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Value::Object(map) = value else {
        return;
    };
    for (key, property_schema) in properties {
        if !map.contains_key(key) {
            continue;
        }
        let is_null = map.get(key).map(Value::is_null).unwrap_or(false);
        let not_required = !required.contains(&key.as_str());
        let no_ref = !property_schema.get("$ref").map(Value::is_string).unwrap_or(false);
        if is_null && not_required && no_ref && schema_check(property_schema, &Value::Null) == Some(false) {
            map.remove(key);
        } else if let Some(slot) = map.get_mut(key) {
            normalize_optional_nulls(slot, property_schema);
        }
    }
}

const SUPPORTED_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "items",
    "additionalProperties",
    "enum",
    "const",
    "anyOf",
    "allOf",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "pattern",
];

const IGNORED_KEYWORDS: &[&str] = &[
    "title",
    "description",
    "examples",
    "default",
    "$schema",
    "$id",
    "$comment",
    "nullable",
    "deprecated",
    "readOnly",
    "writeOnly",
];

#[derive(Debug, Clone)]
struct CheckIssue {
    instance_path: String,
    keyword: &'static str,
    params: Value,
    message: String,
}

fn schema_check(schema: &Value, value: &Value) -> Option<bool> {
    if !schema_supported(schema) {
        return None;
    }
    let mut issues = Vec::new();
    collect_issues(schema, value, "", &mut issues)?;
    Some(issues.is_empty())
}

fn schema_supported(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => {
            for (key, value) in map {
                if !SUPPORTED_KEYWORDS.contains(&key.as_str())
                    && !IGNORED_KEYWORDS.contains(&key.as_str())
                {
                    return false;
                }
                match key.as_str() {
                    "properties" => {
                        let Some(properties) = value.as_object() else {
                            return false;
                        };
                        if !properties.values().all(schema_supported) {
                            return false;
                        }
                    }
                    "items" => match value {
                        Value::Array(items) => {
                            if !items.iter().all(schema_supported) {
                                return false;
                            }
                        }
                        other => {
                            if !schema_supported(other) {
                                return false;
                            }
                        }
                    },
                    // anyOf/allOf/oneOf: array schema.
                    "anyOf" | "allOf" | "oneOf" => {
                        let Some(members) = value.as_array() else {
                            return false;
                        };
                        if !members.iter().all(schema_supported) {
                            return false;
                        }
                    }
                    "required" | "enum" => {}
                    // additionalProperties: false | schema.
                    "additionalProperties" => {
                        if value.is_object() && !schema_supported(value) {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
            true
        }
        Value::Array(items) => items.iter().all(schema_supported),
        _ => true,
    }
}

fn collect_issues(schema: &Value, value: &Value, path: &str, out: &mut Vec<CheckIssue>) -> Option<()> {
    let schema = match schema {
        Value::Object(map) => map,
        Value::Bool(true) => return Some(()),
        Value::Bool(false) => {
            out.push(CheckIssue {
                instance_path: path.to_string(),
                keyword: "boolean",
                params: json!({}),
                message: "schema is false".to_string(),
            });
            return Some(());
        }
        _ => return None,
    };

    let types = get_schema_types(schema);
    if !types.is_empty() && !types.iter().any(|t| matches_json_type(value, t)) {
        let (message, params) = if types.len() == 1 {
            (format!("must be {}", types[0]), json!({ "type": types[0] }))
        } else {
            (
                format!("must be either {}", types.join(" or ")),
                json!({ "type": types }),
            )
        };
        out.push(CheckIssue {
            instance_path: path.to_string(),
            keyword: "type",
            params,
            message,
        });
        return Some(());
    }

    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|member| js_strict_equal(member, value)) {
            out.push(CheckIssue {
                instance_path: path.to_string(),
                keyword: "enum",
                params: json!({ "allowedValues": allowed }),
                message: "must be equal to one of the allowed values".to_string(),
            });
        }
    }

    // `const`.
    if let Some(const_value) = schema.get("const") {
        if !js_strict_equal(const_value, value) {
            out.push(CheckIssue {
                instance_path: path.to_string(),
                keyword: "const",
                params: json!({ "allowedValue": const_value }),
                message: "must be equal to constant".to_string(),
            });
        }
    }

    if let Some(all_of) = schema.get("allOf").and_then(Value::as_array) {
        let all_of = all_of.clone();
        for member in &all_of {
            collect_issues(member, value, path, out)?;
        }
    }

    if let Some(any_of) = schema.get("anyOf").and_then(Value::as_array) {
        let any_of = any_of.clone();
        let mut matched = false;
        let mut first_errors: Option<Vec<CheckIssue>> = None;
        for member in &any_of {
            let mut sub = Vec::new();
            collect_issues(member, value, path, &mut sub)?;
            if sub.is_empty() {
                matched = true;
                break;
            }
            if first_errors.is_none() {
                first_errors = Some(sub);
            }
        }
        if !matched {
            if let Some(mut sub) = first_errors {
                out.append(&mut sub);
            }
            out.push(CheckIssue {
                instance_path: path.to_string(),
                keyword: "anyOf",
                params: json!({}),
                message: "must match a schema in anyOf".to_string(),
            });
        }
    }

    if let Some(limit) = schema.get("minLength").and_then(Value::as_f64) {
        if let Some(text) = value.as_str() {
            if (utf16_len(text) as f64) < limit {
                out.push(CheckIssue {
                    instance_path: path.to_string(),
                    keyword: "minLength",
                    params: json!({ "limit": limit }),
                    message: format!("must not have fewer than {} characters", js_number_to_string(limit)),
                });
            }
        }
    }
    if let Some(limit) = schema.get("maxLength").and_then(Value::as_f64) {
        if let Some(text) = value.as_str() {
            if (utf16_len(text) as f64) > limit {
                out.push(CheckIssue {
                    instance_path: path.to_string(),
                    keyword: "maxLength",
                    params: json!({ "limit": limit }),
                    message: format!("must not have more than {} characters", js_number_to_string(limit)),
                });
            }
        }
    }

    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
        if let Some(text) = value.as_str() {
            match js_regex_test(pattern, text) {
                Some(true) => {}
                Some(false) => {
                    out.push(CheckIssue {
                        instance_path: path.to_string(),
                        keyword: "pattern",
                        params: json!({ "pattern": pattern }),
                        message: format!("must match pattern \"{}\"", pattern),
                    });
                }
                None => return None,
            }
        }
    }

    if let Some(limit) = schema.get("minimum").and_then(Value::as_f64) {
        if let Some(n) = value.as_f64() {
            if n < limit {
                out.push(CheckIssue {
                    instance_path: path.to_string(),
                    keyword: "minimum",
                    params: json!({ "comparison": ">=", "limit": limit }),
                    message: format!("must be >= {}", js_number_to_string(limit)),
                });
            }
        }
    }
    if let Some(limit) = schema.get("maximum").and_then(Value::as_f64) {
        if let Some(n) = value.as_f64() {
            if n > limit {
                out.push(CheckIssue {
                    instance_path: path.to_string(),
                    keyword: "maximum",
                    params: json!({ "comparison": "<=", "limit": limit }),
                    message: format!("must be <= {}", js_number_to_string(limit)),
                });
            }
        }
    }

    // Object applicators.
    let has_object_rules = schema.contains_key("properties")
        || schema.contains_key("required")
        || schema.contains_key("additionalProperties");
    if has_object_rules {
        if let Some(object) = value.as_object() {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                let missing: Vec<&Value> = required
                    .iter()
                    .filter(|key| !object.contains_key(key.as_str().unwrap_or_default()))
                    .collect();
                if !missing.is_empty() {
                    let names: Vec<&str> = missing
                        .iter()
                        .filter_map(|k| k.as_str())
                        .collect();
                    out.push(CheckIssue {
                        instance_path: path.to_string(),
                        keyword: "required",
                        params: json!({ "requiredProperties": names }),
                        message: format!("must have required properties {}", names.join(", ")),
                    });
                }
            }
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for (key, property_schema) in properties {
                    if let Some(property_value) = object.get(key) {
                        let child_path = if path.is_empty() {
                            key.clone()
                        } else {
                            format!("{}.{}", path, key)
                        };
                        collect_issues(property_schema, property_value, &child_path, out)?;
                    }
                }
            }
            // additionalProperties.
            match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    let defined: Vec<&String> = schema
                        .get("properties")
                        .and_then(Value::as_object)
                        .map(|p| p.keys().collect())
                        .unwrap_or_default();
                    let extra: Vec<&String> = object.keys().filter(|k| !defined.contains(k)).collect();
                    if !extra.is_empty() {
                        for key in &extra {
                            let child_path = if path.is_empty() {
                                (*key).clone()
                            } else {
                                format!("{}.{}", path, key)
                            };
                            out.push(CheckIssue {
                                instance_path: child_path,
                                keyword: "boolean",
                                params: json!({}),
                                message: "schema is false".to_string(),
                            });
                        }
                        out.push(CheckIssue {
                            instance_path: path.to_string(),
                            keyword: "additionalProperties",
                            params: json!({ "additionalProperties": extra.iter().map(|s| s.to_string()).collect::<Vec<_>>() }),
                            message: "must not have additional properties".to_string(),
                        });
                    }
                }
                Some(additional @ Value::Object(_)) => {
                    let defined: Vec<&String> = schema
                        .get("properties")
                        .and_then(Value::as_object)
                        .map(|p| p.keys().collect())
                        .unwrap_or_default();
                    for key in object.keys() {
                        if defined.contains(&key) {
                            continue;
                        }
                        let property_value = object.get(key).unwrap_or(&Value::Null);
                        let child_path = if path.is_empty() {
                            key.clone()
                        } else {
                            format!("{}.{}", path, key)
                        };
                        collect_issues(additional, property_value, &child_path, out)?;
                    }
                }
                _ => {}
            }
        }
    }

    // Array applicator.
    if let Some(items) = schema.get("items") {
        if let Some(list) = value.as_array() {
            match items {
                Value::Array(item_schemas) => {
                    for (index, item_schema) in item_schemas.iter().enumerate() {
                        let Some(item_value) = list.get(index) else {
                            continue;
                        };
                        let child_path = if path.is_empty() {
                            index.to_string()
                        } else {
                            format!("{}.{}", path, index)
                        };
                        collect_issues(item_schema, item_value, &child_path, out)?;
                    }
                }
                Value::Object(_) => {
                    for (index, item_value) in list.iter().enumerate() {
                        let child_path = if path.is_empty() {
                            index.to_string()
                        } else {
                            format!("{}.{}", path, index)
                        };
                        collect_issues(items, item_value, &child_path, out)?;
                    }
                }
                _ => {}
            }
        }
    }

    Some(())
}

/// `formatValidationPath` (validation.ts:282-293) — verbatim.
fn format_validation_path(issue: &CheckIssue) -> String {
    if issue.keyword == "required" {
        let required_properties = issue.params.get("requiredProperties").and_then(Value::as_array);
        let required_property = required_properties.and_then(|list| list.first()).and_then(Value::as_str);
        if let Some(required_property) = required_property {
            let base_path = issue
                .instance_path
                .strip_prefix('/')
                .unwrap_or(&issue.instance_path)
                .replace('/', ".");
            return if base_path.is_empty() {
                required_property.to_string()
            } else {
                format!("{}.{}", base_path, required_property)
            };
        }
    }
    let path = issue
        .instance_path
        .strip_prefix('/')
        .unwrap_or(&issue.instance_path)
        .replace('/', ".");
    if path.is_empty() {
        "root".to_string()
    } else {
        path
    }
}

pub fn validate_tool_call(tools: &[Tool], tool_call: &ToolCall) -> Result<Value, ValidationError> {
    let name_str = tool_call.name.as_ref().and_then(Value::as_str);
    let Some(tool) = tools.iter().find(|t| Some(t.name.as_str()) == name_str) else {
        return Err(ValidationError(format!(
            "Tool \"{}\" not found",
            js_tool_call_name_display(tool_call)
        )));
    };
    validate_tool_arguments(tool, tool_call)
}

fn js_tool_call_name_display(tool_call: &ToolCall) -> std::borrow::Cow<'_, str> {
    match &tool_call.name {
        Some(value) => std::borrow::Cow::Owned(crate::jssemantics::js_value_to_string(value)),
        None => std::borrow::Cow::Borrowed("undefined"),
    }
}

pub fn validate_tool_arguments(tool: &Tool, tool_call: &ToolCall) -> Result<Value, ValidationError> {
    if let Some(arguments_error) = &tool_call.arguments_error {
        return Err(ValidationError(format!(
            "Invalid arguments for tool \"{}\": {}",
            js_tool_call_name_display(tool_call),
            arguments_error
        )));
    }
    // structuredClone.
    let mut args = tool_call.arguments.clone();
    normalize_optional_nulls(&mut args, &tool.parameters);

    let pre_coerce_args = args.clone();
    let replaced = coerce_with_json_schema(&mut args, &tool.parameters);
    if replaced {
        if pre_coerce_args.is_object() && args.is_object() {
        } else {
            return match schema_check(&tool.parameters, &args) {
                Some(true) => Ok(args),
                // TS: `validator.Check(coerced) ? coerced : args`.
                _ => Ok(pre_coerce_args),
            };
        }
    }

    match schema_check(&tool.parameters, &args) {
        Some(true) => Ok(args),
        Some(false) => {
            let mut issues = Vec::new();
            let _ = collect_issues(&tool.parameters, &args, "", &mut issues);
            let errors = issues
                .iter()
                .map(|issue| format!("  - {}: {}", format_validation_path(issue), issue.message))
                .collect::<Vec<_>>()
                .join("\n");
            let errors = if errors.is_empty() {
                "Unknown validation error".to_string()
            } else {
                errors
            };
            Err(ValidationError(format!(
                "Validation failed for tool \"{}\":\n{}\n\nReceived arguments:\n{}",
                js_tool_call_name_display(tool_call),
                errors,
                js_json_stringify_pretty(&tool_call.arguments)
            )))
        }
        None => Err(ValidationError(
            "validator unavailable for schema outside supported subset".to_string(),
        )),
    }
}

const REGEX_MAX_PARSE_DEPTH: usize = 128;
const REGEX_STEP_BUDGET: u32 = 200_000;

fn js_regex_test(pattern: &str, value: &str) -> Option<bool> {
    let ast = regex_parse(pattern)?;
    let text: Vec<char> = value.chars().collect();
    let budget = std::cell::Cell::new(REGEX_STEP_BUDGET);
    for start in 0..=text.len() {
        if regex_nodes(std::slice::from_ref(&ast), start, &text, &budget, &|_| true) {
            return Some(true);
        }
    }
    Some(false)
}

#[derive(Debug, Clone)]
enum RegexNode {
    Char(char),
    Any,
    Class { negated: bool, items: Vec<RegexClassItem> },
    Start,
    End,
    WordBoundary(bool),
    Alt(Vec<Vec<RegexNode>>),
    Repeat { node: Box<RegexNode>, min: u32, max: Option<u32>, greedy: bool },
}

#[derive(Debug, Clone)]
enum RegexClassItem {
    Ch(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

fn regex_parse(pattern: &str) -> Option<RegexNode> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut parser = RegexParser { chars: &chars, pos: 0, depth: 0 };
    let ast = parser.parse_alt()?;
    if parser.pos != parser.chars.len() {
        return None;
    }
    Some(ast)
}

struct RegexParser<'a> {
    chars: &'a [char],
    pos: usize,
    depth: usize,
}

impl RegexParser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> Option<RegexNode> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        Some(RegexNode::Alt(branches))
    }

    fn parse_seq(&mut self) -> Option<Vec<RegexNode>> {
        let mut nodes = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            let atom = self.parse_atom()?;
            let atom = self.parse_quantifier(atom)?;
            nodes.push(atom);
        }
        Some(nodes)
    }

    fn parse_atom(&mut self) -> Option<RegexNode> {
        let c = self.bump()?;
        match c {
            '^' => Some(RegexNode::Start),
            '$' => Some(RegexNode::End),
            '.' => Some(RegexNode::Any),
            '(' => {
                self.depth += 1;
                if self.depth > REGEX_MAX_PARSE_DEPTH {
                    self.depth -= 1;
                    return None;
                }
                let out = if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.bump()? != ':' {
                        return None;
                    }
                    let inner = self.parse_alt()?;
                    if self.bump() != Some(')') {
                        return None;
                    }
                    inner
                } else {
                    let inner = self.parse_alt()?;
                    if self.bump() != Some(')') {
                        return None;
                    }
                    inner
                };
                self.depth -= 1;
                Some(out)
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            other => Some(RegexNode::Char(other)),
        }
    }

    fn parse_quantifier(&mut self, atom: RegexNode) -> Option<RegexNode> {
        let (min, max) = match self.peek() {
            None => return Some(atom),
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => {
                self.pos += 1;
                let min = self.parse_u32()?;
                let max = match self.peek() {
                    Some('}') => {
                        self.pos += 1;
                        Some(min)
                    }
                    Some(',') => {
                        self.pos += 1;
                        if self.peek() == Some('}') {
                            self.pos += 1;
                            None
                        } else {
                            let hi = self.parse_u32()?;
                            if self.bump() != Some('}') {
                                return None;
                            }
                            Some(hi)
                        }
                    }
                    _ => return None,
                };
                if max.is_some_and(|hi| hi < min) {
                    return None;
                }
                (min, max)
            }
            _ => return Some(atom),
        };
        let greedy = if self.peek() == Some('?') {
            self.pos += 1;
            false
        } else {
            true
        };
        Some(RegexNode::Repeat { node: Box::new(atom), min, max, greedy })
    }

    fn parse_u32(&mut self) -> Option<u32> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        let digits: String = self.chars[start..self.pos].iter().collect();
        Some(digits.parse::<u64>().unwrap_or(u64::MAX).min(u64::from(u32::MAX)) as u32)
    }

    fn parse_escape(&mut self) -> Option<RegexNode> {
        let e = self.bump()?;
        match e {
            'd' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Digit(true)] }),
            'D' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Digit(false)] }),
            'w' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Word(true)] }),
            'W' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Word(false)] }),
            's' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Space(true)] }),
            'S' => Some(RegexNode::Class { negated: false, items: vec![RegexClassItem::Space(false)] }),
            'b' => Some(RegexNode::WordBoundary(true)),
            'B' => Some(RegexNode::WordBoundary(false)),
            _ => Some(RegexNode::Char(regex_escape_char(e)?)),
        }
    }

    fn parse_class(&mut self) -> Option<RegexNode> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        loop {
            let c = self.bump()?;
            if c == ']' {
                break;
            }
            let low = if c == '\\' {
                let e = self.bump()?;
                match e {
                    'd' => {
                        items.push(RegexClassItem::Digit(true));
                        continue;
                    }
                    'D' => {
                        items.push(RegexClassItem::Digit(false));
                        continue;
                    }
                    'w' => {
                        items.push(RegexClassItem::Word(true));
                        continue;
                    }
                    'W' => {
                        items.push(RegexClassItem::Word(false));
                        continue;
                    }
                    's' => {
                        items.push(RegexClassItem::Space(true));
                        continue;
                    }
                    'S' => {
                        items.push(RegexClassItem::Space(false));
                        continue;
                    }
                    'b' => '\u{8}',
                    other => regex_escape_char(other)?,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']') {
                self.pos += 1;
                let next = self.bump()?;
                let high = if next == '\\' {
                    regex_escape_char(self.bump()?)?
                } else {
                    next
                };
                if high < low {
                    return None;
                }
                items.push(RegexClassItem::Range(low, high));
            } else {
                items.push(RegexClassItem::Ch(low));
            }
        }
        Some(RegexNode::Class { negated, items })
    }
}

fn regex_escape_char(e: char) -> Option<char> {
    match e {
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'f' => Some('\u{c}'),
        'v' => Some('\u{b}'),
        '0' => Some('\0'),
        'x' | 'u' => None,
        '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\' | '/' | '-' => {
            Some(e)
        }
        _ => None,
    }
}

fn regex_nodes(
    seq: &[RegexNode],
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    match seq.split_first() {
        None => k(pos),
        Some((first, rest)) => regex_atom(first, pos, text, budget, &|next| {
            regex_nodes(rest, next, text, budget, k)
        }),
    }
}

fn regex_atom(
    node: &RegexNode,
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    let left = budget.get();
    if left == 0 {
        return false;
    }
    budget.set(left - 1);
    match node {
        RegexNode::Char(c) => text.get(pos) == Some(c) && k(pos + 1),
        RegexNode::Any => {
            matches!(text.get(pos), Some(c) if !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
                && k(pos + 1)
        }
        RegexNode::Class { negated, items } => {
            matches!(text.get(pos), Some(c) if regex_class_match(*negated, items, *c)) && k(pos + 1)
        }
        RegexNode::Start => pos == 0 && k(pos),
        RegexNode::End => pos == text.len() && k(pos),
        RegexNode::WordBoundary(expected) => (regex_word_boundary(text, pos) == *expected) && k(pos),
        RegexNode::Alt(branches) => {
            branches.iter().any(|branch| regex_nodes(branch, pos, text, budget, k))
        }
        RegexNode::Repeat { node, min, max, greedy } => {
            regex_repeat(node, *min, *max, *greedy, 0, pos, text, budget, k)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn regex_repeat(
    node: &RegexNode,
    min: u32,
    max: Option<u32>,
    greedy: bool,
    count: u32,
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    let can_more = max.is_none_or(|hi| count < hi);
    let more = can_more
        && regex_atom(node, pos, text, budget, &|next| {
            if next == pos {
                k(pos)
            } else {
                regex_repeat(node, min, max, greedy, count + 1, next, text, budget, k)
            }
        });
    let done = count >= min && k(pos);
    if greedy {
        more || done
    } else {
        done || more
    }
}

fn regex_class_match(negated: bool, items: &[RegexClassItem], c: char) -> bool {
    let hit = items.iter().any(|item| match item {
        RegexClassItem::Ch(x) => *x == c,
        RegexClassItem::Range(lo, hi) => *lo <= c && c <= *hi,
        RegexClassItem::Digit(positive) => c.is_ascii_digit() == *positive,
        RegexClassItem::Word(positive) => (c.is_ascii_alphanumeric() || c == '_') == *positive,
        RegexClassItem::Space(positive) => crate::jssemantics::is_js_ws(c) == *positive,
    });
    hit != negated
}

fn regex_word_boundary(text: &[char], pos: usize) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let before = pos > 0 && is_word(text[pos - 1]);
    let after = pos < text.len() && is_word(text[pos]);
    before != after
}
