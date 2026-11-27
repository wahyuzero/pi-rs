use serde_json::Value;

use crate::auth_types::{ApiKeyResolveInput, ApiKeyAuthProvider, AuthResult, Credential, ModelAuth};
use crate::lazy::LazyError;

/// `envApiKeyAuth` impl (helpers.ts:9-31).
#[derive(Debug, Clone)]
pub struct EnvApiKeyAuth {
    name: String,
    env_vars: Vec<String>,
}

impl EnvApiKeyAuth {
    pub fn from_descriptor(value: &Value) -> Result<EnvApiKeyAuth, String> {
        let Some(map) = value.as_object() else {
            return Err("apiKey auth descriptor must be an object".to_string());
        };
        let Some(name) = map.get("name").and_then(Value::as_str) else {
            return Err("name must be a string".to_string());
        };
        let env_vars = match map.get("envVars") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().map(String::from).ok_or("envVars item must be a string"))
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("envVars must be an array".to_string()),
        };
        Ok(EnvApiKeyAuth { name: name.to_string(), env_vars })
    }

    pub fn new(name: impl Into<String>, env_vars: Vec<String>) -> EnvApiKeyAuth {
        EnvApiKeyAuth { name: name.into(), env_vars }
    }
}

impl ApiKeyAuthProvider for EnvApiKeyAuth {
    fn name(&self) -> &str {
        &self.name
    }

    /// `resolve` (helpers.ts:18-29):
    /// 1. `signal.throwIfAborted()`;
    /// 2. `credential?.key` truthy → `{auth: {apiKey: credential.key},
    ///    env: credential.env, source: "stored credential"}`;
    /// 3. loop envVars: `value = await ctx.env(envVar)`;
    ///    `signal.throwIfAborted()`; `if (value)` truthy →
    ///    `{auth: {apiKey: value}, source: envVar}`;
    /// 4. undefined.
    fn resolve(&self, input: ApiKeyResolveInput<'_>) -> Result<Option<AuthResult>, LazyError> {
        let ApiKeyResolveInput { ctx, credential, signal } = input;
        signal.throw_if_aborted()?;
        if let Some(credential) = credential {
            if let Credential::ApiKey { key, env } = credential {
                if let Some(key) = key {
                    if crate::jssemantics::js_truthy(key) {
                        return Ok(Some(AuthResult {
                            auth: ModelAuth { api_key: Some(key.clone()), ..Default::default() },
                            env: env.clone(),
                            source: Some(Value::String("stored credential".to_string())),
                        }));
                    }
                }
            }
        }
        for env_var in &self.env_vars {
            let value = ctx.env(env_var)?;
            signal.throw_if_aborted()?;
            // `if (value)` — truthy JS ("" → skip, 0 → skip, null → skip).
            if let Some(v) = value {
                if crate::jssemantics::js_truthy(&v) {
                    return Ok(Some(AuthResult {
                        auth: ModelAuth { api_key: Some(v), ..Default::default() },
                        env: None,
                        source: Some(Value::String(env_var.clone())),
                    }));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abort::AbortSignalLike;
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

    #[test]
    fn stored_key_wins_over_env() {
        let auth = EnvApiKeyAuth::new("X API key", vec!["X_KEY".to_string()]);
        let ctx = ctx_from(&[("X_KEY", "from-env")]);
        let signal = AbortSignalLike::never();
        let credential = Credential::from_value(&json!({"type": "api_key", "key": "stored"})).unwrap();
        let out = auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: Some(&credential), signal: &signal })
            .unwrap()
            .unwrap();
        assert_eq!(out.auth.api_key, Some(json!("stored")));
        assert_eq!(out.source, Some(json!("stored credential")));
        assert!(out.env.is_none());
        let credential = Credential::from_value(&json!({"type": "api_key", "key": "s", "env": {"E": "1"}})).unwrap();
        let out = auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: Some(&credential), signal: &signal })
            .unwrap()
            .unwrap();
        assert_eq!(out.env.as_ref().map(|m| m.get("E").unwrap()), Some(&json!("1")));
    }

    #[test]
    fn env_loop_order_and_falsy_skip() {
        let auth = EnvApiKeyAuth::new("X", vec!["A".to_string(), "B".to_string()]);
        let ctx = ctx_from(&[("A", ""), ("B", "vb")]);
        let signal = AbortSignalLike::never();
        let out = auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: None, signal: &signal })
            .unwrap()
            .unwrap();
        assert_eq!(out.auth.api_key, Some(json!("vb")));
        assert_eq!(out.source, Some(json!("B")));
    }

    #[test]
    fn unconfigured_and_throw_if_aborted_colon() {
        let auth = EnvApiKeyAuth::new("X", vec!["A".to_string()]);
        let ctx = ctx_from(&[]);
        let signal = AbortSignalLike::never();
        assert!(auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: None, signal: &signal })
            .unwrap()
            .is_none());
        let aborted = AbortSignalLike { aborted: true, reason: None };
        let err = auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: None, signal: &aborted })
            .unwrap_err();
        assert_eq!(err.message(), "The operation was aborted");
    }

    #[test]
    fn key_falsy_fallback_env() {
        let auth = EnvApiKeyAuth::new("X", vec!["A".to_string()]);
        let ctx = ctx_from(&[("A", "env-val")]);
        let signal = AbortSignalLike::never();
        let credential = Credential::from_value(&json!({"type": "api_key", "key": ""})).unwrap();
        let out = auth
            .resolve(ApiKeyResolveInput { ctx: &ctx, credential: Some(&credential), signal: &signal })
            .unwrap()
            .unwrap();
        assert_eq!(out.auth.api_key, Some(json!("env-val")));
        assert_eq!(out.source, Some(json!("A")));
    }

    #[test]
    fn descriptor_parse() {
        let a = EnvApiKeyAuth::from_descriptor(&json!({"name": "N", "envVars": ["A"]})).unwrap();
        assert_eq!(a.name(), "N");
        let a = EnvApiKeyAuth::from_descriptor(&json!({"name": "N"})).unwrap();
        assert_eq!(a.name(), "N");
        assert!(EnvApiKeyAuth::from_descriptor(&json!({"envVars": ["A"]})).is_err());
        assert!(EnvApiKeyAuth::from_descriptor(&json!({"name": "N", "envVars": 5})).is_err());
        assert!(EnvApiKeyAuth::from_descriptor(&json!(5)).is_err());
    }
}
