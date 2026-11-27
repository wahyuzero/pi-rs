use serde::Serialize;
use serde_json::Value;
use std::cell::Cell;

use crate::connection::{Connection, Json, RemoteError, Reply, RequestOptions};

/// Input larger than this goes to the daemon in several writes; frames are
/// at most 16 MiB.
pub const WRITE_CHUNK: usize = 1024 * 1024;

pub struct TerminalOptions<'a> {
    /// Working directory of the program; it must exist.
    pub cwd: String,
    /// Program and arguments. Default: the user's shell as a login shell.
    pub argv: Option<Vec<String>>,
    /// Added to the daemon's environment, or the whole environment with
    /// `inheritEnv: false`. Set `TERM` here.
    pub env: Option<Json>,
    pub inherit_env: Option<bool>,
    pub cols: f64,
    pub rows: f64,
    /// The terminal's raw output, in order.
    pub on_data: &'a mut dyn FnMut(&[u8]),
}

/// The foreground job of a terminal: its process group id, and its leader's
/// name if the system tells.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalForeground {
    pub pid: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A program running in a pseudo-terminal of a pi-env daemon. It ends when
/// the program exits, `close()` kills it, or the connection is lost.
pub struct RemoteTerminal<'c> {
    pub pid: f64,
    pub exit_code: f64,
    connection: &'c mut dyn Connection,
    id: u32,
    session: u32,
    closed: bool,
}

impl<'c> RemoteTerminal<'c> {
    /// Send input; once the terminal has ended, input is dropped.
    pub fn write(&mut self, data: &[u8]) {
        for offset in (0..data.len()).step_by(WRITE_CHUNK) {
            let end = (offset + WRITE_CHUNK).min(data.len());
            let _ = self.request_inner("ptyWrite", Json::new(), Some(&data[offset..end]));
        }
    }

    /// Change the size; the program receives `SIGWINCH`.
    pub fn resize(&mut self, cols: f64, rows: f64) {
        let mut json = Json::new();
        json.insert("cols".to_string(), serde_json::json!(cols));
        json.insert("rows".to_string(), serde_json::json!(rows));
        let _ = self.request_inner("ptyResize", json, None);
    }

    /// Kill the program and everything in its session.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// The job in the terminal's foreground when it is not the program
    /// itself. `None` while the program is in front. Rejects once the
    /// terminal has ended.
    pub fn foreground(&mut self) -> Result<Option<TerminalForeground>, RemoteError> {
        let reply = self.request_inner("ptyForeground", Json::new(), None)?;
        // `reply.json.foreground as { pid, name: string | null } | null`.
        let foreground = match reply.json.get("foreground") {
            Some(Value::Object(fields)) => Some(fields.clone()),
            _ => None,
        };
        let Some(foreground) = foreground else { return Ok(None) };
        let pid = match foreground.get("pid").and_then(Value::as_f64) {
            Some(pid) => pid,
            None => return Ok(None),
        };
        let name = match foreground.get("name") {
            Some(Value::String(name)) if !name.is_empty() => Some(name.clone()),
            _ => None,
        };
        Ok(Some(TerminalForeground { pid, name }))
    }

    fn request_inner(
        &mut self,
        op: &str,
        mut json: Json,
        payload: Option<&[u8]>,
    ) -> Result<Reply, RemoteError> {
        json.insert("target".to_string(), serde_json::json!(self.id));
        let mut options = RequestOptions::default();
        options.session = Some(self.session);
        if let Some(payload) = payload {
            options.payload = payload.to_vec();
        }
        self.connection.request(op, json, options)
    }
}

fn number_of(json: &Json, key: &str) -> Option<f64> {
    json.get(key).and_then(Value::as_f64)
}

/// Start a program in a new pseudo-terminal of the daemon behind
/// `connection`.
pub fn open_terminal<'c>(
    connection: &'c mut dyn Connection,
    options: TerminalOptions<'_>,
) -> Result<RemoteTerminal<'c>, RemoteError> {
    let request: Cell<Option<(u32, u32)>> = Cell::new(None);
    let started_pid: Cell<Option<f64>> = Cell::new(None);
    let mut on_event = |json: &Json, payload: &[u8]| {
        match json.get("kind").and_then(Value::as_str) {
            Some("output") => (options.on_data)(payload),
            Some("started") => {
                if request.get().is_some() {
                    started_pid.set(number_of(json, "pid"));
                }
            }
            _ => {}
        }
    };
    let mut on_start = |id: u32, session: u32| {
        request.set(Some((id, session)));
    };
    let mut json = Json::new();
    json.insert("cwd".to_string(), Value::String(options.cwd.clone()));
    if let Some(argv) = &options.argv {
        json.insert(
            "argv".to_string(),
            Value::Array(argv.iter().map(|arg| Value::String(arg.clone())).collect()),
        );
    }
    if let Some(env) = &options.env {
        json.insert("env".to_string(), Value::Object(env.clone()));
    }
    if let Some(inherit_env) = options.inherit_env {
        json.insert("inheritEnv".to_string(), Value::Bool(inherit_env));
    }
    json.insert("cols".to_string(), serde_json::json!(options.cols));
    json.insert("rows".to_string(), serde_json::json!(options.rows));
    let mut request_options = RequestOptions::default();
    request_options.on_event = Some(&mut on_event);
    request_options.on_start = Some(&mut on_start);
    let reply = connection.request("pty", json, request_options);
    // Failing before it started rejects the open; afterwards, `exited`
    // carries it.
    let reply = reply?;
    let Some((id, session)) = request.get() else {
        return Err(RemoteError::lost("pi-env connection lost"));
    };
    let Some(pid) = started_pid.get() else {
        return Err(RemoteError::lost("pi-env connection lost"));
    };
    let exit_code = reply.json.get("exitCode").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(RemoteTerminal { pid, exit_code, connection, id, session, closed: false })
}
