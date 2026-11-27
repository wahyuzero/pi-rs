use serde_json::{Map, Value};

use pi_ai::jssemantics::{js_json_stringify, js_number_to_string, js_value_to_string};

pub const CODEMODE_INTERNAL_PREFIX: &str = "pi.codemode.";
pub const CLASSIFY_TOOL: &str = "pi.codemode.models.classify";
pub const GENERATE_IMAGES_TOOL: &str = "pi.codemode.models.generateImages";

pub fn model_calls() -> Value {
    let mut m = Map::new();
    m.insert("models.classify".into(), Value::String(CLASSIFY_TOOL.into()));
    m.insert(
        "models.generateImages".into(),
        Value::String(GENERATE_IMAGES_TOOL.into()),
    );
    Value::Object(m)
}

pub const CATALOG_GLOBALS: [&str; 3] = [
    "models.getModelsOfType",
    "models.getAvailableOfType",
    "models.getModelOfType",
];

pub const MAX_CONCURRENT_MODEL_CALLS: f64 = 4.0;

pub const MODELS_DESCRIPTION: &str = "`models` (all functions return promises):
- `models.getModelsOfType(type, provider?)`, `models.getAvailableOfType(type, provider?)` (configured auth only), `models.getModelOfType(type, provider, id)`: the catalog; `type` is \"chat\", \"image\", or \"classifier\".
- `models.classify(model, { state: { ... }, images?: [{ type: \"image\", data, mimeType }], questions: { <id>: { type: \"choice\", instructions, criteria: { <label>: <meaning> } } | { type: \"score\", instructions, criteria: [<lowest level>, ..., <highest level>] } | { type: \"bool\", instructions, criteria: { true: <meaning>, false: <meaning> } } } })` resolves to `{ answers: { <id>: ... }, stopReason, errorMessage?, usage? }`.
- `models.generateImages(model, { input: [{ type: \"text\", text: <prompt> }, ...optional { type: \"image\", data, mimeType }] })` resolves to `{ output: [image blocks], stopReason, errorMessage?, usage? }`; show each image with `image(block)`.
At most 4 classify/generateImages calls run at once; more wait.";

const MODEL_TYPES: [&str; 3] = ["chat", "image", "classifier"];

/// `isRecord(value)` — typeof object && !== null && !Array.isArray.
fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

pub fn describe_value(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Array(items)) => {
            if items.is_empty() {
                "an empty array".to_string()
            } else {
                "an array".to_string()
            }
        }
        Some(Value::Object(map)) => {
            let keys: Vec<&String> = map.keys().collect();
            if keys.is_empty() {
                return "{}".to_string();
            }
            if keys.len() > 6 {
                format!("{{ {}, ... }}", keys[..6].iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", "))
            }
            else {
                format!("{{ {} }}", keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", "))
            }
        }
        Some(Value::String(_)) => "a string".to_string(),
        Some(other) => {
            let type_name = match other {
                Value::Number(_) => "number",
                Value::Bool(_) => "boolean",
                _ => "object",
            };
            format!("a {type_name}")
        }
    }
}

pub fn with_article(word: &str) -> String {
    let article = if word.starts_with('a')
        || word.starts_with('e')
        || word.starts_with('i')
        || word.starts_with('o')
        || word.starts_with('u')
    {
        "an"
    } else {
        "a"
    };
    format!("{article} {word}")
}

pub fn to_model_type(value: Option<&Value>) -> Result<String, String> {
    let name = match value {
        Some(Value::String(s)) if MODEL_TYPES.contains(&s.as_str()) => s.clone(),
        other => {
            let json = match other {
                Some(v) => js_json_stringify(v),
                None => "undefined".to_string(), // JSON.stringify(undefined) = undefined
            };
            return Err(format!(
                "Unknown model type {json}. Use \"chat\", \"image\", or \"classifier\"."
            ));
        }
    };
    Ok(name)
}

pub fn to_provider(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err("provider must be a string".to_string()),
    }
}

pub fn to_model_info(model: &Value) -> Value {
    match model {
        Value::Object(map) => {
            let mut out = map.clone();
            out.shift_remove("headers");
            Value::Object(out)
        }
        _ => Value::Object(Map::new()),
    }
}

#[cfg(test)]
pub struct ScriptedModels {
    pub entries: Vec<Value>,
}

#[cfg(test)]
impl ScriptedModels {
    fn matches(entry: &Value, type_: &str, provider: Option<&str>) -> bool {
        let entry_type = entry.get("type").and_then(Value::as_str) == Some(type_);
        let provider_ok = match provider {
            None => true,
            Some(p) => entry.get("provider").and_then(Value::as_str) == Some(p),
        };
        entry_type && provider_ok
    }

    pub fn get_models_of_type(&self, type_: &str, provider: Option<&str>) -> Vec<Value> {
        self.entries
            .iter()
            .filter(|entry| Self::matches(entry, type_, provider))
            .cloned()
            .collect()
    }

    pub fn get_model_of_type(&self, type_: &str, provider: &str, id: &str) -> Option<Value> {
        self.entries
            .iter()
            .find(|entry| {
                Self::matches(entry, type_, Some(provider))
                    && entry.get("id").and_then(Value::as_str) == Some(id)
            })
            .cloned()
    }
}

#[cfg(test)]
pub fn catalog_call(
    name: &str,
    args: Option<&Value>,
    models: &ScriptedModels,
) -> Result<Option<Value>, String> {
    let list: Vec<Value> = match args {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let type_arg = list.first();
    let provider_arg = list.get(1);
    let id_arg = list.get(2);
    if name == "models.getModelsOfType" {
        let type_ = to_model_type(type_arg)?;
        let provider = to_provider(provider_arg)?;
        return Ok(Some(Value::Array(
            models
                .get_models_of_type(&type_, provider.as_deref())
                .iter()
                .map(to_model_info)
                .collect(),
        )));
    }
    if name == "models.getAvailableOfType" {
        let type_ = to_model_type(type_arg)?;
        let provider = to_provider(provider_arg)?;
        return Ok(Some(Value::Array(
            models
                .get_models_of_type(&type_, provider.as_deref())
                .iter()
                .map(to_model_info)
                .collect(),
        )));
    }
    let provider = match provider_arg {
        Some(Value::String(s)) => s.clone(),
        _ => {
            let list_display = list
                .iter()
                .map(|v| describe_value(Some(v)))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "models.getModelOfType(type, provider, id) expects three strings, got ({list_display}). The provider and the id are separate arguments, for example models.getModelOfType(\"classifier\", \"typesafe\", \"jev-latest\")."
            ));
        }
    };
    let id = match id_arg {
        Some(Value::String(s)) => s.clone(),
        _ => {
            let list_display = list
                .iter()
                .map(|v| describe_value(Some(v)))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "models.getModelOfType(type, provider, id) expects three strings, got ({list_display}). The provider and the id are separate arguments, for example models.getModelOfType(\"classifier\", \"typesafe\", \"jev-latest\")."
            ));
        }
    };
    let type_ = to_model_type(type_arg)?;
    Ok(models
        .get_model_of_type(&type_, &provider, &id)
        .map(|model| to_model_info(&model)))
}

const CLASSIFIER_CONTEXT_SHAPE: &str = "{ state: { ... }, images?: [{ type: \"image\", data: <base64>, mimeType }], questions: { <id>: { type: \"choice\", instructions, criteria: { <label>: <meaning> } } | { type: \"score\", instructions, criteria: [<lowest level>, ..., <highest level>] } | { type: \"bool\", instructions, criteria: { true: <meaning>, false: <meaning> } } } }";

pub fn check_classifier_context(context: Option<&Value>) -> Result<Value, String> {
    let fail = |problem: &str| {
        format!("models.classify() {problem}. Expected context: {CLASSIFIER_CONTEXT_SHAPE}.")
    };
    let Some(context) = context else {
        return Err(fail(&format!(
            "expects a context object as its second argument, got {}",
            describe_value(None)
        )));
    };
    if !is_record(context) {
        return Err(fail(&format!(
            "expects a context object as its second argument, got {}",
            describe_value(Some(context))
        )));
    }
    let state = context.get("state").cloned().unwrap_or(Value::Null);
    if !is_record(&state) {
        return Err(fail(&format!(
            "context.state must be an object, got {}",
            describe_value(Some(&state))
        )));
    }
    let images = context.get("images").cloned();
    if !matches!(images.as_ref(), None) {
        let images = images.expect("just checked None");
        match images {
            Value::Array(items) => {
                for (index, image) in items.iter().enumerate() {
                    let ok = matches!(image, Value::Object(_))
                        && image.get("type").and_then(Value::as_str) == Some("image")
                        && image.get("data").and_then(Value::as_str).is_some()
                        && image.get("mimeType").and_then(Value::as_str).is_some();
                    if !ok {
                        return Err(fail(&format!(
                            "context.images[{}] must be an image block, got {}",
                            js_number_to_string(index as f64),
                            describe_value(Some(image))
                        )));
                    }
                }
            }
            other => {
                return Err(fail(&format!(
                    "context.images must be an array, got {}",
                    describe_value(Some(&other))
                )));
            }
        }
    }
    let questions = context.get("questions").cloned();
    let questions_empty_or_bad = match &questions {
        Some(Value::Object(map)) => map.is_empty(),
        _ => true,
    };
    if questions_empty_or_bad {
        return Err(fail(&format!(
            "context.questions must map question IDs to questions, got {}",
            describe_value(questions.as_ref())
        )));
    }
    let questions = questions.expect("checked above");
    if let Value::Object(map) = &questions {
        for (id, question) in map {
            let at = format!("context.questions.{id}");
            let question_fail = |problem: &str| fail(&format!("{at}{problem}"));
            if !is_record(question) {
                return Err(question_fail(&format!(
                    " must be a question object, got {}",
                    describe_value(Some(question))
                )));
            }
            if !matches!(question.get("instructions"), Some(Value::String(_))) {
                return Err(question_fail(".instructions must be a string"));
            }
            let criteria = question.get("criteria").cloned();
            match question.get("type").and_then(Value::as_str) {
                Some("choice") => {
                    let ok = matches!(criteria, Some(Value::Object(ref m)) if !m.is_empty())
                        && criteria
                            .as_ref()
                            .map(|c| values_all_strings(c))
                            .unwrap_or(false);
                    if !ok {
                        return Err(question_fail(
                            " is a \"choice\" question, so criteria must map each label to its meaning",
                        ));
                    }
                }
                Some("score") => {
                    let ok = matches!(criteria, Some(Value::Array(ref a)) if !a.is_empty())
                        && criteria
                            .as_ref()
                            .map(|c| values_all_strings(c))
                            .unwrap_or(false);
                    if !ok {
                        return Err(question_fail(
                            " is a \"score\" question, so criteria must list the levels as strings, lowest first",
                        ));
                    }
                }
                Some("bool") => {
                    let ok = matches!(criteria, Some(Value::Object(ref m))
                        if m.get("true").and_then(Value::as_str).is_some()
                            && m.get("false").and_then(Value::as_str).is_some());
                    if !ok {
                        return Err(question_fail(
                            " is a \"bool\" question, so criteria must be { true: string, false: string }",
                        ));
                    }
                }
                _ => {
                    let type_json = match question.get("type") {
                        Some(v) => js_json_stringify(v),
                        None => "undefined".to_string(),
                    };
                    return Err(question_fail(&format!(
                        ".type must be \"choice\", \"score\", or \"bool\", got {type_json}"
                    )));
                }
            }
        }
    }
    Ok(context.clone())
}

fn values_all_strings(value: &Value) -> bool {
    match value {
        Value::Array(items) => {
            !items.is_empty() && items.iter().all(|item| matches!(item, Value::String(_)))
        }
        Value::Object(map) => {
            !map.is_empty() && map.values().all(|item| matches!(item, Value::String(_)))
        }
        _ => false,
    }
}

const IMAGES_CONTEXT_SHAPE: &str = "{ input: [{ type: \"text\", text: <prompt> }, ...optional { type: \"image\", data: <base64>, mimeType } references] }";

pub fn check_images_context(context: Option<&Value>) -> Result<Value, String> {
    let fail = |problem: &str| {
        format!("models.generateImages() {problem}. Expected context: {IMAGES_CONTEXT_SHAPE}.")
    };
    let Some(context) = context else {
        return Err(fail(&format!(
            "expects a context object as its second argument, got {}",
            describe_value(None)
        )));
    };
    if !is_record(context) {
        return Err(fail(&format!(
            "expects a context object as its second argument, got {}",
            describe_value(Some(context))
        )));
    }
    let input = context.get("input").cloned();
    let bad_input = match &input {
        Some(Value::Array(items)) if !items.is_empty() => None,
        other => Some(describe_value(other.as_ref())),
    };
    if let Some(got) = bad_input {
        return Err(fail(&format!(
            "context.input must be a non-empty array of blocks, got {got}"
        )));
    }
    let items = input.expect("checked above");
    if let Value::Array(items) = &items {
        for (index, block) in items.iter().enumerate() {
            let ok_text = matches!(block, Value::Object(_))
                && block.get("type").and_then(Value::as_str) == Some("text")
                && block.get("text").and_then(Value::as_str).is_some();
            let ok_image = matches!(block, Value::Object(_))
                && block.get("type").and_then(Value::as_str) == Some("image")
                && block.get("data").and_then(Value::as_str).is_some()
                && block.get("mimeType").and_then(Value::as_str).is_some();
            if !ok_text && !ok_image {
                return Err(fail(&format!(
                    "context.input[{}] must be a text or image block, got {}",
                    js_number_to_string(index as f64),
                    describe_value(Some(block))
                )));
            }
        }
    }
    Ok(context.clone())
}

#[cfg(test)]
pub fn resolve_model(
    name: &str,
    type_: &str,
    model: Option<&Value>,
    models: &ScriptedModels,
) -> Result<Value, String> {
    let list_hint =
        format!("List the {type_} models you can use with models.getAvailableOfType(\"{type_}\").");
    let bad = match model {
        Some(m @ Value::Object(_)) => {
            m.get("provider").and_then(Value::as_str).is_none()
                || m.get("id").and_then(Value::as_str).is_none()
        }
        _ => true,
    };
    if bad {
        let undefined_hint = match model {
            None | Some(Value::Null) => {
                " models.getModelOfType() returns undefined for an unknown provider or id."
            }
            _ => "",
        };
        let got = describe_value(model);
        return Err(format!(
            "{name}() expects {} model as its first argument, got {got}.{undefined_hint} {list_hint}",
            with_article(type_)
        ));
    }
    let model = model.expect("checked above");
    let provider = model.get("provider").and_then(Value::as_str).expect("checked");
    let id = model.get("id").and_then(Value::as_str).expect("checked");
    if let Some(resolved) = models.get_model_of_type(type_, provider, id) {
        return Ok(resolved);
    }
    let actual_type = MODEL_TYPES.iter().find(|other| {
        **other != type_ && models.get_model_of_type(other, provider, id).is_some()
    });
    match actual_type {
        Some(actual) => Err(format!(
            "\"{provider}/{id}\" is {} model, not {} model. {list_hint}",
            with_article(actual),
            with_article(type_)
        )),
        None => Err(format!(
            "Unknown {type_} model \"{provider}/{id}\". {list_hint}"
        )),
    }
}

pub fn model_result(
    label: &str,
    result: &Value,
    value: Option<&Value>,
) -> Result<Value, String> {
    let Some(value) = value else {
        return Err("JSON Parse error: Unexpected identifier \"undefined\"".to_string());
    };
    let ok = result.get("stopReason").and_then(Value::as_str) == Some("stop");
    let stop_reason = match result.get("stopReason") {
        Some(v) => js_value_to_string(v),
        None => "undefined".to_string(),
    };
    let error_message = match result.get("errorMessage") {
        Some(v) if !v.is_null() => js_value_to_string(v),
        _ => String::new(), // `?? ""` — nullish fallback
    };
    let text = if ok {
        format!("{label} done")
    } else {
        format!("{label} {stop_reason}: {error_message}")
    };
    let mut out = Map::new();
    let output = vec![serde_json::json!({"type": "text", "text": text})];
    out.insert("output".into(), Value::Array(output));
    out.insert("structuredOutput".into(), value.clone());
    if !ok {
        out.insert("isError".into(), Value::Bool(true));
    }
    if let Some(usage) = result.get("usage") {
        out.insert("usage".into(), usage.clone());
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn describe_value_variants() {
        assert_eq!(describe_value(None), "undefined");
        assert_eq!(describe_value(Some(&Value::Null)), "null");
        assert_eq!(describe_value(Some(&json!([]))), "an empty array");
        assert_eq!(describe_value(Some(&json!([1]))), "an array");
        assert_eq!(describe_value(Some(&json!({}))), "{}");
        assert_eq!(describe_value(Some(&json!({"prompt":1}))), "{ prompt }");
        let six = json!({"a":1,"b":2,"c":3,"d":4,"e":5,"f":6});
        assert_eq!(describe_value(Some(&six)), "{ a, b, c, d, e, f }");
        let seven = json!({"a":1,"b":2,"c":3,"d":4,"e":5,"f":6,"g":7});
        assert_eq!(describe_value(Some(&seven)), "{ a, b, c, d, e, f, ... }");
        assert_eq!(describe_value(Some(&json!("hi"))), "a string");
        assert_eq!(describe_value(Some(&json!(5))), "a number");
        assert_eq!(describe_value(Some(&json!(true))), "a boolean");
    }

    #[test]
    fn with_article_vowel() {
        assert_eq!(with_article("image"), "an image");
        assert_eq!(with_article("classifier"), "a classifier");
        assert_eq!(with_article("chat"), "a chat");
    }

    #[test]
    fn to_model_info_drop_headers() {
        let model = json!({"provider":"p","id":"m","headers":{"Authorization":"x"}});
        let info = to_model_info(&model);
        assert!(info.get("headers").is_none());
        assert_eq!(info["provider"], "p");
    }

    #[test]
    fn model_result_stop_vs_other() {
        let r = json!({"stopReason":"stop"});
        let out = model_result("classify p/m", &r, Some(&json!({"answers":{}}))).unwrap();
        assert_eq!(out["output"][0]["text"], "classify p/m done");
        assert!(out.get("isError").is_none());
        let r2 = json!({"stopReason":"length","errorMessage":"cut"});
        let out2 = model_result("classify p/m", &r2, Some(&json!({}))).unwrap();
        assert_eq!(out2["output"][0]["text"], "classify p/m length: cut");
        assert_eq!(out2["isError"], true);
    }
}
