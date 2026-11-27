use crate::errors::McpFailure;
use crate::jscompat::new_object;
use crate::url::Url;
use serde_json::Value;

/// `OAuthCallback` (callback.ts:3).
#[derive(Clone, Debug, PartialEq)]
pub struct OAuthCallback {
    pub code: String,
    pub state: String,
    pub iss: Option<String>,
}

impl OAuthCallback {
    /// `pending.resolve({ code, state, ...(iss ? { iss } : {}) })`
    pub fn to_value(&self) -> Value {
        let mut obj = new_object();
        obj.insert("code".to_string(), Value::String(self.code.clone()));
        obj.insert("state".to_string(), Value::String(self.state.clone()));
        if let Some(iss) = &self.iss {
            obj.insert("iss".to_string(), Value::String(iss.clone()));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum OAuthCallbackPage {
    Ok,
    Error { message: String, details: Option<String> },
}

impl OAuthCallbackPage {
    pub fn to_value(&self) -> Value {
        let mut obj = new_object();
        match self {
            OAuthCallbackPage::Ok => {
                obj.insert("ok".to_string(), Value::Bool(true));
            }
            OAuthCallbackPage::Error { message, details } => {
                obj.insert("ok".to_string(), Value::Bool(false));
                obj.insert("message".to_string(), Value::String(message.clone()));
                if let Some(details) = details {
                    obj.insert("details".to_string(), Value::String(details.clone()));
                }
            }
        }
        Value::Object(obj)
    }
}

/// `plainText` (callback.ts:29) — render default plain-text.
pub fn plain_text(page: &OAuthCallbackPage) -> String {
    match page {
        OAuthCallbackPage::Ok => "Authorization complete. You may close this window.".to_string(),
        OAuthCallbackPage::Error { message, details } => match details {
            Some(details) => format!("{message}\n\n{details}"),
            None => message.clone(),
        },
    }
}

#[derive(Clone, Debug, Default)]
pub struct OAuthCallbackServerOptions {
    pub host: Option<String>,
    pub redirect_host: Option<String>,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub extra_paths: Vec<String>,
    pub timeout_ms: Option<f64>,
}

pub fn build_server(
    options: &OAuthCallbackServerOptions,
) -> Result<OAuthCallbackRouter, McpFailure> {
    let host = options.host.clone().unwrap_or_else(|| "127.0.0.1".to_string());
    let redirect_host = options.redirect_host.clone().unwrap_or_else(|| host.clone());
    let path = options.path.clone().unwrap_or_else(|| "/callback".to_string());
    let port = options.port.unwrap_or(0);
    let redirect_host_part = if redirect_host.contains(':') {
        format!("[{redirect_host}]")
    } else {
        redirect_host
    };
    let redirect_url = format!("http://{redirect_host_part}:{port}{path}");
    let mut paths = vec![path];
    paths.extend(options.extra_paths.iter().cloned());
    Ok(OAuthCallbackRouter {
        redirect_url,
        paths,
        timeout_ms: options.timeout_ms.unwrap_or(5.0 * 60_000.0),
        pending: Vec::new(),
        next_timer_slot: 1,
        closed: false,
    })
}

struct PendingCallback {
    path: Option<String>,
    timer_slot: u64,
    timed_out: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub page: OAuthCallbackPage,
}

impl Reply {
    pub fn to_value(&self) -> Value {
        let mut obj = new_object();
        obj.insert("status".to_string(), serde_json::json!(self.status));
        obj.insert("page".to_string(), self.page.to_value());
        obj.insert("plainText".to_string(), Value::String(plain_text(&self.page)));
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HandleOutcome {
    pub reply: Option<Reply>,
    pub rejected: Option<String>,
    pub resolved: Option<OAuthCallback>,
}

pub struct OAuthCallbackRouter {
    pub redirect_url: String,
    pub paths: Vec<String>,
    pub timeout_ms: f64,
    /// pending map — insertion order.
    pending: Vec<(String, PendingCallback)>,
    next_timer_slot: u64,
    closed: bool,
}

impl OAuthCallbackRouter {
    pub fn wait_for_callback(&mut self, state: &str, path: Option<String>) -> Result<u64, McpFailure> {
        if self.pending.iter().any(|(key, _)| key == state) {
            return Err(McpFailure::error("OAuth state is already pending"));
        }
        let slot = self.next_timer_slot;
        self.next_timer_slot += 1;
        self.pending.push((
            state.to_string(),
            PendingCallback { path, timer_slot: slot, timed_out: false },
        ));
        Ok(slot)
    }

    pub fn fire_timeout(&mut self, slot: u64) -> Option<McpFailure> {
        let index = self
            .pending
            .iter()
            .position(|(_, pending)| pending.timer_slot == slot && !pending.timed_out)?;
        let _ = self.pending.remove(index);
        Some(McpFailure::error("OAuth callback timed out"))
    }

    pub fn close(&mut self) -> Vec<McpFailure> {
        let mut rejected = Vec::new();
        for (_, _) in self.pending.drain(..) {
            rejected.push(McpFailure::error("OAuth callback server closed"));
        }
        self.closed = true;
        rejected
    }

    pub fn handle(&mut self, raw_url: &str) -> Result<HandleOutcome, McpFailure> {
        let url = resolve_callback_url(raw_url, &self.redirect_url)?;
        let mut outcome = HandleOutcome::default();
        if !self.paths.contains(&url.pathname()) {
            outcome.reply = Some(Reply {
                status: 404,
                page: OAuthCallbackPage::Error {
                    message: "Not found".to_string(),
                    details: None,
                },
            });
            return Ok(outcome);
        }
        let state = url.search_param("state");
        let pending_index = state
            .as_ref()
            .and_then(|state| self.pending.iter().position(|(key, _)| key == state));
        let pending_index = match (&state, pending_index) {
            (Some(_), Some(index)) => Some(index),
            _ => None,
        };
        let Some(index) = pending_index else {
            outcome.reply = Some(Reply {
                status: 400,
                page: OAuthCallbackPage::Error {
                    message: "Invalid or expired OAuth state".to_string(),
                    details: None,
                },
            });
            return Ok(outcome);
        };
        let (_, pending) = self.pending.remove(index);
        if let Some(path) = &pending.path {
            if &url.pathname() != path {
                outcome.rejected = Some(
                    "The authorization response arrived on another redirect URI".to_string(),
                );
                outcome.reply = Some(Reply {
                    status: 400,
                    page: OAuthCallbackPage::Error {
                        message: "Unexpected redirect URI".to_string(),
                        details: None,
                    },
                });
                return Ok(outcome);
            }
        }
        if let Some(error) = url.search_param("error") {
            let description = url
                .search_param("error_description")
                .unwrap_or_else(|| error.clone());
            outcome.rejected = Some(description.clone());
            outcome.reply = Some(Reply {
                status: 200,
                page: OAuthCallbackPage::Error {
                    message: "Authorization failed. You may close this window.".to_string(),
                    details: Some(description),
                },
            });
            return Ok(outcome);
        }
        let Some(code) = url.search_param("code").filter(|c| !c.is_empty()) else {
            outcome.rejected = Some("OAuth callback did not include an authorization code".to_string());
            outcome.reply = Some(Reply {
                status: 400,
                page: OAuthCallbackPage::Error {
                    message: "Missing authorization code".to_string(),
                    details: None,
                },
            });
            return Ok(outcome);
        };
        let state = state.unwrap_or_default();
        let iss = url.search_param("iss").filter(|s| !s.is_empty());
        let callback = OAuthCallback { code, state, iss };
        outcome.resolved = Some(callback.clone());
        outcome.reply = Some(Reply { status: 200, page: OAuthCallbackPage::Ok });
        Ok(outcome)
    }

    pub fn redirect_url(&self) -> &str {
        &self.redirect_url
    }
}

fn resolve_callback_url(raw_url: &str, base: &str) -> Result<Url, McpFailure> {
    let parsed_base = Url::parse_js(base)?;
    if Url::can_parse(raw_url) && raw_url.contains("://") {
        return Url::parse(raw_url)
            .map_err(|message| McpFailure::TypeError { message });
    }
    crate::url::resolve_from_base(raw_url, &parsed_base)
        .map_err(|message| McpFailure::TypeError { message })
}

/// `OAuthHttpListener` — shell `createServer`/`listen`/`close` (host).
pub trait OAuthHttpListener {
    fn listen(&mut self, host: &str, port: u16) -> Result<u16, McpFailure>;
    fn reply(&mut self, status: u16, page: &OAuthCallbackPage);
    fn close(&mut self) -> Result<(), McpFailure>;
}
