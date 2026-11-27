use serde_json::Value;

use crate::typebox::{type_object, validate, TypeBox, type_string};

/// `writeSchema` (write.ts:11-14).
pub fn write_schema() -> &'static TypeBox {
    use std::sync::OnceLock;
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        type_object(vec![("path", false, type_string()), ("content", false, type_string())])
    })
}

pub fn check(args: &Value) -> bool {
    crate::typebox::check(write_schema(), args)
}

pub fn validate_args(args: &Value) -> Value {
    validate(write_schema(), args)
}

pub trait WriteOperations {
    fn write_file(&self, path: &str, content: &str) -> Result<(), String>;
    fn mkdir(&self, dir: &str) -> Result<(), String>;
}

pub struct RealWriteOperations;

impl WriteOperations for RealWriteOperations {
    fn write_file(&self, path: &str, content: &str) -> Result<(), String> {
        std::fs::write(path, content).map_err(|e| e.to_string())
    }
    fn mkdir(&self, dir: &str) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())
    }
}

pub fn execute_write_operation<O: WriteOperations>(
    input: &Value,
    cwd: &str,
    ops: &O,
    signal_aborted: bool,
) -> Result<Value, String> {
    if signal_aborted {
        return Err("Operation aborted".to_string());
    }
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing path in write input".to_string())?;
    let content = input
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing content in write input".to_string())?;

    let absolute_path = crate::tools::path_utils::resolve_to_cwd(path, cwd)?;
    let dir = std::path::Path::new(&absolute_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());

    crate::tools::file_mutation_queue::with_file_mutation_queue(&absolute_path, || {
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        ops.mkdir(&dir)?;
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        ops.write_file(&absolute_path, content)?;
        if signal_aborted {
            return Err("Operation aborted".to_string());
        }
        let mut out = serde_json::Map::new();
        out.insert(
            "content".to_string(),
            serde_json::json!([{
                "type": "text",
                "text": format!("Successfully wrote to {}", path)
            }]),
        );
        Ok(Value::Object(out))
    })
}

pub fn create_write_tool_definition(
    cwd: &str,
) -> crate::tools::tool_definition_wrapper::ToolDefinition {
    let cwd_owned = cwd.to_string();
    crate::tools::tool_definition_wrapper::ToolDefinition {
        name: "write".into(),
        label: "write".into(),
        description: "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to write (relative or absolute)"},
                "content": {"type": "string", "description": "Content to write to the file"}
            },
            "required": ["path", "content"]
        }),
        output_schema: None,
        prompt_snippet: Some("Create or overwrite files".into()),
        prompt_guidelines: Some(vec!["Use write only for new files or complete rewrites.".into()]),
        execution_mode: None,
        prepare_arguments: None,
        execute: std::rc::Rc::new(move |_tool_call_id, params, signal, _on_update| {
            let cwd_clone = cwd_owned.clone();
            let signal_aborted = signal.map(|s| s.is_aborted()).unwrap_or(false);
            let res = execute_write_operation(
                params,
                &cwd_clone,
                &RealWriteOperations,
                signal_aborted,
            )
            .map_err(pi_agent_core::types::AgentError)?;
            let content_arr = res
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut content = Vec::new();
            for c in content_arr {
                let text = c
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                content.push(pi_ai::types::TextOrImage::Text(
                    pi_ai::types::TextContent {
                        text,
                        text_signature: None,
                    },
                ));
            }
            Ok(pi_agent_core::types::AgentToolResult {
                content,
                details: Value::Null,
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
    fn required_both_fields() {
        assert!(!check(&json!({})));
        assert!(check(&json!({"path": "/tmp/a", "content": "hi"})));
        assert!(!check(&json!({"path": "/tmp/a"})));
        assert!(!check(&json!({"path": 42, "content": "x"})));
    }

    #[test]
    fn error_message_required_lists_both() {
        let out = validate_args(&json!({}));
        assert_eq!(out["ok"], false);
        let errs = out["errors"].as_array().expect("errors");
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "required");
        assert_eq!(errs[0]["instancePath"], "");
        assert_eq!(errs[0]["schemaPath"], "#");
        assert_eq!(errs[0]["params"]["requiredProperties"], json!(["path", "content"]));
        assert_eq!(errs[0]["message"], "must have required properties path, content");
    }

    struct MockWriteOps {
        written: std::cell::RefCell<std::collections::HashMap<String, String>>,
        mkdir_dirs: std::cell::RefCell<Vec<String>>,
        fail_mkdir: bool,
    }

    impl WriteOperations for MockWriteOps {
        fn write_file(&self, path: &str, content: &str) -> Result<(), String> {
            self.written
                .borrow_mut()
                .insert(path.to_string(), content.to_string());
            Ok(())
        }
        fn mkdir(&self, dir: &str) -> Result<(), String> {
            if self.fail_mkdir {
                return Err("EACCES: permission denied".into());
            }
            self.mkdir_dirs.borrow_mut().push(dir.to_string());
            Ok(())
        }
    }

    #[test]
    fn test_execute_write_operation_basic() {
        let ops = MockWriteOps {
            written: std::cell::RefCell::new(std::collections::HashMap::new()),
            mkdir_dirs: std::cell::RefCell::new(Vec::new()),
            fail_mkdir: false,
        };
        let input = json!({
            "path": "sub/file.txt",
            "content": "new data"
        });
        let res = execute_write_operation(&input, "/test", &ops, false).unwrap();
        assert_eq!(res["content"][0]["text"], "Successfully wrote to sub/file.txt");
        assert_eq!(
            ops.written.borrow().get("/test/sub/file.txt").unwrap(),
            "new data"
        );
        assert!(ops.mkdir_dirs.borrow().contains(&"/test/sub".to_string()));
    }

    #[test]
    fn test_execute_write_operation_errors() {
        let ops = MockWriteOps {
            written: std::cell::RefCell::new(std::collections::HashMap::new()),
            mkdir_dirs: std::cell::RefCell::new(Vec::new()),
            fail_mkdir: true,
        };
        let input = json!({
            "path": "file.txt",
            "content": "data"
        });
        let err = execute_write_operation(&input, "/test", &ops, false).unwrap_err();
        assert!(err.contains("EACCES"));

        let ops2 = MockWriteOps {
            written: std::cell::RefCell::new(std::collections::HashMap::new()),
            mkdir_dirs: std::cell::RefCell::new(Vec::new()),
            fail_mkdir: false,
        };
        let err_aborted = execute_write_operation(&input, "/test", &ops2, true).unwrap_err();
        assert_eq!(err_aborted, "Operation aborted");
    }
}
