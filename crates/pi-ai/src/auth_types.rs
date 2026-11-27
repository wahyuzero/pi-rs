use serde_json::{Map, Value};

use crate::abort::AbortSignalLike;
use crate::lazy::LazyError;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelAuth {
    pub api_key: Option<Value>,
    pub headers: Option<Value>,
    pub base_url: Option<Value>,
}

impl ModelAuth {
    pub fn from_value(value: &Map<String, Value>) -> ModelAuth {
        ModelAuth {
            api_key: value.get("apiKey").cloned(),
            headers: value.get("headers").cloned(),
            base_url: value.get("baseUrl").cloned(),
        }
    }

    pub fn to_value(&self) -> Map<String, Value> {
        let mut map = Map::new();
        if let Some(v) = &self.api_key {
            map.insert("apiKey".to_string(), v.clone());
        }
        if let Some(v) = &self.headers {
            map.insert("headers".to_string(), v.clone());
        }
        if let Some(v) = &self.base_url {
            map.insert("baseUrl".to_string(), v.clone());
        }
        map
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Credential {
    ApiKey {
        key: Option<Value>,
        /// `credential.env` — ProviderEnv RAW (Map key→Value).
        env: Option<Map<String, Value>>,
    },
    OAuth(Value),
}

impl Credential {
    pub fn from_value(value: &Value) -> Result<Credential, String> {
        let Some(map) = value.as_object() else {
            return Err("credential must be an object".to_string());
        };
        match map.get("type").and_then(Value::as_str) {
            Some("api_key") => Ok(Credential::ApiKey {
                key: map.get("key").cloned(),
                env: map.get("env").and_then(Value::as_object).cloned(),
            }),
            Some("oauth") => Ok(Credential::OAuth(value.clone())),
            _ => Err("credential.type must be api_key or oauth".to_string()),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Credential::ApiKey { .. } => "api_key",
            Credential::OAuth(_) => "oauth",
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Credential::ApiKey { key, env } => {
                let mut map = Map::new();
                map.insert("type".to_string(), Value::String("api_key".to_string()));
                if let Some(k) = key {
                    map.insert("key".to_string(), k.clone());
                }
                if let Some(e) = env {
                    map.insert("env".to_string(), Value::Object(e.clone()));
                }
                Value::Object(map)
            }
            Credential::OAuth(raw) => raw.clone(),
        }
    }
}

/// `CredentialInfo` (auth/types.ts:40-43) — metadata non-secret.
#[derive(Debug, Clone, PartialEq)]
pub struct CredentialInfo {
    pub provider_id: String,
    pub credential_type: String,
}

impl CredentialInfo {
    pub fn to_value(&self) -> Value {
        serde_json::json!({"providerId": self.provider_id, "type": self.credential_type})
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthResult {
    pub auth: ModelAuth,
    pub env: Option<Map<String, Value>>,
    pub source: Option<Value>,
}

impl AuthResult {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("auth".to_string(), Value::Object(self.auth.to_value()));
        if let Some(e) = &self.env {
            map.insert("env".to_string(), Value::Object(e.clone()));
        }
        if let Some(s) = &self.source {
            map.insert("source".to_string(), s.clone());
        }
        Value::Object(map)
    }
}

/// `AuthCheck` (auth/types.ts:112-115).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthCheck {
    pub source: Option<String>,
    pub check_type: &'static str, // "api_key" | "oauth"
}

impl AuthCheck {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        if let Some(s) = &self.source {
            map.insert("source".to_string(), Value::String(s.clone()));
        }
        map.insert("type".to_string(), Value::String(self.check_type.to_string()));
        Value::Object(map)
    }
}

pub trait AuthContext {
    fn env(&self, name: &str) -> Result<Option<Value>, LazyError>;
    fn file_exists(&self, path: &str) -> Result<bool, LazyError>;
}

/// Input resolve `ApiKeyAuth.resolve` (auth/types.ts:198-202).
pub struct ApiKeyResolveInput<'a> {
    pub ctx: &'a dyn AuthContext,
    pub credential: Option<&'a Credential>,
    pub signal: &'a AbortSignalLike,
}

pub trait ApiKeyAuthProvider {
    fn name(&self) -> &str;

    fn resolve(&self, input: ApiKeyResolveInput<'_>) -> Result<Option<AuthResult>, LazyError>;
}

pub const OAUTH_PHASE_B_NOTE: &str = "OAuth authentication is not implemented yet (API key auth only)";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_api_key_roundtrip_raw() {
        let c = Credential::from_value(&json!({"type": "api_key", "key": 5, "env": {"A": "b"}})).unwrap();
        match &c {
            Credential::ApiKey { key, env } => {
                assert_eq!(key.as_ref(), Some(&json!(5)));
                assert_eq!(env.as_ref().map(|m| m.get("A").unwrap()), Some(&json!("b")));
            }
            _ => panic!("unexpected variant"),
        }
        let back = c.to_value();
        assert_eq!(back["type"], "api_key");
        assert_eq!(back["key"], json!(5));
        let c2 = Credential::from_value(&json!({"type": "api_key"})).unwrap();
        assert!(c2.to_value().get("key").is_none());
    }

    #[test]
    fn credential_oauth_raw_intact() {
        let raw = json!({"type": "oauth", "refresh": "r", "access": "a", "expires": 123, "extra": [1]});
        let c = Credential::from_value(&raw).unwrap();
        assert_eq!(c.type_name(), "oauth");
        assert_eq!(c.to_value(), raw);
    }

    #[test]
    fn credential_invalid() {
        assert!(Credential::from_value(&json!(5)).is_err());
        assert!(Credential::from_value(&json!({"type": "x"})).is_err());
        assert!(Credential::from_value(&json!({})).is_err());
    }

    #[test]
    fn model_auth_raw_and_key_presence() {
        let mut map = Map::new();
        map.insert("apiKey".to_string(), json!(null)); // null = TERSET (≠ absent)
        let auth = ModelAuth::from_value(&map);
        assert_eq!(auth.api_key, Some(Value::Null));
        let out = auth.to_value();
        assert_eq!(out.get("apiKey"), Some(&Value::Null));
        assert!(out.get("headers").is_none());
    }
}
