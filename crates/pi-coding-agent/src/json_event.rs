use serde_json::{Map, Value};

use js_semantics::js_value_to_string;

fn invalid() -> String {
    "invalid input for to_json_event".to_string()
}

fn js_array_index(v: &Value) -> Option<usize> {
    let s = js_value_to_string(v);
    if s.is_empty() || ((s.len() > 1) && s.starts_with('0')) {
        return None;
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|i| *i < 4294967295).map(|i| i as usize)
}

fn to_json_assistant_message_event(event: &Value) -> Result<Value, String> {
    let obj = event.as_object().ok_or_else(invalid)?;
    let event_type = obj.get("type").and_then(Value::as_str);

    if event_type == Some("toolcall_start") {
        let partial = obj.get("partial").ok_or_else(invalid)?;
        let partial_obj = partial.as_object().ok_or_else(invalid)?;
        let content = partial_obj.get("content").ok_or_else(invalid)?;
        let element: Option<Value> = match content {
            Value::Array(items) => {
                let index = obj
                    .get("contentIndex")
                    .and_then(js_array_index);
                index.and_then(|i| items.get(i).cloned())
            }
            Value::String(_) => {
                None
            }
            Value::Null => return Err(invalid()),
            _ => None,
        };
        let is_tool_call = element
            .as_ref()
            .and_then(|t| t.as_object())
            .and_then(|t| t.get("type"))
            .and_then(Value::as_str)
            == Some("toolCall");
        if !is_tool_call {
            let index_repr = match obj.get("contentIndex") {
                Some(v) => js_value_to_string(v),
                None => "undefined".to_string(),
            };
            return Err(format!(
                "toolcall_start content at index {index_repr} is not a tool call"
            ));
        }
        let tool_call = element.as_ref().and_then(Value::as_object).ok_or_else(invalid)?;

        let mut out = Map::new();
        for (key, value) in obj {
            if key == "partial" {
                continue;
            }
            out.insert(key.clone(), value.clone());
        }
        if let Some(id) = tool_call.get("id") {
            out.insert("id".to_string(), id.clone());
        }
        if let Some(name) = tool_call.get("name") {
            out.insert("toolName".to_string(), name.clone());
        }
        return Ok(Value::Object(out));
    }

    // `if (!("partial" in event)) return event;` — domain JSON: own key.
    if !obj.contains_key("partial") {
        return Ok(event.clone());
    }
    let mut out = Map::new();
    for (key, value) in obj {
        if key == "partial" {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
    Ok(Value::Object(out))
}

pub fn to_json_event(event: &Value) -> Result<Value, String> {
    let obj = match event {
        Value::Object(o) => o,
        Value::Null => return Err(invalid()),
        _ => return Ok(event.clone()),
    };
    if obj.get("type").and_then(Value::as_str) != Some("message_update") {
        return Ok(event.clone());
    }

    let message = obj.get("message").ok_or_else(invalid)?;
    let message_obj = message.as_object().ok_or_else(invalid)?;
    if message_obj.get("role").and_then(Value::as_str) != Some("assistant") {
        return Err("message_update message is not an assistant message".to_string());
    }

    let ame = obj.get("assistantMessageEvent").ok_or_else(invalid)?;
    let transformed = to_json_assistant_message_event(ame)?;

    let mut out = Map::new();
    out.insert("type".to_string(), Value::String("message_update".to_string()));
    if let Some(usage) = message_obj.get("usage") {
        out.insert("usage".to_string(), usage.clone());
    }
    out.insert("assistantMessageEvent".to_string(), transformed);
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assistant(usage: Value) -> Value {
        json!({"role": "assistant", "usage": usage, "content": []})
    }

    #[test]
    fn passthrough_non_message_update() {
        let e = json!({"type": "compaction_start", "reason": "manual"});
        assert_eq!(to_json_event(&e).unwrap(), e);
        let e2 = json!({"x": 1});
        assert_eq!(to_json_event(&e2).unwrap(), e2);
        assert_eq!(to_json_event(&json!(5)).unwrap(), json!(5));
    }

    #[test]
    fn toolcall_start_append_id_toolname() {
        let e = json!({
            "type": "message_update",
            "message": assistant(json!({"input": 1})),
            "assistantMessageEvent": {
                "type": "toolcall_start", "extraBefore": "A", "contentIndex": 1,
                "partial": {"content": [{}, {"type": "toolCall", "id": "i2", "name": "bash"}]},
                "trailing": "B"
            }
        });
        let out = to_json_event(&e).unwrap();
        let ame = out.get("assistantMessageEvent").unwrap();
        let keys: Vec<&str> = ame.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["type", "extraBefore", "contentIndex", "trailing", "id", "toolName"]);
        assert_eq!(ame.get("id"), Some(&json!("i2")));
        assert_eq!(ame.get("toolName"), Some(&json!("bash")));
        assert_eq!(out.get("usage"), Some(&json!({"input": 1})));
    }

    #[test]
    fn strip_partial_and_usage_missing() {
        let e = json!({
            "type": "message_update",
            "message": {"role": "assistant", "content": []},
            "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "hello", "partial": {}}
        });
        let out = to_json_event(&e).unwrap();
        let obj = out.as_object().unwrap();
        assert!(!obj.contains_key("usage"));
        assert_eq!(
            obj.get("assistantMessageEvent").unwrap(),
            &json!({"type": "text_delta", "contentIndex": 0, "delta": "hello"})
        );
    }

    #[test]
    fn done_without_partial_as_is() {
        let ame = json!({"type": "done", "reason": "stop", "message": {"role": "assistant", "content": [], "stopReason": "stop"}});
        let e = json!({"type": "message_update", "message": assistant(json!({})), "assistantMessageEvent": ame});
        let out = to_json_event(&e).unwrap();
        assert_eq!(out.get("assistantMessageEvent").unwrap(), &ame);
    }

    #[test]
    fn error_role_and_not_toolcall() {
        let e = json!({
            "type": "message_update",
            "message": {"role": "user", "content": []},
            "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "x", "partial": {}}
        });
        assert_eq!(
            to_json_event(&e).unwrap_err(),
            "message_update message is not an assistant message"
        );
        let e2 = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {"type": "toolcall_start", "contentIndex": 5, "partial": {"content": []}}
        });
        assert_eq!(
            to_json_event(&e2).unwrap_err(),
            "toolcall_start content at index 5 is not a tool call"
        );
    }

    #[test]
    fn interpolation_tostring_js() {
        let mk = |ci: Value| {
            json!({
                "type": "message_update",
                "message": assistant(json!({})),
                "assistantMessageEvent": {"type": "toolcall_start", "contentIndex": ci, "partial": {"content": []}}
            })
        };
        assert_eq!(
            to_json_event(&mk(json!(1e21))).unwrap_err(),
            "toolcall_start content at index 1e+21 is not a tool call"
        );
        assert_eq!(
            to_json_event(&mk(json!(0.5))).unwrap_err(),
            "toolcall_start content at index 0.5 is not a tool call"
        );
        assert_eq!(
            to_json_event(&mk(json!("00"))).unwrap_err(),
            "toolcall_start content at index 00 is not a tool call"
        );
        let no_ci = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {"type": "toolcall_start", "partial": {"content": []}}
        });
        assert_eq!(
            to_json_event(&no_ci).unwrap_err(),
            "toolcall_start content at index undefined is not a tool call"
        );
    }

    #[test]
    fn canonical_string_index_and_id_falsy() {
        let e = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {
                "type": "toolcall_start", "contentIndex": "0",
                "partial": {"content": [{"type": "toolCall", "id": "s1", "name": "str"}]}
            }
        });
        let ame = to_json_event(&e).unwrap().get("assistantMessageEvent").unwrap().clone();
        assert_eq!(ame.get("id"), Some(&json!("s1")));
        let e2 = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {
                "type": "toolcall_start", "contentIndex": 0,
                "partial": {"content": [{"type": "toolCall", "id": 0, "name": ""}]}
            }
        });
        let ame2 = to_json_event(&e2).unwrap().get("assistantMessageEvent").unwrap().clone();
        assert_eq!(ame2.get("id"), Some(&json!(0)));
        assert_eq!(ame2.get("toolName"), Some(&json!("")));
        let e3 = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {
                "type": "toolcall_start", "contentIndex": 0,
                "partial": {"content": [{"type": "toolCall", "name": "onlyName"}]}
            }
        });
        let ame3 = to_json_event(&e3).unwrap().get("assistantMessageEvent").unwrap().clone();
        assert!(!ame3.as_object().unwrap().contains_key("id"));
    }

    #[test]
    fn proto_own_key_also_spread() {
        let raw = r#"{"type":"message_update","message":{"role":"assistant","usage":{},"content":[]},"assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"__proto__":{"injected":1},"partial":{"content":[{"type":"toolCall","id":"p","name":"q"}]}}}"#;
        let e: Value = serde_json::from_str(raw).unwrap();
        let out = to_json_event(&e).unwrap();
        let line = crate::rpc_jsonl::serialize_json_line(&out);
        assert_eq!(
            line,
            "{\"type\":\"message_update\",\"usage\":{},\"assistantMessageEvent\":{\"type\":\"toolcall_start\",\"contentIndex\":0,\"__proto__\":{\"injected\":1},\"id\":\"p\",\"toolName\":\"q\"}}\n"
        );
    }

    #[test]
    fn partial_null_remains_stripped() {
        let e = json!({
            "type": "message_update",
            "message": assistant(json!({})),
            "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "x", "partial": null}
        });
        let ame = to_json_event(&e).unwrap().get("assistantMessageEvent").unwrap().clone();
        assert_eq!(ame, json!({"type": "text_delta", "contentIndex": 0, "delta": "x"}));
    }

    #[test]
    fn guard_out_of_domain_does_not_panic() {
        let e = json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "x", "partial": {}}});
        assert_eq!(to_json_event(&e).unwrap_err(), invalid());
        assert_eq!(to_json_event(&Value::Null).unwrap_err(), invalid());
    }
}
