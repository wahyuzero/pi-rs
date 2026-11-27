use serde_json::Value;

pub const CLOUDFLARE_GATEWAY_BINDING_AUTH_SENTINEL: &str = "cloudflare-gateway-binding";

#[derive(Debug)]
pub struct AiBindingFetch;

pub trait AiBindingSource {
    fn has_fetch_fn(&self) -> bool;
}

impl AiBindingSource for Value {
    fn has_fetch_fn(&self) -> bool {
        match self.get("fetch") {
            None => false,
            Some(value) => js_typeof(value) == "function",
        }
    }
}

pub fn create_ai_binding_fetch(binding: &Value) -> Result<AiBindingFetch, String> {
    create_ai_binding_fetch_from(binding)
}

pub fn create_ai_binding_fetch_from(binding: &(impl AiBindingSource + ?Sized)) -> Result<AiBindingFetch, String> {
    if !binding.has_fetch_fn() {
        return Err("createAiBindingFetch: the AI binding does not expose fetch()".to_string());
    }
    Ok(AiBindingFetch)
}

pub(crate) fn js_typeof(value: &Value) -> &'static str {
    match value {
        Value::Null => "object",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Object(_) | Value::Array(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct MockFetch;

    impl AiBindingSource for MockFetch {
        fn has_fetch_fn(&self) -> bool {
            true
        }
    }

    #[test]
    fn guard_fetch_absent() {
        assert_eq!(
            create_ai_binding_fetch(&json!({"aiGatewayLogId": null})).unwrap_err(),
            "createAiBindingFetch: the AI binding does not expose fetch()"
        );
    }

    #[test]
    fn guard_fetch_non_function() {
        for value in [json!(5), json!([]), json!("s"), json!(null), json!({})] {
            assert!(create_ai_binding_fetch(&json!({ "fetch": value })).is_err());
        }
    }

    #[test]
    fn binding_primitive_non_null() {
        assert!(create_ai_binding_fetch(&json!(5)).is_err());
        assert!(create_ai_binding_fetch(&json!("str")).is_err());
        assert!(create_ai_binding_fetch(&json!([1, 2])).is_err());
    }

    #[test]
    fn mock_fetch_and_sentinel() {
        assert!(create_ai_binding_fetch_from(&MockFetch).is_ok());
        assert!(create_ai_binding_fetch(&json!({"aiGatewayLogId": "log-1"})).is_err());
        assert_eq!(CLOUDFLARE_GATEWAY_BINDING_AUTH_SENTINEL, "cloudflare-gateway-binding");
    }

    #[test]
    fn js_typeof_value_json() {
        assert_eq!(js_typeof(&json!(null)), "object");
        assert_eq!(js_typeof(&json!(true)), "boolean");
        assert_eq!(js_typeof(&json!(1)), "number");
        assert_eq!(js_typeof(&json!("x")), "string");
        assert_eq!(js_typeof(&json!({})), "object");
        assert_eq!(js_typeof(&json!([])), "object");
    }
}
