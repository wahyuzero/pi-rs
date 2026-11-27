use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VALID_THINKING_LEVELS: [&str; 7] = [
    "off", "minimal", "low", "medium", "high", "xhigh", "max",
];

pub fn is_valid_thinking_level(level: &str) -> bool {
    VALID_THINKING_LEVELS.contains(&level)
}

pub fn normalize_session_name(value: &str) -> Option<String> {
    let name = value.trim();
    if !name.is_empty() {
        Some(name.to_string())
    } else {
        None
    }
}

pub fn get_tool_list_error(entries: &[String]) -> Option<String> {
    let modifiers: Vec<&String> = entries
        .iter()
        .filter(|e| e.starts_with('+') || e.starts_with('-'))
        .collect();
    if modifiers.is_empty() {
        return None;
    }
    if modifiers.len() < entries.len() {
        return Some("tool names cannot be mixed with +name or -name entries".to_string());
    }
    if let Some(pattern) = modifiers.iter().find(|e| e.contains('*')) {
        return Some(format!(
            "+name and -name entries take exact tool names, not patterns: {}",
            pattern
        ));
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub r#type: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Args {
    pub messages: Vec<String>,
    pub file_args: Vec<String>,
    pub unknown_flags: serde_json::Map<String, Value>,
    pub diagnostics: Vec<Diagnostic>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub append_system_prompt: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "continue")]
    pub continue_: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_session: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_builtin_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_extensions: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_mcp: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_skills: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_templates: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_prompt_templates: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub themes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_themes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_context_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_models: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tui_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbose: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_trust_override: Option<bool>,
}

pub fn parse_args(args: &[String]) -> Args {
    let mut result = Args::default();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];

        if arg == "--" {
            for positional_arg in &args[i + 1..] {
                if let Some(stripped) = positional_arg.strip_prefix('@') {
                    result.file_args.push(stripped.to_string());
                } else {
                    result.messages.push(positional_arg.clone());
                }
            }
            break;
        } else if arg == "--help" || arg == "-h" {
            result.help = Some(true);
        } else if arg == "--version" || arg == "-v" {
            result.version = Some(true);
        } else if arg == "--mode" {
            let mode = args.get(i + 1);
            match mode {
                None => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--mode requires text, json, or rpc".to_string(),
                    });
                }
                Some(m) if m.starts_with('-') => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--mode requires text, json, or rpc".to_string(),
                    });
                }
                Some(m) => {
                    i += 1;
                    if m != "text" && m != "json" && m != "rpc" {
                        result.diagnostics.push(Diagnostic {
                            r#type: "error".to_string(),
                            message: format!(
                                "Invalid mode \"{}\". Valid values: text, json, rpc",
                                m
                            ),
                        });
                    } else {
                        result.mode = Some(m.clone());
                    }
                }
            }
        } else if arg == "--continue" || arg == "-c" {
            result.continue_ = Some(true);
        } else if arg == "--resume" || arg == "-r" {
            result.resume = Some(true);
        } else if arg == "--provider" && i + 1 < args.len() {
            i += 1;
            result.provider = Some(args[i].clone());
        } else if arg == "--model" && i + 1 < args.len() {
            i += 1;
            result.model = Some(args[i].clone());
        } else if arg == "--api-key" && i + 1 < args.len() {
            i += 1;
            result.api_key = Some(args[i].clone());
        } else if arg == "--system-prompt" && i + 1 < args.len() {
            i += 1;
            result.system_prompt = Some(args[i].clone());
        } else if arg == "--append-system-prompt" && i + 1 < args.len() {
            i += 1;
            result
                .append_system_prompt
                .get_or_insert_with(Vec::new)
                .push(args[i].clone());
        } else if arg == "--name" || arg == "-n" {
            if i + 1 < args.len() {
                i += 1;
                result.name = Some(args[i].clone());
            } else {
                result.diagnostics.push(Diagnostic {
                    r#type: "error".to_string(),
                    message: "--name requires a value".to_string(),
                });
            }
        } else if arg == "--no-session" {
            result.no_session = Some(true);
        } else if arg == "--session" && i + 1 < args.len() {
            i += 1;
            result.session = Some(args[i].clone());
        } else if arg == "--session-id" && i + 1 < args.len() {
            i += 1;
            result.session_id = Some(args[i].clone());
        } else if arg == "--fork" && i + 1 < args.len() {
            i += 1;
            result.fork = Some(args[i].clone());
        } else if arg == "--session-dir" && i + 1 < args.len() {
            i += 1;
            result.session_dir = Some(args[i].clone());
        } else if arg == "--models" && i + 1 < args.len() {
            i += 1;
            result.models = Some(
                args[i]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            );
        } else if arg == "--no-tools" || arg == "-nt" {
            result.no_tools = Some(true);
        } else if arg == "--no-builtin-tools" || arg == "-nbt" {
            result.no_builtin_tools = Some(true);
        } else if (arg == "--tools" || arg == "-t") && i + 1 < args.len() {
            i += 1;
            let tools: Vec<String> = args[i]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(err) = get_tool_list_error(&tools) {
                result.diagnostics.push(Diagnostic {
                    r#type: "error".to_string(),
                    message: format!("{}: {}", arg, err),
                });
            } else {
                result.tools = Some(tools);
            }
        } else if (arg == "--exclude-tools" || arg == "-xt") && i + 1 < args.len() {
            i += 1;
            result.exclude_tools = Some(
                args[i]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            );
        } else if arg == "--thinking" && i + 1 < args.len() {
            i += 1;
            let level = &args[i];
            if is_valid_thinking_level(level) {
                result.thinking = Some(level.clone());
            } else {
                result.diagnostics.push(Diagnostic {
                    r#type: "warning".to_string(),
                    message: format!(
                        "Invalid thinking level \"{}\". Valid values: {}",
                        level,
                        VALID_THINKING_LEVELS.join(", ")
                    ),
                });
            }
        } else if arg == "--print" || arg == "-p" {
            result.print = Some(true);
            if let Some(next) = args.get(i + 1) {
                if !next.starts_with('@') && (!next.starts_with('-') || next.starts_with("---")) {
                    result.messages.push(next.clone());
                    i += 1;
                }
            }
        } else if arg == "--export" && i + 1 < args.len() {
            i += 1;
            result.export = Some(args[i].clone());
        } else if (arg == "--extension" || arg == "-e") && i + 1 < args.len() {
            i += 1;
            result
                .extensions
                .get_or_insert_with(Vec::new)
                .push(args[i].clone());
        } else if arg == "--no-extensions" || arg == "-ne" {
            result.no_extensions = Some(true);
        } else if arg == "--no-mcp" {
            result.no_mcp = Some(true);
        } else if arg == "--skill" && i + 1 < args.len() {
            i += 1;
            result
                .skills
                .get_or_insert_with(Vec::new)
                .push(args[i].clone());
        } else if arg == "--prompt-template" && i + 1 < args.len() {
            i += 1;
            result
                .prompt_templates
                .get_or_insert_with(Vec::new)
                .push(args[i].clone());
        } else if arg == "--theme" && i + 1 < args.len() {
            i += 1;
            result
                .themes
                .get_or_insert_with(Vec::new)
                .push(args[i].clone());
        } else if arg == "--use-theme" {
            let theme_name = args.get(i + 1);
            match theme_name {
                None => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--use-theme requires a theme name".to_string(),
                    });
                }
                Some(t) if t.starts_with('-') => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--use-theme requires a theme name".to_string(),
                    });
                }
                Some(t) => {
                    result.use_theme = Some(t.clone());
                    i += 1;
                }
            }
        } else if arg == "--no-skills" || arg == "-ns" {
            result.no_skills = Some(true);
        } else if arg == "--no-prompt-templates" || arg == "-np" {
            result.no_prompt_templates = Some(true);
        } else if arg == "--no-themes" {
            result.no_themes = Some(true);
        } else if arg == "--no-context-files" || arg == "-nc" {
            result.no_context_files = Some(true);
        } else if arg == "--list-models" {
            if let Some(next) = args.get(i + 1) {
                if !next.starts_with('-') && !next.starts_with('@') {
                    i += 1;
                    result.list_models = Some(Value::String(args[i].clone()));
                } else {
                    result.list_models = Some(Value::Bool(true));
                }
            } else {
                result.list_models = Some(Value::Bool(true));
            }
        } else if arg == "--tui-mode" {
            let mode = args.get(i + 1);
            match mode {
                Some(m) if m == "regular" || m == "fullscreen" => {
                    result.tui_mode = Some(m.clone());
                    i += 1;
                }
                None => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--tui-mode requires regular or fullscreen".to_string(),
                    });
                }
                Some(m) if m.starts_with('-') => {
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: "--tui-mode requires regular or fullscreen".to_string(),
                    });
                }
                Some(m) => {
                    i += 1;
                    result.diagnostics.push(Diagnostic {
                        r#type: "error".to_string(),
                        message: format!(
                            "Invalid TUI mode \"{}\". Valid values: regular, fullscreen",
                            m
                        ),
                    });
                }
            }
        } else if arg == "--verbose" {
            result.verbose = Some(true);
        } else if arg == "--approve" || arg == "-a" {
            result.project_trust_override = Some(true);
        } else if arg == "--no-approve" || arg == "-na" {
            result.project_trust_override = Some(false);
        } else if arg == "--offline" {
            result.offline = Some(true);
        } else if let Some(stripped) = arg.strip_prefix('@') {
            result.file_args.push(stripped.to_string());
        } else if let Some(flag) = arg.strip_prefix("--") {
            if let Some((k, v)) = flag.split_once('=') {
                result
                    .unknown_flags
                    .insert(k.to_string(), Value::String(v.to_string()));
            } else {
                let flag_name = flag.to_string();
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && !next.starts_with('@') {
                        result
                            .unknown_flags
                            .insert(flag_name, Value::String(next.clone()));
                        i += 1;
                    } else {
                        result.unknown_flags.insert(flag_name, Value::Bool(true));
                    }
                } else {
                    result.unknown_flags.insert(flag_name, Value::Bool(true));
                }
            }
        } else if arg.starts_with('-') && !arg.starts_with("--") {
            result.diagnostics.push(Diagnostic {
                r#type: "error".to_string(),
                message: format!("Unknown option: {}", arg),
            });
        } else if !arg.starts_with('-') {
            result.messages.push(arg.clone());
        }

        i += 1;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_args_empty() {
        let args: Vec<String> = vec![];
        let res = parse_args(&args);
        assert_eq!(res.messages.len(), 0);
        assert_eq!(res.file_args.len(), 0);
        assert_eq!(res.diagnostics.len(), 0);
        assert!(res.unknown_flags.is_empty());
    }

    #[test]
    fn test_parse_args_flags_and_diagnostics() {
        let args: Vec<String> = vec![
            "-h".into(),
            "-v".into(),
            "--model".into(),
            "claude-3-5".into(),
            "--thinking".into(),
            "high".into(),
            "--mode".into(),
            "invalid".into(),
            "-x".into(),
            "prompt msg".into(),
        ];
        let res = parse_args(&args);
        assert_eq!(res.help, Some(true));
        assert_eq!(res.version, Some(true));
        assert_eq!(res.model.as_deref(), Some("claude-3-5"));
        assert_eq!(res.thinking.as_deref(), Some("high"));
        assert_eq!(res.messages, vec!["prompt msg"]);
        assert_eq!(res.diagnostics.len(), 2);
        assert_eq!(
            res.diagnostics[0].message,
            "Invalid mode \"invalid\". Valid values: text, json, rpc"
        );
        assert_eq!(res.diagnostics[1].message, "Unknown option: -x");
    }

    #[test]
    fn test_parse_args_unknown_flags_and_positional() {
        let args: Vec<String> = vec![
            "--custom-flag=foo".into(),
            "--another".into(),
            "bar".into(),
            "--bool-flag".into(),
            "@file.txt".into(),
            "--".into(),
            "@file2.txt".into(),
            "-not-flag".into(),
        ];
        let res = parse_args(&args);
        assert_eq!(res.unknown_flags.get("custom-flag"), Some(&Value::String("foo".into())));
        assert_eq!(res.unknown_flags.get("another"), Some(&Value::String("bar".into())));
        assert_eq!(res.unknown_flags.get("bool-flag"), Some(&Value::Bool(true)));
        assert_eq!(res.file_args, vec!["file.txt", "file2.txt"]);
        assert_eq!(res.messages, vec!["-not-flag"]);
    }
}
