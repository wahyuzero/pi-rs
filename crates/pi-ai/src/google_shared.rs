use serde_json::{json, Map, Value};

use crate::jssemantics::{
    js_string_to_number, js_trim, js_truthy, js_value_to_string, utf16_len, utf16_units,
};
use crate::sanitize_unicode::sanitize_surrogates;
use crate::text::js_slice;
use crate::types::{AssistantBlock, Message, Model, ModelThinkingLevel, TextOrImage, Tool};

use crate::constrained_sampling::{
    get_json_schema_tool_parameters, resolve_json_schema_strict_sampling,
};

fn js_prop_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        other => js_value_to_string(other),
    }
}

pub fn resolve_google_thinking_level(model: &Model, level: &Value) -> Result<String, String> {
    let level_owned = level;
    let mapped = model
        .thinking_level_map
        .as_ref()
        .and_then(|m| m.get(&js_prop_key(level_owned)));
    // `typeof mapped === "string" ? mapped.toLowerCase() : level`
    let resolved: Value = match mapped {
        Some(Value::String(s)) => Value::String(s.to_lowercase()),
        _ => level_owned.clone(),
    };
    match resolved.as_str() {
        Some("minimal") | Some("low") | Some("medium") | Some("high") => {
            Ok(resolved.as_str().unwrap().to_string())
        }
        _ => {
            let mapped_string = match mapped {
                Some(v) => js_value_to_string(v),
                None => "undefined".to_string(),  // String(undefined).
            };
            Err(format!(
                "Unsupported Google thinking level mapping for {}/{}: {} -> {}",
                model.provider,
                model.id,
                js_value_to_string(&level_owned),
                mapped_string
            ))
        }
    }
}

fn re_gemini_3_pro_flash(id: &str) -> bool {
    let bytes = id.as_bytes();
    let mut from = 0;
    while let Some(found) = id[from..].find("gemini-3") {
        let start = from + found;
        let mut j = start + "gemini-3".len();
        if bytes.get(j) == Some(&b'.') {
            let mut k = j + 1;
            let digits_start = k;
            while matches!(bytes.get(k), Some(b) if b.is_ascii_digit()) {
                k += 1;
            }
            if k > digits_start {
                j = k;
            }
        }
        if id[j..].starts_with("-pro") || id[j..].starts_with("-flash") {
            return true;
        }
        from = start + 1;
    }
    false
}

fn re_gemini_4_plus(id: &str) -> bool {
    let bytes = id.as_bytes();
    let mut from = 0;
    while let Some(found) = id[from..].find("gemini-") {
        let start = from + found;
        let j = start + "gemini-".len();
        match bytes.get(j) {
            Some(b'4'..=b'9') => return true,
            Some(b'1'..=b'9') => {
                if matches!(bytes.get(j + 1), Some(b) if b.is_ascii_digit()) {
                    return true;
                }
            }
            _ => {}
        }
        from = start + 1;
    }
    false
}

fn re_gemma_4(id: &str) -> bool {
    let mut from = 0;
    while let Some(found) = id[from..].find("gemma") {
        let start = from + found;
        let rest = &id[start + "gemma".len()..];
        if let Some(stripped) = rest.strip_prefix('-') {
            if stripped.starts_with('4') {
                return true;
            }
        } else if rest.starts_with('4') {
            return true;
        }
        from = start + 1;
    }
    false
}

pub fn uses_google_thinking_level(model: &Model) -> bool {
    let id = model.id.to_lowercase();
    re_gemini_3_pro_flash(&id)
        || re_gemini_4_plus(&id)
        || id == "gemini-flash-latest"
        || id == "gemini-flash-lite-latest"
        || re_gemma_4(&id)
}

pub fn to_google_thinking_level(level: &Value) -> Value {
    match level.as_str() {
        Some("minimal") => Value::String("MINIMAL".to_string()),
        Some("low") => Value::String("LOW".to_string()),
        Some("medium") => Value::String("MEDIUM".to_string()),
        Some("high") => Value::String("HIGH".to_string()),
        _ => Value::Null,
    }
}

pub fn to_google_sdk_thinking_level(level: &Value) -> Value {
    match level.as_str() {
        Some("THINKING_LEVEL_UNSPECIFIED") => Value::String("THINKING_LEVEL_UNSPECIFIED".to_string()),
        Some("MINIMAL") => Value::String("MINIMAL".to_string()),
        Some("LOW") => Value::String("LOW".to_string()),
        Some("MEDIUM") => Value::String("MEDIUM".to_string()),
        Some("HIGH") => Value::String("HIGH".to_string()),
        _ => Value::Null,
    }
}

pub fn get_disabled_google_thinking_config(model: &Model) -> Result<Value, String> {
    if !uses_google_thinking_level(model) {
        return Ok(json!({ "thinkingBudget": 0 }));
    }
    let fallback = crate::models::clamp_thinking_level(model, ModelThinkingLevel::Off);
    if fallback == ModelThinkingLevel::Off {
        return Ok(json!({ "thinkingBudget": 0 }));
    }
    let resolved_level = resolve_google_thinking_level(model, &json!(fallback.as_str()))?;
    let api_level = to_google_thinking_level(&json!(resolved_level));
    Ok(json!({ "thinkingLevel": to_google_sdk_thinking_level(&api_level) }))
}

pub fn is_thinking_part(part: &Value) -> bool {
    part.get("thought") == Some(&Value::Bool(true))
}

pub fn retain_thought_signature(existing: Option<String>, incoming: &Value) -> Option<String> {
    match incoming {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => existing,
    }
}

fn re_base64_signature(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(
        bytes[i],
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/'
    ) {
        i += 1;
    }
    if i == 0 {
        return false;
    }
    let mut eq = 0;
    while i < bytes.len() && bytes[i] == b'=' {
        eq += 1;
        i += 1;
    }
    i == bytes.len() && eq <= 2
}

pub fn is_valid_thought_signature(signature: Option<&str>) -> bool {
    let Some(signature) = signature else {
        return false;
    };
    if signature.is_empty() {
        return false;
    }
    if utf16_len(signature) % 4 != 0 {
        return false;
    }
    re_base64_signature(signature)
}

pub fn resolve_thought_signature(is_same_provider_and_model: bool, signature: Option<&str>) -> Option<String> {
    if is_same_provider_and_model && is_valid_thought_signature(signature) {
        signature.map(|s| s.to_string())
    } else {
        None
    }
}

pub fn get_gemini_major_version(model_id: &str) -> Option<f64> {
    let id = model_id.to_lowercase();
    let rest = if id.starts_with("gemini-live-") {
        &id["gemini-live-".len()..]
    } else if id.starts_with("gemini-") {
        &id["gemini-".len()..]
    } else {
        return None;
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    Some(js_string_to_number(&digits))
}

pub fn requires_tool_call_id(model_id: &str) -> bool {
    model_id.starts_with("claude-")
        || model_id.starts_with("gpt-oss-")
        || get_gemini_major_version(model_id).is_some_and(|v| v >= 3.0)
}

pub fn supports_multimodal_function_response(model_id: &str) -> bool {
    match get_gemini_major_version(model_id) {
        Some(major) => major >= 3.0,
        None => true,
    }
}

fn google_normalize_tool_call_id(model_id: &str, id: &str) -> String {
    if !requires_tool_call_id(model_id) {
        return id.to_string();
    }
    let units = utf16_units(id);
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    for unit in units {
        let c = u32::from(unit);
        let keep = (0x41..=0x5A).contains(&c)
            || (0x61..=0x7A).contains(&c)
            || (0x30..=0x39).contains(&c)
            || c == 0x5F
            || c == 0x2D;
        out.push(if keep { unit } else { b'_' as u16 });
    }
    let sanitized = String::from_utf16(&out).unwrap_or_default();
    if utf16_len(&sanitized) > 64 {
        js_slice(&sanitized, 0, Some(64))
    } else {
        sanitized
    }
}

pub fn convert_messages(model: &Model, context_messages: &[Message], now: f64) -> Result<Value, String> {
    let collapsed = crate::transcript::collapse_system_messages(context_messages);
    let conversation = crate::transcript::without_initial_system_message(&collapsed);
    let model_id = model.id.clone();

    let transformed_messages = crate::transform_messages::transform_messages(
        &conversation,
        &model.provider,
        &model.api,
        &model.id,
        model.input.iter().any(|i| i.as_str() == "image"),
        crate::transform_messages::NormalizeToolCallId::Fn(std::sync::Arc::new(
            move |id: &str| google_normalize_tool_call_id(&model_id, id),
        )),
        now,
    );

    let mut contents: Vec<Value> = Vec::new();
    for msg in &transformed_messages {
        match msg {
            Message::User(user) => {
                let parts: Vec<Value> = match &user.content {
                    crate::types::UserContent::Str(text) => {
                        vec![json!({ "text": sanitize_surrogates(text) })]
                    }
                    crate::types::UserContent::Blocks(blocks) => blocks
                        .iter()
                        .map(|item| match item {
                            TextOrImage::Text(text_content) => {
                                json!({ "text": sanitize_surrogates(&text_content.text) })
                            }
                            TextOrImage::Image(image) => json!({
                                "inlineData": {
                                    "mimeType": image.mime_type,
                                    "data": image.data,
                                }
                            }),
                        })
                        .collect(),
                    crate::types::UserContent::Null => {
                        vec![]
                    }
                };
                if parts.is_empty() {
                    continue;
                }
                contents.push(json!({ "role": "user", "parts": parts }));
            }
            Message::Assistant(assistant) => {
                let mut parts: Vec<Value> = Vec::new();
                let is_same_provider_and_model =
                    assistant.provider == model.provider && assistant.model == model.id;

                for block in &assistant.content {
                    match block {
                        AssistantBlock::Text(text_block) => {
                            let thought_signature = resolve_thought_signature(
                                is_same_provider_and_model,
                                text_block.text_signature.as_deref(),
                            );
                            if (text_block.text.is_empty() || js_trim(&text_block.text).is_empty())
                                && thought_signature.is_none()
                            {
                                continue;
                            }
                            let mut part = Map::new();
                            part.insert("text".to_string(), json!(sanitize_surrogates(&text_block.text)));
                            if let Some(sig) = &thought_signature {
                                part.insert("thoughtSignature".to_string(), json!(sig));
                            }
                            parts.push(Value::Object(part));
                        }
                        AssistantBlock::Thinking(thinking_block) => {
                            if is_same_provider_and_model {
                                let thought_signature = resolve_thought_signature(
                                    is_same_provider_and_model,
                                    thinking_block.thinking_signature.as_deref(),
                                );
                                if (thinking_block.thinking.is_empty()
                                    || js_trim(&thinking_block.thinking).is_empty())
                                    && thought_signature.is_none()
                                {
                                    continue;
                                }
                                let mut part = Map::new();
                                part.insert("thought".to_string(), Value::Bool(true));
                                part.insert(
                                    "text".to_string(),
                                    json!(sanitize_surrogates(&thinking_block.thinking)),
                                );
                                if let Some(sig) = &thought_signature {
                                    part.insert("thoughtSignature".to_string(), json!(sig));
                                }
                                parts.push(Value::Object(part));
                            } else {
                                if thinking_block.thinking.is_empty()
                                    || js_trim(&thinking_block.thinking).is_empty()
                                {
                                    continue;
                                }
                                parts.push(json!({
                                    "text": sanitize_surrogates(&thinking_block.thinking),
                                }));
                            }
                        }
                        AssistantBlock::ToolCall(tool_call) => {
                            let thought_signature = resolve_thought_signature(
                                is_same_provider_and_model,
                                tool_call.thought_signature.as_deref(),
                            );
                            let mut function_call = Map::new();
                            if let Some(name_value) = &tool_call.name {
                                function_call.insert("name".to_string(), name_value.clone());
                            }
                            // `block.arguments ?? {}` — null/undefined → {}.
                            function_call.insert(
                                "args".to_string(),
                                if tool_call.arguments.is_null() {
                                    json!({})
                                } else {
                                    tool_call.arguments.clone()
                                },
                            );
                            if requires_tool_call_id(&model.id) {
                                function_call.insert("id".to_string(), json!(tool_call.id));
                            }
                            let mut part = Map::new();
                            part.insert("functionCall".to_string(), Value::Object(function_call));
                            if let Some(sig) = &thought_signature {
                                part.insert("thoughtSignature".to_string(), json!(sig));
                            }
                            parts.push(Value::Object(part));
                        }
                    }
                }

                if parts.is_empty() {
                    continue;
                }
                contents.push(json!({ "role": "model", "parts": parts }));
            }
            Message::ToolResult(result) => {
                let blocks: &[TextOrImage] = match &result.content {
                    crate::types::ToolResultContent::Blocks(blocks) => blocks,
                    crate::types::ToolResultContent::Null => &[],
                };
                let text_result = blocks
                    .iter()
                    .filter_map(|c| match c {
                        TextOrImage::Text(text_content) => Some(text_content.text.clone()),
                        TextOrImage::Image(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let image_content: Vec<&crate::types::ImageContent> = if model.input.iter().any(|i| i.as_str() == "image") {
                    blocks
                        .iter()
                        .filter_map(|c| match c {
                            TextOrImage::Image(image) => Some(image),
                            TextOrImage::Text(_) => None,
                        })
                        .collect()
                } else {
                    vec![]
                };

                let has_text = !js_trim(&text_result).is_empty();
                let has_images = !image_content.is_empty();

                let model_supports_multimodal_function_response =
                    supports_multimodal_function_response(&model.id);

                let response_value = if has_text {
                    sanitize_surrogates(&text_result)
                } else if has_images {
                    "(see attached image)".to_string()
                } else {
                    String::new()
                };

                let image_parts: Vec<Value> = image_content
                    .iter()
                    .map(|image_block| {
                        json!({ "inlineData": { "mimeType": image_block.mime_type, "data": image_block.data } })
                    })
                    .collect();

                let include_id = requires_tool_call_id(&model.id);
                let mut function_response = Map::new();
                if let Some(name_value) = &result.tool_name {
                    function_response.insert("name".to_string(), name_value.clone());
                }
                function_response.insert(
                    "response".to_string(),
                    if result.is_error {
                        json!({ "error": response_value })
                    } else {
                        json!({ "output": response_value })
                    },
                );
                if has_images && model_supports_multimodal_function_response {
                    function_response.insert("parts".to_string(), Value::Array(image_parts.clone()));
                }
                if include_id {
                    function_response.insert("id".to_string(), json!(result.tool_call_id));
                }
                let function_response_part = json!({ "functionResponse": Value::Object(function_response) });

                let merged = match contents.last_mut() {
                    Some(last) if last.get("role").and_then(Value::as_str) == Some("user") => {
                        let some_function_response = last
                            .get("parts")
                            .and_then(Value::as_array)
                            .is_some_and(|p| p.iter().any(|p| p.get("functionResponse").is_some()));
                        if some_function_response {
                            if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
                                parts.push(function_response_part.clone());
                            }
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if !merged {
                    contents.push(json!({ "role": "user", "parts": [function_response_part.clone()] }));
                }

                if has_images && !model_supports_multimodal_function_response {
                    let mut parts = vec![json!({ "text": "Tool result image:" })];
                    parts.extend(image_parts);
                    contents.push(json!({ "role": "user", "parts": parts }));
                }
            }
            Message::System(_) => {}
        }
    }

    Ok(Value::Array(contents))
}

fn is_json_schema_meta_declaration(key: &str) -> bool {
    matches!(
        key,
        "$schema"
            | "$id"
            | "$anchor"
            | "$dynamicAnchor"
            | "$vocabulary"
            | "$comment"
            | "$defs"
            | "definitions"
    )
}

pub fn sanitize_for_open_api(schema: &Value) -> Value {
    let Value::Object(map) = schema else {
        return schema.clone();
    };
    let mut result = Map::new();
    for (key, value) in map {
        if is_json_schema_meta_declaration(key) {
            continue;
        }
        result.insert(key.clone(), sanitize_for_open_api(value));
    }
    Value::Object(result)
}

fn is_json_schema_name_map(key: &str) -> bool {
    matches!(
        key,
        "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" | "dependencies"
    )
}

fn is_json_schema_subschema(key: &str) -> bool {
    matches!(
        key,
        "additionalProperties"
            | "unevaluatedProperties"
            | "propertyNames"
            | "items"
            | "prefixItems"
            | "additionalItems"
            | "unevaluatedItems"
            | "contains"
            | "allOf"
            | "anyOf"
            | "oneOf"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contentSchema"
    )
}

pub fn rewrite_const_as_enum(schema: &Value, is_name_map: bool) -> Value {
    if let Value::Array(items) = schema {
        return Value::Array(items.iter().map(|item| rewrite_const_as_enum(item, false)).collect());
    }
    let Value::Object(map) = schema else {
        return schema.clone();
    };
    let mut result = Map::new();
    for (key, value) in map {
        if is_name_map || is_json_schema_subschema(key) {
            result.insert(key.clone(), rewrite_const_as_enum(value, false));
        } else if is_json_schema_name_map(key) {
            result.insert(key.clone(), rewrite_const_as_enum(value, true));
        } else {
            result.insert(key.clone(), value.clone());
        }
    }
    if !is_name_map && result.contains_key("const") && !result.contains_key("enum") {
        let value = result.get("const").cloned().unwrap_or(Value::Null);
        if value.is_string() || value.is_number() {
            result.remove("const");
            result.insert("enum".to_string(), Value::Array(vec![value]));
        }
    }
    Value::Object(result)
}

pub fn convert_tools(
    tools: &[Tool],
    use_parameters: bool,
    supports_strict_mode: bool,
) -> Result<Option<Value>, String> {
    if tools.is_empty() {
        return Ok(None);
    }
    let mut declarations: Vec<Value> = Vec::new();
    for tool in tools {
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)
            .map_err(|e| e.message().to_string())?;
        let parameters = get_json_schema_tool_parameters(tool, strict).map_err(|e| e.message().to_string())?;
        let mut entry = Map::new();
        entry.insert("name".to_string(), json!(tool.name));
        entry.insert("description".to_string(), json!(tool.description));
        if use_parameters {
            entry.insert("parameters".to_string(), sanitize_for_open_api(&parameters));
        } else {
            entry.insert(
                "parametersJsonSchema".to_string(),
                rewrite_const_as_enum(&parameters, false),
            );
        }
        declarations.push(Value::Object(entry));
    }
    Ok(Some(json!([{ "functionDeclarations": declarations }])))
}

pub fn supports_google_strict_tool_sampling(model_id: &str) -> bool {
    get_gemini_major_version(model_id).is_some_and(|major| major >= 3.0)
}

pub fn map_tool_choice(choice: &Value) -> &'static str {
    match choice.as_str() {
        Some("none") => "NONE",
        Some("any") => "ANY",
        _ => "AUTO",
    }
}

pub fn resolve_google_function_calling_mode(
    tools: &[Tool],
    tool_choice: &Value,
    supports_strict_mode: bool,
) -> Result<Option<&'static str>, String> {
    let mut use_strict_mode = false;
    for tool in tools {
        let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)
            .map_err(|e| e.message().to_string())?;
        if strict == Some(true) {
            use_strict_mode = true;
            break;
        }
    }
    if tool_choice.as_str() == Some("none") || tool_choice.as_str() == Some("any") {
        return Ok(Some(map_tool_choice(tool_choice)));
    }
    if use_strict_mode {
        return Ok(Some("VALIDATED"));
    }
    Ok(if js_truthy(tool_choice) {
        Some(map_tool_choice(tool_choice))
    } else {
        None
    })
}

pub fn map_stop_reason(reason: &Value) -> Result<&'static str, String> {
    match reason.as_str() {
        Some("STOP") => Ok("stop"),
        Some("MAX_TOKENS") => Ok("length"),
        Some(
            "BLOCKLIST"
            | "PROHIBITED_CONTENT"
            | "SPII"
            | "SAFETY"
            | "IMAGE_SAFETY"
            | "IMAGE_PROHIBITED_CONTENT"
            | "IMAGE_RECITATION"
            | "IMAGE_OTHER"
            | "RECITATION"
            | "FINISH_REASON_UNSPECIFIED"
            | "OTHER"
            | "LANGUAGE"
            | "MALFORMED_FUNCTION_CALL"
            | "UNEXPECTED_TOOL_CALL"
            | "TOO_MANY_TOOL_CALLS"
            | "NO_IMAGE",
        ) => Ok("error"),
        _ => Err(format!("Unhandled stop reason: {}", js_value_to_string(reason))),
    }
}

pub fn map_stop_reason_string(reason: &Value) -> &'static str {
    match reason.as_str() {
        Some("STOP") => "stop",
        Some("MAX_TOKENS") => "length",
        _ => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_with(mid: &str, tlmap: Option<serde_json::Map<String, Value>>) -> Model {
        let mut m = serde_json::json!({
            "id": mid, "name": "M", "api": "google-generative-ai", "provider": "google",
            "baseUrl": "", "input": ["text"],
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "reasoning": true, "contextWindow": 1000, "maxTokens": 100
        });
        if let Some(map) = tlmap {
            m["thinkingLevelMap"] = Value::Object(map);
        }
        serde_json::from_value(m).unwrap()
    }

    #[test]
    fn uses_google_thinking_level_matrix() {
        let hit = |id: &str| uses_google_thinking_level(&model_with(id, None));
        assert!(hit("gemini-3-flash-preview"));
        assert!(hit("gemini-3.8-flash"));
        assert!(hit("gemini-3.1-pro-preview"));
        assert!(hit("gemini-30-pro"));
        assert!(hit("gemini-4-argon"));
        assert!(hit("gemini-9"));
        assert!(hit("gemini-flash-latest"));
        assert!(hit("gemini-flash-lite-latest"));
        assert!(hit("gemma-4-preview"));
        assert!(hit("gemma4"));
        assert!(hit("GEMINI-3-FLASH")); // toLowerCase
        assert!(!hit("gemini-2.5-flash"));
        assert!(!hit("gemini-3"));
        assert!(hit("gemini-35"));
        assert!(!hit("gemma-3"));
        assert!(!hit("gemini-3x-pro"));
    }

    #[test]
    fn get_gemini_major_version_anchored() {
        assert_eq!(get_gemini_major_version("gemini-3"), Some(3.0));
        assert_eq!(get_gemini_major_version("GEMINI-LIVE-2.5"), Some(2.0));
        assert_eq!(get_gemini_major_version("gemini-live-3"), Some(3.0));
        assert_eq!(get_gemini_major_version("gemini-08"), Some(8.0));
        assert_eq!(get_gemini_major_version("xgemini-3"), None); // anchor ^
        assert_eq!(get_gemini_major_version("gemini"), None);
        assert_eq!(get_gemini_major_version("gemini-x"), None);
        assert_eq!(get_gemini_major_version("gemini-99999999999999999999"), Some(1e20));
    }

    #[test]
    fn base64_signature_pattern() {
        assert!(is_valid_thought_signature(Some("ABCD")));
        assert!(is_valid_thought_signature(Some("AB==")));
        assert!(is_valid_thought_signature(Some("AB+/")));
        assert!(!is_valid_thought_signature(Some("ABC"))); // 3 unit
        assert!(!is_valid_thought_signature(Some("ABCD="))); // 5 unit
        assert!(!is_valid_thought_signature(Some("A==="))); // 3 "="
        assert!(!is_valid_thought_signature(Some("====")));
        assert!(!is_valid_thought_signature(Some("AB CD")));
        assert!(!is_valid_thought_signature(Some("")));
        assert!(!is_valid_thought_signature(None));
    }

    #[test]
    fn resolve_level_prop_key_coercion() {
        let mut map = serde_json::Map::new();
        map.insert("5".to_string(), json!("LOW"));
        map.insert("null".to_string(), json!("HIGH"));
        let m = model_with("m", Some(map));
        assert_eq!(resolve_google_thinking_level(&m, &json!(5)).unwrap(), "low");
        assert_eq!(resolve_google_thinking_level(&m, &Value::Null).unwrap(), "high");
        let mut map2 = serde_json::Map::new();
        map2.insert("low".to_string(), json!(5));
        let m2 = model_with("m", Some(map2));
        assert_eq!(resolve_google_thinking_level(&m2, &json!("low")).unwrap(), "low");
        let err = resolve_google_thinking_level(&m2, &json!("off")).unwrap_err();
        assert_eq!(err, "Unsupported Google thinking level mapping for google/m: off -> undefined");
    }

    #[test]
    fn rewrite_const_as_enum_key() {
        assert_eq!(rewrite_const_as_enum(&json!({"const": "x"}), false), json!({"enum": ["x"]}));
        assert_eq!(rewrite_const_as_enum(&json!({"const": 5}), false), json!({"enum": [5]}));
        assert_eq!(rewrite_const_as_enum(&json!({"const": true}), false), json!({"const": true}));
        assert_eq!(rewrite_const_as_enum(&json!({"const": "x", "enum": null}), false), json!({"const": "x", "enum": null}));
        assert_eq!(
            rewrite_const_as_enum(&json!({"properties": {"p": {"const": 5}}}), true),
            json!({"properties": {"p": {"const": 5}}})
        );
        assert_eq!(
            rewrite_const_as_enum(&json!({"properties": {"p": {"const": 5}}}), false),
            json!({"properties": {"p": {"enum": [5]}}})
        );
        assert_eq!(
            rewrite_const_as_enum(&json!({"items": {"const": "i"}}), false),
            json!({"items": {"enum": ["i"]}})
        );
        assert_eq!(rewrite_const_as_enum(&json!([{"const": "a"}, "r"]), false), json!([{"enum": ["a"]}, "r"]));
    }

    #[test]
    fn sanitize_open_api_array_passthrough() {
        let arr = json!([{"$schema": "keep"}, 1]);
        assert_eq!(sanitize_for_open_api(&arr), arr);
        assert_eq!(
            sanitize_for_open_api(&json!({"$defs": {}, "type": "object"})),
            json!({"type": "object"})
        );
    }

    #[test]
    fn function_calling_mode_short_circuit() {
        let strict_ok = serde_json::from_value::<Tool>(json!({
            "name": "s", "description": "d",
            "parameters": {"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]},
            "constrainedSampling": {"type": "json_schema", "strict": "prefer"}
        })).unwrap();
        let bad = serde_json::from_value::<Tool>(json!({
            "name": "r", "description": "d", "parameters": {"type": "string"},
            "constrainedSampling": {"type": "json_schema", "strict": "require"}
        })).unwrap();
        assert_eq!(resolve_google_function_calling_mode(&[strict_ok.clone(), bad.clone()], &Value::Null, true).unwrap(), Some("VALIDATED"));
        assert!(resolve_google_function_calling_mode(&[bad.clone(), strict_ok], &Value::Null, true).is_err());
    }

    #[test]
    fn thought_signature_same_provider_only() {
        assert_eq!(resolve_thought_signature(true, Some("ABCD")).as_deref(), Some("ABCD"));
        assert_eq!(resolve_thought_signature(false, Some("ABCD")), None);
        assert_eq!(resolve_thought_signature(true, Some("AB")), None);
    }

    #[test]
    fn tool_call_id_and_multimodal() {
        assert!(requires_tool_call_id("claude-sonnet-4"));
        assert!(requires_tool_call_id("gpt-oss-20b"));
        assert!(requires_tool_call_id("gemini-3-pro"));
        assert!(!requires_tool_call_id("gemini-2.5-flash"));
        assert!(!supports_multimodal_function_response("gemini-2.5-flash"));
        assert!(supports_multimodal_function_response("claude-sonnet-4"));
        assert!(supports_multimodal_function_response("gemini-3-pro"));
    }
}
