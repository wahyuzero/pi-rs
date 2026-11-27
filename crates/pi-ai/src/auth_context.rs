#[cfg(test)]
use serde_json::Map;
use serde_json::Value;

use crate::auth_types::AuthContext;
use crate::lazy::LazyError;

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct ScriptedAuthContext {
    pub env_map: Map<String, Value>,
    pub file_exists_result: bool,
}

#[cfg(test)]
impl ScriptedAuthContext {
    pub(crate) fn from_env_map(env_map: Map<String, Value>) -> ScriptedAuthContext {
        ScriptedAuthContext { env_map, file_exists_result: false }
    }
}

#[cfg(test)]
impl AuthContext for ScriptedAuthContext {
    fn env(&self, name: &str) -> Result<Option<Value>, LazyError> {
        Ok(self.env_map.get(name).cloned())
    }

    fn file_exists(&self, _path: &str) -> Result<bool, LazyError> {
        Ok(self.file_exists_result)
    }
}

#[derive(Debug, Clone, Default)]
pub struct DefaultProviderAuthContext;

impl AuthContext for DefaultProviderAuthContext {
    fn env(&self, _name: &str) -> Result<Option<Value>, LazyError> {
        Ok(None)
    }

    fn file_exists(&self, _path: &str) -> Result<bool, LazyError> {
        Ok(false)
    }
}

pub fn env_value_with_default_filter(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::String(s)) => {
            // `value.trim().length > 0 ? value : undefined` — trim JS
            // (whitespace Unicode; String.prototype.trim).
            if crate::jssemantics::js_trim(s).len() > 0 {
                Some(Value::String(s.clone()))
            } else {
                None
            }
        }
        Some(other) => Some(other.clone()),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scripted_env_lookup() {
        let mut env_map = Map::new();
        env_map.insert("A".to_string(), json!("va"));
        env_map.insert("B".to_string(), json!(""));
        let ctx = ScriptedAuthContext::from_env_map(env_map);
        assert_eq!(ctx.env("A").unwrap(), Some(json!("va")));
        assert_eq!(ctx.env("B").unwrap(), Some(json!("")));
        assert_eq!(ctx.env("C").unwrap(), None);
        assert!(!ctx.file_exists("x").unwrap());
    }

    #[test]
    fn default_ctx_always_empty() {
        let ctx = DefaultProviderAuthContext;
        assert_eq!(ctx.env("OPENAI_API_KEY").unwrap(), None);
        assert!(!ctx.file_exists("~/.aws/credentials").unwrap());
    }

    #[test]
    fn filter_trim_default() {
        assert_eq!(env_value_with_default_filter(Some(&json!("  x  "))), Some(json!("  x  ")));
    }
}
