use serde_json::{Map, Value};

use crate::classifier_shared::{
    classifier_url, is_record, post_classifier_request, ClassifierError, ClassifierHttp,
};
use crate::jssemantics::{js_truthy, js_value_to_string};
use crate::types::{AnyModel, ClassifierModel};

/// `LABEL` (openai-decisions.ts:30).
const LABEL: &str = "OpenAI Decisions";

const MAX_IMAGES: f64 = 128.0;

/// `NO_RETRY_STATUSES` (openai-decisions.ts:151).
fn no_retry_statuses() -> Vec<Value> {
    vec![Value::Number(serde_json::Number::from(504i64))]
}

/// `predicateInstructions` (openai-decisions.ts:43-49).
fn predicate_instructions(question: &Value) -> String {
    let criteria = question.get("criteria").cloned().unwrap_or(Value::Null);
    let true_meaning = criteria.get("true").filter(|v| js_truthy(v));
    let false_meaning = criteria.get("false").filter(|v| js_truthy(v));
    let mut meanings: Vec<String> = Vec::new();
    if let Some(true_value) = true_meaning {
        meanings.push(format!("True means: {}", js_value_to_string(true_value)));
    }
    if let Some(false_value) = false_meaning {
        meanings.push(format!("False means: {}", js_value_to_string(false_value)));
    }
    let instructions = question.get("instructions").cloned().unwrap_or(Value::Null);
    if !meanings.is_empty() {
        return format!(
            "{}\n\n{}",
            js_value_to_string(&instructions),
            meanings.join("\n")
        );
    }
    js_value_to_string(&instructions)
}

fn wire_question(name: &str, question: &Value) -> Value {
    let question_type = question.get("type").and_then(Value::as_str);
    let wire_type = match question_type {
        Some("choice") => "choice",
        Some("score") => "score",
        _ => "predicate",
    };
    let mut entry = Map::new();
    entry.insert("type".to_string(), Value::String(wire_type.to_string()));
    entry.insert("name".to_string(), Value::String(name.to_string()));
    entry.insert(
        "instructions".to_string(),
        Value::String(js_value_to_string(&question.get("instructions").cloned().unwrap_or(Value::Null))),
    );
    match question_type {
        Some("choice") => {
            let mut choices = Vec::new();
            if let Some(criteria) = question.get("criteria").and_then(Value::as_object) {
                for (value, description) in criteria.iter() {
                    let mut choice = Map::new();
                    choice.insert("value".to_string(), Value::String(value.clone()));
                    if js_truthy(description) {
                        choice.insert("description".to_string(), description.clone());
                    }
                    choices.push(Value::Object(choice));
                }
            }
            entry.insert("choices".to_string(), Value::Array(choices));
        }
        Some("score") => {
            let mut levels = Vec::new();
            if let Some(criteria) = question.get("criteria").and_then(Value::as_array) {
                for label in criteria.iter() {
                    let mut level = Map::new();
                    level.insert("label".to_string(), label.clone());
                    levels.push(Value::Object(level));
                }
            }
            entry.insert("levels".to_string(), Value::Array(levels));
        }
        _ => {
            entry.insert(
                "instructions".to_string(),
                Value::String(predicate_instructions(question)),
            );
        }
    }
    Value::Object(entry)
}

fn wire_input(context: &Value) -> Result<Value, ClassifierError> {
    let state = crate::utf16_json::js_json_stringify_utf16(context.get("state").unwrap_or(&Value::Null));
    let images = match context.get("images") {
        None | Some(Value::Null) => Value::Array(Vec::new()),
        Some(value) => value.clone(),
    };
    let images_arr = images.as_array().cloned().unwrap_or_default();
    if images_arr.is_empty() {
        return Ok(Value::String(state));
    }
    if (images_arr.len() as f64) > MAX_IMAGES {
        return Err(ClassifierError::Plain(format!(
            "{LABEL} accepts at most {} images, got {}",
            js_number_string(MAX_IMAGES),
            images_arr.len()
        )));
    }
    let mut content = vec![serde_json::json!({"type": "input_text", "text": state})];
    for image in &images_arr {
        let mime = image.get("mimeType").unwrap_or(&Value::Null);
        let data = image.get("data").unwrap_or(&Value::Null);
        content.push(serde_json::json!({
            "type": "input_image",
            "image_url": format!(
                "data:{};base64,{}",
                js_value_to_string(mime),
                js_value_to_string(data)
            ),
        }));
    }
    Ok(Value::Array(vec![serde_json::json!({"role": "user", "content": content})]))
}

fn js_number_string(n: f64) -> String {
    crate::jssemantics::js_number_to_string(n)
}

fn choice_probabilities(value: &Value, id: &str) -> Result<Value, ClassifierError> {
    let Some(list) = value.as_array() else {
        return Err(ClassifierError::Plain(format!(
            "{LABEL} returned invalid probabilities for {id}"
        )));
    };
    let mut out = Map::new();
    for entry in list.iter() {
        let entry_value = entry.get("value");
        if !is_record(entry) || !entry_value.map(Value::is_string).unwrap_or(false) {
            return Err(ClassifierError::Plain(format!(
                "{LABEL} returned invalid probabilities for {id}"
            )));
        }
        let key = entry_value.unwrap().as_str().unwrap().to_string();
        let probability = crate::classifier_shared::required_number(
            LABEL,
            entry.get("probability").unwrap_or(&Value::Null),
            &format!("probability for {id}.{key}"),
        )
        .map_err(ClassifierError::Plain)?;
        out.insert(
            key,
            serde_json::Number::from_f64(probability).map(Value::Number).unwrap_or(Value::Null),
        );
    }
    Ok(Value::Object(out))
}

fn parse_answer(id: &str, question: &Value, answer: &Value) -> Result<Value, ClassifierError> {
    let answer_type = answer.get("type").and_then(Value::as_str);
    if answer_type == Some("refusal") {
        return Err(ClassifierError::Plain(format!("{LABEL} refused to answer {id}")));
    }
    let question_type = question.get("type").and_then(Value::as_str);
    match question_type {
        Some("choice") => {
            let ok = answer_type == Some("choice") && answer.get("choice").map(Value::is_string).unwrap_or(false);
            if !ok {
                return Err(ClassifierError::Plain(format!(
                    "{LABEL} did not return a choice answer for {id}"
                )));
            }
            let mut entry = Map::new();
            entry.insert("type".to_string(), Value::String("choice".to_string()));
            entry.insert("choice".to_string(), answer.get("choice").unwrap().clone());
            entry.insert(
                "probabilities".to_string(),
                choice_probabilities(answer.get("probabilities").unwrap_or(&Value::Null), id)?,
            );
            let confidence = crate::classifier_shared::required_number(
                LABEL,
                answer.get("confidence").unwrap_or(&Value::Null),
                &format!("confidence for {id}"),
            )
            .map_err(ClassifierError::Plain)?;
            entry.insert(
                "confidence".to_string(),
                serde_json::Number::from_f64(confidence).map(Value::Number).unwrap_or(Value::Null),
            );
            Ok(Value::Object(entry))
        }
        Some("score") => {
            if answer_type != Some("score") {
                return Err(ClassifierError::Plain(format!(
                    "{LABEL} did not return a score answer for {id}"
                )));
            }
            let score = crate::classifier_shared::required_number(
                LABEL,
                answer.get("score").unwrap_or(&Value::Null),
                &format!("score for {id}"),
            )
            .map_err(ClassifierError::Plain)?;
            let confidence = crate::classifier_shared::required_number(
                LABEL,
                answer.get("confidence").unwrap_or(&Value::Null),
                &format!("confidence for {id}"),
            )
            .map_err(ClassifierError::Plain)?;
            let mut entry = Map::new();
            entry.insert("type".to_string(), Value::String("score".to_string()));
            entry.insert(
                "score".to_string(),
                serde_json::Number::from_f64(score).map(Value::Number).unwrap_or(Value::Null),
            );
            entry.insert(
                "confidence".to_string(),
                serde_json::Number::from_f64(confidence).map(Value::Number).unwrap_or(Value::Null),
            );
            Ok(Value::Object(entry))
        }
        _ => {
            if answer_type != Some("predicate") {
                return Err(ClassifierError::Plain(format!(
                    "{LABEL} did not return a predicate answer for {id}"
                )));
            }
            let probability = crate::classifier_shared::required_number(
                LABEL,
                answer.get("probability").unwrap_or(&Value::Null),
                &format!("probability for {id}"),
            )
            .map_err(ClassifierError::Plain)?;
            let mut entry = Map::new();
            entry.insert("type".to_string(), Value::String("bool".to_string()));
            entry.insert(
                "probability".to_string(),
                serde_json::Number::from_f64(probability).map(Value::Number).unwrap_or(Value::Null),
            );
            Ok(Value::Object(entry))
        }
    }
}

fn parse_answers(
    value: &Value,
    questions: &Map<String, Value>,
) -> Result<Value, ClassifierError> {
    let Some(list) = value.as_array() else {
        return Err(ClassifierError::Plain(format!(
            "{LABEL} returned an unexpected response"
        )));
    };
    let mut by_name: Map<String, Value> = Map::new();
    for answer in list.iter() {
        if let Some(name) = answer.get("name").and_then(Value::as_str) {
            if is_record(answer) {
                if let Some(existing) = by_name.get_mut(name) {
                    *existing = answer.clone();
                } else {
                    by_name.insert(name.to_string(), answer.clone());
                }
            }
        }
    }
    let mut answers = Map::new();
    for (id, question) in questions.iter() {
        let Some(answer) = by_name.get(id) else {
            return Err(ClassifierError::Plain(format!(
                "{LABEL} did not return an answer for {id}"
            )));
        };
        answers.insert(id.clone(), parse_answer(id, question, answer)?);
    }
    Ok(Value::Object(answers))
}

fn error_message(error: &ClassifierError) -> String {
    if error.status_is(504.0) {
        return format!(
            "{LABEL} error (504): the request timed out at the gateway. Very large inputs (above roughly 600K tokens) currently exceed its time limit."
        );
    }
    let normalized = crate::error_body::normalize_provider_error(&error.to_sdk_error());
    crate::error_body::format_provider_error(&normalized, Some(&format!("{LABEL} error")))
}

pub fn classify(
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
    output.insert("timestamp".to_string(), crate::error_body::js_num_to_value(now));

    let mut run = || -> Result<(), ClassifierError> {
        if model.api != "openai-decisions" {
            return Err(ClassifierError::Plain(format!(
                "Unsupported classifier API: {}",
                model.api
            )));
        }
        let url = classifier_url(&model.base_url, "decisions")?;
        let mut questions_obj = Map::new();
        if let Some(questions) = context.get("questions").and_then(Value::as_object) {
            for (id, question) in questions.iter() {
                questions_obj.insert(id.clone(), wire_question(id, question));
            }
        }
        let payload = serde_json::json!({
            "model": model.id,
            "input": wire_input(context)?,
            "questions": Value::Array(questions_obj.values().cloned().collect()),
        });
        let body = post_classifier_request(
            LABEL,
            &url,
            model,
            &payload,
            options,
            Some(&no_retry_statuses()),
            http,
        )?;
        if !is_record(&body) {
            return Err(ClassifierError::Plain(format!(
                "{LABEL} returned an unexpected response"
            )));
        }
        let usage = crate::classifier_shared::parse_classifier_usage(
            body.get("usage").unwrap_or(&Value::Null),
            &AnyModel::Classifier(Box::new(model.clone())),
        );
        if let Some(usage) = usage {
            output.insert(
                "usage".to_string(),
                serde_json::to_value(&usage).unwrap_or(Value::Null),
            );
        }
        let questions_raw = context.get("questions").cloned().unwrap_or(Value::Null);
        let questions_map = questions_raw.as_object().cloned().unwrap_or_default();
        let answers = parse_answers(body.get("answers").unwrap_or(&Value::Null), &questions_map)?;
        output.insert("answers".to_string(), answers);
        Ok(())
    };

    match run() {
        Ok(()) => {}
        Err(error) => {
            output.insert("answers".to_string(), Value::Object(Map::new()));
            output.insert("stopReason".to_string(), Value::String("error".to_string()));
            output.insert("errorMessage".to_string(), Value::String(error_message(&error)));
        }
    }
    Value::Object(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn predicate_instructions_meaning() {
        let q = json!({"type": "bool", "instructions": "Is it?", "criteria": {"true": "big", "false": ""}});
        assert_eq!(predicate_instructions(&q), "Is it?\n\nTrue means: big");
        let q2 = json!({"type": "bool", "instructions": "Is it?", "criteria": {}});
        assert_eq!(predicate_instructions(&q2), "Is it?");
    }

    #[test]
    fn wire_question_choices_without_description() {
        let q = json!({"type": "choice", "instructions": "i", "criteria": {"a": "Alpha", "b": ""}});
        let wired = wire_question("q1", &q);
        let choices = wired.get("choices").unwrap().as_array().unwrap();
        assert!(choices[0].get("description").is_some());
        assert!(choices[1].get("description").is_none());
        let keys: Vec<&String> = wired.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "name", "instructions", "choices"]);
    }

    #[test]
    fn parse_answers_map_last_wins() {
        let questions = serde_json::from_value::<Map<String, Value>>(json!({
            "q1": {"type": "bool", "instructions": "i", "criteria": {"true": "t", "false": "f"}}
        }))
        .unwrap();
        let value = json!([
            {"name": "q1", "type": "predicate", "probability": 0.1},
            {"name": "q1", "type": "predicate", "probability": 0.9}
        ]);
        let answers = parse_answers(&value, &questions).unwrap();
        // Last-wins: 0.9.
        assert_eq!(answers["q1"]["probability"], 0.9);
    }

    #[test]
    fn parse_answer_refusal_first() {
        let questions = serde_json::from_value::<Map<String, Value>>(json!({
            "q1": {"type": "bool", "instructions": "i", "criteria": {}}
        }))
        .unwrap();
        let value = json!([{"name": "q1", "type": "refusal"}]);
        let err = parse_answers(&value, &questions).unwrap_err();
        assert_eq!(err.message(), "OpenAI Decisions refused to answer q1");
    }

    #[test]
    fn error_message_504_special() {
        let error = ClassifierError::Http {
            message: "OpenAI Decisions returned 504".to_string(),
            status: Some(504.0),
            headers: None,
            body: "gateway".to_string(),
        };
        assert!(error_message(&error).starts_with("OpenAI Decisions error (504):"));
        let other = ClassifierError::Http {
            message: "OpenAI Decisions returned 500".to_string(),
            status: Some(500.0),
            headers: None,
            body: "boom".to_string(),
        };
        assert_eq!(
            error_message(&other),
            "OpenAI Decisions error (500): boom"
        );
    }
}
