use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

fn image_models_by_provider() -> &'static HashMap<String, Vec<(String, Value)>> {
    static BY_PROVIDER: OnceLock<HashMap<String, Vec<(String, Value)>>> = OnceLock::new();
    BY_PROVIDER.get_or_init(|| {
        let mut by_provider: HashMap<String, Vec<(String, Value)>> = HashMap::new();
        for (provider, models) in crate::models_generated::image_models().iter() {
            let mut image_models: Vec<(String, Value)> = Vec::new();
            for model in models.as_object().expect("flattened output must be an object").values() {
                let id = model
                    .get("id")
                    .and_then(Value::as_str)
                    .expect("catalog model must have a string id field");
                if let Some(slot) = image_models.iter_mut().find(|(k, _)| k == id) {
                    slot.1 = model.clone();
                } else {
                    image_models.push((id.to_string(), model.clone()));
                }
            }
            if !image_models.is_empty() {
                by_provider.insert(provider.clone(), image_models);
            }
        }
        by_provider
    })
}

/// `getImageModel(provider, modelId)` — None = undefined JS.
pub fn get_image_model(provider: &str, id: &str) -> Option<&'static Value> {
    image_models_by_provider()
        .get(provider)?
        .iter()
        .find(|(k, _)| k == id)
        .map(|(_, v)| v)
}

pub fn image_providers() -> Vec<String> {
    crate::models_generated::image_models()
        .keys()
        .filter(|p| image_models_by_provider().contains_key(*p))
        .cloned()
        .collect()
}

pub fn image_models_of(provider: &str) -> Vec<Value> {
    match image_models_by_provider().get(provider) {
        None => Vec::new(),
        Some(m) => m.iter().map(|(_, v)| v.clone()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_compat_reads() {
        let provs = image_providers();
        assert_eq!(provs, vec!["openrouter".to_string()]);
        let m = get_image_model("openrouter", "black-forest-labs/flux-3-image").expect("flux-3-image present in catalog");
        assert_eq!(m.get("type").and_then(Value::as_str), Some("image"));
        assert_eq!(m.get("provider").and_then(Value::as_str), Some("openrouter"));
        assert!(get_image_model("openrouter", "does/not-exist").is_none());
        assert!(get_image_model("anthropic", "black-forest-labs/flux-3-image").is_none());
        assert!(image_models_of("anthropic").is_empty());
        assert_eq!(image_models_of("openrouter").len(), 63);
        let first = image_models_of("openrouter")[0]
            .get("id")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        assert_eq!(first, "black-forest-labs/flux-3-image");
    }
}
