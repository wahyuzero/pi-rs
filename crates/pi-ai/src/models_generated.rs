use serde_json::{Map, Value};
use std::sync::OnceLock;

fn catalogs() -> &'static [Map<String, Value>; 3] {
    static CATALOGS: OnceLock<[Map<String, Value>; 3]> = OnceLock::new();
    CATALOGS.get_or_init(|| {
        let build = |kind: &str| -> Map<String, Value> {
            let mut out: Map<String, Value> = Map::new();
            for id in crate::models_data::PROVIDER_IDS {
                let Some(groups) = crate::models_data::provider_groups(id) else {
                    continue;
                };
                let groups_value = Value::Object(groups.clone());
                let flat = match kind {
                    "chat" => crate::model_catalog::flatten_chat_model_catalog(id, &groups_value),
                    "image" => crate::model_catalog::flatten_image_model_catalog(id, &groups_value),
                    _ => crate::model_catalog::flatten_classifier_model_catalog(id, &groups_value),
                }
                .expect("bundled model catalog JSON must be valid");
                out.insert((*id).to_string(), flat);
            }
            out
        };
        [build("chat"), build("image"), build("classifier")]
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogKind {
    Chat,
    Image,
    Classifier,
}

pub fn models() -> &'static Map<String, Value> {
    &catalogs()[0]
}

pub fn image_models() -> &'static Map<String, Value> {
    &catalogs()[1]
}

pub fn classifier_models() -> &'static Map<String, Value> {
    &catalogs()[2]
}

pub fn models_catalog(provider: &str) -> Option<&'static Value> {
    models().get(provider)
}

/// `IMAGE_MODELS[provider]`.
pub fn image_models_catalog(provider: &str) -> Option<&'static Value> {
    image_models().get(provider)
}

/// `CLASSIFIER_MODELS[provider]`.
pub fn classifier_models_catalog(provider: &str) -> Option<&'static Value> {
    classifier_models().get(provider)
}

fn catalog_by_kind(kind: CatalogKind) -> &'static Map<String, Value> {
    match kind {
        CatalogKind::Chat => models(),
        CatalogKind::Image => image_models(),
        CatalogKind::Classifier => classifier_models(),
    }
}

pub const OBJECT_PROTOTYPE_FUNCTION_KEYS: [&str; 11] = [
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

pub enum CatalogLookup {
    /// Own property.
    Value(Value),
    ObjectPrototype,
    Function,
    Undefined,
}

pub fn catalog_lookup(kind: CatalogKind, provider: &str) -> CatalogLookup {
    if let Some(value) = catalog_by_kind(kind).get(provider) {
        return CatalogLookup::Value(value.clone());
    }
    if provider == "__proto__" {
        return CatalogLookup::ObjectPrototype;
    }
    if OBJECT_PROTOTYPE_FUNCTION_KEYS.contains(&provider) {
        return CatalogLookup::Function;
    }
    CatalogLookup::Undefined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregator_42_provider_three_catalogs() {
        assert_eq!(models().len(), 42);
        assert_eq!(image_models().len(), 42);
        assert_eq!(classifier_models().len(), 42);
        let chat_ids = |p: &str| -> usize {
            models_catalog(p).and_then(Value::as_object).map(|o| o.len()).unwrap_or(usize::MAX)
        };
        assert_eq!(chat_ids("anthropic"), 17);
        assert_eq!(chat_ids("openrouter"), 401);
        let img_nonempty: Vec<&String> = image_models()
            .iter()
            .filter(|(_, v)| v.as_object().map(|o| !o.is_empty()).unwrap_or(false))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(img_nonempty.len(), 1);
        assert_eq!(img_nonempty[0], "openrouter");
        assert_eq!(image_models_catalog("openrouter").unwrap().as_object().unwrap().len(), 63);
        let cls: Vec<String> = classifier_models()
            .iter()
            .filter(|(_, v)| v.as_object().map(|o| !o.is_empty()).unwrap_or(false))
            .map(|(k, v)| format!("{}:{}", k, v.as_object().unwrap().len()))
            .collect();
        assert_eq!(
            cls,
            vec![
                "cloudflare-workers-ai:5",
                "openai:1",
                "opencode:2",
                "openrouter:28",
                "typesafe:1",
                "vercel-ai-gateway:14",
            ]
        );
    }

    #[test]
    fn order_aggregator_head_tail() {
        let keys: Vec<&String> = models().keys().collect();
        assert_eq!(keys.first().unwrap().as_str(), "amazon-bedrock");
        assert_eq!(keys.get(1).unwrap().as_str(), "ant-ling");
        assert_eq!(keys.last().unwrap().as_str(), "zai-coding-cn");
        assert_eq!(keys.len(), 42);
    }
}
