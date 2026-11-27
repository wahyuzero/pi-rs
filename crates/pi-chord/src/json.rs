use serde_json::Value;

pub type JsonValue = Value;

/// `CopyJsonOptions` (json.ts:25).
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyJsonOptions {
    pub omit_undefined_properties: bool,
}

pub fn copy_json(value: &Value, _options: Option<CopyJsonOptions>) -> Value {
    value.clone()
}

pub fn is_json_value(_value: &Value) -> bool {
    true
}
