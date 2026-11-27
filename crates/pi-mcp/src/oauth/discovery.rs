use crate::errors::McpFailure;
use crate::protocol::types::LATEST_PROTOCOL_VERSION;
use crate::transports::streamable_http::{HttpFetchInit, HttpResponse, McpFetch};
use crate::url::{resolve_from_base, resolve_from_base_js, Url};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OAuthChallenge {
    pub resource_metadata_url: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

impl OAuthChallenge {
    pub fn to_value(&self) -> serde_json::Value {
        use serde_json::{Map, Value};
        let mut obj = Map::new();
        if let Some(url) = &self.resource_metadata_url {
            obj.insert("resourceMetadataUrl".to_string(), Value::String(url.clone()));
        }
        if let Some(scope) = &self.scope {
            obj.insert("scope".to_string(), Value::String(scope.clone()));
        }
        if let Some(error) = &self.error {
            obj.insert("error".to_string(), Value::String(error.clone()));
        }
        if let Some(description) = &self.error_description {
            obj.insert("errorDescription".to_string(), Value::String(description.clone()));
        }
        Value::Object(obj)
    }
}

pub fn is_discovery_miss(status: u16) -> bool {
    (status >= 400 && status < 500) || status == 502
}

pub fn path_suffix(pathname: &str) -> String {
    pathname.strip_suffix('/').unwrap_or(pathname).to_string()
}

pub fn header_field(header: &str, name: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find(needle.as_str()) {
        let start = search_from + pos;
        let bytes = header.as_bytes();
        let preceded_ok = start == 0
            || matches!(bytes[start - 1], b' ' | b',' | b'\t' | b'\n' | b'\r');
        if preceded_ok {
            let value_start = start + needle.len();
            let rest = &header[value_start..];
            if let Some(rest) = rest.strip_prefix('"') {
                if let Some(close) = rest.find('"') {
                    let quoted = &rest[..close];
                    if !quoted.is_empty() {
                        return Some(quoted.to_string());
                    }
                    return None;
                }
            } else {
                let end = rest
                    .find(|c: char| c == ' ' || c == ',' || c == '\t' || c == '\n' || c == '\r')
                    .unwrap_or(rest.len());
                let bare = &rest[..end];
                if !bare.is_empty() {
                    return Some(bare.to_string());
                }
            }
        }
        search_from = start + needle.len();
        if search_from >= header.len() {
            break;
        }
    }
    None
}

/// `parseWwwAuthenticate` (discovery.ts:39).
pub fn parse_www_authenticate(header: Option<&str>) -> OAuthChallenge {
    let Some(header) = header else {
        return OAuthChallenge::default();
    };
    let scheme = crate::jscompat::js_trim(header)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if scheme != "bearer" && scheme != "dpop" {
        return OAuthChallenge::default();
    }
    let mut challenge = OAuthChallenge {
        resource_metadata_url: None,
        scope: None,
        error: None,
        error_description: None,
    };
    let resource_metadata = header_field(header, "resource_metadata");
    if let Some(resource_metadata) = resource_metadata {
        // try { new URL(...) } catch {}
        if Url::can_parse(&resource_metadata) {
            challenge.resource_metadata_url = Url::parse(&resource_metadata).ok().map(|u| u.href());
        }
    }
    challenge.scope = header_field(header, "scope");
    challenge.error = header_field(header, "error");
    challenge.error_description = header_field(header, "error_description");
    challenge
}

/// `fetchMetadata` (discovery.ts:58).
fn fetch_metadata(
    url: &Url,
    fetch: &mut dyn McpFetch,
    protocol_version: &str,
) -> Result<HttpResponse, McpFailure> {
    let init = HttpFetchInit {
        method: "GET".to_string(),
        headers: vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("MCP-Protocol-Version".to_string(), protocol_version.to_string()),
        ],
        body: None,
        timeout_ms: None,
    };
    fetch.fetch(url, &init)
}

/// `discoverProtectedResourceMetadata` (discovery.ts:70).
pub fn discover_protected_resource_metadata(
    server_url: &str,
    options: &DiscoverOptions,
    fetch: &mut dyn McpFetch,
) -> Result<serde_json::Value, McpFailure> {
    let server = Url::parse_js(server_url)?;
    let version = options
        .protocol_version
        .clone()
        .unwrap_or_else(|| LATEST_PROTOCOL_VERSION.to_string());
    let first_url = match &options.resource_metadata_url {
        Some(url) => Url::parse_js(url)?,
        None => resolve_from_base_js(
            &format!(
                "/.well-known/oauth-protected-resource{}",
                path_suffix(&server.pathname())
            ),
            &server,
        )?,
    };
    let mut response = fetch_metadata(&first_url, fetch, &version)?;
    if options.resource_metadata_url.is_none()
        && server.pathname() != "/"
        && is_discovery_miss(response.status)
    {
        response.cancel();
        let fallback = resolve_from_base_js("/.well-known/oauth-protected-resource", &server)?;
        response = fetch_metadata(&fallback, fetch, &version)?;
    }
    if !response.ok() {
        response.cancel();
        return Err(McpFailure::error(format!(
            "HTTP {} loading OAuth protected resource metadata",
            response.status
        )));
    }
    let value = response.json()?;
    super::types::parse_protected_resource_metadata(&value)
}

#[derive(Clone, Debug, Default)]
pub struct DiscoverOptions {
    pub resource_metadata_url: Option<String>,
    pub protocol_version: Option<String>,
    pub skip_issuer_validation: bool,
}

/// `buildAuthorizationServerDiscoveryUrls` (discovery.ts:106).
pub fn build_authorization_server_discovery_urls(
    authorization_server_url: &str,
) -> Result<Vec<(String, &'static str)>, McpFailure> {
    let issuer = Url::parse_js(authorization_server_url)?;
    let path = path_suffix(&issuer.pathname());
    let mut urls = vec![
        (
            resolve_from_base_js(
                &format!("/.well-known/oauth-authorization-server{path}"),
                &issuer,
            )?
            .href(),
            "oauth",
        ),
        (
            resolve_from_base_js(
                &format!("/.well-known/openid-configuration{path}"),
                &issuer,
            )?
            .href(),
            "oidc",
        ),
    ];
    if !path.is_empty() {
        urls.push((
            resolve_from_base_js(&format!("{path}/.well-known/openid-configuration"), &issuer)?
                .href(),
            "oidc",
        ));
    }
    Ok(urls)
}

/// `discoverAuthorizationServerMetadata` (discovery.ts:119).
pub fn discover_authorization_server_metadata(
    authorization_server_url: &str,
    options: &DiscoverOptions,
    fetch: &mut dyn McpFetch,
) -> Result<Option<serde_json::Value>, McpFailure> {
    let version = options
        .protocol_version
        .clone()
        .unwrap_or_else(|| LATEST_PROTOCOL_VERSION.to_string());
    for (url, _type) in build_authorization_server_discovery_urls(authorization_server_url)? {
        let url = Url::parse_js(&url)?;
        let mut response = fetch_metadata(&url, fetch, &version)?;
        if !response.ok() {
            response.cancel();
            if is_discovery_miss(response.status) {
                continue;
            }
            return Err(McpFailure::error(format!(
                "HTTP {} loading authorization server metadata from {}",
                response.status,
                url.href()
            )));
        }
        let value = response.json()?;
        let metadata = super::types::parse_authorization_server_metadata(&value)?;
        if !options.skip_issuer_validation {
            let expected = authorization_server_url.to_string();
            fn trim(value: &str) -> &str {
                value.strip_suffix('/').unwrap_or(value)
            }
            let issuer = metadata
                .get("issuer")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            if trim(&issuer) != trim(&expected) {
                return Err(McpFailure::issuer_mismatch(Some(expected), Some(issuer)));
            }
        }
        return Ok(Some(metadata));
    }
    Ok(None)
}

pub fn discover_oauth_server_info(
    server_url: &str,
    options: &DiscoverOptions,
    authorization_server_metadata_url: Option<String>,
    fetch: &mut dyn McpFetch,
) -> Result<serde_json::Value, McpFailure> {
    let mut resource_metadata: Option<serde_json::Value> = None;
    match discover_protected_resource_metadata(server_url, options, fetch) {
        Ok(metadata) => resource_metadata = Some(metadata),
        Err(error) => {
            if matches!(error, McpFailure::TypeError { .. }) {
                return Err(error);
            }
        }
    }
    use serde_json::{Map, Value};
    if let Some(metadata_url) = authorization_server_metadata_url {
        let url = Url::parse_js(&metadata_url)?;
        let mut response = fetch_metadata(&url, fetch, LATEST_PROTOCOL_VERSION)?;
        if !response.ok() {
            response.cancel();
            return Err(McpFailure::error(format!(
                "HTTP {} loading authorization server metadata from {}",
                response.status,
                url.href()
            )));
        }
        let value = response.json()?;
        let metadata = super::types::parse_authorization_server_metadata(&value)?;
        let issuer = metadata
            .get("issuer")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut info = Map::new();
        info.insert("authorizationServerUrl".to_string(), Value::String(issuer));
        info.insert("authorizationServerMetadata".to_string(), metadata);
        info.insert(
            "resourceMetadata".to_string(),
            resource_metadata.unwrap_or(Value::Null),
        );
        return Ok(Value::Object(info));
    }
    let authorization_server_url = resource_metadata
        .as_ref()
        .and_then(|m| m.get("authorization_servers"))
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.first())
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            // `String(new URL("/", serverUrl))`
            Url::parse(server_url)
                .and_then(|base| resolve_from_base("/", &base))
                .map(|u| u.href())
                .unwrap_or_default()
        });
    let metadata =
        discover_authorization_server_metadata(&authorization_server_url, options, fetch)?;
    let mut info = Map::new();
    info.insert(
        "authorizationServerUrl".to_string(),
        Value::String(authorization_server_url),
    );
    info.insert(
        "authorizationServerMetadata".to_string(),
        metadata.unwrap_or(Value::Null),
    );
    info.insert(
        "resourceMetadata".to_string(),
        resource_metadata.unwrap_or(Value::Null),
    );
    Ok(Value::Object(info))
}

pub fn resource_url_from_server_url(value: &str) -> Result<Url, McpFailure> {
    let mut url = Url::parse_js(value)?;
    url.set_hash_empty();
    Ok(url)
}

pub fn select_resource(
    server_url: &str,
    metadata: Option<&serde_json::Value>,
) -> Result<Option<String>, McpFailure> {
    let Some(metadata) = metadata else {
        return Ok(None);
    };
    let resource = metadata
        .get("resource")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let requested = resource_url_from_server_url(server_url)?;
    let configured = Url::parse_js(&resource)?;
    if requested.origin() != configured.origin() {
        return Err(McpFailure::error(format!(
            "Protected resource {} does not match MCP server {}",
            resource,
            requested.href()
        )));
    }
    let requested_path = ensure_trailing_slash(&requested.pathname());
    let configured_path = ensure_trailing_slash(&configured.pathname());
    if !requested_path.starts_with(&configured_path) {
        return Err(McpFailure::error(format!(
            "Protected resource {} does not match MCP server {}",
            resource,
            requested.href()
        )));
    }
    Ok(Some(resource))
}

fn ensure_trailing_slash(path: &str) -> String {
    if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
}
