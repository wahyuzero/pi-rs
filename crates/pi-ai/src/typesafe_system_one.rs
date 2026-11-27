use serde_json::{Map, Value};

use crate::classifier_shared::{classifier_url, ClassifierError};
use crate::jssemantics::js_truthy;
use crate::system_one_shared::{classify_system_one, SystemOneTransport, SystemOneWireRequest};
use crate::types::ClassifierModel;

/// `transport` (typesafe-system-one.ts:15-29).
pub static TRANSPORT: SystemOneTransport = SystemOneTransport {
    api: "typesafe-system-one",
    label: "System One API",
    detect_compat: detect_compat,
    url: transport_url,
    payload: transport_payload,
    output: transport_output,
};

fn detect_compat(model: &ClassifierModel) -> crate::system_one_shared::ResolvedSystemOneCompat {
    let is_openrouter = model.provider == "openrouter" || model.base_url.contains("openrouter.ai");
    if is_openrouter {
        crate::system_one_shared::ResolvedSystemOneCompat {
            image_input: "state-image-urls",
            send_image_opt_in_header: false,
        }
    } else {
        crate::system_one_shared::ResolvedSystemOneCompat {
            image_input: "assets",
            send_image_opt_in_header: true,
        }
    }
}

/// `url` — `new URL("systemone", `${model.baseUrl.replace(/\/+$/u, "")}/`)`.
fn transport_url(model: &ClassifierModel) -> Result<String, ClassifierError> {
    classifier_url(&model.base_url, "systemone")
}

/// `payload` — `{ model: model.id, ...request }`.
fn transport_payload(model: &ClassifierModel, request: &SystemOneWireRequest) -> Value {
    let mut obj = Map::new();
    obj.insert("model".to_string(), Value::String(model.id.clone()));
    if let Value::Object(request_obj) = request.to_wire_value() {
        for (key, value) in request_obj.iter() {
            obj.insert(key.clone(), value.clone());
        }
    }
    Value::Object(obj)
}

fn transport_output(body: &Value) -> Result<Value, ClassifierError> {
    if !crate::classifier_shared::is_record(body) {
        return Err(ClassifierError::Plain(
            "System One API returned an unexpected response".to_string(),
        ));
    }
    Ok(body.clone())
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

#[allow(unused_imports)]
use js_truthy as _js_truthy_reexport;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detect_compat_openrouter_vs_typesafe() {
        let model = |provider: &str, base: &str| -> ClassifierModel {
            serde_json::from_value(json!({
                "id": "m", "name": "M", "type": "classifier",
                "api": "typesafe-system-one", "provider": provider,
                "baseUrl": base, "input": ["text"], "contextWindow": 10,
                "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}
            }))
            .unwrap()
        };
        let via_provider = detect_compat(&model("openrouter", "https://x.dev"));
        assert_eq!(via_provider.image_input, "state-image-urls");
        assert!(!via_provider.send_image_opt_in_header);
        let via_host = detect_compat(&model("p", "https://openrouter.ai/api"));
        assert_eq!(via_host.image_input, "state-image-urls");
        // default → assets + opt-in.
        let default = detect_compat(&model("typesafe", "https://api.typesafe.dev"));
        assert_eq!(default.image_input, "assets");
        assert!(default.send_image_opt_in_header);
    }

    #[test]
    fn transport_url_resolve() {
        let model = serde_json::from_value::<ClassifierModel>(json!({
            "id": "m", "name": "M", "type": "classifier",
            "api": "typesafe-system-one", "provider": "p",
            "baseUrl": "https://api.typesafe.dev/v1", "input": ["text"],
            "contextWindow": 10,
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}
        }))
        .unwrap();
        assert_eq!(transport_url(&model).unwrap(), "https://api.typesafe.dev/v1/systemone");
        let stripped = serde_json::from_value::<ClassifierModel>(json!({
            "id": "m", "name": "M", "type": "classifier",
            "api": "typesafe-system-one", "provider": "p",
            "baseUrl": "https://x.com///", "input": ["text"],
            "contextWindow": 10,
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}
        }))
        .unwrap();
        assert_eq!(transport_url(&stripped).unwrap(), "https://x.com/systemone");
    }

    #[test]
    fn payload_envelope_model_first() {
        let model = serde_json::from_value::<ClassifierModel>(json!({
            "id": "jev", "name": "M", "type": "classifier",
            "api": "typesafe-system-one", "provider": "p",
            "baseUrl": "https://x", "input": ["text"], "contextWindow": 10,
            "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}
        }))
        .unwrap();
        let request = SystemOneWireRequest {
            state: Some(json!({"a": 1})),
            questions: json!({"q1": {"type": "noul"}}),
            assets: None,
            images: None,
        };
        let payload = transport_payload(&model, &request);
        let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "state", "questions"]);
    }
}
