use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum UserAgentMode {
    Short,
    Detailed,
    Custom(String),
}

impl Serialize for UserAgentMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            UserAgentMode::Short => serializer.serialize_str("short"),
            UserAgentMode::Detailed => serializer.serialize_str("detailed"),
            UserAgentMode::Custom(custom) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("custom", custom)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for UserAgentMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<UserAgentMode, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(s) => match s.as_str() {
                "short" => Ok(UserAgentMode::Short),
                "detailed" => Ok(UserAgentMode::Detailed),
                other => Err(serde::de::Error::custom(format!(
                    "invalid userAgent mode: {}",
                    other
                ))),
            },
            serde_json::Value::Object(map) => {
                let custom = map
                    .get("custom")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| serde::de::Error::custom("userAgent object missing `custom`"))?;
                Ok(UserAgentMode::Custom(custom.to_string()))
            }
            _ => Err(serde::de::Error::custom(
                "userAgent must be \"short\", \"detailed\", or { custom }",
            )),
        }
    }
}

/// `ClientAttribution` (identity.ts:14-21).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAttribution {
    pub name: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
}

pub fn pi_attribution() -> ClientAttribution {
    ClientAttribution {
        name: "pi".to_string(),
        url: "https://pi.dev".to_string(),
        categories: Some(vec!["cli-agent".to_string()]),
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<UserAgentMode>,
    #[serde(
        default,
        skip_serializing_if = "attribution_is_absent",
        serialize_with = "serialize_attribution",
        deserialize_with = "deserialize_attribution"
    )]
    pub attribution: Option<Option<ClientAttribution>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

fn attribution_is_absent(attr: &Option<Option<ClientAttribution>>) -> bool {
    attr.is_none()
}

fn serialize_attribution<S: serde::Serializer>(
    attr: &Option<Option<ClientAttribution>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match attr {
        Some(Some(value)) => value.serialize(serializer),
        Some(None) => serializer.serialize_none(),
        None => serializer.serialize_none(),
    }
}

fn deserialize_attribution<'de, D>(deserializer: D) -> Result<Option<Option<ClientAttribution>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<ClientAttribution>::deserialize(deserializer)?;
    Ok(Some(value))
}

impl ClientIdentity {
    pub fn attribution(&self) -> Option<&ClientAttribution> {
        match &self.attribution {
            Some(None) => None,
            Some(Some(a)) => Some(a),
            None => None,
        }
    }
}

pub fn merge_client_identity(sources: &[Option<&ClientIdentity>]) -> Option<ClientIdentity> {
    let mut merged: Option<ClientIdentity> = None;
    for source in sources {
        let Some(source) = source else { continue };
        let m = merged.get_or_insert_with(ClientIdentity::default);
        if let Some(v) = &source.user_agent {
            m.user_agent = Some(v.clone());
        }
        if let Some(v) = &source.attribution {
            m.attribution = Some(v.clone());
        }
        if let Some(v) = &source.version {
            m.version = Some(v.clone());
        }
    }
    merged
}

pub(crate) fn identity_from_value(value: &Value) -> Option<ClientIdentity> {
    if value.is_null() {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeInfo {
    pub platform: String,
    pub runtime: Option<String>,
    pub arch: String,
    pub node_zlib_zstd: bool,
}

impl Default for RuntimeInfo {
    fn default() -> Self {
        RuntimeInfo {
            platform: std::env::consts::OS.to_string(),
            runtime: None,
            arch: std::env::consts::ARCH.to_string(),
            node_zlib_zstd: false,
        }
    }
}

/// `getClientVersion` (identity.ts:52-54).
pub fn get_client_version(identity: Option<&ClientIdentity>) -> &str {
    match identity.and_then(|i| i.version.as_deref()) {
        Some(v) => v,
        None => crate::version::PI_AI_VERSION,
    }
}

pub fn format_user_agent(identity: Option<&ClientIdentity>, runtime: &RuntimeInfo) -> String {
    let mode = identity.and_then(|i| i.user_agent.as_ref());
    match mode {
        Some(UserAgentMode::Custom(custom)) => custom.clone(),
        Some(UserAgentMode::Short) => "pi".to_string(),
        _ => {
            let product = format!("pi/{}", get_client_version(identity));
            match &runtime.runtime {
                Some(rt) => format!("{product} ({}; {}; {})", runtime.platform, rt, runtime.arch),
                None => format!("{product} (browser)"),
            }
        }
    }
}

/// `matchesHost` (identity.ts:87-93) — `new URL(baseUrl).hostname` via mini-URL.
fn matches_host(base_url: &str, expected_host: &str) -> bool {
    match crate::azure_openai_config::url::parse(base_url) {
        Some(u) => u.host == expected_host,
        None => false,
    }
}

fn is_open_router(target_provider: &str, base_url: &str) -> bool {
    target_provider == "openrouter" || base_url.contains("openrouter.ai")
}

fn is_nvidia_nim(target_provider: &str, base_url: &str) -> bool {
    target_provider == "nvidia" || matches_host(base_url, "integrate.api.nvidia.com")
}

fn is_opencode(target_provider: &str, base_url: &str) -> bool {
    target_provider == "opencode"
        || target_provider == "opencode-go"
        || matches_host(base_url, "opencode.ai")
}

pub fn get_attribution_headers(
    target_provider: &str,
    base_url: &str,
    identity: Option<&ClientIdentity>,
) -> Vec<(String, String)> {
    let Some(attribution) = identity.and_then(ClientIdentity::attribution) else {
        return Vec::new();
    };
    if is_open_router(target_provider, base_url) {
        let mut out = vec![
            ("HTTP-Referer".to_string(), attribution.url.clone()),
            ("X-OpenRouter-Title".to_string(), attribution.name.clone()),
        ];
        let categories = attribution.categories.clone().unwrap_or_default();
        if !categories.is_empty() {
            out.push(("X-OpenRouter-Categories".to_string(), categories.join(",")));
        }
        out
    } else if is_nvidia_nim(target_provider, base_url) {
        let mut chars = attribution.name.chars();
        let capitalized = match chars.next() {
            Some(first) if (first as u32) > 0xFFFF => attribution.name.clone(),
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        };
        vec![("X-BILLING-INVOKE-ORIGIN".to_string(), capitalized)]
    } else if is_opencode(target_provider, base_url) {
        vec![("x-opencode-client".to_string(), attribution.name.clone())]
    } else {
        Vec::new()
    }
}

pub fn get_identity_headers(
    target_provider: &str,
    base_url: &str,
    identity: Option<&ClientIdentity>,
    runtime: &RuntimeInfo,
) -> Vec<(String, String)> {
    let mut out = vec![("User-Agent".to_string(), format_user_agent(identity, runtime))];
    out.extend(get_attribution_headers(target_provider, base_url, identity));
    out
}

pub fn get_opencode_session_headers(
    target_provider: &str,
    base_url: &str,
    session_id: Option<&str>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let session_id = session_id?;
    if session_id.is_empty() {
        return None;
    }
    if is_opencode(target_provider, base_url) {
        let mut map = serde_json::Map::new();
        map.insert(
            "x-opencode-session".to_string(),
            serde_json::Value::String(session_id.to_string()),
        );
        Some(map)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(name: &str) -> ClientIdentity {
        ClientIdentity {
            attribution: Some(Some(ClientAttribution {
                name: name.to_string(),
                url: "https://x.example".to_string(),
                categories: None,
            })),
            ..Default::default()
        }
    }

    #[test]
    fn nvidia_invoke_origin_unit_utf16() {
        let cap = |name: &str| {
            get_attribution_headers("nvidia", "", Some(&attr(name)))
                .into_iter()
                .next()
                .map(|(_, v)| v)
                .unwrap()
        };
        assert_eq!(cap("𐐰abc"), "𐐰abc");
        assert_eq!(cap("𝐀x"), "𝐀x");
        assert_eq!(cap("😀abc"), "😀abc");
        assert_eq!(cap("abc"), "Abc");
        assert_eq!(cap("éx"), "Éx");
        assert_eq!(cap("x"), "X");
        assert_eq!(cap(""), "");
        assert!(get_attribution_headers("openai", "", Some(&attr("abc"))).is_empty());
    }
}
