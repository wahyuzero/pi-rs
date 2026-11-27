use pi_ai::jssemantics::{js_truthy, js_value_to_string};

/// `ShellConfig` (shell.ts:6-10).
#[derive(Debug, Clone, PartialEq)]
pub struct ShellConfig {
    pub shell: String,
    pub args: Vec<String>,
    pub command_transport: Option<&'static str>,
}

impl ShellConfig {
    fn to_value(&self) -> serde_json::Value {
        use serde_json::json;
        let mut m = serde_json::Map::new();
        m.insert("shell".into(), json!(self.shell));
        m.insert("args".into(), json!(self.args));
        if let Some(t) = self.command_transport {
            m.insert("commandTransport".into(), json!(t));
        }
        serde_json::Value::Object(m)
    }
}

pub fn sanitize_binary_output(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let u = *c as u32;
            !(u <= 0x08 || (0x0B..=0x0C).contains(&u) || (0x0E..=0x1F).contains(&u) || (0xFFF9..=0xFFFB).contains(&u))
        })
        .collect()
}

fn win32_normalize(path: &str) -> String {
    let s = path.replace('/', "\\");
    let bytes = s.as_bytes();
    let drive = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(s[..2].to_string())
    } else {
        None
    };
    let body: &str = match &drive {
        Some(d) => &s[d.len()..],
        None => &s,
    };
    let mut out: Vec<&str> = Vec::new();
    for part in body.split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if !out.is_empty() {
                out.pop();
            } else if drive.is_none() {
                out.push("..");
            }
            continue;
        }
        out.push(part);
    }
    let mut result = String::new();
    match &drive {
        Some(d) => {
            result.push_str(d);
            result.push('\\');
        }
        None => {
            if body.starts_with('\\') {
                result.push('\\');
            }
        }
    }
    for (i, part) in out.iter().enumerate() {
        if i > 0 && !result.ends_with('\\') {
            result.push('\\');
        } else if i == 0 && result.is_empty() {
        }
        result.push_str(part);
    }
    if result.is_empty() {
        result = match &drive {
            Some(d) => d.clone(),
            None => ".".into(),
        };
    }
    result
}

pub fn is_legacy_wsl_bash_path(path: &str, system_root: Option<&str>) -> bool {
    let normalized = win32_normalize(path).to_lowercase();
    if let Some(system_root) = system_root {
        // /^[a-z]:[\\/]/i
        let bytes = system_root.as_bytes();
        let drive_ok = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && (bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/'));
        if !drive_ok {
            return false;
        }
        let sr_norm = win32_normalize(system_root);
        return ["System32", "Sysnative"].iter().any(|directory| {
            let joined = format!("{}\\{}\\bash.exe", sr_norm.trim_end_matches('\\'), directory);
            joined.to_lowercase() == normalized
        });
    }
    // Fallback regex: ^[a-z]:\\windows\\(?:system32|sysnative)\\bash\.exe$
    let s = normalized.as_str();
    let mut chars = s.chars();
    let drive_ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.next() == Some(':')
        && s[2..].starts_with("\\windows\\");
    if !drive_ok {
        return false;
    }
    let tail = &s["c:\\windows\\".len()..];
    tail == "system32\\bash.exe" || tail == "sysnative\\bash.exe"
}

/// `getBashShellConfig` (shell.ts:26-28) — SystemRoot default unset.
pub fn get_bash_shell_config(shell: &str) -> ShellConfig {
    get_bash_shell_config_with_root(shell, None)
}

pub fn get_bash_shell_config_with_root(shell: &str, system_root: Option<&str>) -> ShellConfig {
    if is_legacy_wsl_bash_path(shell, system_root) {
        ShellConfig { shell: shell.into(), args: vec!["-s".into()], command_transport: Some("stdin") }
    } else {
        ShellConfig { shell: shell.into(), args: vec!["-c".into()], command_transport: None }
    }
}

/// `shellPathExists` (shell.ts:34-41) — accessSync(F_OK) → boundary.
pub trait ShellFsHost {
    fn shell_path_exists(&mut self, path: &str) -> bool;
}

pub fn get_shell_config(
    custom_shell_path: Option<&str>,
    shell_fs: &mut dyn ShellFsHost,
    which: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<serde_json::Value, String> {
    get_shell_config_with_root(custom_shell_path, shell_fs, which, None)
}

pub fn get_shell_config_with_root(
    custom_shell_path: Option<&str>,
    shell_fs: &mut dyn ShellFsHost,
    which: &mut dyn FnMut(&str) -> Option<String>,
    system_root: Option<&str>,
) -> Result<serde_json::Value, String> {
    let owned = custom_shell_path.map(|s| serde_json::Value::String(s.to_string()));
    get_shell_config_with_root_value(owned.as_ref(), shell_fs, which, system_root)
}

pub fn get_shell_config_with_root_value(
    custom: Option<&serde_json::Value>,
    shell_fs: &mut dyn ShellFsHost,
    which: &mut dyn FnMut(&str) -> Option<String>,
    system_root: Option<&str>,
) -> Result<serde_json::Value, String> {
    if let Some(custom) = custom.filter(|v| js_truthy(v)) {
        let key = js_value_to_string(custom);
        if shell_fs.shell_path_exists(&key) {
            match custom {
                serde_json::Value::String(s) => {
                    return Ok(get_bash_shell_config_with_root(s, system_root).to_value());
                }
                _ => {
                    return Err(format!(
                        "The \"path\" property must be of type string, got {}",
                        custom_type_name(custom)
                    ));
                }
            }
        }
        return Err(format!("Custom shell path not found: {}", key));
    }
    // Unix: try /bin/bash, then bash on PATH, then fallback to sh
    if shell_fs.shell_path_exists("/bin/bash") {
        return Ok(get_bash_shell_config_with_root("/bin/bash", system_root).to_value());
    }
    if let Some(on_path) = which("bash") {
        return Ok(get_bash_shell_config_with_root(&on_path, system_root).to_value());
    }
    Ok(ShellConfig { shell: "sh".into(), args: vec!["-c".into()], command_transport: None }.to_value())
}

fn custom_type_name(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_7f_and_emoji() {
        assert_eq!(sanitize_binary_output("a\u{0}b\u{8}c\u{B}d\u{C}e\u{1F}f\u{7F}g\u{FFF9}h\u{FFFB}i"), "abcdef\u{7F}ghi");
        assert_eq!(sanitize_binary_output("x😀y"), "x😀y");
        assert_eq!(sanitize_binary_output("a\r\nb"), "a\r\nb");
        assert_eq!(sanitize_binary_output("\t\n\r "), "\t\n\r ");
    }

    #[test]
    fn wsl_path_fallback_regex() {
        // SystemRoot unset → regex fallback.
        assert!(is_legacy_wsl_bash_path("C:\\Windows\\System32\\bash.exe", None));
        assert!(is_legacy_wsl_bash_path("c:/windows/sysnative/bash.exe", None));
        assert!(is_legacy_wsl_bash_path("C:\\Windows\\System32\\..\\System32\\bash.exe", None));
        assert!(is_legacy_wsl_bash_path("D:\\Windows\\System32\\bash.exe", None));
        assert!(!is_legacy_wsl_bash_path("C:\\Windows\\System32\\bash.exe.bak", None));
        assert!(!is_legacy_wsl_bash_path("/bin/bash", None));
        assert!(is_legacy_wsl_bash_path("C:\\WINDOWS\\system32\\BASH.EXE", Some("C:\\Windows")));
        assert!(is_legacy_wsl_bash_path("C:\\Windows\\Sysnative\\bash.exe", Some("C:/Windows/")));
        assert!(!is_legacy_wsl_bash_path("C:\\Windows\\System32\\bash.exe", Some("D:\\Windows")));
        assert!(!is_legacy_wsl_bash_path("C:\\Windows\\System32\\bash.exe", Some("windows")));
    }

    struct FsTrue(bool);
    impl ShellFsHost for FsTrue {
        fn shell_path_exists(&mut self, _path: &str) -> bool {
            self.0
        }
    }

    struct FsTable(std::collections::HashMap<String, bool>);
    impl ShellFsHost for FsTable {
        fn shell_path_exists(&mut self, path: &str) -> bool {
            self.0.get(path).copied().unwrap_or(false)
        }
    }

    #[test]
    fn shell_config_custom_truthiness_matrix() {
        use serde_json::json;
        fn run_case(custom: &serde_json::Value, exists: serde_json::Value) -> Result<serde_json::Value, String> {
            let mut fs = FsTable(
                exists
                    .as_object()
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), *v == json!(true))).collect())
                    .unwrap_or_default(),
            );
            let mut no_which = |_e: &str| -> Option<String> { None };
            get_shell_config_with_root_value(Some(custom), &mut fs, &mut no_which, None)
        }
        for custom in [json!(0), json!(""), json!(false), serde_json::Value::Null] {
            assert_eq!(
                run_case(&custom, json!({})).unwrap(),
                serde_json::json!({"shell": "sh", "args": ["-c"]}),
                "falsy {custom} must use default"
            );
        }
        assert_eq!(run_case(&json!({"shellPath": ""}), json!({})).unwrap_err(), "Custom shell path not found: [object Object]");
        assert_eq!(run_case(&json!(5), json!({})).unwrap_err(), "Custom shell path not found: 5");
        assert_eq!(run_case(&json!(true), json!({})).unwrap_err(), "Custom shell path not found: true");
        assert_eq!(run_case(&json!([]), json!({})).unwrap_err(), "Custom shell path not found: ");
        assert_eq!(run_case(&json!([1, 2]), json!({})).unwrap_err(), "Custom shell path not found: 1,2");
        assert_eq!(run_case(&json!([null, "/bin/bash"]), json!({})).unwrap_err(), "Custom shell path not found: ,/bin/bash");
        assert_eq!(run_case(&json!(["/bin/bash"]), json!({"/bin/bash": true})).unwrap_err(), "The \"path\" property must be of type string, got array");
        assert_eq!(run_case(&json!({}), json!({"[object Object]": true})).unwrap_err(), "The \"path\" property must be of type string, got object");
        assert_eq!(run_case(&json!(5), json!({"5": true})).unwrap_err(), "The \"path\" property must be of type string, got number");
        assert_eq!(run_case(&json!(true), json!({"true": true})).unwrap_err(), "The \"path\" property must be of type string, got boolean");
        assert_eq!(run_case(&json!("5"), json!({"5": true})).unwrap(), serde_json::json!({"shell": "5", "args": ["-c"]}));
        assert_eq!(run_case(&json!(["/bin/bash"]), json!({"/bin/bash": "yes"})).unwrap_err(), "Custom shell path not found: /bin/bash");
    }

    #[test]
    fn shell_config_branches() {
        let mut fs = FsTrue(true);
        let mut no_which = |_e: &str| -> Option<String> { None };
        assert_eq!(
            get_shell_config(Some("/bin/zsh"), &mut fs, &mut no_which).unwrap(),
            serde_json::json!({"shell": "/bin/zsh", "args": ["-c"]})
        );
        // WSL path custom → stdin transport.
        assert_eq!(
            get_shell_config(Some("C:\\Windows\\System32\\bash.exe"), &mut fs, &mut no_which).unwrap(),
            serde_json::json!({"shell": "C:\\Windows\\System32\\bash.exe", "args": ["-s"], "commandTransport": "stdin"})
        );
        let err = get_shell_config(Some("/nope"), &mut FsTrue(false), &mut no_which).unwrap_err();
        assert_eq!(err, "Custom shell path not found: /nope");
        assert_eq!(
            get_shell_config(None, &mut FsTrue(true), &mut no_which).unwrap(),
            serde_json::json!({"shell": "/bin/bash", "args": ["-c"]})
        );
        assert_eq!(
            get_shell_config(None, &mut FsTrue(false), &mut |_e| Some("/usr/bin/bash".into())).unwrap(),
            serde_json::json!({"shell": "/usr/bin/bash", "args": ["-c"]})
        );
        assert_eq!(
            get_shell_config(None, &mut FsTrue(false), &mut no_which).unwrap(),
            serde_json::json!({"shell": "sh", "args": ["-c"]})
        );
    }
}
