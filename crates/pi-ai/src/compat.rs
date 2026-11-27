use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::identity::RuntimeInfo;
use crate::lazy::LazyError;
use crate::models::{ApiStreams, ModelsImpl};
use crate::types::Message;

pub struct RegistryEntry {
    pub api: String,
    pub streams: ApiStreams,
    pub source_id: Option<String>,
}

thread_local! {
    static API_PROVIDER_REGISTRY: RefCell<Vec<Rc<RegistryEntry>>> = const { RefCell::new(Vec::new()) };
    static BUILTIN_API_PROVIDER_INSTANCES: RefCell<Vec<Rc<RegistryEntry>>> = const { RefCell::new(Vec::new()) };
    static COMPAT_MODELS: RefCell<Option<Rc<ModelsImpl>>> = const { RefCell::new(None) };
}

pub const BUILTIN_APIS: [&str; 10] = [
    "anthropic-messages",
    "openai-completions",
    "openai-responses",
    "openai-codex-responses",
    "azure-openai-responses",
    "google-generative-ai",
    "google-vertex",
    "mistral-conversations",
    "bedrock-converse-stream",
    "pi-messages",
];

pub fn compat_reset(
    openai_transport: Rc<dyn crate::openai_responses::OpenAiResponsesHttp>,
    openai_responses_catalog_transport: Option<Rc<dyn crate::openai_responses::OpenAiResponsesHttp>>,
) -> Result<(), String> {
    let openai_responses_catalog_transport =
        openai_responses_catalog_transport.unwrap_or_else(|| openai_transport.clone());
    clear_api_providers();
    BUILTIN_API_PROVIDER_INSTANCES.with(|slot| slot.borrow_mut().clear());
    for api in BUILTIN_APIS {
        let streams = if api == "openai-responses" {
            ApiStreams::OpenAIResponses(openai_responses_catalog_transport.clone())
        } else {
            ApiStreams::Unimplemented
        };
        register_api_provider(api.to_string(), streams, None);
    }
    let snapshots: Vec<Rc<RegistryEntry>> = API_PROVIDER_REGISTRY.with(|slot| slot.borrow().clone());
    BUILTIN_API_PROVIDER_INSTANCES.with(|slot| *slot.borrow_mut() = snapshots);
    let provider = Rc::new(
        crate::providers_openai::openai_provider(openai_transport).map_err(|e| e.message().to_string())?,
    );
    let models = crate::models::create_models(None);
    models.set_provider(provider);
    COMPAT_MODELS.with(|slot| *slot.borrow_mut() = Some(Rc::new(models)));
    Ok(())
}

fn compat_models() -> Rc<ModelsImpl> {
    COMPAT_MODELS.with(|slot| {
        slot.borrow()
            .clone()
            .expect("compat_reset has not been called")
    })
}

pub fn register_api_provider(api: String, streams: ApiStreams, source_id: Option<String>) {
    let entry = Rc::new(RegistryEntry { api: api.clone(), streams, source_id });
    API_PROVIDER_REGISTRY.with(|slot| {
        let mut registry = slot.borrow_mut();
        if let Some(existing) = registry.iter_mut().find(|e| e.api == api) {
            *existing = entry;
        } else {
            registry.push(entry);
        }
    });
}

pub fn get_api_provider(api: &str) -> Option<Rc<RegistryEntry>> {
    API_PROVIDER_REGISTRY.with(|slot| slot.borrow().iter().find(|e| e.api == api).cloned())
}

pub fn get_api_providers() -> Vec<Rc<RegistryEntry>> {
    API_PROVIDER_REGISTRY.with(|slot| slot.borrow().clone())
}

/// `unregisterApiProviders(sourceId)` (compat.ts:150-156).
pub fn unregister_api_providers(source_id: &str) {
    API_PROVIDER_REGISTRY.with(|slot| {
        slot.borrow_mut().retain(|e| e.source_id.as_deref() != Some(source_id));
    });
}

/// `clearApiProviders` (compat.ts:158-160, module-private).
fn clear_api_providers() {
    API_PROVIDER_REGISTRY.with(|slot| slot.borrow_mut().clear());
}

/// `wrapStream` mismatch (compat.ts:104-114) — `model.api !== api` → throw
/// `Mismatched api: ${model.api} expected ${api}`.
fn check_mismatch(entry_api: &str, model_api: &str) -> Result<(), LazyError> {
    if model_api != entry_api {
        return Err(LazyError::ErrorInstance(format!(
            "Mismatched api: {} expected {}",
            model_api, entry_api
        )));
    }
    Ok(())
}

/// `hasExplicitApiKey` (compat.ts:220-222) — string trim > 0.
fn has_explicit_api_key(api_key: Option<&Value>) -> bool {
    match api_key {
        Some(Value::String(s)) => !crate::jssemantics::js_trim(s).is_empty(),
        _ => false,
    }
}

pub fn with_env_api_key(model_provider: &str, options: Option<&Value>) -> Option<Value> {
    let options = options.cloned().unwrap_or(Value::Null);
    let mut map = options.as_object().cloned().unwrap_or_default();
    if has_explicit_api_key(map.get("apiKey")) {
        return Some(Value::Object(map));
    }
    let env = map.get("env").and_then(Value::as_object);
    let api_key = crate::env_api_keys::get_env_api_key(model_provider, env);
    match api_key {
        Some(key) if key != Value::String("<authenticated>".to_string()) => {
            map.insert("apiKey".to_string(), key);
            Some(Value::Object(map))
        }
        _ => Some(Value::Object(map)),
    }
}

pub fn get_builtin_provider_for_model(model: &Value) -> Option<(Rc<crate::models::Provider>, Rc<RegistryEntry>)> {
    let api = model.get("api").and_then(Value::as_str)?;
    let entry = get_api_provider(api)?;
    let builtin = BUILTIN_API_PROVIDER_INSTANCES.with(|slot| {
        slot.borrow().iter().find(|b| Rc::ptr_eq(b, &entry)).cloned()
    })?;
    let provider = compat_models().get_provider(model.get("provider").and_then(Value::as_str)?)?;
    let has_api_match = crate::models::provider_chat_models_pub(&provider)
        .iter()
        .any(|m| m.get("api").and_then(Value::as_str) == Some(api));
    if has_api_match {
        Some((provider, builtin))
    } else {
        None
    }
}

fn resolve_api_provider_for_model(model: &Value) -> Result<Rc<RegistryEntry>, LazyError> {
    if let Some(api) = model.get("api").and_then(Value::as_str) {
        if let Some(entry) = get_api_provider(api) {
            return Ok(entry);
        }
    }
    Err(LazyError::ErrorInstance(format!(
        "No API provider registered for api: {}",
        crate::models::js_prop_to_string(model, "api")
    )))
}

enum EntryStreams {
    Builtin,
    Override,
}

fn classify_entry(entry: &RegistryEntry) -> EntryStreams {
    match entry.streams {
        ApiStreams::OpenAIResponses(_) => EntryStreams::Builtin,
        ApiStreams::Unimplemented => EntryStreams::Override,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_entry_streams(
    entry: &RegistryEntry,
    simple: bool,
    model: &Value,
    context_messages: &[Message],
    options: Option<&Value>,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<crate::lazy::LazyStreamOutcome, LazyError> {
    let setup = (|| -> Result<crate::lazy::LazySetup, LazyError> {
        match entry.streams.run(simple, model, context_messages, options, clock_ms, runtime) {
            Ok(outcome) => Ok(crate::lazy::LazySetup::Source(crate::lazy::LazySource {
                events: outcome.events,
                result: outcome.result,
            })),
            Err(error) => match classify_entry(entry) {
                // builtin lazyApi: setup error → catch path (error event).
                EntryStreams::Builtin => Ok(crate::lazy::LazySetup::Throw(error)),
                EntryStreams::Override => Err(error),
            },
        }
    })();
    Ok(match setup {
        Ok(setup) => crate::lazy::lazy_stream(model, setup, None, clock_ms),
        Err(error) => return Err(error),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn compat_stream(
    model: &Value,
    context_messages: &[Message],
    options: Option<&Value>,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<crate::lazy::LazyStreamOutcome, LazyError> {
    let options_owned = options.cloned().unwrap_or(Value::Null);
    if let Some((provider, _builtin)) = get_builtin_provider_for_model(model) {
        let options_with_key = with_env_api_key(
            model.get("provider").and_then(Value::as_str).unwrap_or(""),
            Some(&options_owned),
        );
        return Ok(provider.stream_dispatch_outcome(false, model, context_messages, options_with_key.as_ref(), clock_ms, runtime));
    }
    let entry = resolve_api_provider_for_model(model)?;
    let model_api = model.get("api").and_then(Value::as_str).unwrap_or("");
    check_mismatch(&entry.api, model_api)?;
    let options_with_key = with_env_api_key(
        model.get("provider").and_then(Value::as_str).unwrap_or(""),
        Some(&options_owned),
    );
    run_entry_streams(&entry, false, model, context_messages, options_with_key.as_ref(), clock_ms, runtime)
}

/// `streamSimple` (compat.ts:278-293).
#[allow(clippy::too_many_arguments)]
pub fn compat_stream_simple(
    model: &Value,
    context_messages: &[Message],
    options: Option<&Value>,
    clock_ms: f64,
    runtime: &RuntimeInfo,
) -> Result<crate::lazy::LazyStreamOutcome, LazyError> {
    let options_owned = options.cloned().unwrap_or(Value::Null);
    if let Some((provider, _builtin)) = get_builtin_provider_for_model(model) {
        let options_with_key = with_env_api_key(
            model.get("provider").and_then(Value::as_str).unwrap_or(""),
            Some(&options_owned),
        );
        return Ok(provider.stream_dispatch_outcome(true, model, context_messages, options_with_key.as_ref(), clock_ms, runtime));
    }
    let entry = resolve_api_provider_for_model(model)?;
    let model_api = model.get("api").and_then(Value::as_str).unwrap_or("");
    check_mismatch(&entry.api, model_api)?;
    let options_with_key = with_env_api_key(
        model.get("provider").and_then(Value::as_str).unwrap_or(""),
        Some(&options_owned),
    );
    run_entry_streams(&entry, true, model, context_messages, options_with_key.as_ref(), clock_ms, runtime)
}

// ── static catalog reads (deprecated alias — compat.ts:64-71) ────────────────

/// `getModel` = `getBuiltinModel` (providers/all.ts:62-69) — MODELS[provider]
/// [modelId] ?? undefined.
pub fn get_builtin_model(provider: &str, model_id: &str) -> Option<Value> {
    crate::models_generated::models_catalog(provider)
        .and_then(Value::as_object)
        .and_then(|models| models.get(model_id))
        .cloned()
}

pub fn get_builtin_model_lookup(provider: &str, model_id: &str) -> crate::models_generated::CatalogLookup {
    use crate::models_generated::{catalog_lookup, CatalogKind, CatalogLookup, OBJECT_PROTOTYPE_FUNCTION_KEYS};
    match catalog_lookup(CatalogKind::Chat, provider) {
        CatalogLookup::Value(Value::Object(models)) => {
            if let Some(m) = models.get(model_id) {
                return CatalogLookup::Value(m.clone());
            }
            if model_id == "__proto__" {
                return CatalogLookup::ObjectPrototype;
            }
            if OBJECT_PROTOTYPE_FUNCTION_KEYS.contains(&model_id) {
                return CatalogLookup::Function;
            }
            CatalogLookup::Undefined
        }
        CatalogLookup::Value(_) => CatalogLookup::Undefined,
        CatalogLookup::ObjectPrototype => {
            if OBJECT_PROTOTYPE_FUNCTION_KEYS.contains(&model_id) {
                CatalogLookup::Function
            } else {
                CatalogLookup::Undefined
            }
        }
        CatalogLookup::Function => match model_id {
            "name" => CatalogLookup::Value(Value::String(
                if provider == "constructor" { "Object" } else { provider }.to_string(),
            )),
            "length" => {
                let len = match provider {
                    "toString" | "valueOf" | "toLocaleString" => 0,
                    "__defineGetter__" | "__defineSetter__" => 2,
                    _ => 1,
                };
                CatalogLookup::Value(serde_json::json!(len))
            }
            "prototype" if provider == "constructor" => CatalogLookup::ObjectPrototype,
            "__proto__" | "call" | "apply" | "bind" => CatalogLookup::Function,
            k if OBJECT_PROTOTYPE_FUNCTION_KEYS.contains(&k) => CatalogLookup::Function,
            _ => CatalogLookup::Undefined,
        },
        CatalogLookup::Undefined => CatalogLookup::Undefined,
    }
}

/// `getModels` = `getBuiltinModels` (providers/all.ts:104-109) —
/// Object.values(MODELS[provider] ?? {}).
pub fn get_builtin_models(provider: &str) -> Vec<Value> {
    crate::models_generated::models_catalog(provider)
        .and_then(Value::as_object)
        .map(|models| models.values().cloned().collect())
        .unwrap_or_default()
}

/// `getProviders` = `getBuiltinProviders` (providers/all.ts:94-96) —
/// Object.keys(MODELS).
pub fn get_builtin_providers() -> Vec<String> {
    crate::models_generated::models().keys().cloned().collect()
}

// ── getAllBuiltinModels (providers/all.ts:131-133) — chat+image+classifier ──

pub fn get_all_builtin_models(provider: &str) -> Vec<Value> {
    let mut out = get_builtin_models(provider);
    for kind in [
        crate::models_generated::image_models_catalog(provider),
        crate::models_generated::classifier_models_catalog(provider),
    ] {
        if let Some(Value::Object(map)) = kind {
            out.extend(map.values().cloned());
        }
    }
    out
}

pub fn registry_summary() -> Value {
    Value::Array(
        get_api_providers()
            .iter()
            .map(|e| serde_json::json!({"api": e.api, "sourceId": Value::Null}))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct NoopTransport;
    impl crate::openai_responses::OpenAiResponsesHttp for NoopTransport {
        fn responses_create_with_response(
            &self,
            _params: &Value,
            _request_options: &Value,
        ) -> Result<crate::openai_completions::OpenAiStreamResponse, crate::openai_completions::OpenAiApiError> {
            Err(crate::openai_completions::OpenAiApiError {
                status: Some(500.0),
                headers: Vec::new(),
                error: None,
                message: "no transport in unit test".to_string(),
            })
        }
    }

    #[test]
    fn registry_10_builtin_and_override() {
        compat_reset(Rc::new(NoopTransport), None).unwrap();
        assert_eq!(get_api_providers().len(), 10);
        register_api_provider(
            "openai-responses".to_string(),
            ApiStreams::Unimplemented,
            Some("test".to_string()),
        );
        let entry = get_api_provider("openai-responses").unwrap();
        assert_eq!(entry.source_id.as_deref(), Some("test"));
        let is_builtin = BUILTIN_API_PROVIDER_INSTANCES.with(|slot| slot.borrow().iter().any(|b| Rc::ptr_eq(b, &entry)));
        assert!(!is_builtin);
        unregister_api_providers("test");
        assert!(get_api_provider("openai-responses").is_none());
    }

    #[test]
    fn with_env_api_key_semantics() {
        compat_reset(Rc::new(NoopTransport), None).unwrap();
        let opts = json!({"apiKey": "  explicit  "});
        let out = with_env_api_key("openai", Some(&opts)).unwrap();
        assert_eq!(out["apiKey"], json!("  explicit  "));
        let opts = json!({"env": {"OPENAI_API_KEY": "sk-env"}});
        let out = with_env_api_key("openai", Some(&opts)).unwrap();
        assert_eq!(out["apiKey"], json!("sk-env"));
        let opts = json!({"env": {"GOOGLE_CLOUD_API_KEY": "k"}});
        let out = with_env_api_key("google-vertex", Some(&opts)).unwrap();
        assert_eq!(out["apiKey"], json!("k"));
        let opts = json!({"env": {"AWS_PROFILE": "default"}});
        let out = with_env_api_key("amazon-bedrock", Some(&opts)).unwrap();
        assert!(out.get("apiKey").is_none());
        let opts = json!({});
        let out = with_env_api_key("provider-x", Some(&opts)).unwrap();
        assert_eq!(out, json!({}));
        // explicit "" (falsy) → env fallback
        let opts = json!({"apiKey": "", "env": {"OPENAI_API_KEY": "sk2"}});
        let out = with_env_api_key("openai", Some(&opts)).unwrap();
        assert_eq!(out["apiKey"], json!("sk2"));
    }

    #[test]
    fn builtin_catalog_reads() {
        compat_reset(Rc::new(NoopTransport), None).unwrap();
        assert_eq!(get_builtin_providers().len(), 42);
        assert!(get_builtin_model("openai", "gpt-4").is_some());
        assert!(get_builtin_model("openai", "non-existent").is_none());
        assert!(get_builtin_model("provider-x", "m").is_none());
        let models = get_builtin_models("openai");
        assert!(models.iter().all(|m| m.get("provider") == Some(&json!("openai"))));
        assert!(get_builtin_models("provider-x").is_empty());
    }
}
