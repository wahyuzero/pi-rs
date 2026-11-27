use std::cell::RefCell;
use std::rc::Rc;

use crate::errors::McpFailure;
use crate::jscompat::{js_number_value, new_object, set_or_remove, spread_into};
use serde_json::{Map, Value};

/// `McpOAuthState` (provider.ts:10).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct McpOAuthState {
    pub server_url: String,
    pub client_information: Option<Value>,
    pub tokens: Option<Value>,
    pub tokens_expire_at: Option<f64>,
    pub code_verifier: Option<String>,
    pub oauth_state: Option<String>,
    pub discovery: Option<Value>,
}

impl McpOAuthState {
    pub fn to_value(&self) -> Value {
        let mut obj = new_object();
        obj.insert("serverUrl".to_string(), Value::String(self.server_url.clone()));
        set_or_remove(&mut obj, "clientInformation", self.client_information.clone());
        set_or_remove(&mut obj, "tokens", self.tokens.clone());
        set_or_remove(
            &mut obj,
            "tokensExpireAt",
            self.tokens_expire_at.map(js_number_value),
        );
        set_or_remove(&mut obj, "codeVerifier", self.code_verifier.clone().map(Value::String));
        set_or_remove(&mut obj, "oauthState", self.oauth_state.clone().map(Value::String));
        set_or_remove(&mut obj, "discovery", self.discovery.clone());
        Value::Object(obj)
    }

    fn from_value(value: &Value) -> McpOAuthState {
        let get_str = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        McpOAuthState {
            server_url: get_str("serverUrl").unwrap_or_default(),
            client_information: value.get("clientInformation").cloned(),
            tokens: value.get("tokens").cloned(),
            tokens_expire_at: value.get("tokensExpireAt").and_then(Value::as_f64),
            code_verifier: get_str("codeVerifier"),
            oauth_state: get_str("oauthState"),
            discovery: value.get("discovery").cloned(),
        }
    }
}

pub trait McpOAuthStateStore {
    fn load(&mut self) -> Result<Option<Value>, McpFailure>;
    fn save(&mut self, state: &Value) -> Result<(), McpFailure>;
}

#[derive(Default)]
pub struct MemoryOAuthStateStore {
    value: Option<Value>,
}

impl MemoryOAuthStateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl McpOAuthStateStore for MemoryOAuthStateStore {
    fn load(&mut self) -> Result<Option<Value>, McpFailure> {
        Ok(self.value.clone())
    }

    fn save(&mut self, state: &Value) -> Result<(), McpFailure> {
        self.value = Some(state.clone());
        Ok(())
    }
}

pub trait McpRandom {
    fn fill(&mut self, buf: &mut [u8]);
}

/// `McpClock` — `Date.now()`.
pub trait McpClock {
    fn now_ms(&mut self) -> f64;
}

pub struct McpOAuthProviderOptions {
    pub server_url: String,
    pub redirect_url: String,
    pub client_metadata: Value,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

pub struct McpOAuthProvider {
    pub redirect_url: String,
    pub client_metadata: Value,
    server_url: String,
    configured_client: Option<Value>,
    store: Box<dyn McpOAuthStateStore>,
    pub random: Rc<RefCell<dyn McpRandom>>,
    pub clock: Rc<RefCell<dyn McpClock>>,
}

impl McpOAuthProvider {
    pub fn new(options: McpOAuthProviderOptions, store: Box<dyn McpOAuthStateStore>, random: Rc<RefCell<dyn McpRandom>>, clock: Rc<RefCell<dyn McpClock>>) -> Result<Self, McpFailure> {
        let server_url = url_string(&options.server_url)?;
        let redirect_url = options.redirect_url.clone();
        let mut client_metadata = new_object();
        spread_into(&mut client_metadata, &options.client_metadata);
        // redirect_uris ?? [redirectUrl]
        let redirect_uris = match client_metadata.get("redirect_uris") {
            Some(Value::Array(items)) => items.clone(),
            _ => vec![Value::String(redirect_url.clone())],
        };
        client_metadata.insert("redirect_uris".to_string(), Value::Array(redirect_uris));
        // grant_types ?? ["authorization_code", "refresh_token"]
        if client_metadata.get("grant_types").is_none() {
            client_metadata.insert(
                "grant_types".to_string(),
                Value::Array(vec![
                    Value::String("authorization_code".to_string()),
                    Value::String("refresh_token".to_string()),
                ]),
            );
        }
        // response_types ?? ["code"]
        if client_metadata.get("response_types").is_none() {
            client_metadata.insert(
                "response_types".to_string(),
                Value::Array(vec![Value::String("code".to_string())]),
            );
        }
        // token_endpoint_auth_method ?? (secret ? "client_secret_post" : "none")
        if client_metadata.get("token_endpoint_auth_method").is_none() {
            client_metadata.insert(
                "token_endpoint_auth_method".to_string(),
                Value::String(
                    if options.client_secret.is_some() {
                        "client_secret_post"
                    } else {
                        "none"
                    }
                    .to_string(),
                ),
            );
        }
        let configured_client = options.client_id.as_ref().map(|client_id| {
            let mut client = new_object();
            client.insert("client_id".to_string(), Value::String(client_id.clone()));
            if let Some(secret) = &options.client_secret {
                client.insert("client_secret".to_string(), Value::String(secret.clone()));
            }
            Value::Object(client)
        });
        Ok(McpOAuthProvider {
            redirect_url,
            client_metadata: Value::Object(client_metadata),
            server_url,
            configured_client,
            store,
            random,
            clock,
        })
    }

    pub fn state(&mut self) -> Result<String, McpFailure> {
        let existing = self.load()?.oauth_state;
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let mut bytes = vec![0u8; 32];
        self.random.borrow_mut().fill(&mut bytes);
        let state = crate::crypto::hex(&bytes);
        let mut update = self.load_value()?;
        update.insert("oauthState".to_string(), Value::String(state.clone()));
        self.save_value(Value::Object(update))?;
        Ok(state)
    }

    pub fn client_information(&mut self) -> Result<Option<Value>, McpFailure> {
        if let Some(configured) = &self.configured_client {
            return Ok(Some(configured.clone()));
        }
        Ok(self.load()?.client_information)
    }

    pub fn save_client_information(&mut self, information: &Value) -> Result<(), McpFailure> {
        if self.configured_client.is_some() {
            return Ok(());
        }
        let mut update = self.load_value()?;
        update.insert("clientInformation".to_string(), information.clone());
        self.save_value(Value::Object(update))
    }

    /// `tokens()` (provider.ts:101).
    pub fn tokens(&mut self) -> Result<Option<Value>, McpFailure> {
        Ok(self.load()?.tokens)
    }

    /// `saveTokens` (provider.ts:105) — `tokensExpireAt = Date.now() + expires_in * 1000`.
    pub fn save_tokens(&mut self, tokens: &Value) -> Result<(), McpFailure> {
        let expires_at = match tokens.get("expires_in").and_then(Value::as_f64) {
            Some(expires_in) => Some(self.clock.borrow_mut().now_ms() + expires_in * 1000.0),
            None => None,
        };
        let mut update = self.load_value()?;
        update.insert("tokens".to_string(), tokens.clone());
        set_or_remove(
            &mut update,
            "tokensExpireAt",
            expires_at.map(js_number_value),
        );
        self.save_value(Value::Object(update))
    }

    /// `redirectToAuthorization` (provider.ts:115).
    pub fn redirect_to_authorization(&mut self, _url: &str) -> Result<(), McpFailure> {
        Ok(())
    }

    /// `saveCodeVerifier` (provider.ts:119).
    pub fn save_code_verifier(&mut self, verifier: &str) -> Result<(), McpFailure> {
        let mut update = self.load_value()?;
        update.insert("codeVerifier".to_string(), Value::String(verifier.to_string()));
        self.save_value(Value::Object(update))
    }

    pub fn code_verifier(&mut self) -> Result<String, McpFailure> {
        let verifier = self.load()?.code_verifier;
        match verifier {
            Some(verifier) => Ok(verifier),
            None => Err(McpFailure::error("No OAuth PKCE code verifier is stored")),
        }
    }

    /// `invalidateCredentials` (provider.ts:129) — "all"|"client"|"tokens"|"verifier"|"discovery".
    pub fn invalidate_credentials(&mut self, kind: &str) -> Result<(), McpFailure> {
        let mut update = self.load_value()?;
        if kind == "all" || kind == "client" {
            update.remove("clientInformation");
        }
        if kind == "all" || kind == "tokens" {
            update.remove("tokens");
            update.remove("tokensExpireAt");
        }
        if kind == "all" || kind == "verifier" {
            update.remove("codeVerifier");
        }
        if kind == "all" || kind == "discovery" {
            update.remove("discovery");
        }
        if kind == "all" {
            update.remove("oauthState");
        }
        self.save_value(Value::Object(update))
    }

    /// `saveDiscoveryState` (provider.ts:144).
    pub fn save_discovery_state(&mut self, discovery: &Value) -> Result<(), McpFailure> {
        let mut update = self.load_value()?;
        update.insert("discovery".to_string(), discovery.clone());
        self.save_value(Value::Object(update))
    }

    /// `discoveryState()` (provider.ts:148).
    pub fn discovery_state(&mut self) -> Result<Option<Value>, McpFailure> {
        Ok(self.load()?.discovery)
    }

    fn load(&mut self) -> Result<McpOAuthState, McpFailure> {
        let stored = self.store.load()?;
        Ok(match stored {
            Some(value) if McpOAuthState::from_value(&value).server_url == self.server_url => {
                McpOAuthState::from_value(&value)
            }
            _ => McpOAuthState { server_url: self.server_url.clone(), ..Default::default() },
        })
    }

    fn load_value(&mut self) -> Result<Map<String, Value>, McpFailure> {
        let state = self.load()?;
        match state.to_value() {
            Value::Object(map) => Ok(map),
            _ => Ok(new_object()),
        }
    }

    fn save_value(&mut self, value: Value) -> Result<(), McpFailure> {
        self.store.save(&value)
    }
}

fn url_string(value: &str) -> Result<String, McpFailure> {
    let url = crate::url::Url::parse_js(value)?;
    Ok(url.href())
}
