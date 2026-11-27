use serde_json::{json, Map, Value};

use crate::agent_session::CompactSessionManager;

pub const CURRENT_SESSION_VERSION: f64 = 3.0;

pub trait ExportFsHost {
    fn exists_sync(&mut self, path: &str) -> bool;
    fn mkdir_sync(&mut self, path: &str) -> Result<(), String>;
    fn write_file_sync(&mut self, path: &str, content: &str) -> Result<(), String>;
}

pub fn serialize_session_branch(sm: &CompactSessionManager, timestamp: &str) -> Result<String, String> {
    let mut lines: Vec<String> = Vec::new();
    let mut header = Map::new();
    header.insert("type".into(), json!("session"));
    header.insert(
        "version".into(),
        crate::session_projection::js_num_wire(CURRENT_SESSION_VERSION),
    );
    if let Some(id) = &sm.session_id {
        header.insert("id".into(), id.clone());
    }
    header.insert("timestamp".into(), json!(timestamp));
    if let Some(cwd) = &sm.cwd {
        header.insert("cwd".into(), cwd.clone());
    }
    lines.push(stringify_line(&Value::Object(header)));

    let mut parent_id: Option<Value> = Some(Value::Null);
    for entry in sm.get_branch() {
        let mut obj = match &entry {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(), // {...null} = {}
            Value::Array(a) => a
                .iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v.clone()))
                .collect(),
            Value::String(s) => js_semantics::utf16_units(s)
                .into_iter()
                .enumerate()
                .map(|(i, u)| (i.to_string(), crate::agent_session::js_code_unit_value(u)))
                .collect(),
            _ => Map::new(), // number/bool → {...5} = {}
        };
        match &parent_id {
            Some(pid) => {
                obj.insert("parentId".into(), pid.clone());
            }
            None => {
                obj.remove("parentId");
            }
        }
        lines.push(stringify_line(&Value::Object(obj)));
        parent_id = entry.get("id").cloned();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn stringify_line(v: &Value) -> String {
    let line = js_semantics::js_json_stringify(v);
    crate::js_wire::expand_utf16_spans(&line)
}

pub fn export_session_to_jsonl(
    sm: &CompactSessionManager,
    output_path: Option<&Value>,
    timestamp: &str,
    base_dir: &str,
    fs: &mut dyn ExportFsHost,
) -> Result<Value, String> {
    // `outputPath ?? default` — nullish (null/undefined → default).
    let file_path = match output_path {
        None | Some(Value::Null) => {
            let name = timestamp.replace(|c| c == ':' || c == '.', "-");
            resolve_path_export(&format!("session-{name}.jsonl"), base_dir)?
        }
        Some(Value::String(s)) => resolve_path_export(s, base_dir)?,
        Some(_) => {
            return Err("normalized.startsWith is not a function. (In 'normalized.startsWith(\"~/\")', 'normalized.startsWith' is undefined)".to_string());
        }
    };
    // `const dir = dirname(filePath);` — node:path.dirname POSIX subset.
    let dir = crate::node_path::dirname(&file_path);
    // `if (!existsSync(dir)) mkdirSync(dir, { recursive: true });`
    if !fs.exists_sync(&dir) {
        fs.mkdir_sync(&dir)?;
    }
    let content = serialize_session_branch(sm, timestamp)?;
    fs.write_file_sync(&file_path, &content)?;
    Ok(json!(file_path))
}

fn resolve_path_export(input: &str, base_dir: &str) -> Result<String, String> {
    let options = crate::utils::paths::PathInputOptions::default();
    let normalized = crate::utils::paths::normalize_path(input, &options)?;
    let normalized_base = crate::utils::paths::normalize_path(base_dir, &options)?;
    if crate::node_path::is_absolute(&normalized) {
        Ok(crate::node_path::resolve(&[normalized.as_str()]))
    } else {
        Ok(crate::node_path::resolve(&[normalized_base.as_str(), normalized.as_str()]))
    }
}
