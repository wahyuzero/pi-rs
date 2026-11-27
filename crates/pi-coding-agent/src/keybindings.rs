use serde_json::{Map, Value};

use crate::compaction_utils::js_cmp_str;
use crate::keybindings_schema::APP_KEYBINDINGS;

pub fn use_windows_keybindings(
    platform: &str,
    wsl_distro_name: Option<&str>,
    wsl_interop: Option<&str>,
) -> bool {
    platform == "win32"
        || (platform == "linux"
            && (wsl_distro_name.is_some_and(|v| !v.is_empty())
                || wsl_interop.is_some_and(|v| !v.is_empty())))
}

pub const KEYBINDING_NAME_MIGRATIONS: [(&str, &str); 59] = [
    ("cursorUp", "tui.editor.cursorUp"),
    ("cursorDown", "tui.editor.cursorDown"),
    ("cursorLeft", "tui.editor.cursorLeft"),
    ("cursorRight", "tui.editor.cursorRight"),
    ("cursorWordLeft", "tui.editor.cursorWordLeft"),
    ("cursorWordRight", "tui.editor.cursorWordRight"),
    ("cursorLineStart", "tui.editor.cursorLineStart"),
    ("cursorLineEnd", "tui.editor.cursorLineEnd"),
    ("jumpForward", "tui.editor.jumpForward"),
    ("jumpBackward", "tui.editor.jumpBackward"),
    ("pageUp", "tui.editor.pageUp"),
    ("pageDown", "tui.editor.pageDown"),
    ("deleteCharBackward", "tui.editor.deleteCharBackward"),
    ("deleteCharForward", "tui.editor.deleteCharForward"),
    ("deleteWordBackward", "tui.editor.deleteWordBackward"),
    ("deleteWordForward", "tui.editor.deleteWordForward"),
    ("deleteToLineStart", "tui.editor.deleteToLineStart"),
    ("deleteToLineEnd", "tui.editor.deleteToLineEnd"),
    ("yank", "tui.editor.yank"),
    ("yankPop", "tui.editor.yankPop"),
    ("undo", "tui.editor.undo"),
    ("newLine", "tui.input.newLine"),
    ("submit", "tui.input.submit"),
    ("tab", "tui.input.tab"),
    ("copy", "tui.input.copy"),
    ("selectUp", "tui.select.up"),
    ("selectDown", "tui.select.down"),
    ("selectPageUp", "tui.select.pageUp"),
    ("selectPageDown", "tui.select.pageDown"),
    ("selectConfirm", "tui.select.confirm"),
    ("selectCancel", "tui.select.cancel"),
    ("interrupt", "app.interrupt"),
    ("clear", "app.clear"),
    ("exit", "app.exit"),
    ("suspend", "app.suspend"),
    ("cycleThinkingLevel", "app.thinking.cycle"),
    ("cycleModelForward", "app.model.cycleForward"),
    ("cycleModelBackward", "app.model.cycleBackward"),
    ("selectModel", "app.model.select"),
    ("expandTools", "app.tools.expand"),
    ("toggleThinking", "app.thinking.toggle"),
    ("toggleSessionNamedFilter", "app.session.toggleNamedFilter"),
    ("externalEditor", "app.editor.external"),
    ("followUp", "app.message.followUp"),
    ("dequeue", "app.message.dequeue"),
    ("pasteImage", "app.clipboard.pasteImage"),
    ("newSession", "app.session.new"),
    ("tree", "app.session.tree"),
    ("fork", "app.session.fork"),
    ("resume", "app.session.resume"),
    ("treeFoldOrUp", "app.tree.foldOrUp"),
    ("treeUnfoldOrDown", "app.tree.unfoldOrDown"),
    ("treeEditLabel", "app.tree.editLabel"),
    ("treeToggleLabelTimestamp", "app.tree.toggleLabelTimestamp"),
    ("toggleSessionPath", "app.session.togglePath"),
    ("toggleSessionSort", "app.session.toggleSort"),
    ("renameSession", "app.session.rename"),
    ("deleteSession", "app.session.delete"),
    ("deleteSessionNoninvasive", "app.session.deleteNoninvasive"),
];

const OBJECT_PROTO_TARGETS: [(&str, &str); 12] = [
    ("toString", "function toString() {\n    [native code]\n}"),
    ("toLocaleString", "function toLocaleString() {\n    [native code]\n}"),
    ("valueOf", "function valueOf() {\n    [native code]\n}"),
    ("hasOwnProperty", "function hasOwnProperty() {\n    [native code]\n}"),
    ("propertyIsEnumerable", "function propertyIsEnumerable() {\n    [native code]\n}"),
    ("isPrototypeOf", "function isPrototypeOf() {\n    [native code]\n}"),
    ("__defineGetter__", "function __defineGetter__() {\n    [native code]\n}"),
    ("__defineSetter__", "function __defineSetter__() {\n    [native code]\n}"),
    ("__lookupGetter__", "function __lookupGetter__() {\n    [native code]\n}"),
    ("__lookupSetter__", "function __lookupSetter__() {\n    [native code]\n}"),
    ("__proto__", "[object Object]"),
    ("constructor", "function Object() {\n    [native code]\n}"),
];

fn legacy_target(key: &str) -> Option<&'static str> {
    KEYBINDING_NAME_MIGRATIONS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, t)| *t)
        .or_else(|| OBJECT_PROTO_TARGETS.iter().find(|(k, _)| *k == key).map(|(_, t)| *t))
}

pub fn keybindings_key_order() -> Vec<String> {
    pi_tui::keybindings::tui_keybindings()
        .iter()
        .map(|(id, _)| id.clone())
        .chain(APP_KEYBINDINGS.iter().map(|(id, _)| (*id).to_string()))
        .collect()
}

pub fn migrate_keybindings_config(raw_config: &Map<String, Value>) -> (Map<String, Value>, bool) {
    let mut config = Map::new();
    let mut migrated = false;

    for (key, value) in raw_config {
        let next_key = legacy_target(key).unwrap_or(key.as_str());
        if next_key != key.as_str() {
            migrated = true;
        }
        if key.as_str() != next_key && raw_config.contains_key(next_key) {
            migrated = true;
            continue;
        }
        config.insert(next_key.to_string(), value.clone());
    }

    (order_keybindings_config(&config), migrated)
}

pub fn order_keybindings_config(config: &Map<String, Value>) -> Map<String, Value> {
    let mut ordered = Map::new();
    for keybinding in keybindings_key_order() {
        if let Some(value) = config.get(keybinding.as_str()) {
            ordered.insert(keybinding, value.clone());
        }
    }

    let mut extras: Vec<&String> = config
        .keys()
        .filter(|key| !ordered.contains_key(key.as_str()))
        .collect();
    extras.sort_by(|a, b| js_cmp_str(a, b));
    for key in extras {
        ordered.insert(key.clone(), config[key].clone());
    }

    ordered
}

pub fn to_keybindings_config(value: &Map<String, Value>) -> Map<String, Value> {
    let schema = crate::key_id_schema::keybinding_value_schema();
    let mut config = Map::new();
    for (key, binding) in value {
        if key == "$schema" {
            continue;
        }
        if key == "__proto__" {
            continue;
        }
        if crate::typebox::check(&schema, binding) {
            config.insert(key.clone(), binding.clone());
        }
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn migrations_table_shape() {
        assert_eq!(KEYBINDING_NAME_MIGRATIONS.len(), 59);
        let order = keybindings_key_order();
        assert_eq!(order.len(), 90);
        for (_, target) in KEYBINDING_NAME_MIGRATIONS {
            assert!(
                order.iter().any(|k| k == target),
                "target {target} must be a KEYBINDINGS id"
            );
        }
    }

    #[test]
    fn use_windows_cases() {
        assert!(use_windows_keybindings("win32", None, None));
        assert!(use_windows_keybindings("win32", Some("x"), None));
        assert!(use_windows_keybindings("linux", Some("Ubuntu"), None));
        assert!(use_windows_keybindings("linux", Some("0"), None));
        assert!(!use_windows_keybindings("linux", Some(""), None));
        assert!(use_windows_keybindings("linux", None, Some("/run/WSL/1_interop")));
        assert!(!use_windows_keybindings("linux", None, None));
        assert!(!use_windows_keybindings("darwin", Some("Ubuntu"), None));
    }

    #[test]
    fn migrate_and_order() {
        let raw = v(r#"{"zz.custom":1,"app.session.new":[],"tui.editor.undo":"ctrl+-","$schema":"x"}"#);
        let (config, migrated) = migrate_keybindings_config(raw.as_object().unwrap());
        assert!(!migrated);
        let keys: Vec<&str> = config.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["tui.editor.undo", "app.session.new", "$schema", "zz.custom"]);

        let raw = v(r#"{"tab":"a","tui.input.tab":"b"}"#);
        let (config, migrated) = migrate_keybindings_config(raw.as_object().unwrap());
        assert!(migrated);
        assert_eq!(config.get("tui.input.tab").unwrap(), &json!("b"));
        assert_eq!(config.len(), 1);

        let raw = v(r#"{"cursorUp":"ctrl+e","tui.editor.cursorUp":"ctrl+u","submit":"enter"}"#);
        let (config, migrated) = migrate_keybindings_config(raw.as_object().unwrap());
        assert!(migrated);
        assert_eq!(config.get("tui.editor.cursorUp").unwrap(), &json!("ctrl+u"));
        assert_eq!(config.get("tui.input.submit").unwrap(), &json!("enter"));
        assert_eq!(config.len(), 2);
    }

    #[test]
    fn proto_quirk_migrate_vs_toconfig() {
        let raw = v(r#"{"__proto__":{"evil":1},"submit":"enter"}"#);
        let (config, migrated) = migrate_keybindings_config(raw.as_object().unwrap());
        assert!(migrated);
        let keys: Vec<&str> = config.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["tui.input.submit", "[object Object]"]);
        assert_eq!(config.get("[object Object]").unwrap(), &json!({"evil": 1}));

        let raw = v(r#"{"__proto__":"ctrl+n","app.clear":"ctrl+c"}"#);
        let config = to_keybindings_config(raw.as_object().unwrap());
        let keys: Vec<&str> = config.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["app.clear"]);

        let raw = v(r#"{"app.session.new":42,"bad.key":"not-a-key","extension.action":"ctrl+n"}"#);
        let config = to_keybindings_config(raw.as_object().unwrap());
        assert_eq!(config.len(), 1);
        assert_eq!(config.get("extension.action").unwrap(), &json!("ctrl+n"));
    }
}

pub fn app_keybindings(
    platform: &str,
    windows_keybindings: bool,
) -> pi_tui::keybindings::KeybindingDefinitions {
    let def = |default_keys: &[&str], description: &str| pi_tui::keybindings::KeybindingDefinition {
        default_keys: default_keys.iter().map(|s| s.to_string()).collect(),
        description: Some(description.to_string()),
    };
    let empty = pi_tui::keybindings::KeybindingDefinition {
        default_keys: Vec::new(),
        description: None,
    };
    let _ = &empty;
    let darwin = platform == "darwin";
    vec![
        ("app.interrupt".to_string(), def(&["escape"], "Cancel or abort")),
        ("app.clear".to_string(), def(&["ctrl+c"], "Clear editor")),
        ("app.exit".to_string(), def(&["ctrl+d"], "Exit when editor is empty")),
        (
            "app.suspend".to_string(),
            if platform == "win32" {
                def(&[], "Suspend to background")
            } else {
                def(&["ctrl+z"], "Suspend to background")
            },
        ),
        ("app.thinking.cycle".to_string(), def(&["shift+tab"], "Cycle thinking level")),
        ("app.thinking.save".to_string(), def(&["ctrl+s"], "Save thinking level")),
        ("app.model.cycleForward".to_string(), def(&["ctrl+p"], "Cycle to next model")),
        (
            "app.model.cycleBackward".to_string(),
            if windows_keybindings {
                def(&["alt+p"], "Cycle to previous model")
            } else {
                def(&["shift+ctrl+p"], "Cycle to previous model")
            },
        ),
        ("app.model.select".to_string(), def(&["ctrl+l"], "Open model selector")),
        ("app.tools.expand".to_string(), def(&["ctrl+o"], "Toggle tool output")),
        ("app.thinking.toggle".to_string(), def(&["ctrl+t"], "Toggle thinking blocks")),
        (
            "app.session.toggleNamedFilter".to_string(),
            def(&["ctrl+n"], "Toggle named session filter"),
        ),
        ("app.editor.external".to_string(), def(&["ctrl+g"], "Open external editor")),
        (
            "app.message.copy".to_string(),
            def(&["ctrl+x"], "Copy selection or last assistant message"),
        ),
        (
            "app.message.followUp".to_string(),
            if windows_keybindings {
                def(&["ctrl+q"], "Queue follow-up message")
            } else {
                def(&["alt+enter"], "Queue follow-up message")
            },
        ),
        (
            "app.message.dequeue".to_string(),
            if windows_keybindings {
                def(&["alt+q"], "Restore queued messages")
            } else {
                def(&["alt+up"], "Restore queued messages")
            },
        ),
        (
            "app.clipboard.pasteImage".to_string(),
            if windows_keybindings {
                def(&["alt+v"], "Paste files on macOS, images, or text from clipboard")
            } else {
                def(&["ctrl+v"], "Paste files on macOS, images, or text from clipboard")
            },
        ),
        ("app.session.new".to_string(), def(&[], "Start a new session")),
        ("app.session.tree".to_string(), def(&[], "Open session tree")),
        ("app.session.fork".to_string(), def(&[], "Fork current session")),
        ("app.session.resume".to_string(), def(&[], "Resume a session")),
        (
            "app.tree.foldOrUp".to_string(),
            if darwin {
                def(&["alt+left", "ctrl+left"], "Fold tree branch or move up")
            } else {
                def(&["ctrl+left", "alt+left"], "Fold tree branch or move up")
            },
        ),
        (
            "app.tree.unfoldOrDown".to_string(),
            if darwin {
                def(&["alt+right", "ctrl+right"], "Unfold tree branch or move down")
            } else {
                def(&["ctrl+right", "alt+right"], "Unfold tree branch or move down")
            },
        ),
        ("app.tree.editLabel".to_string(), def(&["shift+l"], "Edit tree label")),
        ("app.tree.toggleLabelTimestamp".to_string(), def(&["shift+t"], "Toggle tree label timestamps")),
        ("app.session.togglePath".to_string(), def(&["ctrl+p"], "Toggle session path display")),
        ("app.session.toggleSort".to_string(), def(&["ctrl+s"], "Toggle session sort mode")),
        ("app.session.rename".to_string(), def(&["ctrl+r"], "Rename session")),
        ("app.session.delete".to_string(), def(&["ctrl+d"], "Delete session")),
        (
            "app.session.deleteNoninvasive".to_string(),
            def(&["ctrl+backspace"], "Delete session when query is empty"),
        ),
        ("app.models.save".to_string(), def(&["ctrl+s"], "Save model selection")),
        ("app.models.enableAll".to_string(), def(&["ctrl+a"], "Enable all models")),
        ("app.models.clearAll".to_string(), def(&["ctrl+x"], "Clear all models")),
        ("app.models.toggleProvider".to_string(), def(&["ctrl+p"], "Toggle all models for provider")),
        ("app.models.reorderUp".to_string(), def(&["alt+up"], "Move model up in order")),
        ("app.models.reorderDown".to_string(), def(&["alt+down"], "Move model down in order")),
        ("app.tree.filter.default".to_string(), def(&["ctrl+d"], "Tree filter: default view")),
        ("app.tree.filter.noTools".to_string(), def(&["ctrl+t"], "Tree filter: hide tool results")),
        ("app.tree.filter.userOnly".to_string(), def(&["ctrl+u"], "Tree filter: user messages only")),
        ("app.tree.filter.labeledOnly".to_string(), def(&["ctrl+l"], "Tree filter: labeled entries only")),
        ("app.tree.filter.all".to_string(), def(&["ctrl+a"], "Tree filter: show all entries")),
        ("app.tree.filter.cycleForward".to_string(), def(&["ctrl+o"], "Tree filter: cycle forward")),
        ("app.tree.filter.cycleBackward".to_string(), def(&["shift+ctrl+o"], "Tree filter: cycle backward")),
    ]
}

pub fn merged_keybindings(
    platform: &str,
    windows_keybindings: bool,
) -> pi_tui::keybindings::KeybindingDefinitions {
    let mut defs = pi_tui::keybindings::tui_keybindings();
    defs.extend(app_keybindings(platform, windows_keybindings));
    defs
}
