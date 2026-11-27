use serde_json::{Map, Value};

use crate::abort::{operation_signal, race_with_abort_signal, AbortSignalLike};
use crate::auth_credential_store::InMemoryCredentialStore;
use crate::auth_helpers::EnvApiKeyAuth;
use crate::auth_types::{ApiKeyAuthProvider, ApiKeyResolveInput, AuthContext, AuthResult, Credential};
use crate::lazy::LazyError;
use crate::models_error::{ModelsError, ModelsErrorCode};

#[derive(Debug, Clone, Default)]
pub struct AuthResolutionOverrides {
    pub api_key: Option<Value>,
    pub env: Option<Map<String, Value>>,
    pub signal: Option<AbortSignalLike>,
}

#[derive(Clone, Default)]
pub struct ProviderAuthSpec {
    pub api_key: Option<std::rc::Rc<dyn ApiKeyAuthProvider>>,
}

impl ProviderAuthSpec {
    pub fn from_descriptor(value: Option<&Value>) -> Result<ProviderAuthSpec, String> {
        let Some(value) = value else {
            return Ok(ProviderAuthSpec::default());
        };
        let Some(map) = value.as_object() else {
            return Err("auth descriptor must be an object".to_string());
        };
        if map.contains_key("oauth") {
            return Err("OAuth authentication is not implemented yet (API key auth only)".to_string());
        }
        let api_key = match map.get("apiKey") {
            None | Some(Value::Null) => None,
            Some(desc) => Some(std::rc::Rc::new(EnvApiKeyAuth::from_descriptor(desc)?) as std::rc::Rc<dyn ApiKeyAuthProvider>),
        };
        Ok(ProviderAuthSpec { api_key })
    }
}

/// `resolveProviderAuth` (resolve.ts:33-44) — public; signal = operationSignal.
pub fn resolve_provider_auth(
    provider_id: &str,
    auth: &ProviderAuthSpec,
    credentials: &InMemoryCredentialStore,
    auth_context: &dyn AuthContext,
    overrides: Option<&AuthResolutionOverrides>,
) -> Result<Option<AuthResult>, LazyError> {
    let signal = operation_signal(overrides.and_then(|o| o.signal.as_ref()));
    race_with_abort_signal(
        || resolve_provider_auth_with_signal(provider_id, auth, credentials, auth_context, overrides, &signal),
        &signal,
    )
}

/// `resolveProviderAuthWithSignal` (resolve.ts:46-93).
fn resolve_provider_auth_with_signal(
    provider_id: &str,
    auth: &ProviderAuthSpec,
    credentials: &InMemoryCredentialStore,
    auth_context: &dyn AuthContext,
    overrides: Option<&AuthResolutionOverrides>,
    signal: &AbortSignalLike,
) -> Result<Option<AuthResult>, LazyError> {
    signal.throw_if_aborted()?;
    // requestAuthContext = overrides?.env ? overlay : authContext.
    let base = AuthContextRef::Borrowed(auth_context);
    let request_auth_context: AuthContextRef<'_> = match overrides.and_then(|o| o.env.as_ref()) {
        Some(env) => AuthContextRef::Overlay(env, Box::new(base)),
        None => base,
    };

    if let (Some(overrides), Some(api_key)) = (overrides, auth.api_key.as_ref()) {
        if let Some(override_key) = &overrides.api_key {
            let credential = Credential::ApiKey {
                key: Some(override_key.clone()),
                env: overrides.env.clone(),
            };
            return resolve_api_key(&request_auth_context, api_key.as_ref(), provider_id, &credential, signal);
        }
    }

    let stored = read_credential(credentials, provider_id, signal)?;
    if let Some(stored) = stored.filter(crate::jssemantics::js_truthy) {
        let stored = Credential::from_value(&stored).map_err(|e| LazyError::ErrorInstance(e))?;
        match (&stored, auth.api_key.as_ref()) {
            (Credential::OAuth(_), _) => return Ok(None),
            (Credential::ApiKey { .. }, Some(api_key)) => {
                let credential = merge_credential_env(&stored, overrides.and_then(|o| o.env.as_ref()));
                return resolve_api_key(&request_auth_context, api_key.as_ref(), provider_id, &credential, signal);
            }
            (Credential::ApiKey { .. }, None) => return Ok(None),
        }
    }

    match auth.api_key.as_ref() {
        Some(api_key) => {
            resolve_api_key(&request_auth_context, api_key.as_ref(), provider_id, &Credential::ApiKey { key: None, env: None }, signal)
        }
        None => Ok(None),
    }
}

fn merge_credential_env(stored: &Credential, overrides_env: Option<&Map<String, Value>>) -> Credential {
    let Credential::ApiKey { key, env } = stored else {
        return stored.clone();
    };
    match overrides_env {
        None => stored.clone(),
        Some(overrides_env) => {
            let mut merged = Map::new();
            if let Some(base) = env {
                for (k, v) in base {
                    merged.insert(k.clone(), v.clone());
                }
            }
            for (k, v) in overrides_env {
                merged.insert(k.clone(), v.clone());
            }
            Credential::ApiKey { key: key.clone(), env: Some(merged) }
        }
    }
}

enum AuthContextRef<'a> {
    Borrowed(&'a dyn AuthContext),
    Overlay(&'a Map<String, Value>, Box<AuthContextRef<'a>>),
}

impl AuthContext for AuthContextRef<'_> {
    fn env(&self, name: &str) -> Result<Option<Value>, LazyError> {
        match self {
            AuthContextRef::Borrowed(base) => base.env(name),
            AuthContextRef::Overlay(env, base) => match env.get(name) {
                Some(v) if crate::jssemantics::js_truthy(v) => Ok(Some(v.clone())),
                _ => base.env(name),
            },
        }
    }

    fn file_exists(&self, path: &str) -> Result<bool, LazyError> {
        match self {
            AuthContextRef::Borrowed(base) => base.file_exists(path),
            AuthContextRef::Overlay(_, base) => base.file_exists(path),
        }
    }
}

fn resolve_api_key(
    auth_context: &dyn AuthContext,
    api_key: &dyn ApiKeyAuthProvider,
    provider_id: &str,
    credential: &Credential,
    signal: &AbortSignalLike,
) -> Result<Option<AuthResult>, LazyError> {
    let input = ApiKeyResolveInput { ctx: auth_context, credential: Some(credential), signal };
    match api_key.resolve(input) {
        Ok(result) => Ok(result),
        Err(error) => Err(LazyError::ErrorInstance(
            ModelsError::new(
                ModelsErrorCode::Auth,
                format!("API key auth failed for provider {}", provider_id),
                lazy_error_cause(&error).as_ref(),
            )
            .message()
            .to_string(),
        )),
    }
}

fn read_credential(
    credentials: &InMemoryCredentialStore,
    provider_id: &str,
    signal: &AbortSignalLike,
) -> Result<Option<Value>, LazyError> {
    credentials.read(provider_id, Some(signal)).map_err(|error| {
        LazyError::ErrorInstance(
            ModelsError::new(
                ModelsErrorCode::Auth,
                format!("Credential store read failed for {}", provider_id),
                lazy_error_cause(&error).as_ref(),
            )
            .message()
            .to_string(),
        )
    })
}

pub(crate) fn lazy_error_cause(error: &LazyError) -> Option<Value> {
    match error {
        LazyError::Undefined => None,
        LazyError::ErrorInstance(message) => Some(serde_json::json!({"name": "Error", "message": message})),
        LazyError::Raw(value) => Some(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_context::ScriptedAuthContext;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn ctx_from(pairs: &[(&str, &str)]) -> ScriptedAuthContext {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert(k.to_string(), json!(v));
        }
        ScriptedAuthContext::from_env_map(map.into_iter().collect())
    }

    fn store_with(provider: &str, credential: &Value) -> InMemoryCredentialStore {
        let mut store = InMemoryCredentialStore::new();
        store
            .seed_from_map(&json!({provider: credential}).as_object().unwrap().clone())
            .unwrap();
        store
    }

    #[test]
    fn ambient_env_resolve() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[("X_KEY", "ambient")]);
        let store = InMemoryCredentialStore::new();
        let out = resolve_provider_auth("p", &auth, &store, &ctx, None).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("ambient")));
        assert_eq!(out.source, Some(json!("X_KEY")));
    }

    #[test]
    fn unconfigured_and_provider_without_api_key() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[]);
        let store = InMemoryCredentialStore::new();
        assert!(resolve_provider_auth("p", &auth, &store, &ctx, None).unwrap().is_none());
        let empty = ProviderAuthSpec::default();
        assert!(resolve_provider_auth("p", &empty, &store, &ctx, None).unwrap().is_none());
    }

    #[test]
    fn stored_api_key_and_oauth_fallthrough() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[("X_KEY", "ambient")]);
        let store = store_with("p", &json!({"type": "api_key", "key": "stored"}));
        let out = resolve_provider_auth("p", &auth, &store, &ctx, None).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("stored")));
        assert_eq!(out.source, Some(json!("stored credential")));
        let store_oauth = store_with("p", &json!({"type": "oauth", "refresh": "r", "access": "a", "expires": 1}));
        assert!(resolve_provider_auth("p", &auth, &store_oauth, &ctx, None).unwrap().is_none());
    }

    #[test]
    fn override_api_key_nullish_and_env_overlay() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[("X_KEY", "ambient")]);
        let store = InMemoryCredentialStore::new();
        let overrides = AuthResolutionOverrides { api_key: Some(Value::Null), env: None, signal: None };
        let out = resolve_provider_auth("p", &auth, &store, &ctx, Some(&overrides)).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("ambient")));
        let overrides = AuthResolutionOverrides { api_key: Some(json!("ov")), env: None, signal: None };
        let out = resolve_provider_auth("p", &auth, &store, &ctx, Some(&overrides)).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("ov")));
        assert_eq!(out.source, Some(json!("stored credential")));
        let store_stored = store_with("p", &json!({"type": "api_key", "key": "stored"}));
        let mut env_map = Map::new();
        env_map.insert("X_KEY".to_string(), json!(""));
        let overrides = AuthResolutionOverrides { api_key: None, env: Some(env_map), signal: None };
        let out = resolve_provider_auth("p", &auth, &store_stored, &ctx, Some(&overrides)).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("stored")));
        let out = resolve_provider_auth("p", &auth, &store, &ctx, Some(&overrides)).unwrap().unwrap();
        assert_eq!(out.auth.api_key, Some(json!("ambient")));
    }

    #[test]
    fn stored_env_merged_with_override_env() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[]);
        let store = store_with("p", &json!({"type": "api_key", "key": "s", "env": {"A": "1"}}));
        let mut env_map = Map::new();
        env_map.insert("B".to_string(), json!("2"));
        env_map.insert("A".to_string(), json!("9"));
        let overrides = AuthResolutionOverrides { api_key: None, env: Some(env_map), signal: None };
        let out = resolve_provider_auth("p", &auth, &store, &ctx, Some(&overrides)).unwrap().unwrap();
        let env = out.env.unwrap();
        assert_eq!(env.get("A"), Some(&json!("9")));
        assert_eq!(env.get("B"), Some(&json!("2")));
        assert_eq!(out.auth.api_key, Some(json!("s")));
    }

    #[test]
    fn signal_aborted_pre_set() {
        let auth = ProviderAuthSpec::from_descriptor(Some(&json!({"apiKey": {"name": "X", "envVars": ["X_KEY"]}}))).unwrap();
        let ctx = ctx_from(&[]);
        let store = InMemoryCredentialStore::new();
        let overrides = AuthResolutionOverrides {
            api_key: None,
            env: None,
            signal: Some(AbortSignalLike { aborted: true, reason: None }),
        };
        let err = resolve_provider_auth("p", &auth, &store, &ctx, Some(&overrides)).unwrap_err();
        assert_eq!(err.message(), "The operation was aborted");
    }

    #[test]
    fn oauth_descriptor_rejected_arm_guard() {
        assert!(ProviderAuthSpec::from_descriptor(Some(&json!({"oauth": {"name": "x"}}))).is_err());
    }
}
