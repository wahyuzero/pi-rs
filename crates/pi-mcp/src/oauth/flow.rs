use std::cell::RefCell;
use std::rc::Rc;

use crate::auth_provider::{AuthProvider, UnauthorizedContext};
use crate::errors::McpFailure;
use crate::jscompat::{
    is_object, json_stringify, new_object, set_or_remove, spread_into,
};
use crate::oauth::discovery::{
    discover_authorization_server_metadata, discover_oauth_server_info, parse_www_authenticate,
    select_resource, DiscoverOptions, OAuthChallenge,
};
use crate::oauth::provider::McpRandom;
use crate::oauth::types::{
    is_http_url, parse_client_information, parse_oauth_tokens,
};
use crate::transports::streamable_http::{HttpFetchInit, McpFetch};
use crate::url::{resolve_from_base_js, Url};
use serde_json::Value;

/// `OAuthFlowResult` (flow.ts:94).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthFlowResult {
    Authorized,
    Redirect,
}

impl OAuthFlowResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            OAuthFlowResult::Authorized => "AUTHORIZED",
            OAuthFlowResult::Redirect => "REDIRECT",
        }
    }
}

/// `OAuthClientMetadataDocument` (flow.ts:43).
#[derive(Clone, Debug, PartialEq)]
pub struct OAuthClientMetadataDocument {
    pub url: String,
    pub redirect_url: String,
}

pub trait OAuthClientProvider {
    fn redirect_url(&self) -> String;
    fn client_metadata(&self) -> Value;
    fn client_metadata_document(
        &mut self,
        _metadata: Option<&Value>,
    ) -> Option<OAuthClientMetadataDocument> {
        None
    }
    fn state(&mut self) -> Result<Option<String>, McpFailure> {
        Ok(None)
    }
    fn client_information(&mut self) -> Result<Option<Value>, McpFailure>;
    fn save_client_information(&mut self, _information: &Value) -> Result<bool, McpFailure> {
        Ok(false)
    }
    fn tokens(&mut self) -> Result<Option<Value>, McpFailure>;
    fn save_tokens(&mut self, _tokens: &Value) -> Result<(), McpFailure>;
    fn redirect_to_authorization(&mut self, url: &str) -> Result<(), McpFailure>;
    fn save_code_verifier(&mut self, verifier: &str) -> Result<(), McpFailure>;
    fn code_verifier(&mut self) -> Result<String, McpFailure>;
    fn invalidate_credentials(&mut self, _kind: &str) -> Result<(), McpFailure> {
        Ok(())
    }
    fn save_discovery_state(&mut self, _state: &Value) -> Result<(), McpFailure> {
        Ok(())
    }
    fn discovery_state(&mut self) -> Result<Option<Value>, McpFailure> {
        Ok(None)
    }

    fn has_state(&self) -> bool {
        false
    }
    fn has_save_client_information(&self) -> bool {
        false
    }
    fn has_client_metadata_document(&self) -> bool {
        false
    }
    fn has_invalidate_credentials(&self) -> bool {
        false
    }
    fn has_save_discovery_state(&self) -> bool {
        false
    }
    fn has_discovery_state(&self) -> bool {
        false
    }
}

pub type AddClientAuthentication = Box<dyn Fn(&mut Vec<(String, String)>, &mut FormBody)>;

/// `OAuthFlowOptions` (flow.ts:71).
#[derive(Clone, Debug, Default)]
pub struct OAuthFlowOptions {
    pub server_url: String,
    pub authorization_code: Option<String>,
    pub iss: Option<String>,
    pub scope: Option<String>,
    pub resource_metadata_url: Option<String>,
    pub authorization_server_metadata_url: Option<String>,
    pub skip_issuer_validation: bool,
    pub skip_refresh: bool,
}

/// `TokenRequestOptions` (flow.ts:97).
pub struct TokenRequestOptions {
    pub metadata: Option<Value>,
    pub client_information: Value,
    pub resource: Option<String>,
    pub add_client_authentication: Option<AddClientAuthentication>,
}

#[derive(Clone, Debug, Default)]
pub struct FormBody {
    pairs: Vec<(String, String)>,
}

impl FormBody {
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        FormBody { pairs }
    }

    pub fn set(&mut self, name: &str, value: &str) {
        let mut replaced = false;
        self.pairs.retain(|(k, _)| {
            if k == name {
                if replaced {
                    return false;
                }
                replaced = true;
            }
            true
        });
        if replaced {
            for (k, v) in self.pairs.iter_mut() {
                if k == name {
                    *v = value.to_string();
                }
            }
        } else {
            self.pairs.push((name.to_string(), value.to_string()));
        }
    }

    pub fn to_string(&self) -> String {
        self.pairs
            .iter()
            .map(|(k, v)| format!("{}={}", encode_form(k), encode_form(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }
}

fn encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// `loopback` (flow.ts:106).
pub fn loopback(hostname: &str) -> bool {
    hostname == "localhost" || hostname == "127.0.0.1" || hostname == "[::1]" || hostname == "::1"
}

pub fn application_type(redirect_uris: &[String]) -> &'static str {
    let native = redirect_uris.iter().any(|uri| {
        let Ok(url) = Url::parse(uri) else {
            return false;
        };
        (url.protocol() != "http:" && url.protocol() != "https:") || loopback(&url.hostname())
    });
    if native {
        "native"
    } else {
        "web"
    }
}

pub fn secure_endpoint(value: &str) -> Result<Url, McpFailure> {
    let url = Url::parse_js(value)?;
    if url.protocol() != "https:" && !loopback(&url.hostname()) {
        return Err(McpFailure::insecure_endpoint(url.href()));
    }
    Ok(url)
}

/// `selectClientAuthMethod` (flow.ts:129).
pub fn select_client_auth_method(information: &Value, supported: &[String]) -> &'static str {
    let hinted = match information.get("token_endpoint_auth_method") {
        Some(value) => value.as_str(),
        None => None,
    };
    if let Some(hinted) = hinted {
        if ["client_secret_basic", "client_secret_post", "none"].contains(&hinted)
            && (supported.is_empty() || supported.iter().any(|s| s == hinted))
        {
            return match hinted {
                "client_secret_post" => "client_secret_post",
                "none" => "none",
                _ => "client_secret_basic",
            };
        }
    }
    let has_secret = information
        .get("client_secret")
        .map(|s| !s.is_null() && s.as_str().map(|v| !v.is_empty()).unwrap_or(true))
        .unwrap_or(false);
    if supported.is_empty() {
        return if has_secret { "client_secret_basic" } else { "none" };
    }
    if has_secret && supported.iter().any(|s| s == "client_secret_basic") {
        return "client_secret_basic";
    }
    if has_secret && supported.iter().any(|s| s == "client_secret_post") {
        return "client_secret_post";
    }
    if supported.iter().any(|s| s == "none") {
        return "none";
    }
    if has_secret {
        "client_secret_post"
    } else {
        "none"
    }
}

/// `applyClientAuthentication` (flow.ts:145).
pub fn apply_client_authentication(
    method: &str,
    information: &Value,
    headers: &mut Vec<(String, String)>,
    params: &mut FormBody,
) -> Result<(), McpFailure> {
    if method == "client_secret_basic" {
        let client_id = information.get("client_id").and_then(Value::as_str).unwrap_or_default();
        let Some(client_secret) = information.get("client_secret").and_then(Value::as_str) else {
            return Err(McpFailure::error("client_secret_basic requires a client secret"));
        };
        let credentials = format!("{client_id}:{client_secret}");
        set_header(
            headers,
            "Authorization",
            &format!("Basic {}", crate::crypto::base64(credentials.as_bytes())),
        );
    } else {
        let client_id = information.get("client_id").and_then(Value::as_str).unwrap_or_default();
        params.set("client_id", client_id);
        if method == "client_secret_post" {
            if let Some(client_secret) = information.get("client_secret").and_then(Value::as_str) {
                params.set("client_secret", client_secret);
            }
        }
    }
    Ok(())
}

fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    match headers.iter_mut().find(|(k, _)| k == name) {
        Some(entry) => entry.1 = value.to_string(),
        None => headers.push((name.to_string(), value.to_string())),
    }
}

pub fn pkce(random: &mut dyn McpRandom) -> (String, String) {
    let mut bytes = vec![0u8; 32];
    random.fill(&mut bytes);
    let verifier = crate::crypto::base64url(&bytes);
    let digest = crate::crypto::sha256(verifier.as_bytes());
    let challenge = crate::crypto::base64url(&digest);
    (verifier, challenge)
}

/// `startAuthorization` (flow.ts:171).
pub fn start_authorization(
    authorization_server_url: &str,
    options: &StartAuthorizationOptions,
    random: &mut dyn McpRandom,
) -> Result<(String, String), McpFailure> {
    let metadata = options.metadata.as_ref();
    let response_types_ok = metadata
        .and_then(|m| m.get("response_types_supported"))
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|v| v.as_str() == Some("code")))
        .unwrap_or(true);
    if metadata.is_some() && !response_types_ok {
        return Err(McpFailure::error(
            "Authorization server does not support authorization codes",
        ));
    }
    let code_challenge_ok = metadata
        .and_then(|m| m.get("code_challenge_methods_supported"))
        .map(|v| {
            v.as_array()
                .map(|items| items.iter().any(|i| i.as_str() == Some("S256")))
                .unwrap_or(false)
        });
    if code_challenge_ok == Some(false) {
        return Err(McpFailure::error("Authorization server does not support PKCE S256"));
    }
    let endpoint = match metadata.and_then(|m| m.get("authorization_endpoint")).and_then(Value::as_str) {
        Some(endpoint) => Url::parse_js(endpoint)?,
        None => resolve_from_base_js("/authorize", &Url::parse_js(authorization_server_url)?)?,
    };
    if !is_http_url(&endpoint) {
        return Err(McpFailure::error(format!(
            "Invalid authorization endpoint {}",
            endpoint.href()
        )));
    }
    let (verifier, challenge) = pkce(random);
    let mut url = endpoint;
    url.set_search_param("response_type", "code");
    let client_id = options
        .client_information
        .get("client_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    url.set_search_param("client_id", client_id);
    url.set_search_param("code_challenge", &challenge);
    url.set_search_param("code_challenge_method", "S256");
    url.set_search_param("redirect_uri", &options.redirect_url);
    if let Some(state) = options.state.as_deref().filter(|s| !s.is_empty()) {
        url.set_search_param("state", state);
    }
    if let Some(scope) = options.scope.as_deref().filter(|s| !s.is_empty()) {
        url.set_search_param("scope", scope);
        if split_whitespace_js(scope).iter().any(|s| s == "offline_access") {
            url.set_search_param("prompt", "consent");
        }
    }
    if let Some(resource) = options.resource.as_deref().filter(|s| !s.is_empty()) {
        url.set_search_param("resource", resource);
    }
    Ok((url.href(), verifier))
}

pub struct StartAuthorizationOptions {
    pub metadata: Option<Value>,
    pub client_information: Value,
    pub redirect_url: String,
    pub state: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

pub fn split_whitespace_js(s: &str) -> Vec<String> {
    let is_ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000B}' | '\u{000C}');
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_ws = false;
    for c in s.chars() {
        if is_ws(c) {
            if !current.is_empty() || !in_ws {
                parts.push(std::mem::take(&mut current));
            }
            in_ws = true;
        } else {
            current.push(c);
            in_ws = false;
        }
    }
    parts.push(current);
    parts
}

pub struct FlowContext<'a> {
    pub fetch: &'a mut dyn McpFetch,
    pub random: Rc<RefCell<dyn McpRandom>>,
}

/// `tokenRequest` (flow.ts:205).
fn token_request(
    authorization_server_url: &str,
    options: &TokenRequestOptions,
    mut params: FormBody,
    context: &mut FlowContext,
) -> Result<Value, McpFailure> {
    let url = match options
        .metadata
        .as_ref()
        .and_then(|m| m.get("token_endpoint"))
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        Some(endpoint) => secure_endpoint(&endpoint)?,
        None => secure_endpoint(
            &resolve_from_base_js("/token", &Url::parse_js(authorization_server_url)?)?.href(),
        )?,
    };
    let mut headers: Vec<(String, String)> = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("content-type".to_string(), "application/x-www-form-urlencoded".to_string()),
    ];
    if let Some(resource) = &options.resource {
        params.set("resource", resource);
    }
    match &options.add_client_authentication {
        Some(hook) => hook(&mut headers, &mut params),
        None => {
            let supported: Vec<String> = options
                .metadata
                .as_ref()
                .and_then(|m| m.get("token_endpoint_auth_methods_supported"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let method = select_client_auth_method(&options.client_information, &supported);
            apply_client_authentication(method, &options.client_information, &mut headers, &mut params)?;
        }
    }
    let init = HttpFetchInit {
        method: "POST".to_string(),
        headers,
        body: Some(params.to_string()),
        timeout_ms: None,
    };
    let mut response = context.fetch.fetch(&url, &init)?;
    let text = response.text();
    let value: Option<Value> = serde_json::from_str(&text).ok();
    if let Some(value) = &value {
        if is_object(value) {
            if let Some(error) = value.get("error").and_then(Value::as_str) {
                return Err(McpFailure::oauth(
                    error,
                    value
                        .get("error_description")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| error.to_string()),
                    value
                        .get("error_uri")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                ));
            }
        }
    }
    if !response.ok() {
        return Err(McpFailure::oauth(
            "server_error",
            format!("HTTP {}: {}", response.status, text),
            None,
        ));
    }
    parse_oauth_tokens(&value.unwrap_or(Value::Null))
}

/// `registerClient` (flow.ts:249).
pub fn register_client(
    authorization_server_url: &str,
    options: &RegisterClientOptions,
    context: &mut FlowContext,
) -> Result<Value, McpFailure> {
    let endpoint = options
        .metadata
        .as_ref()
        .and_then(|m| m.get("registration_endpoint"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if options.metadata.is_some() && endpoint.is_none() {
        return Err(McpFailure::error(
            "Authorization server does not support dynamic client registration",
        ));
    }
    let url = match endpoint {
        Some(endpoint) => Url::parse_js(&endpoint)?,
        None => resolve_from_base_js("/register", &Url::parse_js(authorization_server_url)?)?,
    };
    // body: JSON.stringify({ ...clientMetadata, application_type: ..., scope? })
    let mut body = new_object();
    spread_into(&mut body, &options.client_metadata);
    let application_type = match options.client_metadata.get("application_type") {
        Some(value) if !value.is_null() => value.clone(),
        _ => Value::String(
            application_type(&redirect_uris_of(&options.client_metadata)).to_string(),
        ),
    };
    set_or_remove(&mut body, "application_type", Some(application_type));
    if let Some(scope) = &options.scope {
        body.insert("scope".to_string(), Value::String(scope.clone()));
    }
    let init = HttpFetchInit {
        method: "POST".to_string(),
        headers: vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        body: Some(json_stringify(&Value::Object(body))),
        timeout_ms: None,
    };
    let mut response = context.fetch.fetch(&url, &init)?;
    if !response.ok() {
        return Err(McpFailure::registration(response.status as f64, response.text()));
    }
    let value = response.json()?;
    parse_client_information(&value)
}

fn redirect_uris_of(client_metadata: &Value) -> Vec<String> {
    client_metadata
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub struct RegisterClientOptions {
    pub metadata: Option<Value>,
    pub client_metadata: Value,
    pub scope: Option<String>,
}

/// `exchangeAuthorizationCode` (flow.ts:280).
pub fn exchange_authorization_code(
    authorization_server_url: &str,
    options: &ExchangeCodeOptions,
    context: &mut FlowContext,
) -> Result<Value, McpFailure> {
    let token_options = TokenRequestOptions {
        metadata: options.metadata.clone(),
        client_information: options.client_information.clone(),
        resource: options.resource.clone(),
        add_client_authentication: None,
    };
    let params = FormBody::new(vec![
        ("grant_type".to_string(), "authorization_code".to_string()),
        ("code".to_string(), options.code.clone()),
        ("code_verifier".to_string(), options.code_verifier.clone()),
        ("redirect_uri".to_string(), options.redirect_url.clone()),
    ]);
    token_request(authorization_server_url, &token_options, params, context)
}

pub struct ExchangeCodeOptions {
    pub metadata: Option<Value>,
    pub client_information: Value,
    pub resource: Option<String>,
    pub code: String,
    pub code_verifier: String,
    pub redirect_url: String,
}

/// `refreshAuthorization` (flow.ts:296) — `{ refresh_token: ..., ...tokens }`.
pub fn refresh_authorization(
    authorization_server_url: &str,
    options: &RefreshOptions,
    context: &mut FlowContext,
) -> Result<Value, McpFailure> {
    let token_options = TokenRequestOptions {
        metadata: options.metadata.clone(),
        client_information: options.client_information.clone(),
        resource: options.resource.clone(),
        add_client_authentication: None,
    };
    let params = FormBody::new(vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("refresh_token".to_string(), options.refresh_token.clone()),
    ]);
    let tokens = token_request(authorization_server_url, &token_options, params, context)?;
    let mut result = new_object();
    result.insert("refresh_token".to_string(), Value::String(options.refresh_token.clone()));
    if is_object(&tokens) {
        spread_into(&mut result, &tokens);
    }
    Ok(Value::Object(result))
}

pub struct RefreshOptions {
    pub metadata: Option<Value>,
    pub client_information: Value,
    pub resource: Option<String>,
    pub refresh_token: String,
}

pub fn with_scope(tokens: &Value, scope: Option<&str>) -> Value {
    let tokens_scope = tokens.get("scope");
    // `tokens.scope === undefined && scope ? { ...tokens, scope } : tokens`
    match (tokens_scope, scope) {
        (None, Some(scope)) if !scope.is_empty() => {
            let mut result = new_object();
            spread_into(&mut result, tokens);
            result.insert("scope".to_string(), Value::String(scope.to_string()));
            Value::Object(result)
        }
        _ => tokens.clone(),
    }
}

pub fn step_up_scope(granted: Option<&str>, challenged: Option<&str>) -> Option<String> {
    let challenged = challenged?;
    let mut scopes: Vec<String> = Vec::new();
    for scope in [granted, Some(challenged)].into_iter().flatten() {
        for part in split_whitespace_js(scope) {
            if !part.is_empty() {
                scopes.push(part);
            }
        }
    }
    // `[...new Set(scopes)]` — dedupe insertion order.
    let mut seen: Vec<String> = Vec::new();
    for scope in scopes {
        if !seen.contains(&scope) {
            seen.push(scope);
        }
    }
    Some(seen.join(" "))
}

pub fn run_flow(
    provider: &mut dyn OAuthClientProvider,
    options: &OAuthFlowOptions,
    context: &mut FlowContext,
) -> Result<OAuthFlowResult, McpFailure> {
    let metadata_url: Option<String> = match &options.authorization_server_metadata_url {
        Some(url) => Some(secure_endpoint(url)?.href()),
        None => None,
    };
    let cached = if metadata_url.is_none() {
        provider.discovery_state()?
    } else {
        None
    };
    let discovered: Value = match cached {
        Some(ref cached) if cached.get("authorizationServerUrl").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false) => {
            let authorization_server_url = cached
                .get("authorizationServerUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let existing_metadata = cached.get("authorizationServerMetadata").cloned();
            let metadata = match existing_metadata {
                Some(metadata) if !metadata.is_null() => Some(metadata),
                _ => discover_authorization_server_metadata(
                    &authorization_server_url,
                    &DiscoverOptions {
                        resource_metadata_url: None,
                        protocol_version: None,
                        skip_issuer_validation: options.skip_issuer_validation,
                    },
                    context.fetch,
                )?,
            };
            let mut result = new_object();
            result.insert(
                "authorizationServerUrl".to_string(),
                Value::String(authorization_server_url),
            );
            set_or_remove(&mut result, "authorizationServerMetadata", metadata);
            result.insert(
                "resourceMetadata".to_string(),
                cached.get("resourceMetadata").cloned().unwrap_or(Value::Null),
            );
            Value::Object(result)
        }
        _ => discover_oauth_server_info(
            &options.server_url,
            &DiscoverOptions {
                resource_metadata_url: options.resource_metadata_url.clone(),
                protocol_version: None,
                skip_issuer_validation: options.skip_issuer_validation,
            },
            metadata_url.clone(),
            context.fetch,
        )?,
    };
    if metadata_url.is_none() {
        let mut state = new_object();
        spread_into(&mut state, &discovered);
        if let Some(url) = &options.resource_metadata_url {
            state.insert("resourceMetadataUrl".to_string(), Value::String(url.clone()));
        }
        provider.save_discovery_state(&Value::Object(state))?;
    }
    let metadata = discovered
        .get("authorizationServerMetadata")
        .cloned()
        .filter(|v| !v.is_null());
    let resource = select_resource(&options.server_url, discovered.get("resourceMetadata").filter(|v| !v.is_null()))?;
    let scope: Option<String> = [
        options.scope.clone(),
        discovered
            .get("resourceMetadata")
            .and_then(|m| m.get("scopes_supported"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty()),
        provider
            .client_metadata()
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
    ]
    .into_iter()
    .flatten()
    .next();
    let stored = provider.client_information()?;
    let client_document = if stored.is_none() && provider.has_client_metadata_document() {
        provider.client_metadata_document(metadata.as_ref())
    } else {
        None
    };
    if let Some(document) = &client_document {
        let url = Url::parse_js(&document.url)?;
        if url.protocol() != "https:" || url.pathname() == "/" {
            return Err(McpFailure::error("Invalid OAuth client metadata URL"));
        }
    }
    let mut client: Option<Value> = stored.clone().or_else(|| {
        client_document
            .as_ref()
            .map(|document| {
                let mut obj = new_object();
                obj.insert("client_id".to_string(), Value::String(document.url.clone()));
                Value::Object(obj)
            })
    });
    if client.is_none() {
        if let Some(_code) = &options.authorization_code {
            return Err(McpFailure::error(
                "OAuth client information is missing during code exchange",
            ));
        }
        if !provider.has_save_client_information() {
            return Err(McpFailure::error("OAuth client information cannot be persisted"));
        }
        let registered = register_client(
            &discovered
                .get("authorizationServerUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            &RegisterClientOptions {
                metadata: metadata.clone(),
                client_metadata: provider.client_metadata(),
                scope: scope.clone(),
            },
            context,
        )?;
        provider.save_client_information(&registered)?;
        client = Some(registered);
    }
    let client = client.expect("client available");
    let redirect_url = client_document
        .as_ref()
        .map(|d| d.redirect_url.clone())
        .unwrap_or_else(|| provider.redirect_url());
    if let Some(authorization_code) = &options.authorization_code {
        let iss_parameter_supported = metadata
            .as_ref()
            .and_then(|m| m.get("authorization_response_iss_parameter_supported"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if options.iss.is_some() || iss_parameter_supported {
            let issuer = metadata
                .as_ref()
                .and_then(|m| m.get("issuer"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let mismatch = match (&options.iss, &issuer) {
                (Some(iss), Some(issuer)) => iss != issuer,
                (None, None) => false,
                _ => true,
            };
            if mismatch {
                return Err(McpFailure::issuer_mismatch(issuer, options.iss.clone()));
            }
        }
        let code_verifier = provider.code_verifier()?;
        let tokens = exchange_authorization_code(
            &discovered
                .get("authorizationServerUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            &ExchangeCodeOptions {
                metadata: metadata.clone(),
                client_information: client.clone(),
                resource: resource.clone(),
                code: authorization_code.clone(),
                code_verifier,
                redirect_url,
            },
            context,
        )?;
        provider.save_tokens(&with_scope(&tokens, scope.as_deref()))?;
        return Ok(OAuthFlowResult::Authorized);
    }
    let existing = if options.skip_refresh {
        None
    } else {
        provider.tokens()?
    };
    let existing_refresh_token = existing
        .as_ref()
        .and_then(|t| t.get("refresh_token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(refresh_token) = existing_refresh_token {
        let refresh_result = refresh_authorization(
            &discovered
                .get("authorizationServerUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            &RefreshOptions {
                metadata: metadata.clone(),
                client_information: client.clone(),
                resource: resource.clone(),
                refresh_token,
            },
            context,
        );
        match refresh_result {
            Ok(tokens) => {
                let existing_scope = existing
                    .as_ref()
                    .and_then(|t| t.get("scope"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                provider.save_tokens(&with_scope(&tokens, existing_scope.as_deref()))?;
                return Ok(OAuthFlowResult::Authorized);
            }
            Err(error) => {
                if matches!(error, McpFailure::InsecureEndpoint { .. }) {
                    return Err(error);
                }
                if let McpFailure::OAuth { code, .. } = &error {
                    if code != "server_error" {
                        return Err(error);
                    }
                }
            }
        }
    }
    let state = if provider.has_state() { provider.state()? } else { None };
    let (authorization_url, code_verifier) = start_authorization(
        &discovered
            .get("authorizationServerUrl")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        &StartAuthorizationOptions {
            metadata: metadata.clone(),
            client_information: client.clone(),
            redirect_url,
            state: state.clone(),
            scope: scope.clone(),
            resource: resource.clone(),
        },
        &mut *context.random.borrow_mut(),
    )?;
    provider.save_code_verifier(&code_verifier)?;
    provider.redirect_to_authorization(&authorization_url)?;
    Ok(OAuthFlowResult::Redirect)
}

pub fn authorize_mcp(
    provider: &mut dyn OAuthClientProvider,
    options: &OAuthFlowOptions,
    context: &mut FlowContext,
) -> Result<OAuthFlowResult, McpFailure> {
    match run_flow(provider, options, context) {
        Ok(result) => Ok(result),
        Err(error) => {
            if let McpFailure::OAuth { code, .. } = &error {
                if code == "invalid_client" || code == "unauthorized_client" {
                    if provider.has_invalidate_credentials() {
                        provider.invalidate_credentials("all")?;
                    }
                    return run_flow(provider, options, context);
                }
                if code == "invalid_grant" {
                    if provider.has_invalidate_credentials() {
                        provider.invalidate_credentials("tokens")?;
                    }
                    return run_flow(provider, options, context);
                }
            }
            Err(error)
        }
    }
}

pub fn adapt_oauth_provider(
    provider: Rc<RefCell<dyn OAuthClientProvider>>,
    fetch: Rc<RefCell<dyn McpFetch>>,
    random: Rc<RefCell<dyn McpRandom>>,
) -> AdaptedOAuthProvider {
    AdaptedOAuthProvider { provider, fetch, random, in_flight: false }
}

pub struct AdaptedOAuthProvider {
    pub provider: Rc<RefCell<dyn OAuthClientProvider>>,
    pub fetch: Rc<RefCell<dyn McpFetch>>,
    pub random: Rc<RefCell<dyn McpRandom>>,
    in_flight: bool,
}

impl AuthProvider for AdaptedOAuthProvider {
    fn token(&mut self) -> Result<Option<String>, McpFailure> {
        let tokens = self.provider.borrow_mut().tokens()?;
        Ok(tokens
            .as_ref()
            .and_then(|t| t.get("access_token"))
            .and_then(Value::as_str)
            .map(str::to_string))
    }

    fn has_on_unauthorized(&self) -> bool {
        true
    }

    fn on_unauthorized(&mut self, context: &UnauthorizedContext) -> Result<(), McpFailure> {
        let challenge: OAuthChallenge = parse_www_authenticate(context.www_authenticate.as_deref());
        let insufficient_scope = challenge.error.as_deref() == Some("insufficient_scope");
        if !insufficient_scope && !self.in_flight && context.token.is_some() {
            let current = self.provider.borrow_mut().tokens()?;
            let current = current
                .as_ref()
                .and_then(|t| t.get("access_token"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if current.is_some() && current != context.token {
                return Ok(());
            }
        }
        if !self.in_flight {
            self.in_flight = true;
            let result = (|| -> Result<OAuthFlowResult, McpFailure> {
                let granted = if insufficient_scope {
                    self.provider.borrow_mut().tokens()?
                } else {
                    None
                };
                let scope = if insufficient_scope {
                    let granted_scope =
                        granted.as_ref().and_then(|t| t.get("scope")).and_then(Value::as_str).map(str::to_string);
                    step_up_scope(granted_scope.as_deref(), challenge.scope.as_deref())
                } else {
                    challenge.scope.clone()
                };
                let mut fetch = self.fetch.borrow_mut();
                let mut flow_context = FlowContext { fetch: &mut *fetch, random: self.random.clone() };
                authorize_mcp(
                    &mut *self.provider.borrow_mut(),
                    &OAuthFlowOptions {
                        server_url: context.server_url.clone(),
                        authorization_code: None,
                        iss: None,
                        scope,
                        resource_metadata_url: challenge.resource_metadata_url.clone(),
                        authorization_server_metadata_url: None,
                        skip_issuer_validation: false,
                        skip_refresh: insufficient_scope,
                    },
                    &mut flow_context,
                )
            })();
            self.in_flight = false;
            let result = result?;
            if result == OAuthFlowResult::Redirect {
                return Err(McpFailure::oauth_authorization_required());
            }
        }
        Ok(())
    }
}
