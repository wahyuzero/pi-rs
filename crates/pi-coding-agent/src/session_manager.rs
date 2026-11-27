use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::session_projection::{self, LeafId};
use crate::utils::paths::normalize_path;

pub const CURRENT_SESSION_VERSION: u32 = 3;

pub fn assert_valid_session_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    if bytes.is_empty() {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".to_string());
    }
    let is_alnum = |b: u8| b.is_ascii_alphanumeric();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".to_string());
    }
    for &b in bytes {
        if !is_alnum(b) && b != b'.' && b != b'_' && b != b'-' {
            return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".to_string());
        }
    }
    Ok(())
}

pub fn create_session_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("sess-{now:x}")
}

/// SessionHeader (session-manager.ts:233-240).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHeader {
    #[serde(rename = "type")]
    pub entry_type: String,
    pub version: u32,
    pub id: String,
    pub timestamp: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "parentSession")]
    pub parent_session: Option<String>,
}

pub struct SessionManager {
    session_id: String,
    session_file: Option<PathBuf>,
    session_dir: PathBuf,
    cwd: String,
    persist: bool,
    file_entries: Vec<Value>,
    by_id: HashMap<String, Value>,
    labels_by_id: HashMap<String, String>,
    label_timestamps_by_id: HashMap<String, String>,
    leaf_id: Option<String>,
}

impl SessionManager {
    pub fn new(
        cwd: &str,
        session_dir: &str,
        persist: bool,
        session_id_override: Option<&str>,
        parent_session: Option<&str>,
    ) -> Result<Self, String> {
        let norm_cwd = normalize_path(cwd, &Default::default()).unwrap_or_else(|_| cwd.to_string());
        let norm_sdir = normalize_path(session_dir, &Default::default()).unwrap_or_else(|_| session_dir.to_string());
        let sdir_path = PathBuf::from(norm_sdir);

        if persist && !sdir_path.exists() {
            let _ = std::fs::create_dir_all(&sdir_path);
        }

        let mut sm = Self {
            session_id: String::new(),
            session_file: None,
            session_dir: sdir_path,
            cwd: norm_cwd,
            persist,
            file_entries: Vec::new(),
            by_id: HashMap::new(),
            labels_by_id: HashMap::new(),
            label_timestamps_by_id: HashMap::new(),
            leaf_id: None,
        };

        sm.new_session(session_id_override, parent_session)?;
        Ok(sm)
    }

    pub fn in_memory(cwd: &str) -> Self {
        Self::new(cwd, "/tmp/pi-sessions", false, None, None).expect("in_memory session manager")
    }

    pub fn open(session_file: &str, cwd: &str) -> Result<Self, String> {
        let file_path = PathBuf::from(session_file);
        if !file_path.exists() {
            return Err(format!("Session file does not exist: {session_file}"));
        }
        let file = File::open(&file_path).map_err(|e| e.to_string())?;
        let reader = BufReader::new(file);
        let mut entries = Vec::new();
        for line in reader.lines() {
            let line = line.map_err(|e| e.to_string())?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
            entries.push(val);
        }

        let norm_cwd = normalize_path(cwd, &Default::default()).unwrap_or_else(|_| cwd.to_string());
        let session_dir = file_path.parent().unwrap_or(Path::new(".")).to_path_buf();

        let mut sm = Self {
            session_id: String::new(),
            session_file: Some(file_path),
            session_dir,
            cwd: norm_cwd,
            persist: true,
            file_entries: Vec::new(),
            by_id: HashMap::new(),
            labels_by_id: HashMap::new(),
            label_timestamps_by_id: HashMap::new(),
            leaf_id: None,
        };

        if let Some(header) = entries.iter().find(|e| e.get("type").and_then(Value::as_str) == Some("session")) {
            sm.session_id = header.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            sm.file_entries = entries;
            sm.build_index();
        } else {
            sm.new_session(None, None)?;
            for e in entries {
                sm.append_entry(e)?;
            }
        }

        Ok(sm)
    }

    pub fn new_session(
        &mut self,
        session_id_override: Option<&str>,
        parent_session: Option<&str>,
    ) -> Result<Option<String>, String> {
        if let Some(id) = session_id_override {
            assert_valid_session_id(id)?;
            self.session_id = id.to_string();
        } else {
            self.session_id = create_session_id();
        }

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        let timestamp = session_projection::js_to_iso_string(now_ms).unwrap_or_default();

        let mut header = json!({
            "type": "session",
            "version": CURRENT_SESSION_VERSION,
            "id": self.session_id,
            "timestamp": timestamp,
            "cwd": self.cwd,
        });
        if let Some(parent) = parent_session {
            header.as_object_mut().unwrap().insert("parentSession".to_string(), json!(parent));
        }

        self.file_entries = vec![header.clone()];
        self.by_id.clear();
        self.labels_by_id.clear();
        self.label_timestamps_by_id.clear();
        self.leaf_id = None;

        if self.persist {
            let file_timestamp = timestamp.replace([':', '.'], "-");
            let file_name = format!("{}_{}.jsonl", file_timestamp, self.session_id);
            let sfile = self.session_dir.join(file_name);
            self.session_file = Some(sfile.clone());

            let mut f = File::create(&sfile).map_err(|e| e.to_string())?;
            let line = serde_json::to_string(&header).map_err(|e| e.to_string())?;
            writeln!(f, "{line}").map_err(|e| e.to_string())?;
            Ok(Some(sfile.to_string_lossy().to_string()))
        } else {
            Ok(None)
        }
    }

    fn build_index(&mut self) {
        self.by_id.clear();
        self.labels_by_id.clear();
        self.label_timestamps_by_id.clear();
        self.leaf_id = None;

        for entry in &self.file_entries {
            if entry.get("type").and_then(Value::as_str) == Some("session") {
                continue;
            }
            if let Some(id) = entry.get("id").and_then(Value::as_str) {
                self.by_id.insert(id.to_string(), entry.clone());
                self.leaf_id = Some(id.to_string());
                if entry.get("type").and_then(Value::as_str) == Some("label") {
                    if let Some(target_id) = entry.get("targetId").and_then(Value::as_str) {
                        if let Some(label) = entry.get("label").and_then(Value::as_str) {
                            self.labels_by_id.insert(target_id.to_string(), label.to_string());
                            if let Some(ts) = entry.get("timestamp").and_then(Value::as_str) {
                                self.label_timestamps_by_id.insert(target_id.to_string(), ts.to_string());
                            }
                        } else {
                            self.labels_by_id.remove(target_id);
                            self.label_timestamps_by_id.remove(target_id);
                        }
                    }
                }
            }
        }
    }

    pub fn get_session_id(&self) -> &str {
        &self.session_id
    }

    pub fn get_session_file(&self) -> Option<String> {
        self.session_file.as_ref().map(|p| p.to_string_lossy().to_string())
    }

    pub fn get_cwd(&self) -> &str {
        &self.cwd
    }

    pub fn get_leaf_id(&self) -> Option<&str> {
        self.leaf_id.as_deref()
    }

    pub fn get_entries(&self) -> &[Value] {
        &self.file_entries
    }

    pub fn get_entry_count(&self) -> usize {
        self.file_entries.len()
    }

    pub fn get_entry_by_id(&self, id: &str) -> Option<&Value> {
        self.by_id.get(id)
    }

    pub fn get_label(&self, target_id: &str) -> Option<&str> {
        self.labels_by_id.get(target_id).map(|s| s.as_str())
    }

    pub fn append_entry(&mut self, entry: Value) -> Result<String, String> {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Entry missing id".to_string())?
            .to_string();

        if let Some(entry_type) = entry.get("type").and_then(Value::as_str) {
            if entry_type == "label" {
                if let Some(target_id) = entry.get("targetId").and_then(Value::as_str) {
                    if let Some(label) = entry.get("label").and_then(Value::as_str) {
                        self.labels_by_id.insert(target_id.to_string(), label.to_string());
                        if let Some(ts) = entry.get("timestamp").and_then(Value::as_str) {
                            self.label_timestamps_by_id.insert(target_id.to_string(), ts.to_string());
                        }
                    } else {
                        self.labels_by_id.remove(target_id);
                        self.label_timestamps_by_id.remove(target_id);
                    }
                }
            }
        }

        self.by_id.insert(id.clone(), entry.clone());
        self.leaf_id = Some(id.clone());
        self.file_entries.push(entry.clone());

        if self.persist {
            if let Some(ref path) = self.session_file {
                let mut f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| e.to_string())?;
                let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
                writeln!(f, "{line}").map_err(|e| e.to_string())?;
            }
        }

        Ok(id)
    }

    pub fn append_message(&mut self, message: Value) -> Result<String, String> {
        let id = format!("{:x}", self.file_entries.len() + 1);
        let parent_id = self.leaf_id.clone();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        let timestamp = session_projection::js_to_iso_string(now_ms).unwrap_or_default();

        let mut entry = json!({
            "type": "message",
            "id": id,
            "timestamp": timestamp,
            "message": message,
        });
        if let Some(pid) = parent_id {
            entry.as_object_mut().unwrap().insert("parentId".to_string(), json!(pid));
        }
        self.append_entry(entry)
    }

    pub fn append_custom_entry(&mut self, custom_type: &str, data: Value) -> Result<String, String> {
        let id = format!("{:x}", self.file_entries.len() + 1);
        let parent_id = self.leaf_id.clone();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        let timestamp = session_projection::js_to_iso_string(now_ms).unwrap_or_default();

        let mut entry = json!({
            "type": "custom",
            "customType": custom_type,
            "id": id,
            "timestamp": timestamp,
            "data": data,
        });
        if let Some(pid) = parent_id {
            entry.as_object_mut().unwrap().insert("parentId".to_string(), json!(pid));
        }
        self.append_entry(entry)
    }

    pub fn append_model_change(&mut self, provider: Option<&str>, model_id: &str) -> Result<String, String> {
        let id = format!("{:x}", self.file_entries.len() + 1);
        let parent_id = self.leaf_id.clone();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        let timestamp = session_projection::js_to_iso_string(now_ms).unwrap_or_default();

        let mut entry = json!({
            "type": "model_change",
            "id": id,
            "timestamp": timestamp,
            "modelId": model_id,
        });
        if let Some(prov) = provider {
            entry.as_object_mut().unwrap().insert("provider".to_string(), json!(prov));
        }
        if let Some(pid) = parent_id {
            entry.as_object_mut().unwrap().insert("parentId".to_string(), json!(pid));
        }
        self.append_entry(entry)
    }

    pub fn get_session_path(&self) -> Vec<Value> {
        let leaf = match self.leaf_id {
            Some(ref id) => LeafId::Id(id),
            None => LeafId::Absent,
        };
        session_projection::build_session_path(&self.file_entries, leaf)
    }

    pub fn get_context_entries(&self) -> Result<Vec<Value>, String> {
        let leaf = match self.leaf_id {
            Some(ref id) => LeafId::Id(id),
            None => LeafId::Absent,
        };
        session_projection::build_context_entries_pure(&self.file_entries, leaf)
    }

    pub fn get_branch(&self, from_id: Option<&Value>) -> Vec<Value> {
        session_projection::get_branch(&self.file_entries, from_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_session_ids() {
        assert!(assert_valid_session_id("a").is_ok());
        assert!(assert_valid_session_id("session-123_abc.xyz").is_ok());
        assert!(assert_valid_session_id("").is_err());
        assert!(assert_valid_session_id("-abc").is_err());
        assert!(assert_valid_session_id("abc-").is_err());
        assert!(assert_valid_session_id("abc/def").is_err());
    }

    #[test]
    fn test_session_manager_in_memory_lifecycle() {
        let mut sm = SessionManager::in_memory("/tmp/project");
        assert_eq!(sm.get_cwd(), "/tmp/project");
        assert_eq!(sm.get_entries().len(), 1);
        assert_eq!(sm.get_entries()[0]["type"], "session");
        assert!(sm.get_leaf_id().is_none());

        let msg_id = sm.append_message(json!({"role": "user", "content": "hello"})).unwrap();
        assert_eq!(sm.get_leaf_id(), Some(msg_id.as_str()));
        assert_eq!(sm.get_entries().len(), 2);

        let custom_id = sm.append_custom_entry("my_type", json!({"x": 1})).unwrap();
        assert_eq!(sm.get_leaf_id(), Some(custom_id.as_str()));
        assert_eq!(sm.get_entries().len(), 3);

        let path = sm.get_session_path();
        assert_eq!(path.len(), 2);
    }
}
