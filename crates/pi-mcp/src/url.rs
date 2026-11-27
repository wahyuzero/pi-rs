use crate::errors::McpFailure;

const SPECIAL_DEFAULT_PORTS: [(&str, u16); 5] =
    [("http", 80), ("https", 443), ("ws", 80), ("wss", 443), ("ftp", 21)];

fn is_special(scheme: &str) -> bool {
    scheme == "file" || SPECIAL_DEFAULT_PORTS.iter().any(|(s, _)| *s == scheme)
}

fn default_port(scheme: &str) -> Option<u16> {
    SPECIAL_DEFAULT_PORTS.iter().find(|(s, _)| *s == scheme).map(|(_, p)| *p)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub username: Option<String>,
    pub host: String,
    pub explicit_port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
    pub opaque: Option<String>,
}

impl Url {
    pub fn parse(input: &str) -> Result<Url, String> {
        parse_inner(input).map_err(|_| "Invalid URL".to_string())
    }

    /// `URL.canParse`.
    pub fn can_parse(input: &str) -> bool {
        parse_inner(input).is_ok()
    }

    pub fn parse_js(input: &str) -> Result<Url, McpFailure> {
        Self::parse(input).map_err(|message| McpFailure::TypeError { message })
    }

    pub fn is_http(&self) -> bool {
        self.scheme == "http" || self.scheme == "https"
    }

    pub fn protocol(&self) -> String {
        format!("{}:", self.scheme)
    }

    fn effective_port(&self) -> Option<u16> {
        self.explicit_port.filter(|p| Some(*p) != default_port(&self.scheme))
    }

    pub fn hostname(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.effective_port()
    }

    /// `URL.host` — hostname + port non-default.
    pub fn host_with_port(&self) -> String {
        match self.effective_port() {
            Some(p) => format!("{}:{}", self.host, p),
            None => self.host.clone(),
        }
    }

    pub fn origin(&self) -> String {
        if self.opaque.is_some() {
            return "null".to_string();
        }
        if self.scheme == "file" {
            return "null".to_string();
        }
        match self.effective_port() {
            Some(p) => format!("{}://{}:{}", self.scheme, self.host, p),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }

    pub fn pathname(&self) -> String {
        match &self.opaque {
            Some(opaque) => opaque.clone(),
            None => {
                if self.path.is_empty() {
                    "/".to_string()
                } else {
                    self.path.clone()
                }
            }
        }
    }

    pub fn search(&self) -> String {
        self.query.as_ref().map(|q| format!("?{q}")).unwrap_or_default()
    }

    pub fn hash(&self) -> String {
        self.fragment.as_ref().map(|f| format!("#{f}")).unwrap_or_default()
    }

    pub fn href(&self) -> String {
        match &self.opaque {
            Some(opaque) => {
                let mut out = format!("{}:{}", self.scheme, opaque);
                if let Some(q) = &self.query {
                    out.push('?');
                    out.push_str(q);
                }
                if let Some(f) = &self.fragment {
                    out.push('#');
                    out.push_str(f);
                }
                return out;
            }
            None => {}
        }
        let mut out = format!("{}://", self.scheme);
        if let Some(user) = &self.username {
            out.push_str(user);
            out.push('@');
        }
        out.push_str(&self.host_with_port());
        if self.path.is_empty() {
            out.push('/');
        } else {
            out.push_str(&self.path);
        }
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = &self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }

    pub fn set_hash_empty(&mut self) {
        self.fragment = None;
    }

    pub fn search_params(&self) -> Vec<(String, String)> {
        match &self.query {
            Some(q) => parse_urlencoded(q),
            None => Vec::new(),
        }
    }

    pub fn search_param(&self, name: &str) -> Option<String> {
        self.search_params().into_iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    pub fn set_search_param(&mut self, name: &str, value: &str) {
        let mut params = self.search_params();
        let mut replaced = false;
        params.retain(|(k, _)| {
            if k == name {
                if replaced {
                    return false;
                }
                replaced = true;
            }
            true
        });
        if replaced {
            for (k, v) in params.iter_mut() {
                if k == name {
                    *v = value.to_string();
                }
            }
        } else {
            params.push((name.to_string(), value.to_string()));
        }
        self.query = Some(serialize_urlencoded(&params));
    }
}

pub fn resolve_from_base(input: &str, base: &Url) -> Result<Url, String> {
    if Url::can_parse(input) {
        return Url::parse(input);
    }
    if !input.starts_with('/') {
        return Err("Invalid URL".to_string());
    }
    let mut url = base.clone();
    let (path, rest) = match input.find(['?', '#']) {
        Some(i) => (&input[..i], &input[i..]),
        None => (input, ""),
    };
    url.opaque = None;
    url.path = path.to_string();
    url.query = None;
    url.fragment = None;
    if let Some(rest) = rest.strip_prefix('?') {
        match rest.find('#') {
            Some(i) => {
                url.query = Some(rest[..i].to_string());
                url.fragment = Some(rest[i + 1..].to_string());
            }
            None => url.query = Some(rest.to_string()),
        }
    } else if let Some(rest) = rest.strip_prefix('#') {
        url.fragment = Some(rest.to_string());
    }
    Ok(url)
}

pub fn resolve_from_base_js(input: &str, base: &Url) -> Result<Url, McpFailure> {
    resolve_from_base(input, base).map_err(|message| McpFailure::TypeError { message })
}

fn parse_inner(input: &str) -> Result<Url, String> {
    let trimmed: String = input
        .trim_matches(|c: char| (c as u32) <= 0x20)
        .chars()
        .filter(|c| *c != '\t' && *c != '\n' && *c != '\r')
        .collect();
    let (scheme, rest) = match split_scheme(&trimmed) {
        Some(pair) => pair,
        None => return Err("Invalid URL".to_string()),
    };
    let scheme = scheme.to_ascii_lowercase();
    if is_special(&scheme) {
        parse_special(&scheme, rest)
    } else {
        parse_opaque(&scheme, rest)
    }
}

fn split_scheme(input: &str) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            return Some((&input[..i], &input[i + 1..]));
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.') {
            return None;
        }
        i += 1;
    }
    None
}

fn parse_special(scheme: &str, mut rest: &str) -> Result<Url, String> {
    if let Some(stripped) = rest.strip_prefix("//") {
        rest = stripped;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];

    let (username, host_port) = match authority.rfind('@') {
        Some(i) => (Some(authority[..i].to_string()), &authority[i + 1..]),
        None => (None, authority),
    };

    let (host, port) = if let Some(stripped) = host_port.strip_prefix('[') {
        let close = stripped.find(']').ok_or("Invalid URL")?;
        let host = format!("[{}]", stripped[..close].to_ascii_lowercase());
        let after = &stripped[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => parse_port(p)?,
            None if after.is_empty() => None,
            None => return Err("Invalid URL".to_string()),
        };
        (host, port)
    } else {
        match host_port.split_once(':') {
            Some((h, p)) => (h.to_ascii_lowercase(), parse_port(p)?),
            None => (host_port.to_ascii_lowercase(), None),
        }
    };

    if host.is_empty() && scheme != "file" {
        return Err("Invalid URL".to_string());
    }

    let (path, query, fragment) = split_path_query_fragment(remainder);
    Ok(Url {
        scheme: scheme.to_string(),
        username,
        host,
        explicit_port: port,
        path,
        query,
        fragment,
        opaque: None,
    })
}

fn parse_port(p: &str) -> Result<Option<u16>, String> {
    if p.is_empty() {
        return Ok(None);
    }
    if !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid URL".to_string());
    }
    let value: u32 = p.parse().map_err(|_| "Invalid URL".to_string())?;
    if value > 65535 {
        return Err("Invalid URL".to_string());
    }
    Ok(Some(value as u16))
}

fn parse_opaque(scheme: &str, rest: &str) -> Result<Url, String> {
    let (opaque, remainder) = match rest.find(['?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (empty_path, query, fragment) = split_path_query_fragment(remainder);
    let _ = empty_path;
    Ok(Url {
        scheme: scheme.to_string(),
        username: None,
        host: String::new(),
        explicit_port: None,
        path: String::new(),
        query,
        fragment,
        opaque: Some(opaque.to_string()),
    })
}

fn split_path_query_fragment(remainder: &str) -> (String, Option<String>, Option<String>) {
    let mut path = String::new();
    let mut query = None;
    let mut fragment = None;
    let mut rest = remainder;
    if let Some(stripped) = rest.strip_prefix('/') {
        let end = stripped.find(['?', '#']).unwrap_or(stripped.len());
        path = format!("/{}", &stripped[..end]);
        rest = &stripped[end..];
    }
    if let Some(stripped) = rest.strip_prefix('?') {
        let end = stripped.find('#').unwrap_or(stripped.len());
        query = Some(stripped[..end].to_string());
        rest = &stripped[end..];
    }
    if let Some(stripped) = rest.strip_prefix('#') {
        fragment = Some(stripped.to_string());
    }
    (path, query, fragment)
}

fn parse_urlencoded(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.push((decode_urlencoded(k), decode_urlencoded(v)));
    }
    out
}

fn serialize_urlencoded(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", encode_urlencoded(k), encode_urlencoded(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_urlencoded(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn decode_urlencoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
                    let hi = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
                    let lo = (bytes[i + 2] as char).to_digit(16).unwrap_or(0) as u8;
                    out.push(hi * 16 + lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
