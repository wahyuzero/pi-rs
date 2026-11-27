use std::collections::HashMap;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::get_agent_dir;
use crate::utils::paths::normalize_path;
use crate::utils::text::strip_bom;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthCredential {
    #[serde(rename = "api_key")]
    ApiKey {
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        env: Option<HashMap<String, String>>,
    },
    #[serde(rename = "oauth")]
    OAuth {
        access: String,
        refresh: String,
        expires: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialInfo {
    pub provider_id: String,
    pub credential_type: String,
}

pub trait AuthStorageBackend {
    fn read_content(&self) -> Result<Option<String>, String>;
    fn write_content(&mut self, content: &str) -> Result<(), String>;
}

pub struct FileAuthStorageBackend {
    auth_path: PathBuf,
}

impl FileAuthStorageBackend {
    pub fn new(auth_path: Option<String>) -> Self {
        let p = match auth_path {
            Some(path) => {
                let norm = normalize_path(&path, &Default::default()).unwrap_or(path);
                PathBuf::from(norm)
            }
            None => {
                let dir = get_agent_dir(None);
                Path::new(&dir).join("auth.json")
            }
        };
        Self { auth_path: p }
    }
}

impl AuthStorageBackend for FileAuthStorageBackend {
    fn read_content(&self) -> Result<Option<String>, String> {
        if !self.auth_path.exists() {
            return Ok(None);
        }
        std::fs::read_to_string(&self.auth_path)
            .map(Some)
            .map_err(|e| format!("Failed to read auth.json: {e}"))
    }

    fn write_content(&mut self, content: &str) -> Result<(), String> {
        if let Some(parent) = self.auth_path.parent() {
            if !parent.exists() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create auth directory: {e}"))?;
            }
        }
        std::fs::write(&self.auth_path, content)
            .map_err(|e| format!("Failed to write auth.json: {e}"))
    }
}

pub struct InMemoryAuthStorageBackend {
    content: Option<String>,
}

impl InMemoryAuthStorageBackend {
    pub fn new(initial: Option<String>) -> Self {
        Self { content: initial }
    }
}

impl AuthStorageBackend for InMemoryAuthStorageBackend {
    fn read_content(&self) -> Result<Option<String>, String> {
        Ok(self.content.clone())
    }

    fn write_content(&mut self, content: &str) -> Result<(), String> {
        self.content = Some(content.to_string());
        Ok(())
    }
}

pub struct AuthStorage {
    backend: Box<dyn AuthStorageBackend>,
}

impl AuthStorage {
    pub fn new(backend: Box<dyn AuthStorageBackend>) -> Self {
        Self { backend }
    }

    pub fn from_file(auth_path: Option<String>) -> Self {
        Self::new(Box::new(FileAuthStorageBackend::new(auth_path)))
    }

    pub fn in_memory(initial_data: Option<HashMap<String, AuthCredential>>) -> Self {
        let content = initial_data.and_then(|d| serde_json::to_string_pretty(&d).ok());
        Self::new(Box::new(InMemoryAuthStorageBackend::new(content)))
    }

    pub fn load_data(&self) -> Result<HashMap<String, AuthCredential>, String> {
        let raw = self.backend.read_content()?;
        let Some(content) = raw else {
            return Ok(HashMap::new());
        };
        let stripped = strip_bom(&content);
        if stripped.trim().is_empty() {
            return Ok(HashMap::new());
        }
        let parsed: Value = serde_json::from_str(stripped)
            .map_err(|e| format!("Failed to read auth.json: {e}"))?;
        let obj = parsed.as_object().ok_or_else(|| "Invalid auth.json: expected an object".to_string())?;

        let mut map = HashMap::new();
        for (provider, cred_val) in obj {
            let cred: AuthCredential = serde_json::from_value(cred_val.clone())
                .map_err(|_| format!("Invalid auth.json credential for provider \"{provider}\""))?;
            map.insert(provider.clone(), cred);
        }
        Ok(map)
    }

    pub fn read(&self, provider: &str) -> Result<Option<AuthCredential>, String> {
        let data = self.load_data()?;
        Ok(data.get(provider).cloned())
    }

    pub fn list(&self) -> Result<Vec<CredentialInfo>, String> {
        let data = self.load_data()?;
        let mut list: Vec<_> = data
            .into_iter()
            .map(|(p, c)| CredentialInfo {
                provider_id: p,
                credential_type: match c {
                    AuthCredential::ApiKey { .. } => "api_key".to_string(),
                    AuthCredential::OAuth { .. } => "oauth".to_string(),
                },
            })
            .collect();
        list.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        Ok(list)
    }

    pub fn set(&mut self, provider: &str, cred: AuthCredential) -> Result<(), String> {
        let mut data = self.load_data()?;
        data.insert(provider.to_string(), cred);
        let serialized = serde_json::to_string_pretty(&data)
            .map_err(|e| format!("Failed to serialize auth data: {e}"))?;
        self.backend.write_content(&serialized)
    }

    pub fn remove(&mut self, provider: &str) -> Result<bool, String> {
        let mut data = self.load_data()?;
        let removed = data.remove(provider).is_some();
        if removed {
            let serialized = serde_json::to_string_pretty(&data)
                .map_err(|e| format!("Failed to serialize auth data: {e}"))?;
            self.backend.write_content(&serialized)?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_storage_in_memory_basic() {
        let mut storage = AuthStorage::in_memory(None);
        assert_eq!(storage.list().unwrap().len(), 0);
        assert_eq!(storage.read("openai").unwrap(), None);

        let cred = AuthCredential::ApiKey {
            key: Some("sk-test-123".to_string()),
            env: None,
        };
        storage.set("openai", cred.clone()).unwrap();

        assert_eq!(storage.read("openai").unwrap(), Some(cred));
        let list = storage.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].provider_id, "openai");
        assert_eq!(list[0].credential_type, "api_key");

        assert!(storage.remove("openai").unwrap());
        assert_eq!(storage.read("openai").unwrap(), None);
        assert!(!storage.remove("openai").unwrap());
    }

    #[test]
    fn test_auth_storage_invalid_json() {
        let backend = InMemoryAuthStorageBackend::new(Some("not json".to_string()));
        let storage = AuthStorage::new(Box::new(backend));
        assert!(storage.load_data().is_err());
    }
}
