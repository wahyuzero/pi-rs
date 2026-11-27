use serde_json::Value;

use crate::jssemantics::js_value_to_string;

/// `OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH` (openai-prompt-cache.ts:3).
pub const OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH: usize = 64;

pub fn clamp_openai_prompt_cache_key(key: Option<&str>) -> Option<String> {
    let key = key?;
    let mut char_count = 0usize;
    for _ in key.chars() {
        char_count += 1;
        if char_count > OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH {
            break;
        }
    }
    if char_count <= OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH {
        return Some(key.to_string());
    }
    Some(key.chars().take(OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH).collect())
}

pub fn clamp_openai_prompt_cache_key_value(key: Option<&Value>) -> Result<Option<Value>, String> {
    match key {
        None => Ok(None),
        Some(Value::Null) => Err(
            "Array.from requires an array-like object - not null or undefined".to_string(),
        ),
        Some(Value::String(s)) => {
            Ok(clamp_openai_prompt_cache_key(Some(s)).map(Value::String))
        }
        Some(Value::Array(items)) => {
            if items.len() <= OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH {
                Ok(Some(Value::Array(items.clone())))
            } else {
                let joined: String = items[..OPENAI_PROMPT_CACHE_KEY_MAX_LENGTH]
                    .iter()
                    .map(|v| match v {
                        Value::Null => String::new(),
                        other => js_value_to_string(other),
                    })
                    .collect();
                Ok(Some(Value::String(joined)))
            }
        }
        Some(other) => Ok(Some(other.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clamp_value_non_string_truthy_passthrough_raw() {
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!(123))).unwrap(), Some(json!(123)));
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!(true))).unwrap(), Some(json!(true)));
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!({"x":1}))).unwrap(), Some(json!({"x":1})));
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!(["s"]))).unwrap(), Some(json!(["s"])));
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!(0))).unwrap(), Some(json!(0)));
        assert_eq!(clamp_openai_prompt_cache_key_value(Some(&json!(""))).unwrap(), Some(json!("")));
        // absent → None.
        assert_eq!(clamp_openai_prompt_cache_key_value(None).unwrap(), None);
    }

    #[test]
    fn clamp_value_null_throws_array_from_message() {
        assert_eq!(
            clamp_openai_prompt_cache_key_value(Some(&Value::Null)).unwrap_err(),
            "Array.from requires an array-like object - not null or undefined"
        );
    }

    #[test]
    fn clamp_value_string_64cp_and_array_join() {
        let long = "é".repeat(70); // 70 code point
        let clamped = clamp_openai_prompt_cache_key_value(Some(&json!(long))).unwrap();
        assert_eq!(clamped, Some(json!("é".repeat(64))));
        let arr: Vec<Value> = (0..70).map(|i| json!(i)).collect();
        let joined = clamp_openai_prompt_cache_key_value(Some(&Value::Array(arr))).unwrap();
        let expected: String = (0..64).map(|i| i.to_string()).collect();
        assert_eq!(joined, Some(json!(expected)));
        let arr2 = json!([null, 1, 2]);
        assert_eq!(
            clamp_openai_prompt_cache_key_value(Some(&arr2)).unwrap(),
            Some(json!([null, 1, 2]))
        );
    }
}
