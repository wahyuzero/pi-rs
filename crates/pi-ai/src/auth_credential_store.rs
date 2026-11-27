use serde_json::Value;
#[cfg(test)]
use serde_json::Map;

use crate::abort::AbortSignalLike;
use crate::auth_types::CredentialInfo;
#[cfg(test)]
use crate::auth_types::Credential;
use crate::lazy::LazyError;

#[derive(Debug, Default)]
pub struct InMemoryCredentialStore {
    credentials: Vec<(String, Value)>,
}

pub type ModifyOutcome = Option<Value>;

impl InMemoryCredentialStore {
    pub fn new() -> InMemoryCredentialStore {
        InMemoryCredentialStore::default()
    }

    #[cfg(test)]
    pub(crate) fn seed_from_map(&mut self, seed: &Map<String, Value>) -> Result<(), String> {
        for (provider_id, credential) in seed {
            let parsed = Credential::from_value(credential)?;
            self.credentials.push((provider_id.clone(), parsed.to_value()));
        }
        Ok(())
    }

    fn index_of(&self, provider_id: &str) -> Option<usize> {
        self.credentials.iter().position(|(id, _)| id == provider_id)
    }

    pub fn read(
        &self,
        provider_id: &str,
        signal: Option<&AbortSignalLike>,
    ) -> Result<Option<Value>, LazyError> {
        signal
            .map(|s| s.throw_if_aborted())
            .unwrap_or(Ok(()))?;
        Ok(self
            .index_of(provider_id)
            .map(|i| self.credentials[i].1.clone()))
    }

    pub fn list(
        &self,
        signal: Option<&AbortSignalLike>,
    ) -> Result<Vec<CredentialInfo>, LazyError> {
        signal
            .map(|s| s.throw_if_aborted())
            .unwrap_or(Ok(()))?;
        Ok(self
            .credentials
            .iter()
            .map(|(id, credential)| CredentialInfo {
                provider_id: id.clone(),
                credential_type: credential
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
            .collect())
    }

    pub fn modify(
        &mut self,
        provider_id: &str,
        f: &mut dyn FnMut(Option<&Value>) -> Result<ModifyOutcome, LazyError>,
        signal: Option<&AbortSignalLike>,
    ) -> Result<Option<Value>, LazyError> {
        if let Some(s) = signal {
            s.throw_if_aborted()?;
        }
        let current = self.read(provider_id, None)?;
        let current_ref = current.as_ref();
        let next = f(current_ref)?;
        if let Some(s) = signal {
            s.throw_if_aborted()?;
        }
        let outcome = match &next {
            None => current.clone(), // undefined → entry unchanged; return current
            Some(value) => {
                if let Some(i) = self.index_of(provider_id) {
                    self.credentials[i].1 = value.clone();
                } else {
                    self.credentials.push((provider_id.to_string(), value.clone()));
                }
                Some(value.clone())
            }
        };
        Ok(outcome)
    }

    /// `delete(providerId, options?)` — remove (logout).
    pub fn delete(
        &mut self,
        provider_id: &str,
        signal: Option<&AbortSignalLike>,
    ) -> Result<(), LazyError> {
        if let Some(s) = signal {
            s.throw_if_aborted()?;
        }
        self.credentials.retain(|(id, _)| id != provider_id);
        Ok(())
    }

    #[cfg(test)]
    fn contains(&self, provider_id: &str) -> bool {
        self.index_of(provider_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cred(key: &str) -> Value {
        json!({"type": "api_key", "key": key})
    }

    #[test]
    fn read_write_list_insertion_order() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&serde_json::json!({"b": cred("kb"), "a": cred("ka")}).as_object().unwrap().clone())
            .unwrap();
        assert_eq!(store.read("b", None).unwrap().unwrap()["key"], "kb");
        let list = store.list(None).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].provider_id, "b");
        assert_eq!(list[1].credential_type, "api_key");
        assert!(store.read("x", None).unwrap().is_none());
    }

    #[test]
    fn modify_undefined_unchanged_and_set() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({"p": cred("old")}).as_object().unwrap().clone())
            .unwrap();
        // fn return undefined → entry unchanged, return current
        let out = store
            .modify("p", &mut |_| Ok(None), None)
            .unwrap();
        assert_eq!(out.unwrap()["key"], "old");
        assert_eq!(store.read("p", None).unwrap().unwrap()["key"], "old");
        let out = store
            .modify("p", &mut |_| Ok(Some(cred("new"))), None)
            .unwrap();
        assert_eq!(out.unwrap()["key"], "new");
        assert_eq!(store.read("p", None).unwrap().unwrap()["key"], "new");
    }

    #[test]
    fn modify_null_sets_null_and_return_null() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({"p": cred("old")}).as_object().unwrap().clone())
            .unwrap();
        let out = store
            .modify("p", &mut |_| Ok(Some(Value::Null)), None)
            .unwrap();
        assert_eq!(out, Some(Value::Null));
        assert_eq!(store.read("p", None).unwrap(), Some(Value::Null));
    }

    #[test]
    fn modify_reads_current() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({"p": cred("old")}).as_object().unwrap().clone())
            .unwrap();
        store
            .modify("p", &mut |current| {
                assert_eq!(current.map(|c| c["key"].clone()), Some(json!("old")));
                Ok(None)
            }, None)
            .unwrap();
        store
            .modify("q", &mut |current| {
                assert!(current.is_none());
                Ok(Some(cred("q1")))
            }, None)
            .unwrap();
        assert_eq!(store.read("q", None).unwrap().unwrap()["key"], "q1");
    }

    #[test]
    fn signal_aborted_blocks_modify_read_delete() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({"p": cred("k")}).as_object().unwrap().clone())
            .unwrap();
        let signal = AbortSignalLike { aborted: true, reason: None };
        assert!(store.read("p", Some(&signal)).is_err());
        assert!(store.list(Some(&signal)).is_err());
        assert!(store
            .modify("p", &mut |_| Ok(Some(cred("x"))), Some(&signal))
            .is_err());
        assert_eq!(store.read("p", None).unwrap().unwrap()["key"], "k");
        assert!(store.delete("p", Some(&signal)).is_err());
        assert!(store.contains("p"));
    }

    #[test]
    fn delete_deletes() {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({"p": cred("k")}).as_object().unwrap().clone())
            .unwrap();
        store.delete("p", None).unwrap();
        assert!(!store.contains("p"));
    }

    #[test]
    fn error_from_fn_propagates() {
        let mut store = InMemoryCredentialStore::new();
        let err = store
            .modify("p", &mut |_| Err(LazyError::ErrorInstance("fn failed".to_string())), None)
            .unwrap_err();
        assert_eq!(err.message(), "fn failed");
    }
}
