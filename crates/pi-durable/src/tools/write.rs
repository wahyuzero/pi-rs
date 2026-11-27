use serde_json::{json, Value};

use pi_chord::types::Ctx;

use crate::env::FileContent;
use crate::tools::file_mutation_queue::mutation_key;
use crate::tools::path_utils::resolve_tool_path;

pub fn write_execute(
    env: Option<&mut dyn crate::env::ExecutionEnv>,
    args: &Value,
    abort_aborted: bool,
    context: &Ctx,
) -> Result<Value, String> {
    let env: &mut dyn crate::env::ExecutionEnv = match env {
        Some(env) => env,
        None => return Err("No execution environment is configured".to_string()),
    };
    let path = match args.get("path") {
        Some(Value::String(p)) => p.clone(),
        None => return Err("undefined is not an object (evaluating 'path.replace')".to_string()),
        Some(Value::Null) => return Err("null is not an object (evaluating 'path.replace')".to_string()),
        Some(_) => {
            return Err(
                "path.replace is not a function. (In 'path.replace(UNICODE_SPACES, \" \")', 'path.replace' is undefined)"
                    .to_string(),
            )
        }
    };
    let content = args.get("content");
    let absolute_path = match resolve_tool_path(env, &path, context) {
        Ok(value) => value,
        Err(error) => return Err(error.to_string()),
    };
    let key = mutation_key(env, &absolute_path, context)?;
    let _ = key;
    if abort_aborted {
        return Err("Operation aborted".to_string());
    }
    match env.write_file(&absolute_path, FileContent::Raw(content), context) {
        Ok(()) => {}
        Err(error) => return Err(error.to_string()),
    }
    if abort_aborted {
        return Err("Operation aborted".to_string());
    }
    Ok(json!({
        "output": [{"type": "text", "text": format!("Successfully wrote to {path}")}],
    }))
}

pub fn write_registration_value() -> Value {
    json!({
        "name": "write",
        "description": "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.",
        "parameters": {
            "type": "object",
            "required": ["path", "content"],
            "properties": {
                "path": {"type": "string", "description": "Path to the file to write (relative or absolute)"},
                "content": {"type": "string", "description": "Content to write to the file"},
            },
        },
    })
}
