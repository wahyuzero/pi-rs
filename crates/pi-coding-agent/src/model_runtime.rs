use pi_ai::types::Model;

use crate::auth_storage::{AuthCredential, AuthStorage};
use crate::model_resolver::{get_all_catalog_models, resolve_model};

pub struct ModelRuntime {
    pub auth_storage: AuthStorage,
}

impl ModelRuntime {
    pub fn new(auth_storage: AuthStorage) -> Self {
        Self { auth_storage }
    }

    pub fn in_memory() -> Self {
        Self::new(AuthStorage::in_memory(None))
    }

    pub fn from_file(auth_path: Option<String>) -> Self {
        Self::new(AuthStorage::from_file(auth_path))
    }

    pub fn get_model(&self, provider: &str, model_id: &str) -> Option<Model> {
        let catalog = pi_ai::models_generated::models_catalog(provider)?;
        let obj = catalog.as_object()?;
        let model_val = obj.get(model_id)?;
        serde_json::from_value::<Model>(model_val.clone()).ok()
    }

    pub fn get_all_models(&self) -> Vec<Model> {
        get_all_catalog_models()
    }

    pub fn resolve(&self, text: &str) -> Result<Model, String> {
        resolve_model(text, None)
    }

    pub fn get_auth(&self, provider: &str) -> Result<Option<AuthCredential>, String> {
        if let Some(cred) = self.auth_storage.read(provider)? {
            return Ok(Some(cred));
        }

        let env_var = match provider {
            "openai" | "openai-codex" => Some("OPENAI_API_KEY"),
            "anthropic" => Some("ANTHROPIC_API_KEY"),
            "google" | "google-vertex" => Some("GEMINI_API_KEY"),
            "groq" => Some("GROQ_API_KEY"),
            "deepseek" => Some("DEEPSEEK_API_KEY"),
            "mistral" => Some("MISTRAL_API_KEY"),
            "together" => Some("TOGETHER_API_KEY"),
            "xai" => Some("XAI_API_KEY"),
            "openrouter" => Some("OPENROUTER_API_KEY"),
            _ => None,
        };

        if let Some(var_name) = env_var {
            if let Ok(key) = std::env::var(var_name) {
                if !key.is_empty() {
                    return Ok(Some(AuthCredential::ApiKey {
                        key: Some(key),
                        env: None,
                    }));
                }
            }
        }

        Ok(None)
    }

    pub fn is_using_oauth(&self, provider: &str) -> bool {
        match self.auth_storage.read(provider) {
            Ok(Some(AuthCredential::OAuth { .. })) => true,
            _ => false,
        }
    }

    pub fn is_using_subscription(&self, provider: &str) -> bool {
        self.is_using_oauth(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_runtime_basic() {
        let runtime = ModelRuntime::in_memory();
        let all = runtime.get_all_models();
        assert!(!all.is_empty());

        let model = runtime.get_model("openai", "gpt-4o");
        if let Some(m) = model {
            assert_eq!(m.provider, "openai");
            assert_eq!(m.id, "gpt-4o");
        }

        let auth = runtime.get_auth("non_existent_provider_12345");
        assert!(auth.is_ok());
        assert!(auth.unwrap().is_none());
    }
}
