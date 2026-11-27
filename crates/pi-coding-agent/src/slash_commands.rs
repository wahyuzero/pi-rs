use serde::Serialize;

use crate::config;
use crate::source_info::SourceInfo;

/// `SlashCommandSource` (slash-commands.ts:4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SlashCommandSource {
    Extension,
    Prompt,
    Skill,
}

/// `SlashCommandInfo` (slash-commands.ts:6-11).
#[derive(Debug, Clone, Serialize)]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: SlashCommandSource,
    #[serde(rename = "sourceInfo")]
    pub source_info: SourceInfo,
}

/// `BuiltinSlashCommand` (slash-commands.ts:13-17).
#[derive(Debug, Clone, Serialize)]
pub struct BuiltinSlashCommand {
    pub name: &'static str,
    pub description: String,
    #[serde(rename = "argumentHint", skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<&'static str>,
}

pub fn builtin_slash_commands() -> Vec<BuiltinSlashCommand> {
    let app_name = config::app_name(&config::default_pkg_view());
    let entries: &[(&str, &str, Option<&str>)] = &[
        ("settings", "Open settings menu", None),
        ("model", "Select model (opens selector UI)", Some("<provider/model>")),
        ("tree", "Navigate session tree (switch branches)", None),
        ("thinking", "Set thinking level", Some("<level>")),
        ("scoped-models", "Enable/disable models for Ctrl+P cycling", None),
        (
            "export",
            "Export session (HTML default, or specify path: .html/.jsonl)",
            None,
        ),
        ("import", "Import and resume a session from a JSONL file", None),
        ("share", "Share session via a Radius artifact or a GitHub gist", None),
        ("bug", "Report a bug to the Pi developers", Some("<description>")),
        ("copy", "Copy last agent message to clipboard", None),
        ("name", "Set session display name", None),
        ("session", "Show session info and stats", None),
        ("changelog", "Show changelog entries", None),
        ("hotkeys", "Show all keyboard shortcuts", None),
        ("fork", "Create a new fork from a previous user message", None),
        ("clone", "Duplicate the current session at the current position", None),
        ("trust", "Save project trust decision for future sessions", None),
        ("login", "Configure provider authentication", Some("<provider>")),
        ("logout", "Remove provider authentication", None),
        ("new", "Start a new session", None),
        ("compact", "Manually compact the session context", None),
        ("resume", "Resume a different session", None),
        (
            "reload",
            "Reload keybindings, extensions, skills, prompts, themes, and context files",
            None,
        ),
        ("quit", "Quit", None),
    ];
    entries
        .iter()
        .map(|(name, description, hint)| {
            let description = if *name == "quit" {
                format!("Quit {app_name}")
            } else {
                (*description).to_string()
            };
            BuiltinSlashCommand {
                name,
                description,
                argument_hint: *hint,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_builtin() {
        let cmds = builtin_slash_commands();
        assert_eq!(cmds.len(), 24);
        assert_eq!(cmds[0].name, "settings");
        assert!(cmds[0].argument_hint.is_none());
        assert_eq!(cmds[1].argument_hint, Some("<provider/model>"));
        let quit = cmds.iter().find(|c| c.name == "quit").unwrap();
        assert_eq!(quit.description, "Quit pi");
        let j = serde_json::to_value(&cmds[0]).unwrap();
        assert!(j.get("argumentHint").is_none());
        let j = serde_json::to_value(&cmds[1]).unwrap();
        assert_eq!(j["argumentHint"], "<provider/model>");
    }
}
