use crate::errors::McpFailure;
use crate::jscompat::{is_object, js_to_number, new_object, set_if_some, set_or_remove, spread_into};
use crate::url::Url;
use serde_json::{Map, Value};

fn object(value: &Value, name: &str) -> Result<Map<String, Value>, McpFailure> {
    if !is_object(value) {
        return Err(McpFailure::error(format!("Invalid {name}")));
    }
    Ok(value.as_object().unwrap().clone())
}

/// `requiredString(value, name)`.
fn required_string(value: Option<&Value>, name: &str) -> Result<String, McpFailure> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(McpFailure::error(format!("Invalid {name}"))),
    }
}

fn absent(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        _ => false,
    }
}

/// `optionalString(value, name)`.
fn optional_string(value: Option<&Value>, name: &str) -> Result<Option<String>, McpFailure> {
    if absent(value) {
        return Ok(None);
    }
    required_string(value, name).map(Some)
}

/// `optionalStrings(value, name)` — array string; null -> None.
fn optional_strings(value: Option<&Value>, name: &str) -> Result<Option<Vec<String>>, McpFailure> {
    match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => {
            for item in items {
                if !item.is_string() {
                    return Err(McpFailure::error(format!("Invalid {name}")));
                }
            }
            Ok(Some(
                items.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect(),
            ))
        }
        _ => Err(McpFailure::error(format!("Invalid {name}"))),
    }
}

fn safe_url(value: Option<&Value>, name: &str) -> Result<String, McpFailure> {
    let text = required_string(value, name)?;
    if !Url::can_parse(&text) || !Url::parse(&text).map(|u| u.is_http()).unwrap_or(false) {
        return Err(McpFailure::error(format!("Invalid {name}")));
    }
    Ok(text)
}

/// `isHttpUrl` (oauth/types.ts:137).
pub fn is_http_url(url: &Url) -> bool {
    url.protocol() == "http:" || url.protocol() == "https:"
}

/// `optionalUrl(value, name)`.
fn optional_url(value: Option<&Value>, name: &str) -> Result<Option<String>, McpFailure> {
    if absent(value) {
        return Ok(None);
    }
    safe_url(value, name).map(Some)
}

/// `parseProtectedResourceMetadata` (oauth/types.ts:145).
pub fn parse_protected_resource_metadata(value: &Value) -> Result<Value, McpFailure> {
    let input = object(value, "OAuth protected resource metadata")?;
    let mut result = new_object();
    for (key, item) in &input {
        result.insert(key.clone(), item.clone());
    }
    let resource = safe_url(input.get("resource"), "OAuth protected resource metadata resource")?;
    result.insert("resource".to_string(), Value::String(resource));
    let authorization_servers = match optional_strings(
        input.get("authorization_servers"),
        "authorization_servers",
    )? {
        None => None,
        Some(urls) => {
            let mut mapped = Vec::new();
            for url in urls {
                mapped.push(Value::String(safe_url(
                    Some(&Value::String(url)),
                    "authorization server URL",
                )?));
            }
            Some(Value::Array(mapped))
        }
    };
    set_or_remove(&mut result, "authorization_servers", authorization_servers);
    let scopes_supported = optional_strings(input.get("scopes_supported"), "scopes_supported")?;
    set_or_remove(
        &mut result,
        "scopes_supported",
        scopes_supported.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
    );
    Ok(Value::Object(result))
}

/// `parseAuthorizationServerMetadata` (oauth/types.ts:157).
pub fn parse_authorization_server_metadata(value: &Value) -> Result<Value, McpFailure> {
    let input = object(value, "authorization server metadata")?;
    let response_types = optional_strings(
        input.get("response_types_supported"),
        "response_types_supported",
    )?;
    let Some(response_types) = response_types else {
        return Err(McpFailure::error("Invalid response_types_supported"));
    };
    let mut result = new_object();
    for (key, item) in &input {
        result.insert(key.clone(), item.clone());
    }
    let issuer = safe_url(input.get("issuer"), "authorization server issuer")?;
    result.insert("issuer".to_string(), Value::String(issuer));
    let authorization_endpoint =
        safe_url(input.get("authorization_endpoint"), "authorization endpoint")?;
    result.insert("authorization_endpoint".to_string(), Value::String(authorization_endpoint));
    let token_endpoint = safe_url(input.get("token_endpoint"), "token endpoint")?;
    result.insert("token_endpoint".to_string(), Value::String(token_endpoint));
    let registration_endpoint =
        optional_url(input.get("registration_endpoint"), "registration endpoint")?;
    set_or_remove(&mut result, "registration_endpoint", registration_endpoint.map(Value::String));
    let scopes_supported = optional_strings(input.get("scopes_supported"), "scopes_supported")?;
    set_or_remove(
        &mut result,
        "scopes_supported",
        scopes_supported.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
    );
    result.insert(
        "response_types_supported".to_string(),
        Value::Array(response_types.into_iter().map(Value::String).collect()),
    );
    let grant_types =
        optional_strings(input.get("grant_types_supported"), "grant_types_supported")?;
    set_or_remove(
        &mut result,
        "grant_types_supported",
        grant_types.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
    );
    let auth_methods = optional_strings(
        input.get("token_endpoint_auth_methods_supported"),
        "token_endpoint_auth_methods_supported",
    )?;
    set_or_remove(
        &mut result,
        "token_endpoint_auth_methods_supported",
        auth_methods.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
    );
    let code_challenge = optional_strings(
        input.get("code_challenge_methods_supported"),
        "code_challenge_methods_supported",
    )?;
    set_or_remove(
        &mut result,
        "code_challenge_methods_supported",
        code_challenge.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
    );
    set_or_remove(
        &mut result,
        "client_id_metadata_document_supported",
        input
            .get("client_id_metadata_document_supported")
            .filter(|v| matches!(v, Value::Bool(_)))
            .cloned(),
    );
    set_or_remove(
        &mut result,
        "authorization_response_iss_parameter_supported",
        input
            .get("authorization_response_iss_parameter_supported")
            .filter(|v| matches!(v, Value::Bool(_)))
            .cloned(),
    );
    Ok(Value::Object(result))
}

pub fn parse_oauth_tokens(value: &Value) -> Result<Value, McpFailure> {
    let input = object(value, "OAuth token response")?;
    let expires = if absent(input.get("expires_in")) {
        None
    } else {
        Some(js_to_number(input.get("expires_in").unwrap()))
    };
    if let Some(expires) = expires {
        if !expires.is_finite() {
            return Err(McpFailure::error("Invalid expires_in"));
        }
    }
    let mut result = new_object();
    let access_token = required_string(input.get("access_token"), "access_token")?;
    result.insert("access_token".to_string(), Value::String(access_token));
    let token_type = required_string(input.get("token_type"), "token_type")?;
    result.insert("token_type".to_string(), Value::String(token_type));
    if let Some(expires) = expires {
        result.insert("expires_in".to_string(), crate::jscompat::js_number_value(expires));
    }
    let scope = optional_string(input.get("scope"), "scope")?;
    set_if_some(&mut result, "scope", scope.map(Value::String));
    let refresh_token = optional_string(input.get("refresh_token"), "refresh_token")?;
    set_if_some(&mut result, "refresh_token", refresh_token.map(Value::String));
    let id_token = optional_string(input.get("id_token"), "id_token")?;
    set_if_some(&mut result, "id_token", id_token.map(Value::String));
    Ok(Value::Object(result))
}

/// `parseClientInformation` (oauth/types.ts:204).
pub fn parse_client_information(value: &Value) -> Result<Value, McpFailure> {
    let input = object(value, "OAuth client registration response")?;
    let mut result = new_object();
    // `compact({ ...(input as OAuthClientMetadata), client_id: ..., ... })`
    spread_into(&mut result, &Value::Object(input.clone()));
    let client_id = required_string(input.get("client_id"), "client_id")?;
    result.insert("client_id".to_string(), Value::String(client_id));
    let client_secret = optional_string(input.get("client_secret"), "client_secret")?;
    set_or_remove(&mut result, "client_secret", client_secret.map(Value::String));
    set_or_remove(
        &mut result,
        "client_id_issued_at",
        input.get("client_id_issued_at").filter(|v| jscompat_is_number(v)).cloned(),
    );
    set_or_remove(
        &mut result,
        "client_secret_expires_at",
        input.get("client_secret_expires_at").filter(|v| jscompat_is_number(v)).cloned(),
    );
    let redirect_uris = match optional_strings(input.get("redirect_uris"), "redirect_uris")? {
        Some(items) => items,
        None => Vec::new(), // `?? []`
    };
    result.insert(
        "redirect_uris".to_string(),
        Value::Array(redirect_uris.into_iter().map(Value::String).collect()),
    );
    Ok(Value::Object(result))
}

fn jscompat_is_number(value: &Value) -> bool {
    matches!(value, Value::Number(_))
}
