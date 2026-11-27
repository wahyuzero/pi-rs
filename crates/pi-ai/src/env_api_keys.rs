use std::cell::RefCell;

use serde_json::{Map, Value};

pub const ANTHROPIC_AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
pub const ANTHROPIC_OAUTH_TOKEN_ENV: &str = "ANTHROPIC_OAUTH_TOKEN";
pub const ANTHROPIC_API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
pub const ANTHROPIC_FEDERATION_RULE_ID_ENV: &str = "ANTHROPIC_FEDERATION_RULE_ID";
pub const ANTHROPIC_ORGANIZATION_ID_ENV: &str = "ANTHROPIC_ORGANIZATION_ID";
pub const ANTHROPIC_SERVICE_ACCOUNT_ID_ENV: &str = "ANTHROPIC_SERVICE_ACCOUNT_ID";
pub const ANTHROPIC_IDENTITY_TOKEN_FILE_ENV: &str = "ANTHROPIC_IDENTITY_TOKEN_FILE";
pub const ANTHROPIC_WORKSPACE_ID_ENV: &str = "ANTHROPIC_WORKSPACE_ID";

pub fn get_provider_env_value(name: &str, env: Option<&Map<String, Value>>) -> Option<Value> {
    let value = env?.get(name).cloned()?;
    if crate::jssemantics::js_truthy(&value) {
        Some(value)
    } else {
        None
    }
}

pub fn get_api_key_env_vars(provider: &str) -> Option<Vec<&'static str>> {
    if provider == "github-copilot" {
        return Some(vec!["COPILOT_GITHUB_TOKEN"]);
    }
    if provider == "anthropic" {
        return Some(vec![ANTHROPIC_AUTH_TOKEN_ENV, ANTHROPIC_OAUTH_TOKEN_ENV, ANTHROPIC_API_KEY_ENV]);
    }
    let env_var = match provider {
        "ant-ling" => "ANT_LING_API_KEY",
        "qwen-token-plan" => "QWEN_TOKEN_PLAN_API_KEY",
        "qwen-token-plan-cn" => "QWEN_TOKEN_PLAN_CN_API_KEY",
        "qwen-token-plan-individual" => "QWEN_TOKEN_PLAN_API_KEY",
        "openai" => "OPENAI_API_KEY",
        "azure" => "AZURE_OPENAI_API_KEY",
        "nvidia" => "NVIDIA_API_KEY",
        "deepseek" => "DEEPSEEK_API_KEY",
        "google" => "GEMINI_API_KEY",
        "google-vertex" => "GOOGLE_CLOUD_API_KEY",
        "groq" => "GROQ_API_KEY",
        "cerebras" => "CEREBRAS_API_KEY",
        "xai" => "XAI_API_KEY",
        "typesafe" => "TYPESAFE_API_KEY",
        "radius" => "RADIUS_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "vercel-ai-gateway" => "AI_GATEWAY_API_KEY",
        "zai" => "ZAI_API_KEY",
        "zai-coding-cn" => "ZAI_CODING_CN_API_KEY",
        "mistral" => "MISTRAL_API_KEY",
        "minimax" => "MINIMAX_API_KEY",
        "minimax-cn" => "MINIMAX_CN_API_KEY",
        "moonshotai" => "MOONSHOT_API_KEY",
        "moonshotai-cn" => "MOONSHOT_API_KEY",
        "huggingface" => "HF_TOKEN",
        "fireworks" => "FIREWORKS_API_KEY",
        "together" => "TOGETHER_API_KEY",
        "baseten" => "BASETEN_API_KEY",
        "opencode" => "OPENCODE_API_KEY",
        "opencode-go" => "OPENCODE_API_KEY",
        "kimi-coding" => "KIMI_API_KEY",
        "meta" => "META_API_KEY",
        "cloudflare-workers-ai" => "CLOUDFLARE_API_KEY",
        "cloudflare-ai-gateway" => "CLOUDFLARE_API_KEY",
        "xiaomi" => "XIAOMI_API_KEY",
        "xiaomi-token-plan-cn" => "XIAOMI_TOKEN_PLAN_CN_API_KEY",
        "xiaomi-token-plan-ams" => "XIAOMI_TOKEN_PLAN_AMS_API_KEY",
        "xiaomi-token-plan-sgp" => "XIAOMI_TOKEN_PLAN_SGP_API_KEY",
        _ => return None,
    };
    Some(vec![env_var])
}

thread_local! {
    static CACHED_VERTEX_ADC_EXISTS: RefCell<Option<bool>> = const { RefCell::new(None) };
}

pub fn has_vertex_adc_credentials(
    env: Option<&Map<String, Value>>,
    file_exists: &dyn Fn(&str) -> bool,
) -> bool {
    if let Some(path) = env
        .and_then(|m| m.get("GOOGLE_APPLICATION_CREDENTIALS"))
        .filter(|v| crate::jssemantics::js_truthy(v))
        .and_then(Value::as_str)
    {
        return file_exists(path);
    }
    CACHED_VERTEX_ADC_EXISTS.with(|slot| {
        let mut cached = slot.borrow_mut();
        if let Some(value) = *cached {
            return value;
        }
        let gac_path = get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", env)
            .and_then(|v| v.as_str().map(String::from));
        let exists = match gac_path {
            Some(path) => file_exists(&path),
            None => file_exists("~/.config/gcloud/application_default_credentials.json"),
        };
        *cached = Some(exists);
        exists
    })
}

pub fn find_env_keys(provider: &str, env: Option<&Map<String, Value>>) -> Option<Vec<&'static str>> {
    let env_vars = get_api_key_env_vars(provider)?;
    let found: Vec<&'static str> = env_vars
        .into_iter()
        .filter(|env_var| get_provider_env_value(env_var, env).is_some())
        .collect();
    if found.is_empty() {
        None
    } else {
        Some(found)
    }
}

pub fn get_env_api_key(provider: &str, env: Option<&Map<String, Value>>) -> Option<Value> {
    let env_keys = find_env_keys(provider, env);
    if let Some(first) = env_keys.as_ref().and_then(|keys| keys.first()) {
        // anthropic: skip ANTHROPIC_AUTH_TOKEN (Authorization: Bearer path).
        let api_key_env = if provider == "anthropic" {
            env_keys.as_ref().and_then(|keys| keys.iter().find(|key| **key != ANTHROPIC_AUTH_TOKEN_ENV).copied())
        } else {
            Some(*first)
        };
        if let Some(api_key_env) = api_key_env {
            if let Some(value) = get_provider_env_value(api_key_env, env) {
                return Some(value);
            }
        }
    }

    if provider == "google-vertex" {
        let no_fs = |_path: &str| false;
        let has_credentials = has_vertex_adc_credentials(env, &no_fs);
        let has_project = get_provider_env_value("GOOGLE_CLOUD_PROJECT", env).is_some()
            || get_provider_env_value("GCLOUD_PROJECT", env).is_some();
        let has_location = get_provider_env_value("GOOGLE_CLOUD_LOCATION", env).is_some();
        if has_credentials && has_project && has_location {
            return Some(Value::String("<authenticated>".to_string()));
        }
    }

    if provider == "amazon-bedrock" {
        // AWS_PROFILE | (AWS_ACCESS_KEY_ID && AWS_SECRET_ACCESS_KEY) |
        // AWS_BEARER_TOKEN_BEDROCK | AWS_CONTAINER_CREDENTIALS_RELATIVE_URI |
        // AWS_CONTAINER_CREDENTIALS_FULL_URI | AWS_WEB_IDENTITY_TOKEN_FILE
        let truthy = |name: &str| get_provider_env_value(name, env).is_some();
        if truthy("AWS_PROFILE")
            || (truthy("AWS_ACCESS_KEY_ID") && truthy("AWS_SECRET_ACCESS_KEY"))
            || truthy("AWS_BEARER_TOKEN_BEDROCK")
            || truthy("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
            || truthy("AWS_CONTAINER_CREDENTIALS_FULL_URI")
            || truthy("AWS_WEB_IDENTITY_TOKEN_FILE")
        {
            return Some(Value::String("<authenticated>".to_string()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn env_from(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect()
    }

    #[test]
    fn table_env_var_provider_primary() {
        assert_eq!(get_api_key_env_vars("openai"), Some(vec!["OPENAI_API_KEY"]));
        assert_eq!(get_api_key_env_vars("github-copilot"), Some(vec!["COPILOT_GITHUB_TOKEN"]));
        assert_eq!(
            get_api_key_env_vars("anthropic"),
            Some(vec!["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"])
        );
        assert_eq!(get_api_key_env_vars("moonshotai-cn"), Some(vec!["MOONSHOT_API_KEY"]));
        assert_eq!(get_api_key_env_vars("provider-x"), None);
    }

    #[test]
    fn find_env_keys_order_and_empty() {
        let env = env_from(&[("ANTHROPIC_OAUTH_TOKEN", "ot"), ("ANTHROPIC_API_KEY", "ak")]);
        let found = find_env_keys("anthropic", Some(&env)).unwrap();
        assert_eq!(found, vec!["ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]);
        assert!(find_env_keys("openai", Some(&Map::new())).is_none());
        assert!(find_env_keys("provider-x", None).is_none());
    }

    #[test]
    fn get_env_api_key_anthropic_skip_auth_token() {
        let env = env_from(&[("ANTHROPIC_AUTH_TOKEN", "bearer"), ("ANTHROPIC_API_KEY", "ak")]);
        let out = get_env_api_key("anthropic", Some(&env)).unwrap();
        assert_eq!(out, json!("ak"));
        let env = env_from(&[("ANTHROPIC_AUTH_TOKEN", "bearer")]);
        assert_eq!(get_env_api_key("anthropic", Some(&env)), None);
    }

    #[test]
    fn get_env_api_key_openai_truthy_chain() {
        let env = env_from(&[("OPENAI_API_KEY", "sk-x")]);
        assert_eq!(get_env_api_key("openai", Some(&env)), Some(json!("sk-x")));
        let env = env_from(&[("OPENAI_API_KEY", "")]);
        assert_eq!(get_env_api_key("openai", Some(&env)), None);
        assert_eq!(get_env_api_key("openai", None), None);
    }

    #[test]
    fn get_env_api_key_bedrock_ambient() {
        let env = env_from(&[("AWS_PROFILE", "default")]);
        assert_eq!(get_env_api_key("amazon-bedrock", Some(&env)), Some(json!("<authenticated>")));
        let env = env_from(&[("AWS_ACCESS_KEY_ID", "id")]);
        assert_eq!(get_env_api_key("amazon-bedrock", Some(&env)), None);
        let env = env_from(&[("AWS_ACCESS_KEY_ID", "id"), ("AWS_SECRET_ACCESS_KEY", "sec")]);
        assert_eq!(get_env_api_key("amazon-bedrock", Some(&env)), Some(json!("<authenticated>")));
        let env = env_from(&[("AWS_BEARER_TOKEN_BEDROCK", "t")]);
        assert_eq!(get_env_api_key("amazon-bedrock", Some(&env)), Some(json!("<authenticated>")));
    }

    #[test]
    fn get_env_api_key_vertex_without_adc_file_and_with_key() {
        let env = env_from(&[
            ("GOOGLE_CLOUD_API_KEY", "vk"),
            ("GOOGLE_CLOUD_PROJECT", "p"),
            ("GOOGLE_CLOUD_LOCATION", "us-central1"),
        ]);
        assert_eq!(get_env_api_key("google-vertex", Some(&env)), Some(json!("vk")));
        let env = env_from(&[("GOOGLE_CLOUD_PROJECT", "p"), ("GOOGLE_CLOUD_LOCATION", "l")]);
        assert_eq!(get_env_api_key("google-vertex", Some(&env)), None);
    }

    #[test]
    fn vertex_adc_cache_first_wins() {
        CACHED_VERTEX_ADC_EXISTS.with(|slot| *slot.borrow_mut() = None);
        let hits = std::cell::Cell::new(0);
        let counter = |_path: &str| {
            hits.set(hits.get() + 1);
            true
        };
        assert!(has_vertex_adc_credentials(None, &counter));
        assert!(has_vertex_adc_credentials(None, &counter));
        assert_eq!(hits.get(), 1); // cache
        CACHED_VERTEX_ADC_EXISTS.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn vertex_adc_path_explicit_without_cache() {
        CACHED_VERTEX_ADC_EXISTS.with(|slot| *slot.borrow_mut() = None);
        let mut env = Map::new();
        env.insert("GOOGLE_APPLICATION_CREDENTIALS".to_string(), json!("/nonexistent-credentials-xyz"));
        let probe = |_path: &str| false;
        assert!(!has_vertex_adc_credentials(Some(&env), &probe));
        CACHED_VERTEX_ADC_EXISTS.with(|slot| *slot.borrow_mut() = None);
    }
}
