use js_semantics::js_trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Frame types (docs/protocol.md).
pub const REQUEST: u8 = 1;
pub const RESULT: u8 = 2;
pub const ERROR: u8 = 3;
pub const EVENT: u8 = 4;
pub const CANCEL: u8 = 5;
pub const PING: u8 = 6;

pub const MAX_FRAME: usize = 16 * 1024 * 1024;
pub const PING_INTERVAL_MS: u64 = 5000;
/// The daemon pings every five seconds; this much silence means the connection is gone.
pub const SILENCE_LIMIT_MS: u64 = 30_000;
/// How long starting the daemon and its `hello` may take.
pub const START_TIMEOUT_MS: u64 = 60_000;

pub type Json = serde_json::Map<String, Value>;

// ======================================================================
// RemoteError (connection.ts:21-34)
// ======================================================================

/// A failure reported by the daemon, with its Node-style code.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteError {
    pub message: String,
    pub name: &'static str,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub fields: Json,
}

impl RemoteError {
    pub fn from_fields(fields: Json) -> RemoteError {
        let message = match fields.get("message") {
            Some(Value::String(message)) => message.clone(),
            _ => "Remote operation failed".to_string(),
        };
        let code = match fields.get("code") {
            Some(Value::String(code)) => code.clone(),
            _ => "unknown".to_string(),
        };
        let path = match fields.get("path") {
            Some(Value::String(path)) => Some(path.clone()),
            _ => None,
        };
        RemoteError { message, name: "RemoteError", code, path, fields }
    }

    /// `new RemoteError({ code: "unknown", message, lost: true })`.
    pub fn lost(message: &str) -> RemoteError {
        let mut fields = Json::new();
        fields.insert("code".to_string(), Value::String("unknown".to_string()));
        fields.insert("message".to_string(), Value::String(message.to_string()));
        fields.insert("lost".to_string(), Value::Bool(true));
        RemoteError::from_fields(fields)
    }

    /// `closed()` — `new RemoteError({ code: "unknown", message: "Connection closed" })`.
    pub fn closed() -> RemoteError {
        let mut fields = Json::new();
        fields.insert("code".to_string(), Value::String("unknown".to_string()));
        fields.insert("message".to_string(), Value::String("Connection closed".to_string()));
        RemoteError::from_fields(fields)
    }

    /// `fields.lost === true`.
    pub fn is_lost(&self) -> bool {
        self.fields.get("lost") == Some(&Value::Bool(true))
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub fn is_connection_lost(error: &RemoteError) -> bool {
    error.is_lost()
}

// ======================================================================
// RemoteInfo (connection.ts:36-53) + nodePlatform (connection.ts:60-64)
// ======================================================================

/// What `hello` reports about the remote machine.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub protocol: f64,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub home: String,
    pub tmpdir: String,
    /// Path separator: `/`, or `\\` on Windows.
    pub separator: String,
    /// The daemon's working directory.
    pub cwd: String,
    /// Windows: per-drive working directories (`C:` → `C:\work`).
    #[serde(default)]
    pub drive_cwds: Json,
    pub pid: f64,
    /// Operations added to protocol 1 that this daemon supports.
    #[serde(default)]
    pub features: Option<Vec<String>>,
}

/// Node's names for the daemon's system and architecture, which `hello`
/// reports in Rust's spelling, so they compare with `process.platform` and
/// `process.arch`. Other names are kept.
pub fn node_platform(info: &RemoteInfo) -> (String, String) {
    let platforms: &[(&str, &str)] = &[("windows", "win32"), ("macos", "darwin")];
    let archs: &[(&str, &str)] = &[("x86_64", "x64"), ("aarch64", "arm64"), ("x86", "ia32")];
    let platform = platforms
        .iter()
        .find(|(from, _)| *from == info.os)
        .map(|(_, to)| to.to_string())
        .unwrap_or_else(|| info.os.clone());
    let arch = archs
        .iter()
        .find(|(from, _)| *from == info.arch)
        .map(|(_, to)| to.to_string())
        .unwrap_or_else(|| info.arch.clone());
    (platform, arch)
}

// ======================================================================
// Options / Reply (connection.ts:66-103)
// ======================================================================

#[derive(Default)]
pub struct ConnectionOptions {
    pub command: Vec<String>,
    /// Receives the daemon's and the transport's diagnostic output.
    pub on_log: Option<Box<dyn FnMut(&str) + Send>>,
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub json: Json,
    pub payload: Vec<u8>,
    /// The daemon session that answered; handles from it are only valid while it lives.
    pub session: u32,
}

#[derive(Default)]
pub struct RequestOptions<'a> {
    pub payload: Vec<u8>,
    /// Only run in this daemon session (requests on handles it opened).
    pub session: Option<u32>,
    /// Progress events of the request, such as `exec` output.
    pub on_event: Option<&'a mut dyn FnMut(&Json, &[u8])>,
    /// The request's id and session, for `kill`.
    pub on_start: Option<&'a mut dyn FnMut(u32, u32)>,
}

pub trait Connection {
    /// Connect if needed and return what the daemon reported about its machine.
    fn info(&mut self) -> Result<RemoteInfo, RemoteError>;
    /// Connect if needed and return the live session's id.
    fn session_id(&mut self) -> Result<u32, RemoteError>;
    fn request(
        &mut self,
        op: &str,
        json: Json,
        options: RequestOptions<'_>,
    ) -> Result<Reply, RemoteError>;
    /// Stop the daemon; it kills everything it started.
    fn close(&mut self);
    /// Kill one `exec` without aborting it.
    fn kill(&mut self, id: u32, session: u32);
}

pub fn frame(kind: u8, id: u32, json: &Json, payload: &[u8]) -> Vec<u8> {
    let body = serde_json::to_vec(&Value::Object(json.clone())).expect("JSON serializes");
    let total = 9 + body.len() + payload.len();
    let mut out = Vec::with_capacity(13 + total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(payload);
    out
}

#[derive(Debug, Clone)]
pub enum FrameEvent {
    Frame { kind: u8, id: u32, json: Json, payload: Vec<u8> },
    Noise(String),
    Corrupt,
}

#[derive(Debug)]
pub struct FrameReader {
    token: String,
    chunks: std::collections::VecDeque<Vec<u8>>,
    buffered: usize,
    synced: bool,
}

impl FrameReader {
    pub fn new(token: &str) -> FrameReader {
        FrameReader {
            token: token.to_string(),
            chunks: std::collections::VecDeque::new(),
            buffered: 0,
            synced: false,
        }
    }

    fn marker(&self) -> Vec<u8> {
        format!("PI-ENV {}\n", self.token).into_bytes()
    }

    fn peek(&mut self, length: usize) -> Vec<u8> {
        if self.chunks.front().is_none_or(|first| first.len() < length) {
            let all: Vec<u8> = self.chunks.iter().flatten().copied().collect();
            self.chunks.clear();
            self.chunks.push_back(all);
        }
        let mut out = Vec::with_capacity(length);
        let mut remaining = length;
        for chunk in &self.chunks {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(chunk.len());
            out.extend_from_slice(&chunk[..take]);
            remaining -= take;
        }
        out
    }

    fn consume(&mut self, mut length: usize) {
        self.buffered -= length;
        while length > 0 {
            let first_len = self.chunks.front().map(Vec::len).unwrap_or(0);
            if first_len <= length {
                self.chunks.pop_front();
                length -= first_len;
            } else {
                let first = self.chunks.front_mut().expect("non-empty");
                first.drain(..length);
                length = 0;
            }
        }
    }

    fn push_chunk(&mut self, chunk: &[u8]) {
        self.buffered += chunk.len();
        self.chunks.push_back(chunk.to_vec());
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<FrameEvent> {
        let mut events = Vec::new();
        self.push_chunk(chunk);
        if !self.synced {
            // Shell startup files may print before the daemon runs; skip
            // everything before its sync line.
            let marker = self.marker();
            let all = self.peek(self.buffered);
            let index = find_subslice(&all, &marker);
            match index {
                None => {
                    if self.buffered > 1024 * 1024 {
                        self.consume(self.buffered - marker.len());
                    }
                    return events;
                }
                Some(index) => {
                    let noise = js_trim(String::from_utf8_lossy(&all[..index]).as_ref()).to_string();
                    if !noise.is_empty() {
                        events.push(FrameEvent::Noise(noise));
                    }
                    self.consume(index + marker.len());
                    self.synced = true;
                }
            }
        }
        while self.buffered >= 4 {
            let head = self.peek(4);
            let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
            if !(9..=MAX_FRAME).contains(&length) {
                events.push(FrameEvent::Corrupt);
                return events;
            }
            if self.buffered < 4 + length {
                return events;
            }
            let body = self.peek(4 + length)[4..].to_vec();
            let kind = body[0];
            let id = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
            let json_length = u32::from_be_bytes([body[5], body[6], body[7], body[8]]) as usize;
            let json = if 9 + json_length > length {
                // `throw new Error("JSON length out of range")` → catch →
                // teardown corrupt.
                events.push(FrameEvent::Corrupt);
                return events;
            } else {
                match serde_json::from_slice::<Value>(&body[9..9 + json_length]) {
                    // `typeof parsed !== "object" || parsed === null ||
                    // Array.isArray(parsed)` → corrupt.
                    Ok(Value::Object(json)) => json,
                    _ => {
                        events.push(FrameEvent::Corrupt);
                        return events;
                    }
                }
            };
            // A plain copy, not a view of the receive buffer.
            let payload = body[9 + json_length..].to_vec();
            self.consume(4 + length);
            events.push(FrameEvent::Frame { kind, id, json, payload });
        }
        events
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
