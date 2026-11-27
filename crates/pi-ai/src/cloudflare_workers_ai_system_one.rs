use serde_json::{Map, Value};

use crate::classifier_shared::{classifier_url, ClassifierError};
use crate::jssemantics::js_value_to_string;
use crate::system_one_shared::{classify_system_one, SystemOneTransport, SystemOneWireRequest};
use crate::types::ClassifierModel;

/// `LABEL` (cloudflare-workers-ai-system-one.ts:5).
const LABEL: &str = "Cloudflare Workers AI";

fn cloudflare_error_message(errors: &Value) -> String {
    if let Some(list) = errors.as_array() {
        let messages: Vec<String> = list
            .iter()
            .filter_map(|error| {
                let is_record = crate::classifier_shared::is_record(error);
                let message = error.get("message").and_then(Value::as_str);
                match (is_record, message) {
                    (true, Some(message)) => Some(message.to_string()),
                    _ => None,
                }
            })
            .collect();
        if !messages.is_empty() {
            return format!("{LABEL} error: {}", messages.join("; "));
        }
    }
    format!("{LABEL} request failed")
}

/// `transport` (:31-52).
pub static TRANSPORT: SystemOneTransport = SystemOneTransport {
    api: "cloudflare-workers-ai-system-one",
    label: LABEL,
    detect_compat: detect_compat,
    url: transport_url,
    payload: transport_payload,
    output: transport_output,
};

fn detect_compat(model: &ClassifierModel) -> crate::system_one_shared::ResolvedSystemOneCompat {
    let image_input = if model.id.starts_with("@cf/cloudflare/clef") {
        "images"
    } else {
        "assets"
    };
    crate::system_one_shared::ResolvedSystemOneCompat {
        image_input,
        send_image_opt_in_header: false,
    }
}

/// `url` — `new URL("run", `${model.baseUrl.replace(/\/+$/u, "")}/`)`.
fn transport_url(model: &ClassifierModel) -> Result<String, ClassifierError> {
    classifier_url(&model.base_url, "run")
}

/// `payload` — `{ model: model.id, input: request }`.
fn transport_payload(model: &ClassifierModel, request: &SystemOneWireRequest) -> Value {
    let mut obj = Map::new();
    obj.insert("model".to_string(), Value::String(model.id.clone()));
    obj.insert("input".to_string(), request.to_wire_value());
    Value::Object(obj)
}

fn transport_output(body: &Value) -> Result<Value, ClassifierError> {
    let unexpected = || {
        ClassifierError::Plain(format!("{LABEL} returned an unexpected response"))
    };
    if !crate::classifier_shared::is_record(body) {
        return Err(unexpected());
    }
    if matches!(body.get("success"), Some(Value::Bool(false))) {
        return Err(ClassifierError::Plain(cloudflare_error_message(
            body.get("errors").unwrap_or(&Value::Null),
        )));
    }
    let result = body.get("result").unwrap_or(&Value::Null);
    if !crate::classifier_shared::is_record(result) {
        return Err(unexpected());
    }
    if result.as_object().unwrap().contains_key("answers") {
        return Ok(result.clone());
    }
    // result.state !== "Completed" — strict !==.
    let state = result.get("state").unwrap_or(&Value::Null);
    let is_completed = matches!(state, Value::String(s) if s == "Completed");
    if !is_completed {
        return Err(ClassifierError::Plain(format!(
            "{LABEL} run did not complete (state: {})",
            js_value_to_string(state)
        )));
    }
    let nested = result.get("result").unwrap_or(&Value::Null);
    if !crate::classifier_shared::is_record(nested) {
        return Err(unexpected());
    }
    Ok(nested.clone())
}

pub fn classify(
    model: &ClassifierModel,
    context: &Value,
    options: Option<&Value>,
    http: &dyn crate::classifier_shared::ClassifierHttp,
    now: f64,
) -> Value {
    classify_system_one(&TRANSPORT, model, context, options, http, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detect_compat_clef_vs_others() {
        let model = |id: &str| -> ClassifierModel {
            serde_json::from_value(json!({
                "id": id, "name": "M", "type": "classifier",
                "api": "cloudflare-workers-ai-system-one", "provider": "cloudflare",
                "baseUrl": "https://api.cloudflare.com", "input": ["text"],
                "contextWindow": 10,
                "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}
            }))
            .unwrap()
        };
        assert_eq!(detect_compat(&model("@cf/cloudflare/clef")).image_input, "images");
        assert_eq!(detect_compat(&model("typesafe/jev")).image_input, "assets");
    }

    #[test]
    fn output_envelope_two_shapes() {
        let direct = transport_output(&json!({
            "success": true,
            "result": {"model": "clef", "answers": {}, "usage": {}}
        }))
        .unwrap();
        assert!(direct.get("model").is_some());
        // Third-party: state Completed → nested result.
        let nested = transport_output(&json!({
            "success": true,
            "result": {"state": "Completed", "result": {"answers": {}, "usage": {}}}
        }))
        .unwrap();
        assert!(nested.get("answers").is_some());
    }

    #[test]
    fn output_error_envelope() {
        // success === false + errors array.
        let err = transport_output(&json!({
            "success": false,
            "errors": [{"message": "boom"}, {"message": "x"}, 5, {"message": 9}]
        }))
        .unwrap_err();
        assert_eq!(err.message(), "Cloudflare Workers AI error: boom; x");
        let err2 = transport_output(&json!({"success": false})).unwrap_err();
        assert_eq!(err2.message(), "Cloudflare Workers AI request failed");
        let err3 = transport_output(&json!({
            "success": true,
            "result": {"state": 5}
        }))
        .unwrap_err();
        assert_eq!(err3.message(), "Cloudflare Workers AI run did not complete (state: 5)");
        let null_answers = transport_output(&json!({
            "success": true,
            "result": {"answers": null}
        }))
        .unwrap();
        assert!(null_answers.get("answers").is_some());
    }
}
