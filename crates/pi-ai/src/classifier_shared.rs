use serde_json::Value;

use crate::error_body::SdkError;
use crate::headers::provider_headers_to_record;
use crate::identity::{get_identity_headers, ClientIdentity, RuntimeInfo};
use crate::jssemantics::{js_number_to_string, js_truthy, js_value_to_string};
use crate::models::calculate_cost;
use crate::openai_completions::JsNum;
use crate::types::{AnyModel, Usage, UsageCost};

pub fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

pub fn required_number(label: &str, value: &Value, field: &str) -> Result<f64, String> {
    match value {
        Value::Number(n) => {
            let v = n.as_f64().unwrap_or(f64::NAN);
            if v.is_finite() {
                Ok(v)
            } else {
                Err(format!("{label} returned an invalid {field}"))
            }
        }
        _ => Err(format!("{label} returned an invalid {field}")),
    }
}

fn token_count(value: &Value) -> f64 {
    match value {
        Value::Number(n) => {
            let v = n.as_f64().unwrap_or(0.0);
            if v.is_finite() && v > 0.0 {
                v
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

pub fn parse_classifier_usage(value: &Value, model: &AnyModel) -> Option<Usage> {
    let is_record = matches!(value, Value::Object(_));
    if !is_record {
        return None;
    }
    let obj = value.as_object().unwrap();
    let has_input = obj.contains_key("input_tokens");
    let has_output = obj.contains_key("output_tokens");
    if !has_input && !has_output {
        return None;
    }
    let input = token_count(obj.get("input_tokens").unwrap_or(&Value::Null));
    let output = token_count(obj.get("output_tokens").unwrap_or(&Value::Null));
    let mut usage = Usage {
        input,
        output,
        cache_read: 0.0,
        cache_write: 0.0,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: input + output,
        cost: UsageCost {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            total: 0.0,
            total_from_provider: None,
        },
    };
    calculate_cost(model, &mut usage);
    Some(usage)
}

pub struct ClassifierHttpInit {
    pub url: String,
    pub headers: Vec<(String, Value)>,
    pub body: String,
}

pub struct ClassifierHttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub trait ClassifierHttp {
    fn fetch(&self, init: &ClassifierHttpInit) -> Result<ClassifierHttpResponse, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClassifierError {
    Plain(String),
    Http {
        message: String,
        status: Option<f64>,
        headers: Option<Vec<(String, String)>>,
        body: String,
    },
}

impl ClassifierError {
    pub fn message(&self) -> &str {
        match self {
            ClassifierError::Plain(message) => message,
            ClassifierError::Http { message, .. } => message,
        }
    }

    pub fn status_is(&self, expected: f64) -> bool {
        matches!(self, ClassifierError::Http { status: Some(status), .. } if *status == expected)
    }

    pub fn to_sdk_error(&self) -> SdkError {
        match self {
            ClassifierError::Plain(message) => SdkError::Error {
                message: message.clone(),
                status_code: None,
                status: None,
                body: None,
                error: None,
                metadata: None,
                response: None,
            },
            ClassifierError::Http { message, status, body, .. } => SdkError::Error {
                message: message.clone(),
                status_code: None,
                status: status.map(js_num_value),
                body: Some(Value::String(body.clone())),
                error: None,
                metadata: None,
                response: None,
            },
        }
    }
}

fn js_num_value(n: f64) -> Value {
    serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
}

fn http_error(label: &str, response: &ClassifierHttpResponse) -> ClassifierError {
    ClassifierError::Http {
        message: format!("{label} returned {}", response.status),
        status: Some(response.status as f64),
        headers: Some(response.headers.clone()),
        body: response.body.clone(),
    }
}

/// Header lookup WHATWG `headers?.get(name)` — pairs stub sorted-lowercase;
/// headers absent (timeoutError) → None.
fn http_header_get(error: &ClassifierError, name: &str) -> Option<String> {
    match error {
        ClassifierError::Http { headers: Some(pairs), .. } => pairs
            .iter()
            .find(|(existing, _)| existing == name)
            .map(|(_, value)| value.clone()),
        _ => None,
    }
}

fn is_provider_error(error: &ClassifierError) -> bool {
    matches!(error, ClassifierError::Http { .. })
}

fn is_retryable_provider_error(error: &ClassifierError) -> bool {
    match http_header_get(error, "x-should-retry").as_deref() {
        Some("true") => return true,
        Some("false") => return false,
        _ => {}
    }
    let status = match error {
        ClassifierError::Http { status, .. } => *status,
        ClassifierError::Plain(_) => return false,
    };
    match status {
        None => true,
        Some(status) => status == 408.0 || status == 409.0 || status == 429.0 || status >= 500.0,
    }
}

/// `DEFAULT_MAX_RETRY_DELAY_MS` (provider-retry.ts:1).
const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;

fn js_min_nan(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

fn validate_server_retry_delay_ms(
    delay_ms: f64,
    max_retry_delay_ms: Option<f64>,
    provider_error_message: &str,
) -> Result<f64, ClassifierError> {
    let max_delay_ms = max_retry_delay_ms.unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
    if max_delay_ms > 0.0 && delay_ms > max_delay_ms {
        return Err(ClassifierError::Plain(format!(
            "Server requested {}s retry delay (max: {}s). {}",
            js_number_to_string((delay_ms / 1000.0).ceil()),
            js_number_to_string((max_delay_ms / 1000.0).ceil()),
            provider_error_message
        )));
    }
    Ok(delay_ms)
}

fn get_retry_delay_ms_classifier(
    error: &ClassifierError,
    retry_index: f64,
    max_retry_delay_ms: Option<f64>,
) -> Result<f64, ClassifierError> {
    if let Some(retry_after_ms) = http_header_get(error, "retry-after-ms").filter(|v| !v.is_empty()) {
        let value = crate::openai_completions::js_parse_float(&retry_after_ms);
        if value.is_finite() {
            return validate_server_retry_delay_ms(value, max_retry_delay_ms, error.message());
        }
    }
    if let Some(retry_after) = http_header_get(error, "retry-after").filter(|v| !v.is_empty()) {
        let seconds = crate::openai_completions::js_parse_float(&retry_after);
        let delay_ms = if seconds.is_nan() {
            f64::NAN
        } else {
            seconds * 1000.0
        };
        if delay_ms.is_finite() {
            return validate_server_retry_delay_ms(delay_ms, max_retry_delay_ms, error.message());
        }
    }
    let exponential_delay = js_min_nan(0.5 * 2.0f64.powf(retry_index), 8.0) * 1000.0;
    Ok(exponential_delay)
}

fn request_headers(
    model: &crate::types::ClassifierModel,
    api_key: &Value,
    options_headers: Option<&serde_json::Map<String, Value>>,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Vec<(String, Value)> {
    let identity_headers = get_identity_headers(&model.provider, &model.base_url, identity, runtime);
    let mut identity_map = serde_json::Map::new();
    for (name, value) in identity_headers {
        identity_map.insert(name, Value::String(value));
    }
    let mut defaults = serde_json::Map::new();
    // `authorization: `Bearer ${apiKey}`` — template ToString JS (RAW).
    defaults.insert(
        "authorization".to_string(),
        Value::String(format!("Bearer {}", js_value_to_string(api_key))),
    );
    defaults.insert("content-type".to_string(), Value::String("application/json".to_string()));
    let sources = [
        Some(&identity_map),
        Some(&defaults),
        model.headers.as_ref(),
        options_headers,
    ];
    match provider_headers_to_record(&sources) {
        None => Vec::new(), // ?? {}
        Some(record) => record.into_iter().collect(),
    }
}

pub(crate) fn post_json_with_retry(
    label: &str,
    url: &str,
    headers: Vec<(String, Value)>,
    body: String,
    options: Option<&Value>,
    no_retry_statuses: Option<&Vec<Value>>,
    transport: &dyn ClassifierHttp,
) -> Result<Value, ClassifierError> {
    let max_retries = match options.and_then(|o| o.get("maxRetries")) {
        None | Some(Value::Null) => JsNum::Num(2.0),
        Some(value) => JsNum::from_value(value),
    };
    let retries_remaining = max_retries.to_number();
    let max_retry_delay_ms = options
        .and_then(|o| o.get("maxRetryDelayMs"))
        .and_then(Value::as_f64);

    loop {
        // Attempt: fetch + !ok → httpError; ok → {response, json}.
        let attempt = transport.fetch(&ClassifierHttpInit {
            url: url.to_string(),
            headers: headers.clone(),
            body: body.clone(),
        });
        let result = match attempt {
            Err(throw) => Err(ClassifierError::Plain(throw)),
            Ok(response) => {
                if !(200..=299).contains(&response.status) {
                    // !next.ok → throw httpError(label, next, await next.text())
                    Err(http_error(label, &response))
                } else {
                    match serde_json::from_str::<Value>(&response.body) {
                        Ok(json) => Ok((response, json)),
                        Err(e) => Err(ClassifierError::Plain(
                            crate::openai_codex_responses::response_json_parse_message(&e),
                        )),
                    }
                }
            }
        };
        match result {
            Ok((_response, json)) => {
                return Ok(json);
            }
            Err(error) => {
                if retries_remaining <= 0.0 {
                    return Err(error);
                }
                if !is_provider_error(&error) {
                    return Err(error);
                }
                if !is_retryable_provider_error(&error) {
                    return Err(error);
                }
                // error.status !== undefined && noRetryStatuses?.includes(status)
                if let ClassifierError::Http { status: Some(status), .. } = &error {
                    if let Some(list) = no_retry_statuses {
                        if list.iter().any(|v| {
                            matches!(v, Value::Number(n) if n.as_f64() == Some(*status))
                        }) {
                            return Err(error);
                        }
                    }
                }
                let _retry_index = 0.0f64;
                let _retries_remaining = retries_remaining - 1.0;
                match get_retry_delay_ms_classifier(&error, _retry_index, max_retry_delay_ms) {
                    Err(throw) => return Err(throw),
                    Ok(_delay_ms) => {
                        return Err(ClassifierError::Plain(
                            "provider retry backoff requires an async timer runtime"
                                .to_string(),
                        ));
                    }
                }
            }
        }
    }
}

pub fn post_classifier_request(
    label: &str,
    url: &str,
    model: &crate::types::ClassifierModel,
    payload: &Value,
    options: Option<&Value>,
    no_retry_statuses: Option<&Vec<Value>>,
    transport: &dyn ClassifierHttp,
) -> Result<Value, ClassifierError> {
    // if (!options?.apiKey) throw new Error(`No API key for provider: ${model.provider}`)
    let api_key_raw = options.and_then(|o| o.get("apiKey"));
    if !api_key_raw.map(js_truthy).unwrap_or(false) {
        return Err(ClassifierError::Plain(format!(
            "No API key for provider: {}",
            model.provider
        )));
    }
    let api_key = api_key_raw.unwrap();
    let options_headers = options.and_then(|o| o.get("headers")).and_then(Value::as_object);
    let identity = options
        .and_then(|o| o.get("identity"))
        .and_then(crate::identity::identity_from_value);
    let headers =
        request_headers(model, api_key, options_headers, identity.as_ref(), &RuntimeInfo::default());
    let body = crate::utf16_json::js_json_stringify_utf16(payload);
    post_json_with_retry(label, url, headers, body, options, no_retry_statuses, transport)
}

pub(crate) fn classifier_url(base_url: &str, segment: &str) -> Result<String, ClassifierError> {
    // baseUrl.replace(/\/+$/u, "") + "/"
    let base = format!("{}/", base_url.trim_end_matches('/'));
    match crate::azure_openai_config::url::parse(&base) {
        None => Err(ClassifierError::Plain(format!(
            "\"{segment}\" cannot be parsed as a URL against \"{base}\""
        ))),
        Some(parsed) => {
            let path = match parsed.path.rfind('/') {
                Some(index) => format!("{}{segment}", &parsed.path[..=index]),
                None => format!("/{segment}"),
            };
            let mut href = String::new();
            href.push_str(&parsed.scheme);
            href.push_str("://");
            if let Some(userinfo) = &parsed.userinfo {
                href.push_str(userinfo);
                href.push('@');
            }
            href.push_str(&parsed.host);
            if let Some(port) = parsed.explicit_port {
                if !matches!((parsed.scheme.as_str(), port), ("http", 80) | ("https", 443)) {
                    href.push(':');
                    href.push_str(&port.to_string());
                }
            }
            href.push_str(&path);
            Ok(href)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_count_non_positive_zero() {
        assert_eq!(token_count(&json!(2.5)), 2.5);
        assert_eq!(token_count(&json!(-1)), 0.0);
        assert_eq!(token_count(&json!("x")), 0.0);
    }

    #[test]
    fn usage_absent_without_fail() {
        let model = AnyModel::from_value(&json!({
            "id": "m", "name": "M", "api": "openai-completions", "provider": "p",
            "baseUrl": "https://x", "input": ["text"], "reasoning": false,
            "contextWindow": 1000, "maxTokens": 100,
            "cost": { "input": 0.5, "output": 1.5, "cacheRead": 0.05, "cacheWrite": 0.25 }
        }))
        .unwrap();
        assert!(parse_classifier_usage(&json!({}), &model).is_none());
        assert!(parse_classifier_usage(&json!("str"), &model).is_none());
    }
}
