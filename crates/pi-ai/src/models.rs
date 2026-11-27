use crate::types::{AnyModel, Model, ModelCostRates, ModelThinkingLevel, Usage};
use serde_json::{Map, Value};

pub fn calculate_cost(model: &AnyModel, usage: &mut Usage) {
    let input_tokens = usage.input + usage.cache_read + usage.cache_write;

    let base = model_cost(model);
    let mut rates: ModelCostRates = base.into();
    let mut matched_threshold = -1.0f64;
    for tier in base.tiers.iter().flatten() {
        if input_tokens > tier.input_tokens_above && tier.input_tokens_above > matched_threshold {
            rates = tier.into();
            matched_threshold = tier.input_tokens_above;
        }
    }

    // Anthropic charges 2x base input for 1h cache writes.
    let long_write = usage.cache_write_1h.unwrap_or(0.0);
    let short_write = usage.cache_write - long_write;
    usage.cost.input = (rates.input / 1_000_000.0) * usage.input;
    usage.cost.output = (rates.output / 1_000_000.0) * usage.output;
    usage.cost.cache_read = (rates.cache_read / 1_000_000.0) * usage.cache_read;
    usage.cost.cache_write = (rates.cache_write * short_write + rates.input * 2.0 * long_write) / 1_000_000.0;
    usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
    usage.cost.total_from_provider = Some(false);
}

fn model_cost(model: &AnyModel) -> &crate::types::ModelCost {
    match model {
        AnyModel::Chat(m) => &m.cost,
        AnyModel::Image(m) => &m.cost,
        AnyModel::Classifier(m) => &m.cost,
    }
}

/// `EXTENDED_THINKING_LEVELS` (models.ts:1259).
const EXTENDED_THINKING_LEVELS: &[ModelThinkingLevel] = &[
    ModelThinkingLevel::Off,
    ModelThinkingLevel::Minimal,
    ModelThinkingLevel::Low,
    ModelThinkingLevel::Medium,
    ModelThinkingLevel::High,
    ModelThinkingLevel::Xhigh,
    ModelThinkingLevel::Max,
];

pub fn get_supported_thinking_levels(model: &Model) -> Vec<ModelThinkingLevel> {
    if !model.reasoning {
        return vec![ModelThinkingLevel::Off];
    }

    EXTENDED_THINKING_LEVELS
        .iter()
        .copied()
        .filter(|level| {
            let mapped = model
                .thinking_level_map
                .as_ref()
                .and_then(|m| m.get(level.as_str()));
            if mapped == Some(&Value::Null) {
                return false;
            }
            if matches!(level, ModelThinkingLevel::Xhigh | ModelThinkingLevel::Max) {
                return mapped.is_some();
            }
            true
        })
        .collect()
}

pub fn clamp_thinking_level(model: &Model, level: ModelThinkingLevel) -> ModelThinkingLevel {
    let available_levels = get_supported_thinking_levels(model);
    if available_levels.contains(&level) {
        return level;
    }

    let requested_index = EXTENDED_THINKING_LEVELS
        .iter()
        .position(|l| *l == level);
    let Some(requested_index) = requested_index else {
        return available_levels.first().copied().unwrap_or(ModelThinkingLevel::Off);
    };

    for candidate in &EXTENDED_THINKING_LEVELS[requested_index..] {
        if available_levels.contains(candidate) {
            return *candidate;
        }
    }
    for candidate in EXTENDED_THINKING_LEVELS[..requested_index].iter().rev() {
        if available_levels.contains(candidate) {
            return *candidate;
        }
    }
    available_levels.first().copied().unwrap_or(ModelThinkingLevel::Off)
}

pub fn models_are_equal(a: Option<&AnyModel>, b: Option<&AnyModel>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    crate::model_operations::get_model_type(a) == crate::model_operations::get_model_type(b)
        && a.id() == b.id()
        && a.provider() == b.provider()
}

pub fn has_api(model: &AnyModel, api: &str) -> bool {
    match model {
        AnyModel::Chat(m) => m.api == api,
        _ => false,
    }
}

pub fn merge_headers(
    base: Option<&Map<String, Value>>,
    override_headers: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    if base.is_none() && override_headers.is_none() {
        return None;
    }
    let mut merged: Vec<(String, Value)> = Vec::new();
    for (name, value) in base.into_iter().flatten() {
        merged.push((name.clone(), value.clone()));
    }
    for (name, value) in override_headers.into_iter().flatten() {
        let lower = name.to_lowercase();
        merged.retain(|(existing, _)| existing.to_lowercase() != lower);
        if !value.is_null() {
            merged.push((name.clone(), value.clone()));
        }
    }
    let mut out = Map::new();
    for (name, value) in merged {
        out.insert(name, value);
    }
    Some(out)
}

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::abort::{operation_signal, race_with_abort_signal, AbortSignalLike};
use crate::auth_credential_store::InMemoryCredentialStore;
use crate::auth_context::DefaultProviderAuthContext;
use crate::auth_resolve::{resolve_provider_auth, AuthResolutionOverrides, ProviderAuthSpec};
use crate::auth_types::{AuthContext, AuthResult, Credential};
use crate::identity::{ClientIdentity, RuntimeInfo};
use crate::lazy::{LazyError, LazySetup, LazySource, SourceResultState};
use crate::models_store::{InMemoryModelsStore, ModelsStoreEntry};
use crate::models_error::{ModelsError, ModelsErrorCode};
use crate::types::Message;

#[derive(Clone)]
pub enum ApiStreams {
    OpenAIResponses(Rc<dyn crate::openai_responses::OpenAiResponsesHttp>),
    Unimplemented,
}

#[derive(Debug, Default, Clone)]
pub struct ApiStreamOutcome {
    pub events: Vec<Value>,
    pub result: SourceResultState,
    pub client_config: Option<Value>,
}

pub(crate) fn js_prop_to_string(obj: &Value, key: &str) -> String {
    match obj.get(key) {
        None => "undefined".to_string(),
        Some(v) => crate::jssemantics::js_value_to_string(v),
    }
}

pub(crate) fn js_spread_object(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Map::new(),
    }
}

pub(crate) fn deserialize_model_for_responses(model_raw: &Value) -> Result<crate::types::Model, LazyError> {
    let sanitized = if let Some(map) = model_raw.as_object() {
        if let Some(h) = map.get("headers") {
            if !h.is_null() && !h.is_object() {
                let mut cloned = map.clone();
                cloned.insert("headers".to_string(), Value::Object(js_spread_object(h)));
                Some(Value::Object(cloned))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let target = sanitized.as_ref().unwrap_or(model_raw);
    serde_json::from_value(target.clone())
        .map_err(|e| LazyError::ErrorInstance(format!("invalid model: {}", e)))
}

impl ApiStreams {
    pub fn run(
        &self,
        simple: bool,
        model_raw: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> Result<ApiStreamOutcome, LazyError> {
        match self {
            ApiStreams::OpenAIResponses(transport) => {
                let model = deserialize_model_for_responses(model_raw)?;
                let result = if simple {
                    crate::openai_responses::stream_simple(&model, context_messages, options, transport.as_ref(), clock_ms, runtime)
                        .map_err(LazyError::ErrorInstance)?
                } else {
                    crate::openai_responses::stream(&model, context_messages, options, transport.as_ref(), clock_ms, runtime)
                };
                let final_result = parent_stream_result_from(&result.events);
                Ok(ApiStreamOutcome {
                    events: result.events,
                    result: SourceResultState::Resolve(final_result),
                    client_config: result.client_config,
                })
            }
            ApiStreams::Unimplemented => {
                Err(LazyError::ErrorInstance(
                    "transport API not yet wired in this build".to_string(),
                ))
            }
        }
    }
}

fn parent_stream_result_from(events: &[Value]) -> Option<Value> {
    crate::lazy::parent_stream_result(events)
}

pub struct RefreshModelsContext<'a> {
    pub credential: Option<Value>,
    pub stored: Option<ModelsStoreEntry>,
    pub publish: &'a dyn Fn(ModelsPublicationInternal) -> Result<bool, LazyError>,
    pub allow_network: bool,
    pub force: Option<bool>,
    pub signal: &'a AbortSignalLike,
    pub base_url: Option<Value>,
    pub clock_ms: f64,
}

pub struct CreateProviderOptions {
    pub id: String,
    pub name: Option<String>,
    pub base_url: Option<Value>,
    pub headers: Option<Value>,
    pub auth: ProviderAuthSpec,
    /// Static baseline models of every type (RAW AnyModel JSON).
    pub models: Vec<Value>,
    pub api: ProviderApiSpec,
    /// fetchModels scripted (dynamic provider).
    pub fetch_models: Option<Rc<dyn Fn(&RefreshModelsContext<'_>) -> Result<Vec<Value>, LazyError>>>,
}

pub enum ProviderApiSpec {
    Single(ApiStreams),
    /// Map keyed by model.api.
    ByApi(Vec<(String, ApiStreams)>),
}

pub struct Provider {
    pub id: String,
    pub name: String,
    pub base_url: Option<Value>,
    pub headers: Option<Value>,
    pub auth: ProviderAuthSpec,
    baseline_models: Vec<Value>,
    dynamic_models: RefCell<Vec<Value>>,
    fetch_models: Option<Rc<dyn Fn(&RefreshModelsContext<'_>) -> Result<Vec<Value>, LazyError>>>,
    pub has_refresh_models: bool,
    pub api: ProviderApiSpec,
}

pub fn create_provider(input: CreateProviderOptions) -> Result<Provider, ModelsError> {
    let streams_nonempty = match &input.api {
        ProviderApiSpec::Single(_) => true,
        ProviderApiSpec::ByApi(entries) => !entries.is_empty(),
    };
    if !streams_nonempty && input.fetch_models.is_none() {
        return Err(ModelsError::new(
            ModelsErrorCode::Provider,
            format!(
                "Provider {}: at least one of \"api\", \"images\", or \"classifiers\" is required.",
                input.id
            ),
            None,
        ));
    }
    Ok(Provider {
        id: input.id.clone(),
        name: input.name.clone().unwrap_or_else(|| input.id.clone()),
        base_url: input.base_url.clone(),
        headers: input.headers.clone(),
        auth: input.auth,
        baseline_models: input.models.clone(),
        dynamic_models: RefCell::new(Vec::new()),
        has_refresh_models: input.fetch_models.is_some(),
        fetch_models: input.fetch_models.clone(),
        api: input.api,
    })
}

impl Provider {
    /// `currentModels` (models.ts:1095-1105) — baseline + dynamic overlay
    /// (replace by type+id, else push).
    pub fn current_models(&self) -> Vec<Value> {
        let mut merged = self.baseline_models.clone();
        for model in self.dynamic_models.borrow().iter() {
            let index = merged.iter().position(|entry| {
                model_type_raw(entry) == model_type_raw(model) && entry.get("id") == model.get("id")
            });
            if let Some(index) = index {
                merged[index] = model.clone();
            } else {
                merged.push(model.clone());
            }
        }
        merged
    }

    fn api_for(&self, api: &str) -> Option<&ApiStreams> {
        match &self.api {
            ProviderApiSpec::Single(streams) => Some(streams),
            ProviderApiSpec::ByApi(entries) => entries.iter().find(|(key, _)| key == api).map(|(_, streams)| streams),
        }
    }

    fn dispatch_outcome(
        &self,
        simple: bool,
        model_json: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> Result<ApiStreamOutcome, LazyError> {
        let streams = model_json
            .get("api")
            .and_then(Value::as_str)
            .and_then(|api| self.api_for(api));
        match streams {
            Some(streams) => streams.run(simple, model_json, context_messages, options, clock_ms, runtime),
            None => Err(LazyError::ErrorInstance(
                ModelsError::new(
                    ModelsErrorCode::Stream,
                    format!(
                        "Provider {} has no API implementation for \"{}\"",
                        self.id,
                        js_prop_to_string(model_json, "api")
                    ),
                    None,
                )
                .message()
                .to_string(),
            )),
        }
    }

    pub fn stream_dispatch_outcome(
        &self,
        simple: bool,
        model: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> crate::lazy::LazyStreamOutcome {
        let setup = match self.dispatch_outcome(simple, model, context_messages, options, clock_ms, runtime) {
            Ok(outcome) => LazySetup::Source(LazySource { events: outcome.events, result: outcome.result }),
            Err(error) => LazySetup::Throw(error),
        };
        crate::lazy::lazy_stream(model, setup, None, clock_ms)
    }

    /// `refreshModels` (models.ts:1129-1156) — restore stored → publish
    /// update; network phase → fetchModels scripted → publish persist+update.
    fn run_refresh_models(&self, context: &RefreshModelsContext<'_>) -> Result<(), LazyError> {
        if let Some(stored) = &context.stored {
            // restored = context.stored.models.filter(m => m.provider === id)
            let restored: Vec<Value> = stored
                .models
                .iter()
                .filter(|m| m.get("provider").and_then(Value::as_str) == Some(self.id.as_str()))
                .cloned()
                .collect();
            if !(context.publish)(ModelsPublicationInternal::UpdateOnly(restored))? {
                return Ok(());
            }
        }
        if !context.allow_network || context.signal.is_aborted() {
            return Ok(());
        }
        let fetched = match &self.fetch_models {
            Some(fetch_models) => fetch_models(context)?,
            None => return Ok(()),
        };
        if context.signal.is_aborted() {
            return Ok(());
        }
        // refreshed = fetched.filter(hasKnownModelType)
        let refreshed: Vec<Value> = fetched.into_iter().filter(|m| has_known_model_type_raw(m)).collect();
        (context.publish)(ModelsPublicationInternal::PersistRefresh {
            models: refreshed,
            checked_at: context.clock_ms,
        })?;
        Ok(())
    }
}

pub enum ModelsPublicationInternal {
    UpdateOnly(Vec<Value>),
    PersistRefresh { models: Vec<Value>, checked_at: f64 },
}

pub fn model_type_raw(model: &Value) -> Value {
    match model.get("type") {
        None | Some(Value::Null) => Value::String("chat".to_string()),
        Some(v) => v.clone(),
    }
}

pub fn has_known_model_type_raw(model: &Value) -> bool {
    matches!(
        model_type_raw(model).as_str(),
        Some("chat" | "image" | "classifier")
    )
}

pub fn with_known_model_types(entry: &ModelsStoreEntry) -> ModelsStoreEntry {
    let mut filtered = entry.clone();
    filtered.models = entry.models.iter().filter(|m| has_known_model_type_raw(m)).cloned().collect();
    filtered
}

/// `CreateModelsOptions` (models.ts:376-382).
pub struct CreateModelsOptions {
    pub credentials: Option<InMemoryCredentialStore>,
    pub models_store: Option<InMemoryModelsStore>,
    pub auth_context: Option<Rc<dyn AuthContext>>,
    pub identity: Option<ClientIdentity>,
}

pub struct ModelsImpl {
    providers: RefCell<Vec<(String, Rc<Provider>)>>,
    credentials: RefCell<InMemoryCredentialStore>,
    models_store: RefCell<InMemoryModelsStore>,
    auth_context: Rc<dyn AuthContext>,
    identity: Option<ClientIdentity>,
    refresh_generations: RefCell<HashMap<String, f64>>,
}

/// `createModels` (models.ts:1028-1030).
pub fn create_models(options: Option<CreateModelsOptions>) -> ModelsImpl {
    let options = options.unwrap_or(CreateModelsOptions {
        credentials: None,
        models_store: None,
        auth_context: None,
        identity: None,
    });
    ModelsImpl {
        providers: RefCell::new(Vec::new()),
        credentials: RefCell::new(options.credentials.unwrap_or_default()),
        models_store: RefCell::new(options.models_store.unwrap_or_default()),
        auth_context: options
            .auth_context
            .unwrap_or_else(|| Rc::new(DefaultProviderAuthContext)),
        identity: options.identity,
        refresh_generations: RefCell::new(HashMap::new()),
    }
}

impl ModelsImpl {
    pub fn set_provider(&self, provider: Rc<Provider>) {
        self.supersede_provider_refresh(&provider.id);
        let mut providers = self.providers.borrow_mut();
        if let Some(slot) = providers.iter_mut().find(|(id, _)| id == &provider.id) {
            slot.1 = provider;
        } else {
            providers.push((provider.id.clone(), provider));
        }
    }

    /// `deleteProvider` (models.ts:422-425).
    pub fn delete_provider(&self, id: &str) {
        self.supersede_provider_refresh(id);
        self.providers.borrow_mut().retain(|(pid, _)| pid != id);
    }

    /// `clearProviders` (models.ts:427-432).
    pub fn clear_providers(&self) {
        let ids: Vec<String> = self
            .providers
            .borrow()
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.supersede_provider_refresh(&id);
        }
        self.providers.borrow_mut().clear();
    }

    /// `getProviders` (models.ts:434-436) — insertion order.
    pub fn get_providers(&self) -> Vec<Rc<Provider>> {
        self.providers.borrow().iter().map(|(_, p)| p.clone()).collect()
    }

    /// `getProvider` (models.ts:438-440).
    pub fn get_provider(&self, id: &str) -> Option<Rc<Provider>> {
        self.providers
            .borrow()
            .iter()
            .find(|(pid, _)| pid == id)
            .map(|(_, p)| p.clone())
    }

    pub fn get_models(&self, provider: Option<&str>) -> Vec<Value> {
        let mut models = Vec::new();
        match provider {
            Some(provider) => {
                if let Some(entry) = self.get_provider(provider) {
                    models.extend(self.provider_chat_models(&entry));
                }
            }
            None => {
                for (_, entry) in self.providers.borrow().iter() {
                    models.extend(self.provider_chat_models(entry));
                }
            }
        }
        models
    }

    /// `getModels()` per provider — `currentModels().filter(isModelType chat)`
    /// (models.ts:1127).
    fn provider_chat_models(&self, provider: &Provider) -> Vec<Value> {
        provider
            .current_models()
            .into_iter()
            .filter(|m| model_type_raw(m) == Value::String("chat".to_string()))
            .collect()
    }

    /// `getAllModels(provider?)` (models.ts:464-484).
    pub fn get_all_models(&self, provider: Option<&str>) -> Vec<Value> {
        let mut models = Vec::new();
        match provider {
            Some(provider) => {
                if let Some(entry) = self.get_provider(provider) {
                    models.extend(entry.current_models());
                }
            }
            None => {
                for (_, entry) in self.providers.borrow().iter() {
                    models.extend(entry.current_models());
                }
            }
        }
        models
    }

    /// `getModelsOfType` (models.ts:486-488).
    pub fn get_models_of_type(&self, model_type: &str, provider: Option<&str>) -> Vec<Value> {
        self.get_all_models(provider)
            .into_iter()
            .filter(|m| model_type_raw(m) == Value::String(model_type.to_string()))
            .collect()
    }

    /// `getModel` (models.ts:490-492).
    pub fn get_model(&self, provider: &str, id: &str) -> Option<Value> {
        self.get_models(Some(provider))
            .into_iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(id))
    }

    /// `getModelOfType` (models.ts:494-496).
    pub fn get_model_of_type(&self, model_type: &str, provider: &str, id: &str) -> Option<Value> {
        self.get_models_of_type(model_type, Some(provider))
            .into_iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(id))
    }

    fn supersede_provider_refresh(&self, provider_id: &str) -> f64 {
        let mut generations = self.refresh_generations.borrow_mut();
        let generation = generations.get(provider_id).copied().unwrap_or(0.0) + 1.0;
        generations.insert(provider_id.to_string(), generation);
        generation
    }

    /// `readCredential` (models.ts:656-662) — wrap ModelsError "auth".
    fn read_credential(&self, provider_id: &str, signal: &AbortSignalLike) -> Result<Option<Value>, LazyError> {
        self.credentials
            .borrow()
            .read(provider_id, Some(signal))
            .map_err(|error| {
                LazyError::ErrorInstance(
                    ModelsError::new(
                        ModelsErrorCode::Auth,
                        format!("Credential store read failed for {}", provider_id),
                        crate::auth_resolve::lazy_error_cause(&error).as_ref(),
                    )
                    .message()
                    .to_string(),
                )
            })
    }

    fn publish_provider_models(
        &self,
        provider_id: &str,
        generation: f64,
        signal: &AbortSignalLike,
    ) -> Result<bool, LazyError> {
        if signal.is_aborted() || self.refresh_generations.borrow().get(provider_id).copied() != Some(generation) {
            return Ok(false);
        }
        Ok(true)
    }

    fn publish_execute(
        &self,
        provider: &Rc<Provider>,
        generation: f64,
        signal: &AbortSignalLike,
        publication: ModelsPublicationInternal,
    ) -> Result<bool, LazyError> {
        if !self.publish_provider_models(&provider.id, generation, signal)? {
            return Ok(false);
        }
        match publication {
            ModelsPublicationInternal::UpdateOnly(restored) => {
                if signal.is_aborted() || self.refresh_generations.borrow().get(&provider.id).copied() != Some(generation) {
                    return Ok(false);
                }
                *provider.dynamic_models.borrow_mut() = restored;
                Ok(true)
            }
            ModelsPublicationInternal::PersistRefresh { models, checked_at } => {
                // persist !== undefined → modelsStore.write(structuredClone)
                self.models_store.borrow_mut().write(
                    &provider.id,
                    &ModelsStoreEntry {
                        models: models.clone(),
                        last_modified: None,
                        checked_at: Some(checked_at),
                        etag: None,
                    },
                    Some(signal),
                )?;
                if signal.is_aborted() || self.refresh_generations.borrow().get(&provider.id).copied() != Some(generation) {
                    return Ok(false);
                }
                *provider.dynamic_models.borrow_mut() = models;
                Ok(true)
            }
        }
    }

    pub fn refresh(
        &self,
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> Result<Value, LazyError> {
        let _ = runtime;
        let options = options.cloned().unwrap_or(Value::Null);
        let allow_network = match options.get("allowNetwork") {
            None | Some(Value::Null) => true,
            Some(v) => crate::jssemantics::js_truthy(v),
        };
        let caller_signal = operation_signal(
            options
                .get("signal")
                .map(|v| AbortSignalLike::from_value(Some(v)))
                .as_ref(),
        );
        let mut errors: Vec<(String, String)> = Vec::new();
        if caller_signal.is_aborted() {
            return Ok(serde_json::json!({"aborted": true, "errors": {}}));
        }
        let selected: Option<Vec<String>> = match options.get("providers") {
            Some(v) if crate::jssemantics::js_truthy(v) => match v {
                Value::Array(arr) => Some(
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect(),
                ),
                Value::String(s) => Some(s.chars().map(|c| c.to_string()).collect()),
                _ => return Err(LazyError::ErrorInstance("Type error".to_string())),
            },
            _ => None,
        };
        let force = options.get("force").and_then(Value::as_bool);
        let refreshable: Vec<Rc<Provider>> = self
            .providers
            .borrow()
            .iter()
            .filter(|(_, p)| p.fetch_models.is_some() && selected.as_ref().map(|s| s.iter().any(|id| id == &p.id)).unwrap_or(true))
            .map(|(_, p)| p.clone())
            .collect();

        for provider in refreshable {
            let generation = self.supersede_provider_refresh(&provider.id);
            // signal = AbortSignal.any([caller, controller]) — controller
            // fresh → signal = caller.
            let signal = caller_signal.clone();
            let operation = || -> Result<(), LazyError> {
                let mut credential_error: Option<LazyError> = None;
                let stored_credential = match self.read_credential(&provider.id, &signal) {
                    Ok(v) => v,
                    Err(e) => {
                        credential_error = Some(e);
                        None
                    }
                };

                self.run_provider_refresh_phase(&provider, stored_credential.as_ref(), false, None, generation, &signal, clock_ms)?;
                if let Some(e) = credential_error {
                    return Err(e);
                }
                if !allow_network || signal.is_aborted() {
                    return Ok(());
                }

                let credential = self.resolve_refresh_credential(&provider, stored_credential.as_ref(), &signal)?;
                match credential {
                    None => Ok(()),
                    Some(credential) => {
                        self.run_provider_refresh_phase(&provider, Some(&credential), true, force, generation, &signal, clock_ms)
                    }
                }
            };
            // raceWithAbortSignal(operation, signal) + catch errors map.
            match race_with_abort_signal(operation, &signal) {
                Ok(()) => {}
                Err(error) => {
                    if !signal.is_aborted() {
                        let message = match &error {
                            LazyError::ErrorInstance(m) => m.clone(),
                            other => ModelsError::new(
                                ModelsErrorCode::ModelSource,
                                format!("Model refresh failed for {}", provider.id),
                                crate::auth_resolve::lazy_error_cause(other).as_ref(),
                            )
                            .message()
                            .to_string(),
                        };
                        errors.push((provider.id.clone(), message));
                    }
                }
            }
        }
        let mut errors_map = Map::new();
        for (id, message) in errors {
            errors_map.insert(id, Value::String(message));
        }
        Ok(serde_json::json!({
            "aborted": caller_signal.is_aborted(),
            "errors": Value::Object(errors_map),
        }))
    }

    /// `runProviderRefreshPhase` (models.ts:545-563).
    fn run_provider_refresh_phase(
        &self,
        provider: &Rc<Provider>,
        credential: Option<&Value>,
        allow_network: bool,
        force: Option<bool>,
        generation: f64,
        signal: &AbortSignalLike,
        clock_ms: f64,
    ) -> Result<(), LazyError> {
        let stored = self.models_store.borrow().read(&provider.id, Some(signal))?;
        let stored_processed = stored.as_ref().map(|entry| {
            // structuredClone + withKnownModelTypes
            with_known_model_types(entry)
        });
        // publish closure — generation-checked publication (models.ts:557).
        let provider_for_publish = provider.clone();
        let publish = |publication: ModelsPublicationInternal| -> Result<bool, LazyError> {
            self.publish_execute(&provider_for_publish, generation, signal, publication)
        };
        let context = RefreshModelsContext {
            credential: credential.cloned(),
            stored: stored_processed,
            publish: &publish,
            allow_network,
            force: if allow_network { force } else { None },
            signal,
            base_url: provider.base_url.clone(),
            clock_ms,
        };
        provider.run_refresh_models(&context)
    }

    fn resolve_refresh_credential(
        &self,
        provider: &Rc<Provider>,
        stored: Option<&Value>,
        signal: &AbortSignalLike,
    ) -> Result<Option<Value>, LazyError> {
        if let Some(stored) = stored {
            if stored.get("type").and_then(Value::as_str) == Some("oauth") {
                return Ok(None);
            }
        }
        let Some(api_key) = provider.auth.api_key.as_ref() else {
            return Ok(None);
        };
        let credential = match stored
            .filter(|s| s.get("type").and_then(Value::as_str) == Some("api_key"))
        {
            Some(s) => Some(Credential::from_value(s).map_err(|e| LazyError::ErrorInstance(e))?),
            None => None,
        };
        let ctx = self.auth_context.as_ref();
        let result = api_key.resolve(crate::auth_types::ApiKeyResolveInput {
            ctx,
            credential: credential.as_ref(),
            signal,
        })?;
        Ok(result.map(|r| {
            serde_json::json!({
                "type": "api_key",
                "key": r.auth.api_key.clone().unwrap_or(Value::Null),
                "env": r.env.clone().map(Value::Object).unwrap_or(Value::Null),
            })
        }))
    }

    pub fn get_auth(
        &self,
        provider_or_model: &Value,
        overrides: Option<&AuthResolutionOverrides>,
    ) -> Result<Option<AuthResult>, LazyError> {
        let provider_id = match provider_or_model {
            Value::String(s) => Some(s.as_str()),
            model => model.get("provider").and_then(Value::as_str),
        };
        let Some(provider_id) = provider_id else {
            return Ok(None);
        };
        let provider = self.get_provider(provider_id);
        let Some(provider) = provider else {
            return Ok(None);
        };
        let result = resolve_provider_auth(
            &provider.id,
            &provider.auth,
            &self.credentials.borrow(),
            self.auth_context.as_ref(),
            overrides,
        )?;
        let model_headers = if provider_or_model.is_string() {
            None
        } else {
            provider_or_model
                .get("headers")
                .filter(|v| crate::jssemantics::js_truthy(v))
                .map(js_spread_object)
        };
        match (result, model_headers) {
            (None, _) => Ok(None),
            (Some(result), None) => Ok(Some(result)),
            (Some(result), Some(model_headers)) => {
                let mut merged_result = result.clone();
                let auth_headers = result.auth.headers.as_ref().and_then(Value::as_object);
                let merged = merge_headers(auth_headers, Some(&model_headers));
                merged_result.auth.headers = merged.map(Value::Object);
                Ok(Some(merged_result))
            }
        }
    }

    /// `requireProvider` (models.ts:843-849) — ModelsError provider
    /// `Unknown provider: ${id}`.
    fn require_provider(&self, model: &Value) -> Result<Rc<Provider>, LazyError> {
        if let Some(provider_id) = model.get("provider").and_then(Value::as_str) {
            if let Some(provider) = self.get_provider(provider_id) {
                return Ok(provider);
            }
        }
        let id_str = js_prop_to_string(model, "provider");
        Err(LazyError::ErrorInstance(
            ModelsError::new(ModelsErrorCode::Provider, format!("Unknown provider: {}", id_str), None)
                .message()
                .to_string(),
        ))
    }

    fn require_chat_provider(&self, model: &Value) -> Result<Rc<Provider>, LazyError> {
        let model_type = model_type_raw(model);
        if model_type != Value::String("chat".to_string()) {
            let provider = js_prop_to_string(model, "provider");
            let id = js_prop_to_string(model, "id");
            return Err(LazyError::ErrorInstance(
                ModelsError::new(ModelsErrorCode::Provider, format!("Model {}/{} is not a chat model", provider, id), None)
                    .message()
                    .to_string(),
            ));
        }
        self.require_provider(model)
    }

    /// `applyAuth` (models.ts:856-899) — resolve auth + merge options.
    /// Return (requestModel JSON, requestOptions JSON).
    fn apply_auth(
        &self,
        model: &Value,
        options: Option<&Value>,
        signal_fallback: &AbortSignalLike,
    ) -> Result<(Value, Value), LazyError> {
        self.require_provider(model)?;
        let options_raw = options.cloned().unwrap_or(Value::Null);
        let options_map = options_raw.as_object().cloned().unwrap_or_default();
        let overrides = AuthResolutionOverrides {
            api_key: options_map.get("apiKey").cloned(),
            env: options_map.get("env").and_then(Value::as_object).cloned(),
            signal: options_map
                .get("signal")
                .map(|v| AbortSignalLike::from_value(Some(v)))
                .or_else(|| Some(signal_fallback.clone())),
        };
        let resolution = self.get_auth(model, Some(&overrides))?;
        let Some(resolution) = resolution else {
            return Err(LazyError::ErrorInstance(
                ModelsError::new(
                    ModelsErrorCode::Auth,
                    format!(
                        "Provider is not configured: {}",
                        js_prop_to_string(model, "provider")
                    ),
                    None,
                )
                .message()
                .to_string(),
            ));
        };
        let auth = &resolution.auth;

        // apiKey = options?.apiKey ?? auth.apiKey (nullish — null → auth).
        let api_key = match options_map.get("apiKey") {
            Some(v) if !v.is_null() => Some(v.clone()),
            Some(_) => auth.api_key.clone(),
            None => auth.api_key.clone(),
        };

        // requestModel = auth.baseUrl ? {...model, baseUrl: auth.baseUrl} : model
        let request_model = match &auth.base_url {
            Some(base_url) if crate::jssemantics::js_truthy(base_url) => {
                let mut model_map = model.as_object().cloned().unwrap_or_default();
                model_map.insert("baseUrl".to_string(), base_url.clone());
                Value::Object(model_map)
            }
            _ => model.clone(),
        };
        let base_url_str = match &request_model.get("baseUrl") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };

        if crate::jssemantics::js_truthy(&options_raw) && !options_raw.is_object() && !options_raw.is_array() {
            return Err(LazyError::ErrorInstance(
                "options is not an Object. (evaluating '\"sessionId\" in options')".to_string(),
            ));
        }

        // sessionId = typeof options.sessionId === "string" ? value : undefined
        let session_id = options_map.get("sessionId").and_then(Value::as_str);
        let session_headers = crate::identity::get_opencode_session_headers(
            request_model.get("provider").and_then(Value::as_str).unwrap_or(""),
            &base_url_str,
            session_id,
        );

        let auth_headers = auth.headers.as_ref().and_then(Value::as_object);
        let options_headers_spread = options_map
            .get("headers")
            .filter(|v| crate::jssemantics::js_truthy(v))
            .map(js_spread_object);
        let mut headers = merge_headers(session_headers.as_ref(), auth_headers);
        if let Some(ref opt_h) = options_headers_spread {
            headers = merge_headers(headers.as_ref(), Some(opt_h));
        }

        let resolution_env = resolution.env.as_ref();
        let options_env = options_map.get("env").and_then(Value::as_object);
        let env_defined = resolution_env.is_some() || options_env.is_some();
        let env = if env_defined {
            let mut merged_env = Map::new();
            for (k, v) in resolution_env.into_iter().flatten() {
                merged_env.insert(k.clone(), v.clone());
            }
            for (k, v) in options_env.into_iter().flatten() {
                merged_env.insert(k.clone(), v.clone());
            }
            Some(merged_env)
        } else {
            None
        };

        // identity = mergeClientIdentity(this.identity, options?.identity)
        let options_identity = options_map
            .get("identity")
            .and_then(crate::identity::identity_from_value);
        let identity = crate::identity::merge_client_identity(&[self.identity.as_ref(), options_identity.as_ref()]);

        let mut request_options = Map::new();
        for (k, v) in js_spread_object(&options_raw) {
            if k == "transformHeaders" {
                continue;
            }
            request_options.insert(k, v);
        }
        if let Some(api_key) = api_key {
            request_options.insert("apiKey".to_string(), api_key);
        } else {
            request_options.remove("apiKey");
        }
        match headers {
            Some(h) => {
                request_options.insert("headers".to_string(), Value::Object(h));
            }
            None => {
                request_options.remove("headers");
            }
        }
        match env {
            Some(e) => {
                request_options.insert("env".to_string(), Value::Object(e));
            }
            None => {
                request_options.remove("env");
            }
        }
        if let Some(identity) = &identity {
            if let Ok(v) = serde_json::to_value(identity) {
                request_options.insert("identity".to_string(), v);
            }
        }
        Ok((request_model, Value::Object(request_options)))
    }

    pub fn stream_outcome(
        &self,
        model: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> crate::lazy::LazyStreamOutcome {
        let setup = self.build_stream_setup(false, model, context_messages, options, clock_ms, runtime);
        crate::lazy::lazy_stream(model, setup, None, clock_ms)
    }

    /// `streamSimple` (models.ts:929-940).
    pub fn stream_simple_outcome(
        &self,
        model: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> crate::lazy::LazyStreamOutcome {
        let setup = self.build_stream_setup(true, model, context_messages, options, clock_ms, runtime);
        crate::lazy::lazy_stream(model, setup, None, clock_ms)
    }

    fn build_stream_setup(
        &self,
        simple: bool,
        model: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> LazySetup {
        match self.build_stream_setup_inner(simple, model, context_messages, options, clock_ms, runtime) {
            Ok(outcome) => LazySetup::Source(LazySource {
                events: outcome.events,
                result: outcome.result,
            }),
            Err(error) => LazySetup::Throw(error),
        }
    }

    fn build_stream_setup_inner(
        &self,
        simple: bool,
        model: &Value,
        context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> Result<ApiStreamOutcome, LazyError> {
        let provider = self.require_chat_provider(model)?;
        let (request_model, request_options) = self.apply_auth(model, options, &AbortSignalLike::never())?;
        provider.dispatch_outcome(
            simple,
            &request_model,
            context_messages,
            Some(&request_options),
            clock_ms,
            runtime,
        )
    }

    pub fn stream_deferred_outcome(
        &self,
        model: &Value,
        _context_messages: &[Message],
        options: Option<&Value>,
        clock_ms: f64,
        runtime: &RuntimeInfo,
    ) -> crate::lazy::LazyStreamOutcome {
        let setup = match self.build_deferred_setup(model, options, runtime) {
            Ok(outcome) => LazySetup::Source(LazySource { events: outcome.events, result: outcome.result }),
            Err(error) => LazySetup::Throw(error),
        };
        crate::lazy::lazy_stream(model, setup, None, clock_ms)
    }

    fn build_deferred_setup(
        &self,
        model: &Value,
        _options: Option<&Value>,
        _runtime: &RuntimeInfo,
    ) -> Result<ApiStreamOutcome, LazyError> {
        let provider = self.require_chat_provider(model)?;
        Err(LazyError::ErrorInstance(
            ModelsError::new(
                ModelsErrorCode::Provider,
                format!(
                    "Provider {} does not support deferred responses",
                    provider.id
                ),
                None,
            )
            .message()
            .to_string(),
        ))
    }

    pub fn cancel_deferred(&self, model: &Value, options: Option<&Value>, _runtime: &RuntimeInfo) -> Result<(), LazyError> {
        let provider = self.require_chat_provider(model)?;
        let _ = self.apply_auth(model, options, &AbortSignalLike::never())?;
        Err(LazyError::ErrorInstance(
            ModelsError::new(
                ModelsErrorCode::Provider,
                format!("Provider {} cannot cancel deferred responses", provider.id),
                None,
            )
            .message()
            .to_string(),
        ))
    }
}

pub fn value_has_api(model: &Value, api: &str) -> bool {
    model_type_raw(model) == Value::String("chat".to_string())
        && model.get("api").and_then(Value::as_str) == Some(api)
}

pub fn provider_chat_models_pub(provider: &Provider) -> Vec<Value> {
    provider
        .current_models()
        .into_iter()
        .filter(|m| model_type_raw(m) == Value::String("chat".to_string()))
        .collect()
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_type_raw_nullish() {
        assert_eq!(model_type_raw(&json!({"id": "a", "type": null})), Value::String("chat".to_string()));
        assert_eq!(model_type_raw(&json!({"id": "a"})), Value::String("chat".to_string()));
        assert_eq!(model_type_raw(&json!({"id": "a", "type": 5})), json!(5));
        assert_eq!(model_type_raw(&json!({"id": "a", "type": ""})), json!(""));
        assert_eq!(model_type_raw(&json!({"id": "a", "type": {"x": 1}})), json!({"x": 1}));
        assert_eq!(model_type_raw(&json!({"id": "a", "type": "chat"})), Value::String("chat".to_string()));
    }

    #[test]
    fn chat_filter_includes_null_type() {
        let provider = create_provider(CreateProviderOptions {
            id: "c".to_string(),
            name: None,
            base_url: None,
            headers: None,
            auth: ProviderAuthSpec { api_key: None },
            models: vec![
                json!({"id": "m1", "type": "chat"}),
                json!({"id": "mb", "type": 5}),
                json!({"id": "mc", "type": ""}),
                json!({"id": "md", "type": null}),
                json!({"id": "me", "type": {"x": 1}}),
            ],
            api: ProviderApiSpec::Single(ApiStreams::Unimplemented),
            fetch_models: None,
        })
        .unwrap();
        let ids: Vec<String> = provider_chat_models_pub(&provider)
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from))
            .collect();
        assert_eq!(ids, vec!["m1".to_string(), "md".to_string()]);
    }

    #[test]
    fn headers_raw_passthrough() {
        let build = |headers: Option<Value>| {
            create_provider(CreateProviderOptions {
                id: "c".to_string(),
                name: None,
                base_url: None,
                headers,
                auth: ProviderAuthSpec { api_key: None },
                models: Vec::new(),
                api: ProviderApiSpec::Single(ApiStreams::Unimplemented),
                fetch_models: None,
            })
            .unwrap()
        };
        assert_eq!(build(Some(json!(5))).headers, Some(json!(5)));
        assert_eq!(build(Some(json!({"X": 1}))).headers, Some(json!({"X": 1})));
        assert_eq!(build(None).headers, None);
    }

    #[test]
    fn has_known_model_type_raw_non_string_rejected() {
        assert!(has_known_model_type_raw(&json!({"id": "a"})));
        assert!(has_known_model_type_raw(&json!({"id": "b", "type": null})));
        assert!(has_known_model_type_raw(&json!({"id": "c", "type": "chat"})));
        assert!(has_known_model_type_raw(&json!({"id": "d", "type": "image"})));
        assert!(has_known_model_type_raw(&json!({"id": "e", "type": "classifier"})));
        assert!(!has_known_model_type_raw(&json!({"id": "f", "type": 5})));
        assert!(!has_known_model_type_raw(&json!({"id": "g", "type": ""})));
        assert!(!has_known_model_type_raw(&json!({"id": "h", "type": {"x": 1}})));
        assert!(!has_known_model_type_raw(&json!({"id": "i", "type": "audio"})));
    }

    #[test]
    fn absent_vs_null_and_numeric_provider() {
        assert_eq!(js_prop_to_string(&json!({}), "provider"), "undefined");
        assert_eq!(js_prop_to_string(&json!({"provider": null}), "provider"), "null");
        assert_eq!(js_prop_to_string(&json!({"provider": 5}), "provider"), "5");

        let models = create_models(None);
        let p5 = create_provider(CreateProviderOptions {
            id: "5".to_string(),
            name: None,
            base_url: None,
            headers: None,
            auth: ProviderAuthSpec { api_key: None },
            models: Vec::new(),
            api: ProviderApiSpec::Single(ApiStreams::Unimplemented),
            fetch_models: None,
        })
        .unwrap();
        models.set_provider(Rc::new(p5));

        let err_absent = models.require_provider(&json!({"id": "m1"})).err().unwrap();
        assert_eq!(err_absent.message(), "Unknown provider: undefined");
        let err_null = models.require_provider(&json!({"id": "m1", "provider": null})).err().unwrap();
        assert_eq!(err_null.message(), "Unknown provider: null");
        let err_num = models.require_provider(&json!({"id": "m1", "provider": 5})).err().unwrap();
        assert_eq!(err_num.message(), "Unknown provider: 5");
        assert!(models.require_provider(&json!({"id": "m1", "provider": "5"})).is_ok());
    }
}
