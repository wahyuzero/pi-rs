use std::collections::HashMap;
use serde::{Deserialize, Serialize};

use pi_agent_core::types::ThinkingLevel;
use pi_ai::types::Model;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopedModel {
    pub model: Model,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

/// Default model per provider (model-resolver.ts:20-62).
pub fn default_model_per_provider() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::new();
    m.insert("amazon-bedrock", "us.anthropic.claude-opus-4-6-v1");
    m.insert("anthropic", "claude-opus-4-8");
    m.insert("openai", "gpt-5.5");
    m.insert("azure", "gpt-5.4");
    m.insert("openai-codex", "gpt-6.1-sol");
    m.insert("deepseek", "deepseek-v4-pro");
    m.insert("google", "gemini-3.1-pro-preview");
    m.insert("google-vertex", "gemini-3.1-pro-preview");
    m.insert("github-copilot", "gpt-6.1-sol");
    m.insert("openrouter", "moonshotai/kimi-k2.6");
    m.insert("groq", "openai/gpt-oss-120b");
    m.insert("mistral", "devstral-medium-latest");
    m.insert("together", "moonshotai/Kimi-K3");
    m.insert("xai", "grok-4.7");
    m
}

pub fn get_all_catalog_models() -> Vec<Model> {
    let mut result = Vec::new();
    let catalog = pi_ai::models_generated::models();
    for (_provider, models_val) in catalog {
        if let Some(obj) = models_val.as_object() {
            for (_id, m) in obj {
                if let Ok(model) = serde_json::from_value::<Model>(m.clone()) {
                    result.push(model);
                }
            }
        }
    }
    result
}

pub fn parse_model_pattern(pattern: &str) -> (&str, Option<ThinkingLevel>) {
    if let Some((base, level_str)) = pattern.rsplit_once(':') {
        let level = match level_str {
            "off" => Some(ThinkingLevel::Off),
            "minimal" => Some(ThinkingLevel::Minimal),
            "low" => Some(ThinkingLevel::Low),
            "medium" => Some(ThinkingLevel::Medium),
            "high" => Some(ThinkingLevel::High),
            "xhigh" => Some(ThinkingLevel::Xhigh),
            _ => None,
        };
        if level.is_some() {
            return (base, level);
        }
    }
    (pattern, None)
}

pub fn resolve_model(text: &str, provider_filter: Option<&str>) -> Result<Model, String> {
    let (model_ref, _thinking) = parse_model_pattern(text);
    let all = get_all_catalog_models();

    if let Some((provider, model_id)) = model_ref.split_once('/') {
        if let Some(found) = all.iter().find(|m| m.provider == provider && m.id == model_id) {
            return Ok(found.clone());
        }
    }

    if let Some(p) = provider_filter {
        if let Some(found) = all.iter().find(|m| m.provider == p && m.id == model_ref) {
            return Ok(found.clone());
        }
    }

    let matching: Vec<&Model> = all.iter().filter(|m| m.id == model_ref).collect();
    if matching.len() == 1 {
        return Ok(matching[0].clone());
    } else if matching.len() > 1 {
        if let Some(found) = matching.iter().find(|m| m.provider == "openai" || m.provider == "anthropic") {
            return Ok((*found).clone());
        }
        return Ok(matching[0].clone());
    }

    let defaults = default_model_per_provider();
    if let Some(default_id) = defaults.get(model_ref) {
        if let Some(found) = all.iter().find(|m| m.provider == model_ref && m.id == *default_id) {
            return Ok(found.clone());
        }
    }

    Err(format!("Model not found in catalog: {text}"))
}

pub fn find_initial_model(
    cli_model: Option<&str>,
    settings_model: Option<&str>,
) -> Result<Model, String> {
    if let Some(m) = cli_model {
        if !m.is_empty() {
            return resolve_model(m, None);
        }
    }
    if let Some(m) = settings_model {
        if !m.is_empty() {
            if let Ok(model) = resolve_model(m, None) {
                return Ok(model);
            }
        }
    }

    let all = get_all_catalog_models();
    if let Some(found) = all.iter().find(|m| m.provider == "anthropic" && m.id.contains("claude")) {
        return Ok(found.clone());
    }
    if let Some(found) = all.iter().find(|m| m.provider == "openai" && m.id.starts_with("gpt")) {
        return Ok(found.clone());
    }
    all.into_iter().next().ok_or_else(|| "No models found in catalog".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_model_pattern() {
        let (name, level) = parse_model_pattern("gpt-4o:high");
        assert_eq!(name, "gpt-4o");
        assert_eq!(level, Some(ThinkingLevel::High));

        let (name2, level2) = parse_model_pattern("claude-3-5-sonnet");
        assert_eq!(name2, "claude-3-5-sonnet");
        assert_eq!(level2, None);
    }

    #[test]
    fn test_resolve_model_catalog() {
        let all = get_all_catalog_models();
        assert!(!all.is_empty(), "Catalog should not be empty");

        let m = resolve_model("openai/gpt-4o", None);
        if let Ok(model) = m {
            assert_eq!(model.provider, "openai");
            assert_eq!(model.id, "gpt-4o");
        }
    }
}
