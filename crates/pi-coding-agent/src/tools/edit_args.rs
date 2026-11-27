use serde_json::{json, Map, Value};

pub fn is_single_edit_input(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get("oldText").and_then(Value::as_str).is_some()
        && obj.get("newText").and_then(Value::as_str).is_some()
}

pub fn prepare_edit_arguments(input: &Value) -> Value {
    if !input.is_object() {
        return input.clone();
    }
    let mut args = input.as_object().cloned().unwrap_or_default();

    match args.get("edits") {
        Some(Value::String(text)) => {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                if parsed.is_array() {
                    args.insert("edits".to_string(), parsed);
                } else if is_single_edit_input(&parsed) {
                    args.insert("edits".to_string(), json!([parsed]));
                }
            }
        }
        Some(single) if is_single_edit_input(single) => {
            let single = single.clone();
            args.insert("edits".to_string(), json!([single]));
        }
        _ => {}
    }

    let legacy_old = args.get("oldText").and_then(Value::as_str);
    let legacy_new = args.get("newText").and_then(Value::as_str);
    let (Some(old_text), Some(new_text)) = (legacy_old, legacy_new) else {
        return Value::Object(args);
    };
    let mut edits: Vec<Value> = match args.get("edits") {
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    edits.push(json!({"oldText": old_text, "newText": new_text}));
    let mut rest = Map::new();
    for (key, value) in &args {
        if key == "oldText" || key == "newText" {
            continue;
        }
        rest.insert(key.clone(), value.clone());
    }
    rest.insert("edits".to_string(), Value::Array(edits));
    Value::Object(rest)
}

pub fn validate_edit_input(input: &Value) -> Result<Value, String> {
    let edits = input.get("edits");
    let ok = match edits {
        Some(Value::Array(list)) => !list.is_empty(),
        _ => false,
    };
    if !ok {
        return Err(
            "Edit tool input is invalid. edits must contain at least one replacement."
                .to_string(),
        );
    }
    let mut out = Map::new();
    if let Some(path) = input.get("path") {
        out.insert("path".to_string(), path.clone());
    }
    out.insert("edits".to_string(), edits.cloned().unwrap_or(Value::Null));
    Ok(Value::Object(out))
}

pub trait EditOperations {
    fn access(&self, path: &str) -> Result<(), String>;
    fn read_file(&self, path: &str) -> Result<String, String>;
    fn write_file(&self, path: &str, content: &str) -> Result<(), String>;
}

pub struct RealEditOperations;

impl EditOperations for RealEditOperations {
    fn access(&self, path: &str) -> Result<(), String> {
        if std::path::Path::new(path).exists() {
            Ok(())
        } else {
            Err("ENOENT".to_string())
        }
    }
    fn read_file(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    }
    fn write_file(&self, path: &str, content: &str) -> Result<(), String> {
        std::fs::write(path, content).map_err(|e| e.to_string())
    }
}

pub fn execute_edit_operation<O: EditOperations>(
    input: &Value,
    cwd: &str,
    ops: &O,
    signal_aborted: bool,
) -> Result<Value, String> {
    if signal_aborted {
        return Err("Operation aborted".to_string());
    }
    let validated = validate_edit_input(input)?;
    let path = validated
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing path in edit input".to_string())?;
    let absolute_path = crate::tools::path_utils::resolve_to_cwd(path, cwd)?;

    crate::tools::file_mutation_queue::with_file_mutation_queue(&absolute_path, || {
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        if let Err(err) = ops.access(&absolute_path) {
            return Err(format!("Could not edit file: {path}. Error code: {err}."));
        }
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        let raw_content = ops.read_file(&absolute_path)?;
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        let (bom, content) = crate::utils::text::split_bom(&raw_content);
        let original_ending = crate::tools::edit_diff::detect_line_ending(content);
        let normalized = crate::tools::edit_diff::normalize_to_lf(content);

        let edits_arr = validated.get("edits").and_then(Value::as_array).unwrap();
        let mut edits = Vec::new();
        for e in edits_arr {
            let old_text = e.get("oldText").and_then(Value::as_str).unwrap_or("");
            let new_text = e.get("newText").and_then(Value::as_str).unwrap_or("");
            edits.push(crate::tools::edit_diff::Edit {
                old_text: old_text.to_string(),
                new_text: new_text.to_string(),
            });
        }

        let crate::tools::edit_diff::AppliedEditsResult {
            base_content,
            new_content,
        } = crate::tools::edit_diff::apply_edits_to_normalized_content(&normalized, &edits, path)?;
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        let final_content = format!(
            "{}{}",
            bom,
            crate::tools::edit_diff::restore_line_endings(&new_content, original_ending)
        );
        ops.write_file(&absolute_path, &final_content)?;
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }

        let diff_result =
            crate::tools::edit_diff::generate_diff_string(&base_content, &new_content, 4.0);
        let patch = crate::tools::edit_diff::generate_unified_patch(path, &base_content, &new_content, 4.0);

        let mut details = Map::new();
        details.insert("diff".to_string(), Value::String(diff_result.diff));
        details.insert("patch".to_string(), Value::String(patch));
        if let Some(fcl) = diff_result.first_changed_line {
            details.insert("firstChangedLine".to_string(), json!(fcl));
        }

        Ok(json!({
            "content": [{
                "type": "text",
                "text": format!("Successfully replaced {} block(s) in {}.", edits.len(), path)
            }],
            "details": details
        }))
    })
}

pub fn create_edit_tool_definition(cwd: &str) -> crate::tools::tool_definition_wrapper::ToolDefinition {
    use std::rc::Rc;
    let cwd_owned = cwd.to_string();
    crate::tools::tool_definition_wrapper::ToolDefinition {
        name: "edit".into(),
        label: "edit".into(),
        description: "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to edit (relative or absolute)"},
                "edits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "oldText": {"type": "string", "description": "Exact text for one targeted replacement."},
                            "newText": {"type": "string", "description": "Replacement text for this targeted edit."}
                        },
                        "required": ["oldText", "newText"]
                    },
                    "description": "One or more targeted replacements."
                }
            },
            "required": ["path", "edits"]
        }),
        output_schema: None,
        prompt_snippet: Some("Make precise file edits with exact text replacement, including multiple disjoint edits in one call".into()),
        prompt_guidelines: Some(vec![
            "Use edit for precise changes (edits[].oldText must match exactly)".into(),
            "When changing multiple separate locations in one file, use one edit call with multiple entries in edits[] instead of multiple edit calls".into(),
            "Each edits[].oldText is matched against the original file, not after earlier edits are applied. Do not emit overlapping or nested edits. Merge nearby changes into one edit.".into(),
            "Keep edits[].oldText as small as possible while still being unique in the file. Do not pad with large unchanged regions.".into(),
        ]),
        execution_mode: None,
        prepare_arguments: Some(Rc::new(|v| prepare_edit_arguments(v))),
        execute: Rc::new(move |_tool_call_id, params, signal, _on_update| {
            let cwd_clone = cwd_owned.clone();
            let signal_aborted = signal.map(|s| s.is_aborted()).unwrap_or(false);
            let res = execute_edit_operation(params, &cwd_clone, &RealEditOperations, signal_aborted)
                .map_err(pi_agent_core::types::AgentError)?;
            let content_arr = res.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut content = Vec::new();
            for c in content_arr {
                let text = c.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                content.push(pi_ai::types::TextOrImage::Text(pi_ai::types::TextContent {
                    text,
                    text_signature: None,
                }));
            }
            let details = res.get("details").cloned().unwrap_or(Value::Null);
            Ok(pi_agent_core::types::AgentToolResult {
                content,
                details,
                structured_content: None,
                usage: None,
                is_error: None,
                terminate: None,
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prepare_coercion_three_shape() {
        // JSON string → array
        let out = prepare_edit_arguments(&json!({"path": "/a", "edits": "[{\"oldText\":\"x\",\"newText\":\"y\"}]"}));
        assert_eq!(out["edits"], json!([{"oldText": "x", "newText": "y"}]));
        // single edit object → array
        let out = prepare_edit_arguments(&json!({"path": "/a", "edits": {"oldText": "x", "newText": "y"}}));
        assert_eq!(out["edits"], json!([{"oldText": "x", "newText": "y"}]));
        let out = prepare_edit_arguments(&json!({"path": "/a", "oldText": "x", "newText": "y", "extra": 1}));
        assert_eq!(out, json!({"path": "/a", "extra": 1, "edits": [{"oldText": "x", "newText": "y"}]}));
        assert_eq!(prepare_edit_arguments(&json!(5)), json!(5));
        assert_eq!(prepare_edit_arguments(&Value::Null), Value::Null);
        let out = prepare_edit_arguments(&json!({"edits": "{nope"}));
        assert_eq!(out["edits"], json!("{nope"));
    }

    #[test]
    fn validate_error_and_output() {
        let err = validate_edit_input(&json!({"path": "/a"})).unwrap_err();
        assert_eq!(
            err,
            "Edit tool input is invalid. edits must contain at least one replacement."
        );
        assert!(validate_edit_input(&json!({"edits": []})).is_err());
        let out = validate_edit_input(&json!({"edits": [{"oldText": "x", "newText": "y"}]})).unwrap();
        assert!(out.get("path").is_none());
        assert_eq!(out["edits"].as_array().unwrap().len(), 1);
    }

    struct MockEditOps {
        file: std::cell::RefCell<String>,
        should_fail_access: bool,
    }

    impl EditOperations for MockEditOps {
        fn access(&self, _path: &str) -> Result<(), String> {
            if self.should_fail_access {
                Err("ENOENT".into())
            } else {
                Ok(())
            }
        }
        fn read_file(&self, _path: &str) -> Result<String, String> {
            Ok(self.file.borrow().clone())
        }
        fn write_file(&self, _path: &str, content: &str) -> Result<(), String> {
            *self.file.borrow_mut() = content.to_string();
            Ok(())
        }
    }

    #[test]
    fn test_execute_edit_operation_basic() {
        let ops = MockEditOps {
            file: std::cell::RefCell::new("hello world\n".into()),
            should_fail_access: false,
        };
        let input = json!({
            "path": "file.txt",
            "edits": [{"oldText": "world", "newText": "Rust"}]
        });
        let res = execute_edit_operation(&input, "/test", &ops, false).unwrap();
        assert!(res["content"][0]["text"].as_str().unwrap().contains("Successfully replaced 1 block(s)"));
        assert_eq!(*ops.file.borrow(), "hello Rust\n");
    }

    #[test]
    fn test_execute_edit_operation_errors() {
        let ops = MockEditOps {
            file: std::cell::RefCell::new("hello world\n".into()),
            should_fail_access: true,
        };
        let input = json!({
            "path": "file.txt",
            "edits": [{"oldText": "world", "newText": "Rust"}]
        });
        let err = execute_edit_operation(&input, "/test", &ops, false).unwrap_err();
        assert!(err.contains("Could not edit file: file.txt. Error code: ENOENT."));

        let ops2 = MockEditOps {
            file: std::cell::RefCell::new("hello world\n".into()),
            should_fail_access: false,
        };
        let err_aborted = execute_edit_operation(&input, "/test", &ops2, true).unwrap_err();
        assert_eq!(err_aborted, "Operation aborted");
    }
}
