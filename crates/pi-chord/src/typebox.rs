use serde_json::{Map, Value};

use crate::errors::{ChordError, ChordErrorCode, ChordFailure};
use crate::jscompat::{js_number_to_string, js_utf16_compare, write_json_string};
use js_semantics::utf16_len;

/// `maxErrors` default (typebox system/settings.mjs).
const MAX_ERRORS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct ValidationError {
    pub instance_path: String,
    pub message: String,
    pub keyword: &'static str,
}

fn is_object_not_array(v: &Value) -> bool {
    matches!(v, Value::Object(_))
}

fn js_is_integer(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().map(|f| f.is_finite() && f.fract() == 0.0).unwrap_or(true),
        _ => false,
    }
}

fn properties_pattern(schema: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(pp) = schema.get("patternProperties").and_then(|p| p.as_object()) {
        parts.extend(pp.keys().cloned());
    }
    if let Some(pr) = schema.get("properties").and_then(|p| p.as_object()) {
        parts.extend(pr.keys().map(|k| escape_property_pattern(k)));
    }
    if parts.is_empty() {
        return "(?!)".to_string();
    }
    format!("({})", parts.join("|"))
}

fn escape_property_pattern(key: &str) -> String {
    let mut escaped = String::new();
    for c in key.chars() {
        if matches!(c, '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    format!("^{}$", escaped)
}

pub fn pattern_test(pattern: &str, key: &str) -> bool {
    pattern_matches(pattern, key)
}

fn pattern_matches(pattern: &str, key: &str) -> bool {
    if pattern == "(?!)" {
        return false;
    }
    let body = pattern
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(pattern);
    for branch in body.split('|') {
        let Some(inner) = branch.strip_prefix('^').and_then(|rest| rest.strip_suffix('$')) else {
            continue;
        };
        if inner == ".*" || inner == "(.*)" {
            return true;
        }
        if unescape_pattern(inner) == key {
            return true;
        }
    }
    false
}

fn unescape_pattern(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
                continue;
            }
        }
        out.push(c);
    }
    out
}

#[derive(Default)]
struct ErrorContext {
    errors: Vec<ValidationError>,
}

impl ErrorContext {
    fn at_capacity(&self) -> bool {
        self.errors.len() >= MAX_ERRORS
    }

    fn add_error(&mut self, error: ValidationError) -> bool {
        if !self.at_capacity() {
            self.errors.push(error);
        }
        false
    }
}

pub fn check(schema: &Value, value: &Value) -> bool {
    let mut ctx = ErrorContext::default();
    error_schema(&mut ctx, "", "", schema, value).unwrap_or(false)
}

pub fn errors(schema: &Value, value: &Value) -> Vec<ValidationError> {
    let mut ctx = ErrorContext::default();
    let _ = error_schema(&mut ctx, "", "", schema, value);
    ctx.errors
}

fn error_schema(
    context: &mut ErrorContext,
    _schema_path: &str,
    instance_path: &str,
    schema: &Value,
    value: &Value,
) -> Result<bool, String> {
    if context.at_capacity() {
        return Ok(false);
    }
    let Some(map) = schema.as_object() else {
        if matches!(schema, Value::Bool(false)) {
            return Ok(context.add_error(ValidationError {
                instance_path: instance_path.to_string(),
                message: "schema is false".to_string(),
                keyword: "boolean",
            }));
        }
        return Ok(true);
    };
    let mut ok = true;

    // type
    if let Some(t) = map.get("type") {
        if !check_type(t, value) {
            let message = match t {
                Value::String(name) => format!("must be {}", name),
                Value::Array(names) => {
                    let joined: Vec<String> =
                        names.iter().map(|n| n.as_str().unwrap_or("null").to_string()).collect();
                    format!("must be either {}", joined.join(" or "))
                }
                _ => "must be either ".to_string(),
            };
            ok &= context.add_error(ValidationError {
                instance_path: instance_path.to_string(),
                message,
                keyword: "type",
            });
        }
    }

    if is_object_not_array(value) {
        let obj = value.as_object().unwrap();
        // required
        if let Some(Value::Array(required)) = map.get("required") {
            let missing: Vec<String> = required
                .iter()
                .filter_map(|k| k.as_str())
                .filter(|key| !obj.contains_key(*key))
                .map(|key| key.to_string())
                .collect();
            if !missing.is_empty() {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must have required properties {}", missing.join(", ")),
                    keyword: "required",
                });
            }
        }
        if let Some(ap) = map.get("additionalProperties") {
            if !matches!(ap, Value::Bool(true)) {
                let map_value = Value::Object(map.clone());
                let pattern = properties_pattern(&map_value);
                let mut additional: Vec<String> = Vec::new();
                for (key, prop) in obj {
                    if pattern_matches(&pattern, key) {
                        continue;
                    }
                    let valid = match ap {
                        Value::Bool(false) => false,
                        ap_schema => error_schema(
                            context,
                            "",
                            &format!("{}/{}", instance_path, key),
                            ap_schema,
                            prop,
                        )?,
                    };
                    if !valid {
                        additional.push(key.clone());
                    }
                }
                if !additional.is_empty() {
                    ok &= context.add_error(ValidationError {
                        instance_path: instance_path.to_string(),
                        message: "must not have additional properties".to_string(),
                        keyword: "additionalProperties",
                    });
                }
            }
        }
        // patternProperties
        if let Some(pp) = map.get("patternProperties").and_then(|p| p.as_object()) {
            for (pattern, sub) in pp {
                for (key, prop) in obj {
                    if !pattern_matches(pattern, key) {
                        continue;
                    }
                    ok &= error_schema(
                        context,
                        "",
                        &format!("{}/{}", instance_path, key),
                        sub,
                        prop,
                    )?;
                }
            }
        }
        // properties
        if let Some(properties) = map.get("properties").and_then(|p| p.as_object()) {
            for (key, sub) in properties {
                if let Some(prop) = obj.get(key) {
                    ok &= error_schema(
                        context,
                        "",
                        &format!("{}/{}", instance_path, key),
                        sub,
                        prop,
                    )?;
                }
            }
        }
    }

    if let Value::Array(items_value) = value {
        if let Some(item_schema) = map.get("items") {
            for (index, item) in items_value.iter().enumerate() {
                ok &= error_schema(
                    context,
                    "",
                    &format!("{}/{}", instance_path, index),
                    item_schema,
                    item,
                )?;
            }
        }
    }

    if let Value::String(s) = value {
        if let Some(max_length) = map.get("maxLength").and_then(|m| m.as_u64()) {
            if utf16_len(s) > max_length as usize {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must not have more than {} characters", max_length),
                    keyword: "maxLength",
                });
            }
        }
        if let Some(min_length) = map.get("minLength").and_then(|m| m.as_u64()) {
            if utf16_len(s) < min_length as usize {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must not have fewer than {} characters", min_length),
                    keyword: "minLength",
                });
            }
        }
        if let Some(pattern) = map.get("pattern").and_then(|p| p.as_str()) {
            if !crate::jsregex::try_test(pattern, s)? {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must match pattern \"{}\"", pattern),
                    keyword: "pattern",
                });
            }
        }
    }

    if let Value::Number(_) = value {
        let n = value.as_f64().unwrap_or(f64::NAN);
        if let Some(maximum) = map.get("maximum").and_then(|m| m.as_f64()) {
            if !(n <= maximum) {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must be <= {}", js_number_to_string(maximum)),
                    keyword: "maximum",
                });
            }
        }
        if let Some(minimum) = map.get("minimum").and_then(|m| m.as_f64()) {
            if !(n >= minimum) {
                ok &= context.add_error(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: format!("must be >= {}", js_number_to_string(minimum)),
                    keyword: "minimum",
                });
            }
        }
    }

    // const
    if let Some(expected) = map.get("const") {
        if !crate::schema::deep_equal(expected, value) {
            ok &= context.add_error(ValidationError {
                instance_path: instance_path.to_string(),
                message: "must be equal to constant".to_string(),
                keyword: "const",
            });
        }
    }
    // enum
    if let Some(Value::Array(allowed)) = map.get("enum") {
        if !allowed.iter().any(|item| crate::schema::deep_equal(item, value)) {
            ok &= context.add_error(ValidationError {
                instance_path: instance_path.to_string(),
                message: "must be equal to one of the allowed values".to_string(),
                keyword: "enum",
            });
        }
    }
    if let Some(Value::Array(branches)) = map.get("anyOf") {
        let mut any_ok = false;
        let mut failed: Vec<Vec<ValidationError>> = Vec::new();
        for branch in branches {
            let mut branch_ctx = ErrorContext::default();
            let branch_ok = error_schema(&mut branch_ctx, "", instance_path, branch, value)?;
            if branch_ok {
                any_ok = true;
                break;
            }
            failed.push(branch_ctx.errors);
        }
        if !any_ok {
            ok = false;
            for branch_errors in failed {
                for error in branch_errors {
                    if context.at_capacity() {
                        break;
                    }
                    context.errors.push(error);
                }
                if context.at_capacity() {
                    break;
                }
            }
            if !context.at_capacity() {
                context.errors.push(ValidationError {
                    instance_path: instance_path.to_string(),
                    message: "must match a schema in anyOf".to_string(),
                    keyword: "anyOf",
                });
            }
        }
    }
    Ok(ok)
}

fn check_type(t: &Value, value: &Value) -> bool {
    match t {
        Value::String(name) => check_type_name(name, value),
        Value::Array(names) => names
            .iter()
            .any(|n| n.as_str().map(|s| check_type_name(s, value)).unwrap_or(true)),
        _ => true,
    }
}

fn check_type_name(name: &str, value: &Value) -> bool {
    match name {
        "object" => is_object_not_array(value),
        "array" => matches!(value, Value::Array(_)),
        "boolean" => matches!(value, Value::Bool(_)),
        "integer" => js_is_integer(value),
        "number" => matches!(value, Value::Number(_)),
        "null" => value.is_null(),
        "string" => matches!(value, Value::String(_)),
        _ => true,
    }
}

// ─── Value.Default / Value.Clean (value/default, value/clean) ────────────────
//

pub fn value_default(_schema: &Value, slot: &mut Option<Value>) {
    let _ = slot;
}

pub fn value_clean(_schema: &Value, _value: &mut Value) {}

pub fn assert_valid(
    reason: &str,
    what: &str,
    schema: &Value,
    value: &Value,
) -> Result<(), ChordFailure> {
    let mut ctx = ErrorContext::default();
    let ok = error_schema(&mut ctx, "", "", schema, value).map_err(ChordFailure::Range)?;
    if ok {
        return Ok(());
    }
    let all = ctx.errors;
    let summary: Vec<String> = all
        .iter()
        .take(3)
        .map(|error| {
            format!(
                "{} {}",
                if error.instance_path.is_empty() { "/".to_string() } else { error.instance_path.clone() },
                error.message
            )
        })
        .collect();
    let details: Vec<Value> = all
        .iter()
        .take(3)
        .map(|error| {
            let mut map = Map::new();
            map.insert("instancePath".to_string(), Value::String(error.instance_path.clone()));
            map.insert("message".to_string(), Value::String(error.message.clone()));
            map.insert("keyword".to_string(), Value::String(error.keyword.to_string()));
            Value::Object(map)
        })
        .collect();
    Err(ChordFailure::Chord(ChordError::new(
        ChordErrorCode::Invalid,
        format!("{}: {}", what, summary.join("; ")),
        Some(reason.to_string()),
        Some(Value::Array(details)),
    )))
}

pub fn normalize(schema: &Value, value: Option<&Value>, what: &str) -> Result<Value, ChordFailure> {
    let mut slot = value.cloned();
    value_default(schema, &mut slot);
    if let Some(normalized) = slot.as_mut() {
        value_clean(schema, normalized);
    }
    let normalized = slot.unwrap_or(Value::Object(Map::new()));
    assert_valid("input", what, schema, &normalized)?;
    Ok(normalized)
}

pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js_utf16_compare(a, b));
            let parts: Vec<String> = keys
                .iter()
                .map(|key| {
                    let mut quoted = String::new();
                    write_json_string(key, &mut quoted);
                    format!("{}:{}", quoted, canonical_json(&map[key.as_str()]))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::String(s) => {
            let mut quoted = String::new();
            write_json_string(s, &mut quoted);
            quoted
        }
        Value::Number(n) => match n.as_f64() {
            Some(f) => js_number_to_string(f),
            None => n.to_string(),
        },
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Null => "null".to_string(),
    }
}

/// `deepEqual` (schema.ts:33) — `a === b || canonicalJson(a) === canonicalJson(b)`.
pub fn deep_equal(a: &Value, b: &Value) -> bool {
    a == b || canonical_json(a) == canonical_json(b)
}

fn as_schema_map(schema: &Value) -> Value {
    match schema {
        Value::Object(_) => schema.clone(),
        Value::Bool(false) => serde_json::json!({ "not": {} }),
        _ => serde_json::json!({}),
    }
}

pub fn canonical_identity(schema: &Value, value: &Value) -> String {
    canonical_json(&strip_defaults(&as_schema_map(schema), value))
}

/// `stripDefaults` (schema.ts:57).
fn strip_defaults(schema: &Value, value: &Value) -> Value {
    match value {
        Value::Array(items) => {
            let items_schema = schema.get("items").cloned().unwrap_or(Value::Object(Map::new()));
            if let Some(schemas) = items_schema.as_array() {
                Value::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            strip_defaults(
                                &as_schema_map(schemas.get(index).unwrap_or(&Value::Object(Map::new()))),
                                item,
                            )
                        })
                        .collect(),
                )
            } else {
                Value::Array(
                    items
                        .iter()
                        .map(|item| strip_defaults(&as_schema_map(&items_schema), item))
                        .collect(),
                )
            }
        }
        Value::Object(map) => {
            let properties = schema
                .get("properties")
                .and_then(|p| p.as_object())
                .cloned()
                .unwrap_or_default();
            let mut result = Map::new();
            for (key, item) in map {
                let property = as_schema_map(properties.get(key).unwrap_or(&Value::Object(Map::new())));
                if let Some(default) = property.get("default") {
                    if deep_equal(default, item) {
                        continue;
                    }
                }
                result.insert(key.clone(), strip_defaults(&property, item));
            }
            Value::Object(result)
        }
        other => other.clone(),
    }
}

pub fn value_clone(value: &Value) -> Value {
    value.clone()
}
