use serde_json::Value;

use crate::jssemantics::js_value_to_string;

fn object_values(value: &Value) -> Result<Vec<Value>, String> {
    match value {
        Value::Null => Err(
            "Object.values requires that input parameter not be null or undefined".to_string(),
        ),
        Value::Array(items) => Ok(items.clone()),
        Value::Object(map) => Ok(map.values().cloned().collect()),
        _ => Ok(Vec::new()),
    }
}

fn model_type_is(model: &Value, model_type: &str) -> Result<bool, String> {
    match model {
        Value::Null => Err("null is not an object (evaluating 'model.type')".to_string()),
        Value::Object(map) => Ok(map.get("type").and_then(Value::as_str) == Some(model_type)),
        _ => Ok(false),
    }
}

pub fn flatten_model_catalog(groups: &Value, model_type: &str) -> Result<Vec<(String, Value)>, String> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for group in object_values(groups)? {
        for model in object_values(&group)? {
            if model_type_is(&model, model_type)? {
                let id = match &model {
                    Value::Object(map) => match map.get("id") {
                        Some(id) => js_value_to_string(id),
                        None => "undefined".to_string(),
                    },
                    _ => unreachable!("filter guarantees model is an object"),
                };
                out.push((id, model.clone()));
            }
        }
    }
    Ok(out)
}

fn flatten_to_object(groups: &Value, model_type: &str) -> Result<Value, String> {
    let mut obj = serde_json::Map::new();
    for (id, model) in flatten_model_catalog(groups, model_type)? {
        obj.insert(id, model);
    }
    Ok(Value::Object(obj))
}

pub fn flatten_chat_model_catalog(_provider: &str, groups: &Value) -> Result<Value, String> {
    flatten_to_object(groups, "chat")
}

/// `flattenImageModelCatalog(provider, groups)`.
pub fn flatten_image_model_catalog(_provider: &str, groups: &Value) -> Result<Value, String> {
    flatten_to_object(groups, "image")
}

/// `flattenClassifierModelCatalog(provider, groups)`.
pub fn flatten_classifier_model_catalog(_provider: &str, groups: &Value) -> Result<Value, String> {
    flatten_to_object(groups, "classifier")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flatten_last_wins_cross_group_api() {
        let groups = json!({
            "a-api": { "chat:m1": {"id": "m1", "type": "chat", "mark": "a"} },
            "b-api": { "chat:m1": {"id": "m1", "type": "chat", "mark": "b"} },
            "a-api-x": { "chat:m2": {"id": "m2", "type": "chat", "mark": "x"} }
        });
        let flat = flatten_chat_model_catalog("p", &groups).unwrap();
        let obj = flat.as_object().unwrap();
        assert_eq!(obj.get("m1").unwrap().get("mark").and_then(Value::as_str), Some("b"));
        let keys: Vec<&String> = obj.keys().collect();
        assert_eq!(keys, vec!["m1", "m2"]);
        assert!(flatten_image_model_catalog("p", &groups).unwrap().as_object().unwrap().is_empty());
    }

    #[test]
    fn flatten_malformed_catalog_inputs() {
        let ch = json!({"id": "m1", "type": "chat", "mark": "arr"});
        let flat = flatten_chat_model_catalog("p", &json!({"a": [ch]})).unwrap();
        assert_eq!(flat, json!({"m1": {"id": "m1", "type": "chat", "mark": "arr"}}));
        assert_eq!(flatten_chat_model_catalog("p", &json!([ch])).unwrap(), json!({}));
        assert_eq!(
            flatten_chat_model_catalog("p", &json!({"a": {"k": Value::Null}})).unwrap_err(),
            "null is not an object (evaluating 'model.type')"
        );
        // group null / groups null / groups absent → Object.values TypeError.
        let ov = "Object.values requires that input parameter not be null or undefined";
        assert_eq!(flatten_chat_model_catalog("p", &json!({"a": null})).unwrap_err(), ov);
        assert_eq!(flatten_chat_model_catalog("p", &Value::Null).unwrap_err(), ov);
        // id non-string → ToString JS (absent → "undefined").
        let flat = flatten_chat_model_catalog("p", &json!({"a": {"k": {"id": 42, "type": "chat"}}})).unwrap();
        assert_eq!(flat, json!({"42": {"id": 42, "type": "chat"}}));
        let flat = flatten_chat_model_catalog("p", &json!({"a": {"k": {"type": "chat"}}})).unwrap();
        assert_eq!(flat, json!({"undefined": {"type": "chat"}}));
    }
}
