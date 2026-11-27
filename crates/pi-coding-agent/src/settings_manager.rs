use std::path::{Path, PathBuf};
use serde_json::{json, Map, Value};

use pi_agent_core::types::ThinkingLevel;
use crate::config::{get_agent_dir, default_pkg_view, config_dir_name};
use crate::settings_defaults::settings_defaults;
use crate::utils::paths::normalize_path;
use crate::utils::text::strip_bom;

pub fn deep_merge_settings(base: &Value, overrides: &Value) -> Value {
    match (base, overrides) {
        (Value::Object(b), Value::Object(o)) => {
            let mut result = b.clone();
            for (k, v) in o {
                if let Some(existing) = result.get(k) {
                    result.insert(k.clone(), deep_merge_settings(existing, v));
                } else {
                    result.insert(k.clone(), v.clone());
                }
            }
            Value::Object(result)
        }
        (_, other) => other.clone(),
    }
}

pub trait SettingsStorage {
    fn load_settings(&self, scope: &str) -> Option<Value>;
    fn save_settings(&mut self, scope: &str, settings: &Value) -> Result<(), String>;
}

pub struct FileSettingsStorage {
    global_path: PathBuf,
    project_path: PathBuf,
}

impl FileSettingsStorage {
    pub fn new(cwd: &str, agent_dir: &str) -> Self {
        let norm_cwd = normalize_path(cwd, &Default::default()).unwrap_or_else(|_| cwd.to_string());
        let norm_agent = normalize_path(agent_dir, &Default::default()).unwrap_or_else(|_| agent_dir.to_string());
        let cdir = config_dir_name(&default_pkg_view());
        Self {
            global_path: Path::new(&norm_agent).join("settings.json"),
            project_path: Path::new(&norm_cwd).join(cdir).join("settings.json"),
        }
    }

    fn path_for_scope(&self, scope: &str) -> &Path {
        if scope == "global" {
            &self.global_path
        } else {
            &self.project_path
        }
    }
}

impl SettingsStorage for FileSettingsStorage {
    fn load_settings(&self, scope: &str) -> Option<Value> {
        let path = self.path_for_scope(scope);
        if !path.exists() {
            return None;
        }
        let raw = std::fs::read_to_string(path).ok()?;
        let stripped = strip_bom(&raw);
        serde_json::from_str(stripped).ok()
    }

    fn save_settings(&mut self, scope: &str, settings: &Value) -> Result<(), String> {
        let path = self.path_for_scope(scope);
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create settings directory: {e}"))?;
            }
        }
        let content = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        std::fs::write(path, content).map_err(|e| format!("Failed to write settings.json: {e}"))
    }
}

pub struct InMemorySettingsStorage {
    global: Option<Value>,
    project: Option<Value>,
}

impl InMemorySettingsStorage {
    pub fn new(global: Option<Value>, project: Option<Value>) -> Self {
        Self { global, project }
    }
}

impl SettingsStorage for InMemorySettingsStorage {
    fn load_settings(&self, scope: &str) -> Option<Value> {
        if scope == "global" {
            self.global.clone()
        } else {
            self.project.clone()
        }
    }

    fn save_settings(&mut self, scope: &str, settings: &Value) -> Result<(), String> {
        if scope == "global" {
            self.global = Some(settings.clone());
        } else {
            self.project = Some(settings.clone());
        }
        Ok(())
    }
}

pub struct SettingsManager {
    pub storage: Box<dyn SettingsStorage>,
    pub global_settings: Value,
    pub project_settings: Value,
    pub settings: Value,
}

impl SettingsManager {
    pub fn new(storage: Box<dyn SettingsStorage>) -> Self {
        let global = storage.load_settings("global").unwrap_or(Value::Object(Map::new()));
        let project = storage.load_settings("project").unwrap_or(Value::Object(Map::new()));
        let defaults = settings_defaults();
        let with_global = deep_merge_settings(&defaults, &global);
        let merged = deep_merge_settings(&with_global, &project);

        Self {
            storage,
            global_settings: global,
            project_settings: project,
            settings: merged,
        }
    }

    pub fn in_memory(settings: Option<Value>) -> Self {
        let global = settings.unwrap_or(Value::Object(Map::new()));
        let storage = Box::new(InMemorySettingsStorage::new(Some(global), None));
        Self::new(storage)
    }

    pub fn create(cwd: &str, agent_dir: Option<&str>) -> Self {
        let dir = agent_dir.map(String::from).unwrap_or_else(|| get_agent_dir(None));
        let storage = Box::new(FileSettingsStorage::new(cwd, &dir));
        Self::new(storage)
    }

    pub fn get_settings(&self) -> &Value {
        &self.settings
    }

    pub fn get_model(&self) -> Option<&str> {
        self.get_default_model()
    }

    pub fn get_default_model(&self) -> Option<&str> {
        self.settings
            .get("defaultModel")
            .or_else(|| self.settings.get("model"))
            .and_then(Value::as_str)
    }

    pub fn get_thinking_level(&self) -> Option<ThinkingLevel> {
        let s = self.settings.get("thinkingLevel").and_then(Value::as_str)?;
        match s {
            "off" => Some(ThinkingLevel::Off),
            "minimal" => Some(ThinkingLevel::Minimal),
            "low" => Some(ThinkingLevel::Low),
            "medium" => Some(ThinkingLevel::Medium),
            "high" => Some(ThinkingLevel::High),
            "xhigh" => Some(ThinkingLevel::Xhigh),
            _ => None,
        }
    }

    pub fn get_steering_mode(&self) -> &str {
        self.settings
            .get("steeringMode")
            .and_then(Value::as_str)
            .unwrap_or("one-at-a-time")
    }

    pub fn set_steering_mode(&mut self, mode: &str) {
        if let Some(obj) = self.settings.as_object_mut() {
            obj.insert("steeringMode".to_string(), json!(mode));
        }
    }

    pub fn get_follow_up_mode(&self) -> &str {
        self.settings
            .get("followUpMode")
            .and_then(Value::as_str)
            .unwrap_or("one-at-a-time")
    }

    pub fn set_follow_up_mode(&mut self, mode: &str) {
        if let Some(obj) = self.settings.as_object_mut() {
            obj.insert("followUpMode".to_string(), json!(mode));
        }
    }

    pub fn get_compaction_settings(&self) -> Value {
        self.settings.get("compaction").cloned().unwrap_or(json!({}))
    }

    pub fn get_retry_settings(&self) -> Value {
        self.settings.get("retry").cloned().unwrap_or(json!({}))
    }

    pub fn get_default_tools(&self) -> Option<Vec<String>> {
        self.settings
            .get("defaultTools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deep_merge_settings() {
        let base = json!({
            "a": 1,
            "nested": {"x": 10, "y": 20}
        });
        let override_val = json!({
            "b": 2,
            "nested": {"y": 99, "z": 30}
        });
        let merged = deep_merge_settings(&base, &override_val);
        assert_eq!(merged["a"], 1);
        assert_eq!(merged["b"], 2);
        assert_eq!(merged["nested"]["x"], 10);
        assert_eq!(merged["nested"]["y"], 99);
        assert_eq!(merged["nested"]["z"], 30);
    }

    #[test]
    fn test_settings_manager_defaults_and_override() {
        let custom = json!({
            "model": "gpt-4o",
            "steeringMode": "all"
        });
        let mut sm = SettingsManager::in_memory(Some(custom));
        assert_eq!(sm.get_model(), Some("gpt-4o"));
        assert_eq!(sm.get_steering_mode(), "all");
        assert_eq!(sm.get_follow_up_mode(), "one-at-a-time");

        sm.set_steering_mode("off");
        assert_eq!(sm.get_steering_mode(), "off");
    }
}
