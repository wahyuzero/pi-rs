use serde_json::{json, Value};

use crate::env::{ExecutionError, ExecutionErrorCode, FileError, FileErrorCode, FileKind};

/// `MAX_TIMEOUT_MS` (node.ts:50) — 2^31-1.
pub const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
/// `MAX_TIMEOUT_SECONDS = MAX_TIMEOUT_MS / 1000` (node.ts:51).
pub const MAX_TIMEOUT_SECONDS: f64 = MAX_TIMEOUT_MS / 1000.0;

pub fn resolve_timeout_ms(timeout: Option<&Value>) -> Result<Option<f64>, ExecutionError> {
    let timeout = match timeout {
        None => return Ok(None),
        Some(value) => value,
    };
    let finite_number = match timeout {
        Value::Number(number) => number.as_f64().map(|value| value.is_finite()).unwrap_or(false),
        _ => false,
    };
    if !finite_number || timeout.as_f64().map(|value| value <= 0.0).unwrap_or(true) {
        return Err(ExecutionError {
            code: ExecutionErrorCode::Timeout,
            message: "Invalid timeout: must be a finite number of seconds".to_string(),
            spill_path: None,
        });
    }
    let value = timeout.as_f64().unwrap_or(f64::NAN);
    let timeout_ms = value * 1000.0;
    if timeout_ms > MAX_TIMEOUT_MS {
        return Err(ExecutionError {
            code: ExecutionErrorCode::Timeout,
            message: format!("Invalid timeout: maximum is {MAX_TIMEOUT_SECONDS} seconds"),
            spill_path: None,
        });
    }
    Ok(Some(timeout_ms))
}

fn is_node_error_wire(error: &Value) -> bool {
    error.get("__error").map(Value::is_object).unwrap_or(false)
        && match error.get("__error").and_then(|spec| spec.get("code")) {
            Some(_) => true,
            None => false,
        }
}

fn node_error_code(error: &Value) -> Option<Value> {
    error.get("__error").and_then(|spec| spec.get("code")).cloned()
}

fn node_error_path(error: &Value) -> Option<Value> {
    error.get("__error").and_then(|spec| spec.get("path")).cloned()
}

fn to_error_message(error: Option<&Value>) -> String {
    match error {
        Some(Value::Object(map)) if map.contains_key("__error") => {
            let spec = map.get("__error").and_then(Value::as_object);
            match spec.and_then(|spec| spec.get("message")) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => pi_ai::jssemantics::js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
                Some(Value::Bool(value)) => value.to_string(),
                Some(Value::Object(_)) | Some(Value::Array(_)) => "[object Object]".to_string(),
                Some(Value::Null) | None => String::new(),
            }
        }
        Some(Value::String(text)) => text.clone(),
        Some(value) => pi_ai::jssemantics::js_json_stringify(value),
        None => String::new(),
    }
}

pub fn to_file_error(error: Option<&Value>, fallback_path: Option<&str>) -> FileError {
    if let Some(spec) = error.and_then(Value::as_object).filter(|map| map.contains_key("__fileError")) {
        let spec = spec.get("__fileError").and_then(Value::as_object);
        let code = match spec.and_then(|spec| spec.get("code")).and_then(Value::as_str) {
            Some("not_found") => FileErrorCode::NotFound,
            Some("not_supported") => FileErrorCode::NotSupported,
            Some("permission_denied") => FileErrorCode::PermissionDenied,
            Some("invalid") => FileErrorCode::Invalid,
            Some("is_directory") => FileErrorCode::IsDirectory,
            Some("not_directory") => FileErrorCode::NotDirectory,
            Some("aborted") => FileErrorCode::Aborted,
            _ => FileErrorCode::Unknown,
        };
        let path = spec.and_then(|spec| spec.get("path")).and_then(Value::as_str).map(|value| value.to_string());
        let message = spec.and_then(|spec| spec.get("message")).and_then(Value::as_str).unwrap_or("").to_string();
        return FileError::new(code, message, path);
    }
    let cause_message = to_error_message(error);
    let node_error = match error.filter(|value| is_node_error_wire(value)) {
        Some(_) => Some(()),
        None => None,
    };
    // `typeof nodeError?.path === "string" ? nodeError.path : fallbackPath`.
    let path: Option<String> = match node_error.and_then(|_| node_error_path(error.unwrap_or(&Value::Null))) {
        Some(Value::String(text)) => Some(text),
        _ => fallback_path.map(|value| value.to_string()),
    };
    if node_error.is_some() {
        let code = node_error_code(error.unwrap_or(&Value::Null));
        let code_str = code.as_ref().and_then(Value::as_str);
        let mapped = match code_str {
            Some("ABORT_ERR") => Some(FileErrorCode::Aborted),
            Some("ENOENT") => Some(FileErrorCode::NotFound),
            // EACCES | EPERM
            Some("EACCES") | Some("EPERM") => Some(FileErrorCode::PermissionDenied),
            Some("ENOTDIR") => Some(FileErrorCode::NotDirectory),
            Some("EISDIR") => Some(FileErrorCode::IsDirectory),
            Some("EINVAL") => Some(FileErrorCode::Invalid),
            _ => None,
        };
        if let Some(mapped) = mapped {
            let message = match error.and_then(|value| value.get("__error")).and_then(|spec| spec.get("message")) {
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            return FileError::new(mapped, message, path);
        }
    }
    FileError::new(FileErrorCode::Unknown, cause_message, path)
}

pub fn file_kind_from_stats(stats: &Value) -> Option<FileKind> {
    if stats.get("isFile").and_then(Value::as_bool).unwrap_or(false) {
        return Some(FileKind::File);
    }
    if stats.get("isDirectory").and_then(Value::as_bool).unwrap_or(false) {
        return Some(FileKind::Directory);
    }
    if stats.get("isSymbolicLink").and_then(Value::as_bool).unwrap_or(false) {
        return Some(FileKind::Symlink);
    }
    None
}

fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(index) => trimmed[index + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

pub struct FileInfoRaw {
    pub name: String,
    pub path: String,
    pub kind: FileKind,
    pub size: Option<Value>,
    pub mtime_ms: Option<Value>,
}

/// `fileInfoFromStats` (node.ts:99-112).
pub fn file_info_from_stats(path: &str, stats: &Value) -> Result<FileInfoRaw, FileError> {
    let kind = match file_kind_from_stats(stats) {
        Some(kind) => kind,
        None => return Err(FileError::new(FileErrorCode::Invalid, "Unsupported file type", Some(path.to_string()))),
    };
    Ok(FileInfoRaw {
        name: basename(path),
        path: path.to_string(),
        kind,
        size: stats.get("size").cloned(),
        mtime_ms: stats.get("mtimeMs").cloned(),
    })
}

fn win32_normalize(path: &str) -> String {
    let text = path.replace('/', "\\");
    let bytes = text.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return text;
    }
    let drive = &text[..2];
    let rest = &text[2..];
    if rest.is_empty() {
        return format!("{drive}.");
    }
    let mut parts: Vec<String> = Vec::new();
    let mut trailing = false;
    for segment in rest.split('\\') {
        match segment {
            "" => trailing = true,
            "." => {
                if !parts.is_empty() {
                    trailing = true;
                }
            }
            ".." => {
                if !parts.is_empty() && parts.last().map(|last| last != "..").unwrap_or(false) {
                    parts.pop();
                } else if !parts.is_empty() {
                    parts.push("..".to_string());
                }
                trailing = true;
            }
            other => {
                parts.push(other.to_string());
                trailing = false;
            }
        }
    }
    if parts.is_empty() {
        format!("{drive}\\")
    } else {
        let mut out = format!("{drive}\\{}", parts.join("\\"));
        if trailing {
            out.push('\\');
        }
        out
    }
}

fn win32_join(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\\");
    win32_normalize(&joined)
}

fn matches_wsl_fallback_literal(normalized: &str) -> bool {
    let bytes = normalized.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_lowercase() || bytes[1] != b':' || bytes[2] != b'\\' {
        return false;
    }
    let rest = &normalized[3..];
    rest == "windows\\system32\\bash.exe" || rest == "windows\\sysnative\\bash.exe"
}

pub fn is_legacy_wsl_bash_path(path: &str, system_root: Option<&str>) -> bool {
    let normalized = win32_normalize(path).to_lowercase();
    match system_root {
        Some(system_root) if !system_root.is_empty() => {
            let root_bytes = system_root.as_bytes();
            let valid_root = root_bytes.len() >= 3
                && (root_bytes[0].is_ascii_lowercase() || root_bytes[0].is_ascii_uppercase())
                && root_bytes[1] == b':'
                && (root_bytes[2] == b'\\' || root_bytes[2] == b'/');
            if !valid_root {
                return false;
            }
            ["System32", "Sysnative"].iter().any(|directory| {
                let joined = win32_join(&[system_root, directory, "bash.exe"]).to_lowercase();
                normalized == joined
            })
        }
        _ => matches_wsl_fallback_literal(&normalized),
    }
}

/// `getBashShellConfig` (node.ts:222-224) — WSL legacy = stdin transport.
pub fn get_bash_shell_config(shell: &str, system_root: Option<&str>) -> Value {
    if is_legacy_wsl_bash_path(shell, system_root) {
        json!({"shell": shell, "args": ["-s"], "commandTransport": "stdin"})
    } else {
        json!({"shell": shell, "args": ["-c"]})
    }
}
