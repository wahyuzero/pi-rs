use serde_json::{Map, Value};

use crate::error_body::SdkError;
use crate::headers::provider_headers_to_record;
use crate::identity::{get_identity_headers, ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_truthy, js_value_to_string};
use crate::openai_completions::{js_max_with_zero, js_sub, JsNum};
use crate::types::ImageModel;

pub struct ImagesCompletionResponse {
    pub status: u16,
    pub completion: Option<Value>,
}

pub trait ImagesLlmHttp {
    fn chat_completions_create_non_stream(
        &self,
        params: &Value,
        request_options: &Value,
    ) -> Result<ImagesCompletionResponse, crate::openai_completions::OpenAiApiError>;
}

fn client_config(
    model: &ImageModel,
    api_key: &Value,
    options_headers: Option<&Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Value {
    let identity_headers = get_identity_headers(&model.provider, &model.base_url, identity, runtime);
    let mut identity_map = Map::new();
    for (name, value) in identity_headers {
        identity_map.insert(name, Value::String(value));
    }
    let sources = [Some(&identity_map), model.headers.as_ref(), options_headers];
    let default_headers = provider_headers_to_record(&sources);
    let mut config = Map::new();
    config.insert("apiKey".to_string(), api_key.clone());
    config.insert("baseURL".to_string(), Value::String(model.base_url.clone()));
    config.insert("dangerouslyAllowBrowser".to_string(), Value::Bool(true));
    config.insert(
        "defaultHeaders".to_string(),
        default_headers.map(Value::Object).unwrap_or(Value::Null),
    );
    Value::Object(config)
}

fn build_params(model: &ImageModel, context: &Value) -> Value {
    let mut content = Vec::new();
    if let Some(input) = context.get("input").and_then(Value::as_array) {
        for item in input.iter() {
            if item.get("type").and_then(Value::as_str) == Some("text") {
                let text = crate::sanitize_unicode::sanitize_surrogates(&js_value_to_string(
                    &item.get("text").cloned().unwrap_or(Value::Null),
                ));
                content.push(serde_json::json!({"type": "text", "text": text}));
            } else {
                let mime = item.get("mimeType").unwrap_or(&Value::Null);
                let data = item.get("data").unwrap_or(&Value::Null);
                content.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!(
                            "data:{};base64,{}",
                            js_value_to_string(mime),
                            js_value_to_string(data)
                        ),
                    },
                }));
            }
        }
    }
    let modalities: Vec<&str> = if model.output.iter().any(|o| o == "text") {
        vec!["image", "text"]
    } else {
        vec!["image"]
    };
    serde_json::json!({
        "model": model.id,
        "messages": [{"role": "user", "content": content}],
        "stream": false,
        "modalities": modalities,
    })
}

fn match_data_url(image_url: &str) -> Option<(String, String)> {
    let rest = image_url.strip_prefix("data:")?;
    let semi = rest.find(';')?;
    let mime = &rest[..semi];
    if mime.is_empty() {
        return None;
    }
    let after = rest[semi..].strip_prefix(";base64,")?;
    if after.is_empty() || after.chars().any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')) {
        return None;
    }
    Some((mime.to_string(), after.to_string()))
}

fn parse_usage(raw_usage: &Value, model: &ImageModel) -> Value {
    let detail = raw_usage.get("prompt_tokens_details");
    let prompt_tokens = JsNum::from_truthy_or_zero(raw_usage.get("prompt_tokens"));
    let reported_cached = JsNum::from_truthy_or_zero(detail.and_then(|d| d.get("cached_tokens")));
    let cache_write = JsNum::from_truthy_or_zero(detail.and_then(|d| d.get("cache_write_tokens")));
    // cacheReadTokens = cacheWrite > 0 ? Math.max(0, reportedCached - cacheWrite) : reportedCached
    let cache_read_tokens = if cache_write.to_number() > 0.0 {
        js_max_with_zero(js_sub(&reported_cached, &cache_write).to_number())
    } else {
        reported_cached.to_number()
    };
    let input = js_max_with_zero(
        js_sub(
            &js_sub(&prompt_tokens, &JsNum::Num(cache_read_tokens)),
            &cache_write,
        )
        .to_number(),
    );
    let output = JsNum::from_truthy_or_zero(raw_usage.get("completion_tokens")).to_number();
    let cost_input = (model.cost.input / 1_000_000.0) * input;
    let cost_output = (model.cost.output / 1_000_000.0) * output;
    let cost_cache_read = (model.cost.cache_read / 1_000_000.0) * cache_read_tokens;
    let cost_cache_write = (model.cost.cache_write / 1_000_000.0) * cache_write.to_number();
    serde_json::json!({
        "input": crate::error_body::js_num_to_value(input),
        "output": crate::error_body::js_num_to_value(output),
        "cacheRead": crate::error_body::js_num_to_value(cache_read_tokens),
        "cacheWrite": crate::error_body::js_num_to_value(cache_write.to_number()),
        "totalTokens": crate::error_body::js_num_to_value(input + output + cache_read_tokens + cache_write.to_number()),
        "cost": {
            "input": crate::error_body::js_num_to_value(cost_input),
            "output": crate::error_body::js_num_to_value(cost_output),
            "cacheRead": crate::error_body::js_num_to_value(cost_cache_read),
            "cacheWrite": crate::error_body::js_num_to_value(cost_cache_write),
            "total": crate::error_body::js_num_to_value(cost_input + cost_output + cost_cache_read + cost_cache_write),
            "totalFromProvider": false,
        },
    })
}

fn read_choice(image_response: &Value) -> Result<Option<Value>, crate::openai_completions::StreamError> {
    const EVAL: &str = " (evaluating 'imageResponse.choices[0]')";
    match image_response.get("choices") {
        None => Err(crate::openai_completions::StreamError::Message(format!(
            "undefined is not an object{EVAL}"
        ))),
        Some(Value::Null) => Err(crate::openai_completions::StreamError::Message(format!(
            "null is not an object{EVAL}"
        ))),
        Some(Value::Array(items)) => Ok(items.first().cloned()),
        Some(Value::String(s)) => Ok(if s.is_empty() {
            None
        } else {
            Some(Value::String(crate::text::owned_slice(s, 0, 1)))
        }),
        Some(_) => Ok(None),
    }
}

/// `generateImages` (openrouter-images.ts:43-118) — image generation
/// OpenRouter; error = result {stopReason "error", errorMessage} (ok:true
/// arm).
pub fn generate_images(
    model: &ImageModel,
    context: &Value,
    options: Option<&Value>,
    http: &dyn ImagesLlmHttp,
    now: f64,
) -> (Value, Value) {
    let mut output = Map::new();
    output.insert("api".to_string(), Value::String(model.api.clone()));
    output.insert("provider".to_string(), Value::String(model.provider.clone()));
    output.insert("model".to_string(), Value::String(model.id.clone()));
    output.insert("output".to_string(), Value::Array(Vec::new()));
    output.insert("stopReason".to_string(), Value::String("stop".to_string()));
    output.insert("timestamp".to_string(), crate::error_body::js_num_to_value(now));
    let mut client_config_out = Value::Null;

    let mut run = || -> Result<(), crate::openai_completions::StreamError> {
        let api_key_raw = options.and_then(|o| o.get("apiKey"));
        if !api_key_raw.map(js_truthy).unwrap_or(false) {
            return Err(crate::openai_completions::StreamError::Message(format!(
                "No API key for provider: {}",
                model.provider
            )));
        }
        let api_key = api_key_raw.unwrap();
        let options_headers = options
            .and_then(|o| o.get("headers"))
            .filter(|v| !v.is_null())
            .and_then(Value::as_object);
        let identity = options
            .and_then(|o| o.get("identity"))
            .and_then(crate::identity::identity_from_value);
        let config = client_config(model, api_key, options_headers, identity.as_ref(), &RuntimeInfo::default());
        client_config_out = config.clone();
        let params = build_params(model, context);
        let request_options = serde_json::json!({"maxRetries": 0});
        let max_retries = match options.and_then(|o| o.get("maxRetries")) {
            None | Some(Value::Null) => JsNum::Num(0.0),
            Some(value) => JsNum::from_value(value),
        };
        let retries_remaining = max_retries.to_number();
        let _max_retry_delay_ms = options
            .and_then(|o| o.get("maxRetryDelayMs"))
            .and_then(Value::as_f64);
        let response = loop {
            match http.chat_completions_create_non_stream(&params, &request_options) {
                Ok(response) => break response,
                Err(error) => {
                    if retries_remaining <= 0.0 {
                        return Err(crate::openai_completions::StreamError::Api(error));
                    }
                    let should_retry_header = error
                        .headers
                        .iter()
                        .find(|(key, _)| key.to_lowercase() == "x-should-retry")
                        .map(|(_, value)| value.clone());
                    let retryable = match should_retry_header.as_deref() {
                        Some("true") => true,
                        Some("false") => false,
                        _ => match error.status {
                            None => true,
                            Some(status) => {
                                status == 408.0 || status == 409.0 || status == 429.0 || status >= 500.0
                            }
                        },
                    };
                    if !retryable {
                        return Err(crate::openai_completions::StreamError::Api(error));
                    }
                    return Err(crate::openai_completions::StreamError::Message(
                        "provider retry backoff requires an async timer runtime"
                            .to_string(),
                    ));
                }
            }
        };
        let image_response = &response.completion;
        let response_obj = match image_response {
            None => None,
            Some(Value::Null) => {
                return Err(crate::openai_completions::StreamError::Message(
                    "null is not an object (evaluating 'imageResponse.id')".to_string(),
                ));
            }
            Some(v) => Some(v),
        };
        if let Some(v) = response_obj {
            if let Some(id) = v.get("id").filter(|v| !v.is_null()) {
                output.insert("responseId".to_string(), id.clone());
            } else if v.as_object().map(|o| o.contains_key("id")).unwrap_or(false) {
                output.insert("responseId".to_string(), Value::Null);
            }
            if js_truthy(v.get("usage").unwrap_or(&Value::Null)) {
                let usage_value = v.get("usage").unwrap();
                output.insert("usage".to_string(), parse_usage(usage_value, model));
            }
        }
        let choice = match image_response {
            None => {
                return Err(crate::openai_completions::StreamError::Message(
                    "undefined is not an object (evaluating 'imageResponse.choices[0]')"
                        .to_string(),
                ));
            }
            Some(Value::Null) => unreachable!("null already threw on .id above"),
            Some(v) => read_choice(v)?,
        };
        // if (choice) — truthiness (null/0/false → skip).
        if let Some(choice) = choice.filter(|c| js_truthy(c)) {
            let message = match choice.get("message") {
                None => {
                    return Err(crate::openai_completions::StreamError::Message(
                        "undefined is not an object (evaluating 'choice.message.content')"
                            .to_string(),
                    ));
                }
                Some(Value::Null) => {
                    return Err(crate::openai_completions::StreamError::Message(
                        "null is not an object (evaluating 'choice.message.content')".to_string(),
                    ));
                }
                Some(m) => m.clone(),
            };
            let content = message.get("content").cloned();
            if let Some(text) = content.filter(|c| c.is_string()) {
                if !text.as_str().unwrap().is_empty() {
                    let mut parts = output.get("output").and_then(Value::as_array).cloned().unwrap_or_default();
                    parts.push(serde_json::json!({"type": "text", "text": text}));
                    output.insert("output".to_string(), Value::Array(parts));
                }
            }
            let images = match message.get("images") {
                None | Some(Value::Null) => Value::Array(Vec::new()),
                Some(v) => v.clone(),
            };
            match &images {
                Value::Array(images_list) => {
                    for image in images_list.iter() {
                        // imageUrl = typeof image_url === "string" ? … : image_url?.url
                        let image_url = match image.get("image_url") {
                            Some(Value::String(s)) => Some(s.clone()),
                            Some(value) => value.get("url").and_then(Value::as_str).map(str::to_string),
                            None => None,
                        };
                        // if (!imageUrl?.startsWith("data:")) continue
                        let Some(image_url) = image_url.filter(|u| u.starts_with("data:")) else {
                            continue;
                        };
                        let Some((mime, data)) = match_data_url(&image_url) else {
                            continue;
                        };
                        let mut parts = output.get("output").and_then(Value::as_array).cloned().unwrap_or_default();
                        parts.push(serde_json::json!({"type": "image", "mimeType": mime, "data": data}));
                        output.insert("output".to_string(), Value::Array(parts));
                    }
                }
                Value::String(_) => {
                }
                other => {
                    return Err(crate::openai_completions::StreamError::Message(
                        crate::mistral_conversations::msg_not_iterable(other),
                    ));
                }
            }
        }
        Ok(())
    };

    match run() {
        Ok(()) => {}
        Err(error) => {
            output.insert("stopReason".to_string(), Value::String("error".to_string()));
            let sdk_error = match &error {
                crate::openai_completions::StreamError::Message(message) => SdkError::Error {
                    message: message.clone(),
                    status_code: None,
                    status: None,
                    body: None,
                    error: None,
                    metadata: None,
                    response: None,
                },
                crate::openai_completions::StreamError::Api(api) => api.to_sdk_error(),
            };
            let normalized = crate::error_body::normalize_provider_error(&sdk_error);
            let message = crate::error_body::format_provider_error(&normalized, None);
            output.insert("errorMessage".to_string(), Value::String(message));
        }
    }
    (Value::Object(output), client_config_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn match_data_url_shape() {
        assert_eq!(
            match_data_url("data:image/png;base64,QUJD"),
            Some(("image/png".to_string(), "QUJD".to_string()))
        );
        assert_eq!(match_data_url("data:;base64,QUJD"), None);
        assert_eq!(match_data_url("data:image/png,QUJD"), None);
        assert_eq!(match_data_url("data:image/png;base64,"), None);
        assert_eq!(match_data_url("data:image/png;base64,QU\nJD"), None);
        assert_eq!(match_data_url("data:image/png;extra;base64,QUJD"), None);
    }

    #[test]
    fn parse_usage_cache_write_and_nan() {
        let model: ImageModel = serde_json::from_value(json!({
            "id": "img", "name": "I", "type": "image", "api": "openrouter-images",
            "provider": "openrouter", "baseUrl": "https://openrouter.ai",
            "input": ["text"], "output": ["image"],
            "cost": {"input": 2, "output": 3, "cacheRead": 0.5, "cacheWrite": 1}
        }))
        .unwrap();
        let usage = parse_usage(
            &json!({"prompt_tokens": 100, "completion_tokens": 2,
                    "prompt_tokens_details": {"cached_tokens": 30, "cache_write_tokens": 10}}),
            &model,
        );
        // cacheRead = 30-10 = 20; input = 100-20-10 = 70.
        assert_eq!(usage["input"], 70.0);
        assert_eq!(usage["cacheRead"], 20.0);
        assert_eq!(usage["cacheWrite"], 10.0);
        assert_eq!(usage["totalTokens"], 102.0); // 70 + 2 + 20 + 10
        assert_eq!(usage["cost"]["input"], (2.0 / 1e6) * 70.0);
        let usage2 = parse_usage(
            &json!({"prompt_tokens": "5", "completion_tokens": null}),
            &model,
        );
        assert_eq!(usage2["input"], 5.0);
        assert_eq!(usage2["output"], 0.0);
    }

    #[test]
    fn build_params_modalities() {
        let model: ImageModel = serde_json::from_value(json!({
            "id": "img", "name": "I", "type": "image", "api": "openrouter-images",
            "provider": "openrouter", "baseUrl": "https://openrouter.ai",
            "input": ["text"], "output": ["image", "text"],
            "cost": {"input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0}
        }))
        .unwrap();
        let params = build_params(&model, &json!({"input": [{"type": "text", "text": "hi"}]}));
        assert_eq!(params["modalities"], json!(["image", "text"]));
        assert_eq!(params["stream"], false);
        assert_eq!(params["messages"][0]["role"], "user");
    }
}
