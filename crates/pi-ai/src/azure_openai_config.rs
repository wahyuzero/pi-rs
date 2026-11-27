use serde_json::{Map, Value};

use crate::jssemantics::js_trim;

const DEFAULT_AZURE_API_VERSION: &str = "v1";

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureEndpointOptions {
    #[serde(default)]
    pub azure_api_version: Option<String>,
    #[serde(default)]
    pub azure_resource_name: Option<String>,
    #[serde(default)]
    pub azure_base_url: Option<String>,
    #[serde(default)]
    pub azure_deployment_name: Option<String>,
    #[serde(default)]
    pub env: Option<Map<String, Value>>,
}

pub(crate) fn get_provider_env_value(name: &str, env: Option<&Map<String, Value>>) -> Option<String> {
    let env = env?;
    match env.get(name) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `parseDeploymentNameMap` (azure-openai-config.ts:14-25): split "," → trim →
/// split("=", 2) — JS limit 2: "a=b=c" → ["a","b"].
fn parse_deployment_name_map(value: Option<&str>) -> Vec<(String, String)> {
    let mut map: Vec<(String, String)> = Vec::new();
    let Some(value) = value else {
        return map;
    };
    for entry in value.split(',') {
        let trimmed = js_trim(entry);
        if trimmed.is_empty() {
            continue;
        }
        let (model_id, deployment_name) = match trimmed.find('=') {
            None => (trimmed, None),
            Some(i) => {
                let head = &trimmed[..i];
                let tail = &trimmed[i + 1..];
                let tail = match tail.find('=') {
                    None => tail,
                    Some(j) => &tail[..j],
                };
                (head, Some(tail))
            }
        };
        let (Some(model_id), Some(deployment_name)) = (
            if model_id.is_empty() { None } else { Some(js_trim(model_id)) },
            deployment_name,
        ) else {
            continue;
        };
        if deployment_name.is_empty() {
            continue;
        }
        map.push((model_id.to_string(), js_trim(deployment_name).to_string()));
    }
    map
}

/// `resolveDeploymentName` (azure-openai-config.ts:27-35) — model = Pick<Model,"id">.
pub fn resolve_deployment_name(model_id: &str, options: Option<&AzureEndpointOptions>) -> String {
    if let Some(options) = options {
        if let Some(d) = options.azure_deployment_name.as_deref().filter(|s| !s.is_empty()) {
            return d.to_string();
        }
    }
    let env = options.and_then(|o| o.env.as_ref());
    let mapped = parse_deployment_name_map(
        get_provider_env_value("AZURE_OPENAI_DEPLOYMENT_NAME_MAP", env).as_deref(),
    )
    .into_iter()
    .find(|(k, _)| k == model_id)
    .map(|(_, v)| v);
    match mapped {
        Some(v) if !v.is_empty() => v,
        _ => model_id.to_string(),
    }
}

/// `normalizeAzureBaseUrl` (azure-openai-config.ts:37-66).
fn normalize_azure_base_url(base_url: &str) -> Result<String, String> {
    let trimmed = js_trim(base_url).trim_end_matches('/');
    let mut url = match url::parse(trimmed) {
        Some(u) => u,
        None => return Err(format!("Invalid Azure OpenAI base URL: {base_url}")),
    };

    let hostname = url.host.clone();
    let is_azure_host = hostname.ends_with(".openai.azure.com")
        || hostname.ends_with(".cognitiveservices.azure.com")
        || hostname.ends_with(".ai.azure.com");
    // `url.pathname.replace(/\/+$/, "")`.
    let normalized_path = url.path.trim_end_matches('/');

    if is_azure_host
        && (normalized_path.is_empty()
            || normalized_path == "/"
            || normalized_path == "/openai"
            || normalized_path == "/openai/v1/responses")
    {
        url.path = "/openai/v1".to_string();
        url.has_query = false;
        url.query = None;
    }

    // `url.toString().replace(/\/+$/, "")`.
    Ok(url.to_href().trim_end_matches('/').to_string())
}

/// `buildDefaultBaseUrl` (azure-openai-config.ts:68-70).
fn build_default_base_url(resource_name: &str) -> String {
    format!("https://{resource_name}.openai.azure.com/openai/v1")
}

pub fn resolve_azure_base_url(
    model_base_url: Option<&str>,
    options: Option<&AzureEndpointOptions>,
) -> Result<String, String> {
    let env = options.and_then(|o| o.env.as_ref());
    // `options?.azureBaseUrl?.trim() || getProviderEnvValue(...)?.trim() || undefined`
    let mut resolved_base_url: Option<String> = options
        .and_then(|o| o.azure_base_url.as_deref())
        .map(js_trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            get_provider_env_value("AZURE_OPENAI_BASE_URL", env)
                .map(|v| js_trim(&v).to_string())
                .filter(|s| !s.is_empty())
        });
    let resource_name: Option<String> = options
        .and_then(|o| o.azure_resource_name.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| get_provider_env_value("AZURE_OPENAI_RESOURCE_NAME", env));

    if resolved_base_url.is_none() {
        if let Some(resource_name) = &resource_name {
            resolved_base_url = Some(build_default_base_url(resource_name));
        }
    }
    if resolved_base_url.is_none() {
        if let Some(model_base_url) = model_base_url.filter(|s| !s.is_empty()) {
            resolved_base_url = Some(model_base_url.to_string());
        }
    }
    let Some(resolved) = resolved_base_url else {
        return Err(
            "Azure OpenAI base URL is required. Set AZURE_OPENAI_BASE_URL or AZURE_OPENAI_RESOURCE_NAME, or pass azureBaseUrl, azureResourceName, or model.baseUrl."
                .to_string(),
        );
    };
    normalize_azure_base_url(&resolved)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AzureConfig {
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    #[serde(rename = "apiVersion")]
    pub api_version: String,
}

/// `resolveAzureConfig` (azure-openai-config.ts:96-107).
pub fn resolve_azure_config(
    model_base_url: Option<&str>,
    options: Option<&AzureEndpointOptions>,
) -> Result<AzureConfig, String> {
    let env = options.and_then(|o| o.env.as_ref());
    let base_url = resolve_azure_base_url(model_base_url, options)?;
    // `options?.azureApiVersion || getProviderEnvValue(...) || DEFAULT_AZURE_API_VERSION`.
    let api_version = options
        .and_then(|o| o.azure_api_version.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| get_provider_env_value("AZURE_OPENAI_API_VERSION", env))
        .unwrap_or_else(|| DEFAULT_AZURE_API_VERSION.to_string());
    Ok(AzureConfig { base_url, api_version })
}

pub(crate) mod url {
    pub struct ParsedUrl {
        pub scheme: String,
        pub userinfo: Option<String>,
        pub host: String,
        pub explicit_port: Option<u16>,
        pub path: String,
        pub has_query: bool,
        pub query: Option<String>,
        pub has_fragment: bool,
        pub fragment: Option<String>,
    }

    impl ParsedUrl {
        pub fn to_href(&self) -> String {
            let mut out = String::new();
            out.push_str(&self.scheme);
            out.push_str("://");
            if let Some(userinfo) = &self.userinfo {
                out.push_str(userinfo);
                out.push('@');
            }
            out.push_str(&self.host);
            if let Some(port) = self.explicit_port {
                if !is_default_port(&self.scheme, port) {
                    out.push(':');
                    out.push_str(&port.to_string());
                }
            }
            out.push_str(&self.path);
            if self.has_query {
                out.push('?');
                if let Some(q) = &self.query {
                    out.push_str(q);
                }
            }
            if self.has_fragment {
                out.push('#');
                if let Some(f) = &self.fragment {
                    out.push_str(f);
                }
            }
            out
        }
    }

    fn is_default_port(scheme: &str, port: u16) -> bool {
        matches!(
            (scheme, port),
            ("http", 80) | ("ws", 80) | ("https", 443) | ("wss", 443) | ("ftp", 21)
        )
    }

    fn is_special(scheme: &str) -> bool {
        matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
    }

    fn needs_encode(c: char, set: EncodeSet) -> bool {
        let code = c as u32;
        if code < 0x20 || code > 0x7E {
            return true;
        }
        match set {
            EncodeSet::Path => matches!(c, ' ' | '"' | '<' | '>' | '^' | '`' | '{' | '}'),
            EncodeSet::QuerySpecial => matches!(c, ' ' | '"' | '\'' | '<' | '>'),
            EncodeSet::QueryOpaque => matches!(c, ' ' | '"' | '<' | '>'),
            EncodeSet::Fragment => matches!(c, ' ' | '"' | '<' | '>' | '`'),
            EncodeSet::Userinfo => {
                matches!(
                    c,
                    ' ' | '"' | '#' | '<' | '>' | '?' | '`' | '{' | '}' | '/'
                        | ':' | ';' | '=' | '@' | '[' | '\\' | ']' | '^' | '|'
                )
            }
        }
    }

    #[derive(Clone, Copy)]
    enum EncodeSet {
        Path,
        QuerySpecial,
        QueryOpaque,
        Fragment,
        /// WHATWG userinfo set = path set + `/` `:` `;` `=` `@` `[` `\` `]`
        /// `^` `|`.
        Userinfo,
    }

    fn encode_userinfo(raw: &str) -> String {
        match raw.split_once(':') {
            Some((user, pass)) => {
                let mut out = percent_encode(user, EncodeSet::Userinfo);
                out.push(':');
                out.push_str(&percent_encode(pass, EncodeSet::Userinfo));
                out
            }
            None => percent_encode(raw, EncodeSet::Userinfo),
        }
    }

    fn percent_encode(s: &str, set: EncodeSet) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if needs_encode(c, set) {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn normalize_path(path: &str) -> String {
        let mut out: Vec<String> = vec![String::new()];
        let last_idx = path.split('/').count() - 1;
        for (i, seg) in path.split('/').enumerate() {
            if i == 0 {
                continue;
            }
            let lower = seg.to_ascii_lowercase().replace("%2e", ".");
            let is_last = i == last_idx;
            if lower == ".." {
                if out.len() > 1 {
                    out.pop();
                }
                if is_last {
                    out.push(String::new());
                }
            } else if lower == "." {
                if is_last {
                    out.push(String::new());
                }
            } else {
                out.push(percent_encode(seg, EncodeSet::Path));
            }
        }
        out.join("/")
    }

    fn validate_host(host: &str) -> Option<String> {
        let mut decoded = String::new();
        let bytes = host.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = |b: u8| -> Option<u8> {
                    match b {
                        b'0'..=b'9' => Some(b - b'0'),
                        b'a'..=b'f' => Some(b - b'a' + 10),
                        b'A'..=b'F' => Some(b - b'A' + 10),
                        _ => None,
                    }
                };
                if i + 2 < bytes.len() {
                    if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                        decoded.push((a * 16 + b) as char);
                        i += 3;
                        continue;
                    }
                }
                return None;
            }
            decoded.push(bytes[i] as char);
            i += 1;
        }
        if decoded.is_empty() || decoded.chars().any(|c| !c.is_ascii()) {
            return None;
        }
        const FORBIDDEN: &[char] = &[
            '\0', ' ', '#', '/', ':', '<', '>', '?', '@', '[', '\\', ']', '^', '|', '%',
        ];
        if decoded.chars().any(|c| (c as u32) < 0x20 || FORBIDDEN.contains(&c)) {
            return None;
        }
        if host_ends_in_number(&decoded) {
            return ipv4_serialize(&decoded);
        }
        Some(decoded.to_ascii_lowercase())
    }

    fn parse_ipv4_number(input: &str) -> Option<u128> {
        if input.is_empty() {
            return None;
        }
        let (radix, digits) =
            if let Some(rest) = input.strip_prefix("0x").or_else(|| input.strip_prefix("0X")) {
                (16u32, rest)
            } else if input.len() > 1 && input.starts_with('0') {
                (8u32, &input[1..])
            } else {
                (10u32, input)
            };
        if digits.is_empty() {
            return Some(0);
        }
        let all_radix_digits = digits.bytes().all(|b| match radix {
            16 => b.is_ascii_hexdigit(),
            8 => (b'0'..=b'7').contains(&b),
            _ => b.is_ascii_digit(),
        });
        if !all_radix_digits {
            return None;
        }
        match u128::from_str_radix(digits, radix) {
            Ok(v) => Some(v),
            Err(e) if matches!(e.kind(), std::num::IntErrorKind::PosOverflow) => Some(u128::MAX),
            Err(_) => None,
        }
    }

    fn host_ends_in_number(host: &str) -> bool {
        let mut parts: Vec<&str> = host.split('.').collect();
        if parts.len() > 1 && parts.last() == Some(&"") {
            parts.pop();
        }
        let Some(last) = parts.last() else {
            return false;
        };
        if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        parse_ipv4_number(last).is_some()
    }

    fn ipv4_serialize(host: &str) -> Option<String> {
        let mut parts: Vec<&str> = host.split('.').collect();
        if parts.len() > 1 && parts.last() == Some(&"") {
            parts.pop();
        }
        if parts.len() > 4 || parts.is_empty() {
            return None;
        }
        let mut numbers = Vec::with_capacity(parts.len());
        for part in &parts {
            numbers.push(parse_ipv4_number(part)?);
        }
        let n = numbers.len();
        for &v in &numbers[..n - 1] {
            if v > 255 {
                return None;
            }
        }
        let limit = 256u128.pow(5 - n as u32);
        if numbers[n - 1] >= limit {
            return None;
        }
        let mut ipv4 = numbers[n - 1];
        for (i, &v) in numbers[..n - 1].iter().enumerate() {
            ipv4 += v * 256u128.pow(3 - i as u32);
        }
        Some(format!(
            "{}.{}.{}.{}",
            (ipv4 >> 24) & 0xFF,
            (ipv4 >> 16) & 0xFF,
            (ipv4 >> 8) & 0xFF,
            ipv4 & 0xFF
        ))
    }

    fn canonical_ipv6(s: &str) -> Option<String> {
        if s.matches("::").count() > 1 {
            return None;
        }
        let (head, tail, has_compression) = match s.split_once("::") {
            Some((h, t)) => (h, t, true),
            None => (s, "", false),
        };
        let mut groups: Vec<u16> = Vec::new();
        let parse_groups = |part: &str, groups: &mut Vec<u16>| -> Option<()> {
            if part.is_empty() {
                return Some(());
            }
            for g in part.split(':') {
                if g.is_empty() || g.len() > 4 {
                    return None;
                }
                groups.push(u16::from_str_radix(g, 16).ok()?);
            }
            Some(())
        };
        parse_groups(head, &mut groups)?;
        let left_len = groups.len();
        parse_groups(tail, &mut groups)?;
        if has_compression {
            if groups.len() >= 8 {
                return None;
            }
            while groups.len() < 8 {
                groups.insert(left_len, 0);
            }
        } else if groups.len() != 8 {
            return None;
        }
        let (mut best_start, mut best_len) = (usize::MAX, 0usize);
        let mut i = 0;
        while i < 8 {
            if groups[i] == 0 {
                let start = i;
                while i < 8 && groups[i] == 0 {
                    i += 1;
                }
                if i - start > best_len {
                    (best_start, best_len) = (start, i - start);
                }
            } else {
                i += 1;
            }
        }
        if best_len < 2 {
            best_start = usize::MAX;
        }
        let mut parts: Vec<String> = groups.iter().map(|g| format!("{g:x}")).collect();
        if best_start != usize::MAX {
            parts.splice(
                best_start..best_start + best_len,
                std::iter::once(String::new()),
            );
            if best_start == 0 {
                parts.insert(0, String::new());
            }
            if best_start + best_len == 8 {
                parts.push(String::new());
            }
        }
        Some(parts.join(":"))
    }

    pub fn parse(input: &str) -> Option<ParsedUrl> {
        // Strip tab/LF/CR global (WHATWG).
        let input: String = input.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let colon = input.find(':')?;
        let scheme_raw = &input[..colon];
        let mut scheme_chars = scheme_raw.chars();
        if !scheme_chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if !scheme_chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
            return None;
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        let rest = &input[colon + 1..];
        let special = is_special(&scheme);

        let after_slashes: &str;
        if special {
            if !rest.starts_with('/') && !rest.starts_with('\\') {
                return None;
            }
            after_slashes = rest.trim_start_matches(|c| c == '/' || c == '\\');
        } else {
            let stripped = rest.strip_prefix("//");
            match stripped {
                Some(s) => after_slashes = s,
                None => return None,
            }
        }
        if after_slashes.is_empty() {
            return None;
        }

        let mut authority_end = after_slashes.len();
        let mut path_part = "";
        for (i, c) in after_slashes.char_indices() {
            if c == '/' || c == '?' || c == '#' || (special && c == '\\') {
                authority_end = i;
                path_part = &after_slashes[i..];
                break;
            }
        }
        let authority = &after_slashes[..authority_end];

        let (userinfo, host_port) = match authority.rfind('@') {
            Some(i) => (Some(encode_userinfo(&authority[..i])), &authority[i + 1..]),
            None => (None, authority),
        };

        let (host_raw, port_str) = if let Some(rest6) = host_port.strip_prefix('[') {
            let close = rest6.find(']')?;
            let host6 = &rest6[..close];
            let after = &rest6[close + 1..];
            let port = match after.strip_prefix(':') {
                Some(p) => Some(p),
                None if after.is_empty() => None,
                _ => return None,
            };
            if host6.is_empty() || !host6.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
                return None;
            }
            let lowered = host6.to_ascii_lowercase();
            if canonical_ipv6(&lowered).as_deref() != Some(lowered.as_str()) {
                return None;
            }
            (format!("[{lowered}]"), port)
        } else {
            match host_port.split_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (host_port.to_string(), None),
            }
        };
        let host = if host_raw.starts_with('[') {
            host_raw
        } else {
            validate_host(&host_raw)?
        };

        let explicit_port: Option<u16> = match port_str {
            None => None,
            Some(p) if p.is_empty() => None,
            Some(p) => {
                if !p.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let value: u64 = p.parse().ok()?;
                if value > 65535 {
                    return None;
                }
                Some(value as u16)
            }
        };

        let path_part = if special { path_part.replace('\\', "/") } else { path_part.to_string() };
        let (path_raw, has_query, query_raw, has_fragment, fragment_raw) = {
            let (path_q, frag) = match path_part.find('#') {
                Some(i) => (&path_part[..i], Some(&path_part[i + 1..])),
                None => (&path_part[..], None),
            };
            let (path, q) = match path_q.find('?') {
                Some(i) => (&path_q[..i], (true, Some(&path_q[i + 1..]))),
                None => (&path_q[..], (false, None)),
            };
            (path.to_string(), q.0, q.1.map(str::to_string), frag.is_some(), frag.map(str::to_string))
        };

        let path = normalize_path(if path_raw.is_empty() { "/" } else { &path_raw });
        let query = query_raw.map(|q| {
            percent_encode(
                &q,
                if special { EncodeSet::QuerySpecial } else { EncodeSet::QueryOpaque },
            )
        });
        let fragment = fragment_raw.map(|f| percent_encode(&f, EncodeSet::Fragment));

        Some(ParsedUrl {
            scheme,
            userinfo,
            host,
            explicit_port,
            path,
            has_query,
            query,
            has_fragment,
            fragment,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_map_js_limit2() {
        let map = parse_deployment_name_map(Some("gpt-4o=deploy-a, o3 = deploy-b ,,bad,=x,a="));
        assert_eq!(map[0], ("gpt-4o".to_string(), "deploy-a".to_string()));
        assert_eq!(map[1], ("o3".to_string(), "deploy-b".to_string()));
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn url_subset_cases() {
        let u = url::parse("https://R.OPENAI.Azure.COM:443/openai/v1/responses?api-version=x").unwrap();
        assert_eq!(u.to_href(), "https://r.openai.azure.com/openai/v1/responses?api-version=x");
        let u = url::parse("https://r.openai.azure.com/openai/../v1/responses").unwrap();
        assert_eq!(u.path, "/v1/responses");
        let u = url::parse("https://r.openai.azure.com/a\"b<c>d`e").unwrap();
        assert_eq!(u.path, "/a%22b%3Cc%3Ed%60e");
        let u = url::parse("https://r.openai.azure.com/a|b^c").unwrap();
        assert_eq!(u.path, "/a|b%5Ec");
        let u = url::parse("https://r.openai.azure.com/a%zz").unwrap();
        assert_eq!(u.path, "/a%zz");
        let u = url::parse("https://r.openai.azure.com:0443").unwrap();
        assert_eq!(u.to_href(), "https://r.openai.azure.com/");
        assert!(url::parse("https://?q").is_none());
        assert!(url::parse("https://r.openai.azure.com:99999/x").is_none());
        let u = url::parse("https://r.openai.azure.com/?").unwrap();
        assert_eq!(u.to_href(), "https://r.openai.azure.com/?");
        let u = url::parse("https://r.openai.azure.com/#").unwrap();
        assert_eq!(u.to_href(), "https://r.openai.azure.com/#");
    }

    #[test]
    fn azure_normalize_cases() {
        assert_eq!(
            resolve_azure_base_url(None, None).err().unwrap(),
            "Azure OpenAI base URL is required. Set AZURE_OPENAI_BASE_URL or AZURE_OPENAI_RESOURCE_NAME, or pass azureBaseUrl, azureResourceName, or model.baseUrl."
        );
    }

    #[test]
    fn ipv4_whatwg_cases() {
        let href = |s: &str| url::parse(s).map(|u| u.to_href());
        assert_eq!(
            href("https://0x7f000001/openai/v1").as_deref(),
            Some("https://127.0.0.1/openai/v1")
        );
        assert_eq!(
            href("https://0177.0.0.1/openai/v1").as_deref(),
            Some("https://127.0.0.1/openai/v1")
        );
        assert_eq!(
            href("https://2130706433/openai/v1").as_deref(),
            Some("https://127.0.0.1/openai/v1")
        );
        assert_eq!(href("https://127.0x1.1/").as_deref(), Some("https://127.1.0.1/"));
        assert_eq!(href("https://127.1/").as_deref(), Some("https://127.0.0.1/"));
        assert_eq!(href("https://0x/").as_deref(), Some("https://0.0.0.0/"));
        assert_eq!(href("https://0x1f/").as_deref(), Some("https://0.0.0.31/"));
        assert_eq!(href("https://00/").as_deref(), Some("https://0.0.0.0/"));
        assert_eq!(href("https://01.02.03.04/").as_deref(), Some("https://1.2.3.4/"));
        assert_eq!(href("https://1.2.3.04/").as_deref(), Some("https://1.2.3.4/"));
        assert_eq!(href("https://1.2.3.4./").as_deref(), Some("https://1.2.3.4/"));
        assert_eq!(
            href("https://127.0.0.%31/").as_deref(),
            Some("https://127.0.0.1/")
        );
        assert_eq!(
            href("https://4294967295/").as_deref(),
            Some("https://255.255.255.255/")
        );
        assert_eq!(
            href("https://127.16777215/").as_deref(),
            Some("https://127.255.255.255/")
        );
        assert_eq!(href("https://0X7F.0x00.00.01/").as_deref(), Some("https://127.0.0.1/"));
        for bad in [
            "https://1.2.3.4.5/",
            "https://256.1.1/",
            "https://1.2.3.256/",
            "https://foo.1/",
            "https://09/",
            "https://127..1/",
            "https://999999999999/",
            "https://4294967296/",
            "https://127.16777216/",
            "https://a.0x1f/",
            "https://0xfffffffffffffffffffffffffffffffff/",
            "https://1.0xfffffffffffffffffffffffffffffffff/",
            "https://0777777777777777777777777777777777777/",
            "https://0xffffffffffffffffffffffffffffffff/",
        ] {
            assert!(href(bad).is_none(), "must fail: {bad}");
        }
        assert_eq!(href("https://host0/").as_deref(), Some("https://host0/"));
        assert_eq!(href("https://0o10/").as_deref(), Some("https://0o10/"));
        assert_eq!(href("https://./").as_deref(), Some("https://./"));
        assert_eq!(href("https://a..b.com/").as_deref(), Some("https://a..b.com/"));
    }

    #[test]
    fn userinfo_whatwg_cases() {
        let href = |s: &str| url::parse(s).map(|u| u.to_href());
        assert_eq!(
            href("https://u:\u{1}p@r.openai.azure.com/openai/v1").as_deref(),
            Some("https://u:%01p@r.openai.azure.com/openai/v1")
        );
        assert_eq!(
            href("https://a:b:c@x.com/").as_deref(),
            Some("https://a:b%3Ac@x.com/")
        );
        assert_eq!(href("https://u p@x.com/").as_deref(), Some("https://u%20p@x.com/"));
        assert_eq!(href("https://a%zz@x.com/").as_deref(), Some("https://a%zz@x.com/"));
        assert_eq!(
            href("https://a%2Fb@x.com/").as_deref(),
            Some("https://a%2Fb@x.com/")
        );
        assert_eq!(
            href("https://a@b@c/").as_deref(),
            Some("https://a%40b@c/")
        );
        assert_eq!(
            href("https://\u{e9}:p@x.com/").as_deref(),
            Some("https://%C3%A9:p@x.com/")
        );
        assert_eq!(
            href("https://u:p=\"<>{}`;[]^|@x.com/").as_deref(),
            Some("https://u:p%3D%22%3C%3E%7B%7D%60%3B%5B%5D%5E%7C@x.com/")
        );
        assert_eq!(href("https://u\\x01@x.com/").as_deref(), Some("https://u/x01@x.com/"));
    }

    #[test]
    fn ipv6_canonical_cases() {
        let href = |s: &str| url::parse(s).map(|u| u.to_href());
        assert_eq!(href("https://[::1]/x").as_deref(), Some("https://[::1]/x"));
        assert_eq!(href("https://[2001:db8::1]/x").as_deref(), Some("https://[2001:db8::1]/x"));
        assert_eq!(href("https://[2001:DB8::1]/x").as_deref(), Some("https://[2001:db8::1]/x"));
        assert_eq!(href("https://[1:2:3:4:5:6:7:8]/x").as_deref(), Some("https://[1:2:3:4:5:6:7:8]/x"));
        assert_eq!(href("https://[::]/x").as_deref(), Some("https://[::]/x"));
        for bad in [
            "https://[0:0:0:0:0:0:0:1]/x",
            "https://[::ffff:1.2.3.4]/x",  // embedded-IPv4
            "https://[fe80::1%25eth0]/x",
            "https://[1::2::3]/x",
        ] {
            assert!(href(bad).is_none(), "must fail: {bad}");
        }
    }
}
