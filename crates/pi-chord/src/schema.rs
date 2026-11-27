use serde_json::{Map, Value};

pub use crate::typebox::{
    assert_valid, canonical_identity, canonical_json, check as value_check, deep_equal, errors,
    normalize, value_clean, value_clone, value_default, ValidationError,
};

pub type Schema = Value;

pub fn as_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(_) => schema.clone(),
        Value::Bool(false) => serde_json::json!({ "not": {} }),
        _ => serde_json::json!({}),
    }
}

pub fn hash64(text: &str) -> String {
    let mut a: u32 = 0x811c_9dc5;
    let mut b: u32 = 0x0100_0193 ^ 0x5bd1_e995;
    for code in text.encode_utf16() {
        a = (a ^ (code as u32)).wrapping_mul(0x0100_0193);
        b = ((b ^ (code as u32)).wrapping_mul(0x5bd1_e995)) ^ (b >> 13);
    }
    format!("{:08x}{:08x}", a, b)
}

const CONSTRAINTS: [&str; 14] = [
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
];

fn is_known(key: &str) -> bool {
    CONSTRAINTS.contains(&key)
        || matches!(
            key,
            "type"
                | "properties"
                | "required"
                | "additionalProperties"
                | "patternProperties"
                | "items"
                | "additionalItems"
                | "const"
                | "enum"
                | "anyOf"
                | "parameters"
                | "returnType"
        )
}

fn is_annotation(key: &str) -> bool {
    matches!(
        key,
        "title"
            | "description"
            | "default"
            | "examples"
            | "$id"
            | "$schema"
            | "$comment"
            | "readOnly"
            | "writeOnly"
            | "deprecated"
    )
}

fn without_annotations(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                if !is_annotation(key) {
                    out.insert(key.clone(), item.clone());
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn types_of(schema: &Value) -> Option<Vec<String>> {
    let t = schema.get("type")?;
    match t {
        Value::String(name) => Some(vec![name.clone()]),
        Value::Array(names) => Some(
            names
                .iter()
                .map(|n| n.as_str().unwrap_or("null").to_string())
                .collect(),
        ),
        _ => None,
    }
}

pub fn fits(sub_schema: &Value, sup_schema: &Value) -> bool {
    let sub = without_annotations(&as_schema(sub_schema));
    let sup = without_annotations(&as_schema(sup_schema));
    let sup_map = sup.as_object().unwrap();
    if sup_map.is_empty() {
        return true;
    }
    if crate::schema::deep_equal(&sub, &sup) {
        return true;
    }
    if sup_map.keys().any(|key| !is_known(key)) {
        return false;
    }
    match sup_map.get("additionalProperties") {
        Some(ap) if !ap.is_boolean() => return false,
        _ => {}
    }
    let sub_map = sub.as_object().unwrap();
    if let Some(Value::Array(sub_any_of)) = sub_map.get("anyOf") {
        return sub_any_of.iter().all(|branch| fits(branch, &sup));
    }
    if let Some(Value::Array(sup_any_of)) = sup_map.get("anyOf") {
        return sup_any_of.iter().any(|branch| fits(&sub, branch));
    }
    if sup_map.contains_key("const") {
        return sub_map.get("const").map(|sub_const| deep_equal(sub_const, &sup_map["const"])).unwrap_or(false);
    }
    if let Some(Value::Array(sup_enum)) = sup_map.get("enum") {
        let values: Option<Vec<Value>> = if let Some(sub_const) = sub_map.get("const") {
            Some(vec![sub_const.clone()])
        } else if let Some(Value::Array(sub_enum)) = sub_map.get("enum") {
            Some(sub_enum.clone())
        } else {
            None
        };
        return values
            .map(|values| {
                values.iter().all(|item| sup_enum.iter().any(|allowed| deep_equal(allowed, item)))
            })
            .unwrap_or(false);
    }
    for key in CONSTRAINTS {
        if let Some(sup_value) = sup_map.get(key) {
            if !deep_equal(sub_map.get(key).unwrap_or(&Value::Null), sup_value) {
                return false;
            }
        }
    }
    let Some(sup_types) = types_of(&sup) else { return false };
    let Some(sub_types) = types_of(&sub) else { return false };
    if !sub_types.iter().all(|t| {
        sup_types.contains(t) || (t == "integer" && sup_types.iter().any(|s| s == "number"))
    }) {
        return false;
    }
    if sub_map.contains_key("const") || sub_map.get("enum").map(|e| e.is_array()).unwrap_or(false) {
        return true;
    }
    if sub_types.iter().any(|t| t == "object") && !object_fits(&sub, &sup) {
        return false;
    }
    if sub_types.iter().any(|t| t == "array") && !array_fits(&sub, &sup) {
        return false;
    }
    if sub_types.iter().any(|t| t == "function") {
        return function_fits(&sub, &sup);
    }
    true
}

fn object_fits(sub: &Value, sup: &Value) -> bool {
    let sub_map = sub.as_object().unwrap();
    let sup_map = sup.as_object().unwrap();
    let sub_properties = as_schema(sub_map.get("properties").unwrap_or(&Value::Null));
    let sup_properties = as_schema(sup_map.get("properties").unwrap_or(&Value::Null));
    let sub_required: Vec<String> = sub_map
        .get("required")
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if let Some(Value::Array(sup_required)) = sup_map.get("required") {
        for key in sup_required.iter().filter_map(|v| v.as_str()) {
            if !sub_required.iter().any(|k| k == key) {
                return false;
            }
        }
    }
    if let Some(sup_props) = sup_properties.as_object() {
        for (key, property) in sup_props {
            if let Some(sub_props) = sub_properties.as_object() {
                if let Some(sub_property) = sub_props.get(key) {
                    if !fits(sub_property, property) {
                        return false;
                    }
                    continue;
                }
            }
            match sub_map.get("additionalProperties") {
                Some(Value::Object(_)) if !fits(sub_map.get("additionalProperties").unwrap(), property) => {
                    return false;
                }
                _ => {}
            }
        }
    }
    if sup_map.get("additionalProperties") == Some(&Value::Bool(false)) {
        if sub_map.get("additionalProperties") != Some(&Value::Bool(false)) {
            return false;
        }
        if let (Some(sub_props), Some(sup_props)) =
            (sub_properties.as_object(), sup_properties.as_object())
        {
            if sub_props.keys().any(|key| !sup_props.contains_key(key)) {
                return false;
            }
        }
    }
    let sup_patterns = as_schema(sup_map.get("patternProperties").unwrap_or(&Value::Null));
    if let Some(sup_patterns) = sup_patterns.as_object() {
        if !sup_patterns.is_empty() {
            let sub_patterns = as_schema(sub_map.get("patternProperties").unwrap_or(&Value::Null));
            if sub_map.get("additionalProperties") != Some(&Value::Bool(false))
                && sub_patterns.as_object().map(|p| p.is_empty()).unwrap_or(true)
            {
                return false;
            }
            for (pattern, property) in sup_patterns {
                if let Some(sub_props) = sub_properties.as_object() {
                    for (key, sub_property) in sub_props {
                        let sup_has = sup_properties
                            .as_object()
                            .map(|p| p.contains_key(key))
                            .unwrap_or(false);
                        if !sup_has
                            && crate::typebox::pattern_test(pattern, key)
                            && !fits(sub_property, property)
                        {
                            return false;
                        }
                    }
                }
                let sub_patterns_map = sub_patterns.as_object();
                let sub_has_pattern = sub_patterns_map
                    .map(|p| p.contains_key(pattern))
                    .unwrap_or(false);
                if !sub_patterns_map.map(|p| p.is_empty()).unwrap_or(true) {
                    if !sub_has_pattern {
                        return false;
                    }
                    if !fits(&sub_patterns_map.unwrap()[pattern], property) {
                        return false;
                    }
                }
            }
            if let Some(sub_patterns_map) = sub_patterns.as_object() {
                for pattern in sub_patterns_map.keys() {
                    if !sup_patterns.contains_key(pattern) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn array_fits(sub: &Value, sup: &Value) -> bool {
    let sup_items = sup.get("items");
    let sub_items = sub.get("items");
    if let Some(Value::Array(sup_items)) = sup_items {
        let Some(Value::Array(sub_items)) = sub_items else { return false };
        if sub_items.len() != sup_items.len() {
            return false;
        }
        return sub_items
            .iter()
            .enumerate()
            .all(|(index, item)| fits(item, &sup_items[index]));
    }
    if let Some(Value::Array(sub_items)) = sub_items {
        return sub_items
            .iter()
            .all(|item| fits(item, sup_items.unwrap_or(&Value::Null)));
    }
    fits(sub_items.unwrap_or(&Value::Null), sup_items.unwrap_or(&Value::Null))
}

fn function_fits(sub: &Value, sup: &Value) -> bool {
    let sub_parameters: Vec<Value> = sub
        .get("parameters")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let sup_parameters: Vec<Value> = sup
        .get("parameters")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    if sub_parameters.len() > sup_parameters.len() {
        return false;
    }
    if !sub_parameters
        .iter()
        .enumerate()
        .all(|(index, parameter)| fits(&sup_parameters[index], parameter))
    {
        return false;
    }
    fits(
        sub.get("returnType").unwrap_or(&Value::Null),
        sup.get("returnType").unwrap_or(&Value::Null),
    )
}
