use serde_json::{Map, Value};

use crate::classifier_shared::{post_classifier_request, ClassifierError, ClassifierHttp};
use crate::jssemantics::{js_number_to_string, js_truthy};
use crate::types::{AnyModel, ClassifierModel};

/// `IMAGE_OPT_IN_HEADERS` (system-one-shared.ts:54).
const IMAGE_OPT_IN_HEADERS: [(&str, &str); 1] = [("TypeSafe-Danger-Zone-Images", "true")];

/// `ASSET_FORMATS` (system-one-shared.ts:125).
const ASSET_FORMATS: [(&str, &str); 2] = [("image/png", "png"), ("image/jpeg", "jpeg")];

const DATA_URL_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// `MAX_DATA_URL_IMAGES` (system-one-shared.ts:128).
const MAX_DATA_URL_IMAGES: f64 = 4.0;

#[derive(Debug, Clone, Default)]
pub struct SystemOneWireRequest {
    pub state: Option<Value>,
    pub questions: Value,
    pub assets: Option<Value>,
    pub images: Option<Value>,
}

impl SystemOneWireRequest {
    pub fn to_wire_value(&self) -> Value {
        let mut obj = Map::new();
        if let Some(state) = &self.state {
            obj.insert("state".to_string(), state.clone());
        }
        obj.insert("questions".to_string(), self.questions.clone());
        if let Some(assets) = &self.assets {
            obj.insert("assets".to_string(), assets.clone());
        }
        if let Some(images) = &self.images {
            obj.insert("images".to_string(), images.clone());
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSystemOneCompat {
    pub image_input: &'static str,
    pub send_image_opt_in_header: bool,
}

pub struct SystemOneTransport {
    pub api: &'static str,
    pub label: &'static str,
    pub detect_compat: fn(model: &ClassifierModel) -> ResolvedSystemOneCompat,
    pub url: fn(model: &ClassifierModel) -> Result<String, ClassifierError>,
    pub payload: fn(model: &ClassifierModel, request: &SystemOneWireRequest) -> Value,
    pub output: fn(body: &Value) -> Result<Value, ClassifierError>,
}

fn probabilities(label: &str, value: &Value, id: &str) -> Result<Value, ClassifierError> {
    let Some(obj) = value.as_object() else {
        return Err(ClassifierError::Plain(format!(
            "{label} returned invalid probabilities for {id}"
        )));
    };
    let mut out = Map::new();
    for (key, probability) in obj.iter() {
        let number = crate::classifier_shared::required_number(
            label,
            probability,
            &format!("probability for {id}.{key}"),
        )
        .map_err(ClassifierError::Plain)?;
        out.insert(key.clone(), js_num_value_plain(number));
    }
    Ok(Value::Object(out))
}

fn js_num_value_plain(n: f64) -> Value {
    serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
}

pub fn parse_answers(
    label: &str,
    value: &Value,
    questions: &serde_json::Map<String, Value>,
) -> Result<Value, ClassifierError> {
    let Some(answer_map) = value.as_object() else {
        return Err(ClassifierError::Plain(format!(
            "{label} returned an unexpected response"
        )));
    };
    let mut answers = Map::new();
    for (id, question) in questions.iter() {
        let Some(answer) = answer_map.get(id) else {
            return Err(ClassifierError::Plain(format!(
                "{label} did not return an answer for {id}"
            )));
        };
        let Some(answer_obj) = answer.as_object() else {
            return Err(ClassifierError::Plain(format!(
                "{label} did not return an answer for {id}"
            )));
        };
        let answer_type = answer_obj.get("type");
        let question_type = question.get("type").and_then(Value::as_str);
        let entry = match question_type {
            Some("choice") => {
                let choice_ok = answer_type.and_then(Value::as_str) == Some("choice")
                    && answer_obj.get("choice").map(Value::is_string).unwrap_or(false);
                if !choice_ok {
                    return Err(ClassifierError::Plain(format!(
                        "{label} did not return a choice answer for {id}"
                    )));
                }
                let mut entry = Map::new();
                entry.insert("type".to_string(), Value::String("choice".to_string()));
                entry.insert("choice".to_string(), answer_obj.get("choice").unwrap().clone());
                entry.insert(
                    "probabilities".to_string(),
                    probabilities(
                        label,
                        answer_obj.get("probabilities").unwrap_or(&Value::Null),
                        id,
                    )?,
                );
                let confidence = crate::classifier_shared::required_number(
                    label,
                    answer_obj.get("confidence").unwrap_or(&Value::Null),
                    &format!("confidence for {id}"),
                )
                .map_err(ClassifierError::Plain)?;
                entry.insert("confidence".to_string(), js_num_value_plain(confidence));
                Value::Object(entry)
            }
            Some("score") => {
                if answer_type.and_then(Value::as_str) != Some("score") {
                    return Err(ClassifierError::Plain(format!(
                        "{label} did not return a score answer for {id}"
                    )));
                }
                let score = crate::classifier_shared::required_number(
                    label,
                    answer_obj.get("score").unwrap_or(&Value::Null),
                    &format!("score for {id}"),
                )
                .map_err(ClassifierError::Plain)?;
                let confidence = crate::classifier_shared::required_number(
                    label,
                    answer_obj.get("confidence").unwrap_or(&Value::Null),
                    &format!("confidence for {id}"),
                )
                .map_err(ClassifierError::Plain)?;
                let mut entry = Map::new();
                entry.insert("type".to_string(), Value::String("score".to_string()));
                entry.insert("score".to_string(), js_num_value_plain(score));
                entry.insert("confidence".to_string(), js_num_value_plain(confidence));
                Value::Object(entry)
            }
            _ => {
                if answer_type.and_then(Value::as_str) != Some("noul") {
                    return Err(ClassifierError::Plain(format!(
                        "{label} did not return a bool answer for {id}"
                    )));
                }
                let probability = crate::classifier_shared::required_number(
                    label,
                    answer_obj.get("noul").unwrap_or(&Value::Null),
                    &format!("probability for {id}"),
                )
                .map_err(ClassifierError::Plain)?;
                let mut entry = Map::new();
                entry.insert("type".to_string(), Value::String("bool".to_string()));
                entry.insert("probability".to_string(), js_num_value_plain(probability));
                Value::Object(entry)
            }
        };
        answers.insert(id.clone(), entry);
    }
    Ok(Value::Object(answers))
}

fn add_images(
    label: &str,
    model: &ClassifierModel,
    input: &str,
    images: &Value,
    request: &mut SystemOneWireRequest,
) -> Result<(), ClassifierError> {
    let images_arr = images.as_array().unwrap_or(&Vec::new()).clone();
    if input == "images" {
        if (images_arr.len() as f64) > MAX_DATA_URL_IMAGES {
            return Err(ClassifierError::Plain(format!(
                "{label} accepts at most {} images for {}, got {}",
                js_number_to_string(MAX_DATA_URL_IMAGES),
                model.id,
                images_arr.len()
            )));
        }
        let mut data_urls = Vec::new();
        for image in &images_arr {
            let mime = image.get("mimeType").unwrap_or(&Value::Null);
            let mime_key = crate::jssemantics::js_value_to_string(mime);
            if !DATA_URL_TYPES.contains(&mime_key.as_str()) {
                return Err(ClassifierError::Plain(format!(
                    "{label} accepts PNG, JPEG, and WebP images for {}, got {}",
                    model.id,
                    mime_key
                )));
            }
            let data = image.get("data").unwrap_or(&Value::Null);
            data_urls.push(Value::String(format!(
                "data:{};base64,{}",
                mime_key,
                crate::jssemantics::js_value_to_string(data)
            )));
        }
        request.images = Some(Value::Array(data_urls));
        return Ok(());
    }
    if input == "state-image-urls" {
        let mut parts = Vec::new();
        for image in &images_arr {
            let mime = image.get("mimeType").unwrap_or(&Value::Null);
            let data = image.get("data").unwrap_or(&Value::Null);
            parts.push(serde_json::json!({
                "type": "image_url",
                "image_url": {
                    "url": format!(
                        "data:{};base64,{}",
                        crate::jssemantics::js_value_to_string(mime),
                        crate::jssemantics::js_value_to_string(data)
                    ),
                },
            }));
        }
        parts.push(request.state.clone().unwrap_or(Value::Null));
        request.state = Some(Value::Array(parts));
        return Ok(());
    }
    let mut assets = Map::new();
    for (index, image) in images_arr.iter().enumerate() {
        let mime = image.get("mimeType").unwrap_or(&Value::Null);
        let mime_key = crate::jssemantics::js_value_to_string(mime);
        let Some(format) = ASSET_FORMATS.iter().find(|(mime, _)| *mime == mime_key).map(|(_, f)| *f)
        else {
            return Err(ClassifierError::Plain(format!(
                "{label} accepts PNG and JPEG images for {}, got {}",
                model.id, mime_key
            )));
        };
        let data = image.get("data").unwrap_or(&Value::Null);
        let mut asset = Map::new();
        asset.insert("type".to_string(), Value::String("image".to_string()));
        asset.insert("format".to_string(), Value::String(format.to_string()));
        asset.insert(
            "data_base64".to_string(),
            Value::String(crate::jssemantics::js_value_to_string(data)),
        );
        assets.insert(format!("<image-{}>", index + 1), Value::Object(asset));
    }
    request.assets = Some(Value::Object(assets.clone()));
    let mut state_parts: Vec<Value> = assets.keys().map(|k| Value::String(k.clone())).collect();
    state_parts.push(request.state.clone().unwrap_or(Value::Null));
    request.state = Some(Value::Array(state_parts));
    Ok(())
}

pub fn wire_request(context: &Value) -> SystemOneWireRequest {
    let questions = context.get("questions").cloned().unwrap_or(Value::Null);
    let mut mapped = Map::new();
    if let Some(questions_obj) = questions.as_object() {
        for (id, question) in questions_obj.iter() {
            if question.get("type").and_then(Value::as_str) == Some("bool") {
                let mut entry = question.as_object().cloned().unwrap_or_default();
                entry.insert("type".to_string(), Value::String("noul".to_string()));
                mapped.insert(id.clone(), Value::Object(entry));
            } else {
                mapped.insert(id.clone(), question.clone());
            }
        }
    }
    SystemOneWireRequest {
        state: context.get("state").cloned(),
        questions: Value::Object(mapped),
        assets: None,
        images: None,
    }
}

pub fn classify_system_one(
    transport: &SystemOneTransport,
    model: &ClassifierModel,
    context: &Value,
    options: Option<&Value>,
    http: &dyn ClassifierHttp,
    now: f64,
) -> Value {
    let mut output = Map::new();
    output.insert("api".to_string(), Value::String(model.api.clone()));
    output.insert("provider".to_string(), Value::String(model.provider.clone()));
    output.insert("model".to_string(), Value::String(model.id.clone()));
    output.insert("answers".to_string(), Value::Object(Map::new()));
    output.insert("stopReason".to_string(), Value::String("stop".to_string()));
    output.insert("timestamp".to_string(), js_num_value_plain(now));

    let mut run = || -> Result<(), ClassifierError> {
        if model.api != transport.api {
            return Err(ClassifierError::Plain(format!(
                "Unsupported classifier API: {}",
                model.api
            )));
        }
        let mut request = wire_request(context);
        let mut request_options = options.cloned();
        // context.images?.length — truthy (array > 0).
        let images = context.get("images");
        let has_images = match images {
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::String(s)) => !s.is_empty(),
            _ => false,
        };
        if has_images {
            let images = images.unwrap();
            if !model.input.iter().any(|m| m.as_str() == "image") {
                return Err(ClassifierError::Plain(format!(
                    "{} does not support image input for {}",
                    transport.label, model.id
                )));
            }
            let detected = (transport.detect_compat)(model);
            // model.compat?.imageInput ?? detected.imageInput — nullish ??.
            let compat = model.compat.as_ref().filter(|v| !v.is_null());
            let image_input = match compat.and_then(|c| c.get("imageInput")) {
                None | Some(Value::Null) => detected.image_input,
                Some(value) => match value.as_str() {
                    Some(s) => s,
                    None => "<non-string>",
                },
            };
            add_images(transport.label, model, image_input, images, &mut request)?;
            let opt_in = match compat.and_then(|c| c.get("sendImageOptInHeader")) {
                None | Some(Value::Null) => detected.send_image_opt_in_header,
                Some(value) => js_truthy(value),
            };
            if opt_in {
                // requestOptions = {...options, headers: {...IMAGE_OPT_IN_HEADERS,
                // ...options?.headers}}
                let mut merged_headers = Map::new();
                for (name, value) in IMAGE_OPT_IN_HEADERS.iter() {
                    merged_headers.insert(name.to_string(), Value::String(value.to_string()));
                }
                if let Some(existing) = options.and_then(|o| o.get("headers")).filter(|v| !v.is_null()) {
                    if let Some(existing_obj) = existing.as_object() {
                        for (name, value) in existing_obj.iter() {
                            merged_headers.insert(name.clone(), value.clone());
                        }
                    }
                }
                let mut merged = options.cloned().unwrap_or(Value::Object(Map::new()));
                if let Some(merged_obj) = merged.as_object_mut() {
                    merged_obj.insert("headers".to_string(), Value::Object(merged_headers));
                }
                request_options = Some(merged);
            }
        }
        let url = (transport.url)(model)?;
        let payload = (transport.payload)(model, &request);
        let no_retry: Option<Vec<Value>> = None;
        let body = post_classifier_request(
            transport.label,
            &url,
            model,
            &payload,
            request_options.as_ref(),
            no_retry.as_ref(),
            http,
        )?;
        let result = (transport.output)(&body)?;
        let usage = crate::classifier_shared::parse_classifier_usage(
            result.get("usage").unwrap_or(&Value::Null),
            &AnyModel::Classifier(Box::new(model.clone())),
        );
        if let Some(usage) = usage {
            let usage_value = serde_json::to_value(&usage)
                .unwrap_or(Value::Null);
            output.insert("usage".to_string(), usage_value);
        }
        let questions = context.get("questions").cloned().unwrap_or(Value::Null);
        let questions_obj = questions.as_object().cloned().unwrap_or_default();
        let answers = parse_answers(transport.label, result.get("answers").unwrap_or(&Value::Null), &questions_obj)?;
        output.insert("answers".to_string(), answers);
        Ok(())
    };

    match run() {
        Ok(()) => {}
        Err(error) => {
            output.insert("stopReason".to_string(), Value::String("error".to_string()));
            let normalized = crate::error_body::normalize_provider_error(&error.to_sdk_error());
            let message = crate::error_body::format_provider_error(
                &normalized,
                Some(&format!("{} error", transport.label)),
            );
            output.insert("errorMessage".to_string(), Value::String(message));
        }
    }
    Value::Object(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(api: &str, compat: Value) -> ClassifierModel {
        serde_json::from_value(json!({
            "id": "m", "name": "M", "type": "classifier", "api": api,
            "provider": "p", "baseUrl": "https://x", "input": ["text", "image"],
            "contextWindow": 10, "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0},
            "compat": compat
        }))
        .unwrap()
    }

    #[test]
    fn wire_request_bool_becomes_noul() {
        let context = json!({
            "state": {"a": 1},
            "questions": {"q1": {"type": "bool", "instructions": "i", "criteria": {"true": "t", "false": "f"}}}
        });
        let wire = wire_request(&context);
        let q = wire.questions.as_object().unwrap().get("q1").unwrap();
        assert_eq!(q.get("type").unwrap(), "noul");
        let keys: Vec<&String> = q.as_object().unwrap().keys().collect();
        assert_eq!(keys[0], "type");
    }

    #[test]
    fn parse_answers_choice_and_bool() {
        let questions = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "q1": {"type": "choice", "instructions": "i", "criteria": {"a": "A", "b": "B"}},
            "q2": {"type": "bool", "instructions": "i", "criteria": {"true": "t", "false": "f"}}
        }))
        .unwrap();
        let value = json!({
            "q1": {"type": "choice", "choice": "a", "probabilities": {"a": 0.9, "b": 0.1}, "confidence": 0.8},
            "q2": {"type": "noul", "noul": 0.7}
        });
        let answers = parse_answers("Label", &value, &questions).unwrap();
        assert_eq!(answers["q1"]["choice"], "a");
        assert_eq!(answers["q2"]["type"], "bool");
        assert_eq!(answers["q2"]["probability"], 0.7);
        let keys: Vec<&String> = answers.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["q1", "q2"]);
    }

    #[test]
    fn parse_answers_answer_missing_error() {
        let questions = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "q1": {"type": "choice", "instructions": "i", "criteria": {"a": "A", "b": "B"}}
        }))
        .unwrap();
        let err = parse_answers("Label", &json!({}), &questions).unwrap_err();
        assert_eq!(err.message(), "Label did not return an answer for q1");
    }

    #[test]
    fn add_images_assets_naming() {
        let model = model("typesafe-system-one", json!({}));
        let mut request = wire_request(&json!({"state": "s", "questions": {}}));
        add_images(
            "Label",
            &model,
            "assets",
            &json!([
                {"type": "image", "mimeType": "image/png", "data": "QUJD"},
                {"type": "image", "mimeType": "image/jpeg", "data": "REVG"}
            ]),
            &mut request,
        )
        .unwrap();
        let assets = request.assets.unwrap();
        assert!(assets.get("<image-1>").is_some());
        assert_eq!(assets["<image-1>"]["format"], "png");
        let state = request.state.unwrap();
        let parts = state.as_array().unwrap();
        assert_eq!(parts[0], "<image-1>");
        assert_eq!(parts[1], "<image-2>");
    }

    #[test]
    fn add_images_more_from_4_data_url() {
        let model = model("cloudflare-workers-ai-system-one", json!({}));
        let mut request = wire_request(&json!({"state": "s", "questions": {}}));
        let images: Vec<Value> = (0..5)
            .map(|_| json!({"type": "image", "mimeType": "image/png", "data": "x"}))
            .collect();
        let err = add_images("Label", &model, "images", &Value::Array(images), &mut request).unwrap_err();
        assert_eq!(err.message(), "Label accepts at most 4 images for m, got 5");
    }
}
