use std::sync::Mutex;

use crate::keys::matches_key;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingDefinition {
    pub default_keys: Vec<String>,
    pub description: Option<String>,
}

/// `KeybindingDefinitions` — Record<string, definition> (insertion order).
pub type KeybindingDefinitions = Vec<(String, KeybindingDefinition)>;

pub type KeybindingsConfig = serde_json::Map<String, serde_json::Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingConflict {
    pub key: String,
    pub keybindings: Vec<String>,
}

pub fn tui_keybindings() -> KeybindingDefinitions {
    let def = |default_keys: &[&str], description: &str| KeybindingDefinition {
        default_keys: default_keys.iter().map(|s| s.to_string()).collect(),
        description: Some(description.to_string()),
    };
    vec![
        ("tui.editor.cursorUp".into(), def(&["up"], "Move cursor up")),
        ("tui.editor.cursorDown".into(), def(&["down"], "Move cursor down")),
        (
            "tui.editor.historyPrevious".into(),
            def(&[], "Select previous prompt history entry"),
        ),
        (
            "tui.editor.historyNext".into(),
            def(&[], "Select next prompt history entry"),
        ),
        (
            "tui.editor.cursorLeft".into(),
            def(&["left", "ctrl+b"], "Move cursor left"),
        ),
        (
            "tui.editor.cursorRight".into(),
            def(&["right", "ctrl+f"], "Move cursor right"),
        ),
        (
            "tui.editor.cursorWordLeft".into(),
            def(&["alt+left", "ctrl+left", "alt+b"], "Move cursor word left"),
        ),
        (
            "tui.editor.cursorWordRight".into(),
            def(&["alt+right", "ctrl+right", "alt+f"], "Move cursor word right"),
        ),
        (
            "tui.editor.cursorLineStart".into(),
            def(&["home", "ctrl+a"], "Move to line start"),
        ),
        (
            "tui.editor.cursorLineEnd".into(),
            def(&["end", "ctrl+e"], "Move to line end"),
        ),
        (
            "tui.editor.jumpForward".into(),
            def(&["ctrl+]"], "Jump forward to character"),
        ),
        (
            "tui.editor.jumpBackward".into(),
            def(&["ctrl+alt+]"], "Jump backward to character"),
        ),
        (
            "tui.editor.pageUp".into(),
            def(&["pageUp", "ctrl+pageUp"], "Page up"),
        ),
        (
            "tui.editor.pageDown".into(),
            def(&["pageDown", "ctrl+pageDown"], "Page down"),
        ),
        (
            "tui.editor.deleteCharBackward".into(),
            def(&["backspace"], "Delete character backward"),
        ),
        (
            "tui.editor.deleteCharForward".into(),
            def(&["delete", "ctrl+d"], "Delete character forward"),
        ),
        (
            "tui.editor.deleteWordBackward".into(),
            def(&["ctrl+w", "alt+backspace"], "Delete word backward"),
        ),
        (
            "tui.editor.deleteWordForward".into(),
            def(&["alt+d", "alt+delete"], "Delete word forward"),
        ),
        (
            "tui.editor.deleteToLineStart".into(),
            def(&["ctrl+u"], "Delete to line start"),
        ),
        (
            "tui.editor.deleteToLineEnd".into(),
            def(&["ctrl+k"], "Delete to line end"),
        ),
        ("tui.editor.yank".into(), def(&["ctrl+y"], "Yank")),
        ("tui.editor.yankPop".into(), def(&["alt+y"], "Yank pop")),
        ("tui.editor.undo".into(), def(&["ctrl+-"], "Undo")),
        (
            "tui.input.newLine".into(),
            def(&["shift+enter", "ctrl+j"], "Insert newline"),
        ),
        ("tui.input.submit".into(), def(&["enter"], "Submit input")),
        ("tui.input.tab".into(), def(&["tab"], "Tab / autocomplete")),
        ("tui.input.copy".into(), def(&["ctrl+c"], "Copy selection")),
        ("tui.select.up".into(), def(&["up"], "Move selection up")),
        ("tui.select.down".into(), def(&["down"], "Move selection down")),
        ("tui.select.pageUp".into(), def(&["pageUp"], "Selection page up")),
        (
            "tui.select.pageDown".into(),
            def(&["pageDown"], "Selection page down"),
        ),
        ("tui.select.confirm".into(), def(&["enter"], "Confirm selection")),
        (
            "tui.select.cancel".into(),
            def(&["escape", "ctrl+c"], "Cancel selection"),
        ),
        (
            "tui.altScreen.pageUp".into(),
            def(&["pageUp"], "Scroll viewport up one page"),
        ),
        (
            "tui.altScreen.pageDown".into(),
            def(&["pageDown"], "Scroll viewport down one page"),
        ),
        (
            "tui.altScreen.halfPageUp".into(),
            def(&[], "Scroll viewport up half a page"),
        ),
        (
            "tui.altScreen.halfPageDown".into(),
            def(&[], "Scroll viewport down half a page"),
        ),
        (
            "tui.altScreen.lineUp".into(),
            def(&[], "Scroll viewport up one line"),
        ),
        (
            "tui.altScreen.lineDown".into(),
            def(&[], "Scroll viewport down one line"),
        ),
        (
            "tui.altScreen.previousPrompt".into(),
            def(
                &["ctrl+shift+up", "ctrl+up"],
                "Jump to previous semantic prompt",
            ),
        ),
        (
            "tui.altScreen.nextPrompt".into(),
            def(&["ctrl+shift+down", "ctrl+down"], "Jump to next semantic prompt"),
        ),
        (
            "tui.altScreen.search".into(),
            def(&["ctrl+shift+f"], "Search the primary scroll view"),
        ),
        (
            "tui.altScreen.searchNext".into(),
            def(&["enter", "ctrl+g"], "Select the next search match"),
        ),
        (
            "tui.altScreen.searchPrevious".into(),
            def(
                &["shift+enter", "ctrl+shift+g"],
                "Select the previous search match",
            ),
        ),
        (
            "tui.altScreen.searchClose".into(),
            def(&["escape"], "Close transcript search"),
        ),
        (
            "tui.altScreen.top".into(),
            def(&["ctrl+home"], "Scroll viewport to top"),
        ),
        (
            "tui.altScreen.bottom".into(),
            def(&["ctrl+end"], "Scroll viewport to bottom"),
        ),
    ]
}

fn normalize_keys(keys: Option<&serde_json::Value>) -> Vec<String> {
    let Some(keys) = keys else {
        return Vec::new();
    };
    if keys.is_null() {
        return Vec::new();
    }
    let key_list: Vec<String> = match keys {
        serde_json::Value::Array(items) => items
            .iter()
            .filter(|v| v.is_string())
            .map(|v| v.as_str().expect("string guarded").to_string())
            .collect(),
        serde_json::Value::String(s) => vec![s.clone()],
        _ => return Vec::new(),
    };
    let mut seen: Vec<String> = Vec::new();
    let mut result: Vec<String> = Vec::new();
    for key in key_list {
        if !seen.contains(&key) {
            seen.push(key.clone());
            result.push(key);
        }
    }
    result
}

#[derive(Debug, Clone)]
pub struct KeybindingsManager {
    definitions: KeybindingDefinitions,
    user_bindings: KeybindingsConfig,
    keys_by_id: Vec<(String, Vec<String>)>,
    conflicts: Vec<KeybindingConflict>,
}

impl KeybindingsManager {
    /// `constructor(definitions, userBindings = {})`.
    pub fn new(definitions: KeybindingDefinitions, user_bindings: KeybindingsConfig) -> Self {
        let mut manager = Self {
            definitions,
            user_bindings,
            keys_by_id: Vec::new(),
            conflicts: Vec::new(),
        };
        manager.rebuild();
        manager
    }

    fn rebuild(&mut self) {
        self.keys_by_id.clear();
        self.conflicts.clear();

        // userClaims: Map<KeyId, Set<Keybinding>> — insertion order.
        let mut user_claims: Vec<(String, Vec<String>)> = Vec::new();
        for (keybinding, keys) in &self.user_bindings {
            if !self.definitions.iter().any(|(id, _)| id == keybinding) {
                continue;
            }
            for key in normalize_keys(Some(keys)) {
                match user_claims.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, claimants)) => {
                        if !claimants.contains(keybinding) {
                            claimants.push(keybinding.clone());
                        }
                    }
                    None => {
                        user_claims.push((key, vec![keybinding.clone()]));
                    }
                }
            }
        }

        for (key, keybindings) in &user_claims {
            if keybindings.len() > 1 {
                self.conflicts.push(KeybindingConflict {
                    key: key.clone(),
                    keybindings: keybindings.clone(),
                });
            }
        }

        for (id, definition) in &self.definitions {
            let user_keys = self.user_bindings.get(id);
            let keys = match user_keys {
                None | Some(serde_json::Value::Null) => {
                    let defaults = serde_json::Value::Array(
                        definition
                            .default_keys
                            .iter()
                            .map(|k| serde_json::Value::String(k.clone()))
                            .collect(),
                    );
                    normalize_keys(Some(&defaults))
                }
                Some(v) => normalize_keys(Some(v)),
            };
            self.keys_by_id.push((id.clone(), keys));
        }
    }

    /// `matches(data, keybinding)`.
    pub fn matches(&self, data: &str, keybinding: &str) -> bool {
        static EMPTY: Vec<String> = Vec::new();
        let keys = self
            .keys_by_id
            .iter()
            .find(|(id, _)| id == keybinding)
            .map(|(_, keys)| keys)
            .unwrap_or(&EMPTY);
        for key in keys {
            if matches_key(data, key) {
                return true;
            }
        }
        false
    }

    /// `getKeys(keybinding)`.
    pub fn get_keys(&self, keybinding: &str) -> Vec<String> {
        self.keys_by_id
            .iter()
            .find(|(id, _)| id == keybinding)
            .map(|(_, keys)| keys.clone())
            .unwrap_or_default()
    }

    pub fn get_definition(&self, keybinding: &str) -> Option<&KeybindingDefinition> {
        self.definitions
            .iter()
            .find(|(id, _)| id == keybinding)
            .map(|(_, d)| d)
    }

    /// `getConflicts()`.
    pub fn get_conflicts(&self) -> Vec<KeybindingConflict> {
        self.conflicts.clone()
    }

    /// `setUserBindings(userBindings)` → rebuild.
    pub fn set_user_bindings(&mut self, user_bindings: KeybindingsConfig) {
        self.user_bindings = user_bindings;
        self.rebuild();
    }

    /// `getUserBindings()`.
    pub fn get_user_bindings(&self) -> KeybindingsConfig {
        self.user_bindings.clone()
    }

    pub fn get_resolved_bindings(&self) -> KeybindingsConfig {
        let mut resolved = KeybindingsConfig::new();
        for (id, definition) in &self.definitions {
            let keys = self
                .keys_by_id
                .iter()
                .find(|(kid, _)| kid == id)
                .map(|(_, keys)| keys)
                .unwrap_or(&definition.default_keys);
            let value = if keys.len() == 1 {
                serde_json::Value::String(keys[0].clone())
            } else {
                serde_json::Value::Array(
                    keys.iter()
                        .map(|k| serde_json::Value::String(k.clone()))
                        .collect(),
                )
            };
            resolved.insert(id.clone(), value);
        }
        resolved
    }
}

static GLOBAL_KEYBINDINGS: Mutex<Option<KeybindingsManager>> = Mutex::new(None);

/// `setKeybindings(keybindings)`.
pub fn set_keybindings(keybindings: KeybindingsManager) {
    let mut global = GLOBAL_KEYBINDINGS.lock().expect("healthy mutex");
    *global = Some(keybindings);
}

pub fn get_keybindings() -> KeybindingsManager {
    let mut global = GLOBAL_KEYBINDINGS.lock().expect("healthy mutex");
    global.get_or_insert_with(|| KeybindingsManager::new(tui_keybindings(), KeybindingsConfig::new()))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_overrides() {
        let mut config = KeybindingsConfig::new();
        config.insert("tui.editor.cursorLeft".into(), json!("ctrl+s"));
        let manager = KeybindingsManager::new(tui_keybindings(), config);
        assert_eq!(manager.get_keys("tui.editor.cursorLeft"), vec!["ctrl+s"]);
        assert_eq!(
            manager.get_keys("tui.editor.cursorRight"),
            vec!["right", "ctrl+f"]
        );
        assert!(manager.matches("\x13", "tui.editor.cursorLeft"));
        assert_eq!(manager.get_conflicts(), vec![]);
    }

    #[test]
    fn conflicts_detected_in_order() {
        let mut config = KeybindingsConfig::new();
        config.insert("tui.editor.cursorLeft".into(), json!(["ctrl+q", "ctrl+w"]));
        config.insert("tui.editor.yank".into(), json!("ctrl+q"));
        let manager = KeybindingsManager::new(tui_keybindings(), config);
        let conflicts = manager.get_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].key, "ctrl+q");
        assert_eq!(conflicts[0].keybindings, vec!["tui.editor.cursorLeft", "tui.editor.yank"]);
    }

    #[test]
    fn explicit_null_falls_back_to_defaults() {
        let mut config = KeybindingsConfig::new();
        config.insert("tui.editor.cursorLeft".into(), serde_json::Value::Null);
        let manager = KeybindingsManager::new(tui_keybindings(), config);
        assert_eq!(
            manager.get_keys("tui.editor.cursorLeft"),
            vec!["left", "ctrl+b"]
        );
    }
}
