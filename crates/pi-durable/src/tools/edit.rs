use serde_json::{json, Map, Value};

use pi_chord::types::Ctx;

use crate::env::{ExecutionEnv, FileError};
use crate::tools::edit_diff::{
    apply_edits_to_normalized_content, detect_line_ending, generate_diff_string,
    generate_unified_patch, restore_line_endings, strip_bom,
};
use crate::tools::path_utils::resolve_tool_path;

/// `isSingleEditInput` (edit.ts:39-43).
fn is_single_edit_input(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            map.get("oldText").map(Value::is_string).unwrap_or(false)
                && map.get("newText").map(Value::is_string).unwrap_or(false)
        }
        _ => false,
    }
}

pub fn prepare_edit_arguments(input: &Value) -> Value {
    let source = match input {
        Value::Object(map) => map.clone(),
        _ => return input.clone(),
    };
    let mut args = source;
    match args.get("edits") {
        Some(Value::String(text)) => {
            let parsed = pi_codemode::jscompat::js_json_parse(text);
            match parsed {
                Ok(value) => {
                    let value = fold_integral_numbers(value);
                    if let Value::Array(items) = value {
                        args.insert("edits".into(), Value::Array(items));
                    } else if is_single_edit_input(&value) {
                        args.insert("edits".into(), json!([value]));
                    }
                }
                _ => {}
            }
        }
        Some(value) if is_single_edit_input(value) => {
            let value = value.clone();
            args.insert("edits".into(), json!([value]));
        }
        _ => {}
    }
    // Legacy: `typeof legacy.oldText === "string" && typeof legacy.newText === "string"`.
    let legacy_old = args.get("oldText").map(Value::is_string).unwrap_or(false);
    let legacy_new = args.get("newText").map(Value::is_string).unwrap_or(false);
    if legacy_old && legacy_new {
        let old_text = args.get("oldText").cloned().unwrap_or(Value::Null);
        let new_text = args.get("newText").cloned().unwrap_or(Value::Null);
        let mut edits: Vec<Value> = match args.get("edits") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        edits.push(json!({"oldText": old_text, "newText": new_text}));
        let mut rest = Map::new();
        let mut edits_assigned = false;
        for (key, value) in args.iter() {
            if key == "oldText" || key == "newText" {
                continue;
            }
            if key == "edits" {
                rest.insert(key.clone(), Value::Array(edits.clone()));
                edits_assigned = true;
            } else {
                rest.insert(key.clone(), value.clone());
            }
        }
        if !edits_assigned {
            rest.insert("edits".into(), Value::Array(edits));
        }
        return Value::Object(rest);
    }
    Value::Object(args)
}

fn validate_edit_input(args: &Value) -> Result<(Option<&Value>, &Vec<Value>), String> {
    let edits = args.get("edits");
    let empty_or_not_array = match edits {
        Some(Value::Array(items)) => items.is_empty(),
        _ => true,
    };
    if empty_or_not_array {
        return Err("Edit tool input is invalid. edits must contain at least one replacement.".to_string());
    }
    let items = match edits {
        Some(Value::Array(items)) => items,
        _ => unreachable!("checked above"),
    };
    Ok((args.get("path"), items))
}

fn file_error_code_wire(code: &crate::env::FileErrorCode) -> &'static str {
    match code {
        crate::env::FileErrorCode::Aborted => "aborted",
        crate::env::FileErrorCode::NotFound => "not_found",
        crate::env::FileErrorCode::PermissionDenied => "permission_denied",
        crate::env::FileErrorCode::NotDirectory => "not_directory",
        crate::env::FileErrorCode::IsDirectory => "is_directory",
        crate::env::FileErrorCode::Invalid => "invalid",
        crate::env::FileErrorCode::NotSupported => "not_supported",
        crate::env::FileErrorCode::Unknown => "unknown",
    }
}

/// `editAccessError` (edit.ts:86-88): `` `Could not edit file: ${path}.
/// Error code: ${error.code}.` ``.
fn edit_access_error(path: &str, error: &FileError) -> String {
    format!("Could not edit file: {path}. Error code: {}.", file_error_code_wire(&error.code))
}

fn normalize_to_lf_field(value: Option<&Value>) -> Result<(), String> {
    match value {
        None => Err("undefined is not an object (evaluating 'text.replace')".to_string()),
        Some(Value::String(_)) => Ok(()),
        Some(Value::Null) => Err("null is not an object (evaluating 'text.replace')".to_string()),
        Some(_) => Err(
            "text.replace is not a function. (In 'text.replace(/\\r\\n/g, `\n`)', 'text.replace' is undefined)"
                .to_string(),
        ),
    }
}

fn parse_edits(items: &[Value]) -> Result<Vec<(String, String)>, String> {
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        let map = match item {
            Value::Object(map) => map,
            Value::Null => {
                return Err("null is not an object (evaluating 'edit.oldText')".to_string())
            }
            _ => {
                return Err("undefined is not an object (evaluating 'text.replace')".to_string());
            }
        };
        normalize_to_lf_field(map.get("oldText"))?;
        normalize_to_lf_field(map.get("newText"))?;
        parsed.push((
            map.get("oldText").and_then(Value::as_str).unwrap_or_default().to_string(),
            map.get("newText").and_then(Value::as_str).unwrap_or_default().to_string(),
        ));
    }
    Ok(parsed)
}

fn fold_integral_numbers(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter().map(|(key, item)| (key, fold_integral_numbers(item))).collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(fold_integral_numbers).collect()),
        Value::Number(number) => match number.as_f64() {
            Some(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_991e15 => json!(f as i64),
            _ => Value::Number(number),
        },
        other => other,
    }
}

fn wire_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_991e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

pub fn edit_execute(
    env: Option<&mut dyn ExecutionEnv>,
    args: &Value,
    abort_aborted: bool,
    context: &Ctx,
) -> Result<Value, String> {
    let (path, edit_items) = validate_edit_input(args)?;
    let env: &mut dyn ExecutionEnv = match env {
        Some(env) => env,
        None => return Err("No execution environment is configured".to_string()),
    };
    let path_string = match path {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => return Err("null is not an object (evaluating 'path.replace')".to_string()),
        None => return Err("undefined is not an object (evaluating 'path.replace')".to_string()),
        Some(_) => {
            return Err(
                "path.replace is not a function. (In 'path.replace(UNICODE_SPACES, \" \")', 'path.replace' is undefined)"
                    .to_string(),
            )
        }
    };
    let absolute_path = match resolve_tool_path(env, &path_string, context) {
        Ok(value) => value,
        Err(error) => return Err(error.to_string()),
    };
    let edits_length = edit_items.len();
    let mutation_key = crate::tools::file_mutation_queue::mutation_key(env, &absolute_path, context)?;
    let _ = mutation_key;
    let mut body = || -> Result<Value, String> {
        if abort_aborted {
            return Err("Operation aborted".to_string());
        }
        let info = match env.file_info(&absolute_path, context) {
            Ok(value) => value,
            Err(error) => return Err(edit_access_error(&path_string, &error)),
        };
        if info.kind != crate::env::FileKind::File && info.kind != crate::env::FileKind::Symlink {
            return Err(format!("Could not edit file: {path_string}. Path is not a file."));
        }
        let read_result = match env.read_text_file(&absolute_path, context) {
            Ok(value) => value,
            Err(error) => return Err(edit_access_error(&path_string, &error)),
        };
        if abort_aborted {
            return Err("Operation aborted".to_string());
        }
        let (bom, content) = strip_bom(&read_result);
        let original_ending = detect_line_ending(&content);
        let normalized_content = crate::tools::edit_diff::normalize_to_lf(&content);
        let parsed = parse_edits(edit_items)?;
        let edits: Vec<crate::tools::edit_diff::Edit> = parsed
            .iter()
            .map(|(old_text, new_text)| crate::tools::edit_diff::Edit {
                old_text: old_text.clone(),
                new_text: new_text.clone(),
            })
            .collect();
        let applied = apply_edits_to_normalized_content(&normalized_content, &edits, &path_string)?;
        if abort_aborted {
            return Err("Operation aborted".to_string());
        }
        let final_content = format!("{}{}", bom, restore_line_endings(&applied.new_content, original_ending));
        match env.write_file(&absolute_path, crate::env::FileContent::Text(&final_content), context) {
            Ok(()) => {}
            Err(error) => return Err(edit_access_error(&path_string, &error)),
        }
        if abort_aborted {
            return Err("Operation aborted".to_string());
        }
        let (diff, first_changed_line) = generate_diff_string(&applied.base_content, &applied.new_content, 4.0);
        let patch = generate_unified_patch(&path_string, &applied.base_content, &applied.new_content, 4.0);
        let mut details = Map::new();
        details.insert("diff".into(), json!(diff));
        details.insert("patch".into(), json!(patch));
        if let Some(first_changed_line) = first_changed_line {
            details.insert("firstChangedLine".into(), wire_number(first_changed_line));
        }
        let mut result = Map::new();
        result.insert(
            "output".into(),
            json!([{"type": "text", "text": format!("Successfully replaced {edits_length} block(s) in {path_string}.")}]),
        );
        result.insert("details".into(), Value::Object(details));
        Ok(Value::Object(result))
    };
    body()
}

pub fn edit_schema_value() -> Value {
    json!({
        "type": "object",
        "required": ["path", "edits"],
        "properties": {
            "path": {"type": "string", "description": "Path to the file to edit (relative or absolute)"},
            "edits": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["oldText", "newText"],
                    "properties": {
                        "oldText": {"type": "string", "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."},
                        "newText": {"type": "string", "description": "Replacement text for this targeted edit."},
                    },
                },
                "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
            },
        },
    })
}

/// Deskripsi tool `edit` (edit.ts:93-94).
pub fn edit_description() -> String {
    "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.".to_string()
}

pub fn create_edit_tool() -> Value {
    json!({
        "name": "edit",
        "description": edit_description(),
        "parameters": edit_schema_value(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_edits_string_and_legacy() {
        // string JSON array → parsed
        let out = prepare_edit_arguments(&json!({"path": "a", "edits": "[{\"oldText\":\"a\",\"newText\":\"b\"}]"}));
        assert_eq!(out["edits"][0]["oldText"], "a");
        let out = prepare_edit_arguments(&json!({"path": "a", "edits": "{\"oldText\":\"a\",\"newText\":\"b\"}"}));
        assert!(out["edits"].is_array());
        let out = prepare_edit_arguments(&json!({"path": "a", "edits": "not json"}));
        assert_eq!(out["edits"], "not json");
        // legacy oldText/newText string → push + key drop
        let out = prepare_edit_arguments(&json!({"path": "a", "oldText": "x", "newText": "y"}));
        assert!(out.get("oldText").is_none());
        assert_eq!(out["edits"][0]["newText"], "y");
        let out = prepare_edit_arguments(&json!({"path": "a", "edits": [{"oldText": "a", "newText": "b"}], "oldText": "x", "newText": "y"}));
        assert_eq!(out["edits"].as_array().unwrap().len(), 2);
        let out = prepare_edit_arguments(&json!({"edits": "[1,2]"}));
        assert_eq!(out["edits"][0], json!(1));
        assert_eq!(prepare_edit_arguments(&json!(42)), json!(42));
        assert_eq!(prepare_edit_arguments(&json!([1])), json!([1]));
    }

    #[test]
    fn parse_edits_error_message_by_class() {
        let err = parse_edits(&[json!(null)]).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'edit.oldText')");
        let err = parse_edits(&[json!(42)]).unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'text.replace')");
        let err = parse_edits(&[json!({})]).unwrap_err();
        assert_eq!(err, "undefined is not an object (evaluating 'text.replace')");
        // oldText null
        let err = parse_edits(&[json!({"oldText": null})]).unwrap_err();
        assert_eq!(err, "null is not an object (evaluating 'text.replace')");
        let err = parse_edits(&[json!({"oldText": 42})]).unwrap_err();
        assert_eq!(err, "text.replace is not a function. (In 'text.replace(/\\r\\n/g, `\n`)', 'text.replace' is undefined)");
        assert!(parse_edits(&[json!({"oldText": "a", "newText": "b"})]).is_ok());
    }

    #[test]
    fn validate_edit_input_edits_requires_array_non_empty() {
        let err = validate_edit_input(&json!({"path": "a", "edits": []})).unwrap_err();
        assert_eq!(err, "Edit tool input is invalid. edits must contain at least one replacement.");
        let err = validate_edit_input(&json!({"path": "a", "edits": "x"})).unwrap_err();
        assert_eq!(err, "Edit tool input is invalid. edits must contain at least one replacement.");
        assert!(validate_edit_input(&json!({"path": "a", "edits": [{"oldText": "a", "newText": "b"}]})).is_ok());
    }

    #[test]
    fn fold_integral_keep_float_decimal() {
        assert_eq!(fold_integral_numbers(json!(1.0)), json!(1));
        assert_eq!(fold_integral_numbers(json!(1.5)), json!(1.5));
        assert_eq!(fold_integral_numbers(json!({"a": [2.0, {"b": 3.5}]})), json!({"a": [2, {"b": 3.5}]}));
    }
}
