use serde_json::{Map, Value};

use crate::abort::AbortSignalLike;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelsStoreEntry {
    pub models: Vec<Value>,
    pub last_modified: Option<f64>,
    pub checked_at: Option<f64>,
    pub etag: Option<String>,
}

impl ModelsStoreEntry {
    pub fn from_value(value: &Value) -> Result<ModelsStoreEntry, String> {
        let Some(map) = value.as_object() else {
            return Err("entry must be an object".to_string());
        };
        let models = match map.get("models") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => return Err("models must be an array".to_string()),
        };
        let get_f64 = |key: &str| -> Result<Option<f64>, String> {
            match map.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Number(n)) => Ok(n.as_f64()),
                Some(_) => Err(format!("{} must be a number", key)),
            }
        };
        let last_modified = get_f64("lastModified")?;
        let checked_at = get_f64("checkedAt")?;
        let etag = match map.get("etag") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err("etag must be a string".to_string()),
        };
        Ok(ModelsStoreEntry { models, last_modified, checked_at, etag })
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("models".to_string(), Value::Array(self.models.clone()));
        if let Some(v) = self.last_modified {
            map.insert("lastModified".to_string(), serde_json::json!(v));
        }
        if let Some(v) = self.checked_at {
            map.insert("checkedAt".to_string(), serde_json::json!(v));
        }
        if let Some(v) = &self.etag {
            map.insert("etag".to_string(), Value::String(v.clone()));
        }
        Value::Object(map)
    }
}

#[derive(Debug, Default)]
pub struct InMemoryModelsStore {
    entries: Vec<(String, ModelsStoreEntry)>,
}

impl InMemoryModelsStore {
    pub fn new() -> InMemoryModelsStore {
        InMemoryModelsStore::default()
    }

    pub fn read(
        &self,
        provider_id: &str,
        signal: Option<&AbortSignalLike>,
    ) -> Result<Option<ModelsStoreEntry>, crate::lazy::LazyError> {
        signal
            .map(|s| s.throw_if_aborted())
            .unwrap_or(Ok(()))?;
        Ok(self
            .entries
            .iter()
            .find(|(id, _)| id == provider_id)
            .map(|(_, entry)| entry.clone()))
    }

    pub fn write(
        &mut self,
        provider_id: &str,
        entry: &ModelsStoreEntry,
        signal: Option<&AbortSignalLike>,
    ) -> Result<(), crate::lazy::LazyError> {
        signal
            .map(|s| s.throw_if_aborted())
            .unwrap_or(Ok(()))?;
        let cloned = entry.clone();
        if let Some(slot) = self.entries.iter_mut().find(|(id, _)| id == provider_id) {
            slot.1 = cloned;
        } else {
            self.entries.push((provider_id.to_string(), cloned));
        }
        Ok(())
    }

    pub fn delete(
        &mut self,
        provider_id: &str,
        signal: Option<&AbortSignalLike>,
    ) -> Result<(), crate::lazy::LazyError> {
        signal
            .map(|s| s.throw_if_aborted())
            .unwrap_or(Ok(()))?;
        self.entries.retain(|(id, _)| id != provider_id);
        Ok(())
    }
}

pub fn entry_map_clone(entry: &Map<String, Value>) -> Map<String, Value> {
    entry.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(models: Vec<Value>) -> ModelsStoreEntry {
        ModelsStoreEntry { models, last_modified: None, checked_at: Some(42.0), etag: Some("\"x\"".to_string()) }
    }

    #[test]
    fn read_write_delete_roundtrip() {
        let mut store = InMemoryModelsStore::new();
        assert!(store.read("p", None).unwrap().is_none());
        store.write("p", &entry(vec![json!({"id": "m"})]), None).unwrap();
        let got = store.read("p", None).unwrap().unwrap();
        assert_eq!(got.models.len(), 1);
        assert_eq!(got.checked_at, Some(42.0));
        assert_eq!(got.etag.as_deref(), Some("\"x\""));
        store.delete("p", None).unwrap();
        assert!(store.read("p", None).unwrap().is_none());
        store.delete("p", None).unwrap(); // no-op
    }

    #[test]
    fn write_upsert_and_clone_semantics() {
        let mut store = InMemoryModelsStore::new();
        let mut e = entry(vec![json!("a")]);
        store.write("p", &e, None).unwrap();
        e.checked_at = Some(99.0);
        let got = store.read("p", None).unwrap().unwrap();
        assert_eq!(got.checked_at, Some(42.0));
        store.write("p", &entry(vec![json!("b"), json!("c")]), None).unwrap();
        assert_eq!(store.read("p", None).unwrap().unwrap().models.len(), 2);
    }

    #[test]
    fn signal_aborted_blocks_operations() {
        let mut store = InMemoryModelsStore::new();
        let signal = AbortSignalLike { aborted: true, reason: None };
        assert!(store.read("p", Some(&signal)).is_err());
        assert!(store.write("p", &entry(vec![]), Some(&signal)).is_err());
        assert!(store.delete("p", Some(&signal)).is_err());
    }

    #[test]
    fn entry_from_to_value() {
        let raw = json!({
            "models": [{"id": "m", "provider": "p"}],
            "lastModified": 1000,
            "checkedAt": 2000,
            "etag": "\"abc\""
        });
        let e = ModelsStoreEntry::from_value(&raw).unwrap();
        assert_eq!(e.models.len(), 1);
        assert_eq!(e.last_modified, Some(1000.0));
        assert_eq!(e.checked_at, Some(2000.0));
        assert_eq!(e.etag.as_deref(), Some("\"abc\""));
        let back = e.to_value();
        assert_eq!(back["lastModified"], json!(1000.0));
        assert!(back.get("models").is_some());
        let e2 = ModelsStoreEntry::from_value(&json!({})).unwrap();
        assert!(e2.models.is_empty());
        assert_eq!(e2.to_value()["models"], json!([]));
        assert!(ModelsStoreEntry::from_value(&json!(5)).is_err());
        assert!(ModelsStoreEntry::from_value(&json!({"models": 5})).is_err());
    }
}
