use crate::errors::McpFailure;
use crate::jscompat::{js_num_string, js_trim, utf8_lossy};
use crate::protocol::jsonrpc::{
    is_blank_line, mcp_connection_closed_error, parse_json_rpc_message, strip_trailing_cr,
    JsonRpcMessage,
};
use crate::transports::transport::{
    EventQueue, IncomingEvent, McpTransport, McpTransportSendOptions,
};
use serde_json::Value;

/// `DEFAULT_MAX_STDERR_BYTES` (stdio.ts:7) — 64 KiB.
pub const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024;
/// `DEFAULT_CLOSE_TIMEOUT_MS` (stdio.ts:8).
pub const DEFAULT_CLOSE_TIMEOUT_MS: f64 = 2000.0;
pub const STDIN_CLOSE_GRACE_MS: f64 = 500.0;

pub const SIGTERM: &str = "SIGTERM";
pub const SIGKILL: &str = "SIGKILL";

#[derive(Clone, Debug, Default)]
pub struct StdioTransportOptions {
    pub command: String,
    pub args: Option<Vec<String>>,
    pub cwd: Option<String>,
    pub env: Option<Vec<(String, String)>>,
    pub inherit_env: Option<bool>,
    pub stderr_inherit: bool,
    pub max_message_bytes: Option<f64>,
    pub max_stderr_bytes: Option<usize>,
    pub close_timeout_ms: Option<f64>,
}

impl StdioTransportOptions {
    /// `Object.freeze({...options, args: options.args ? [...options.args] : undefined})`
    pub fn frozen_args(&self) -> Option<Vec<String>> {
        self.args.clone()
    }
}

#[derive(Debug)]
pub enum ChildEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Error(McpFailure),
    Exit { exit_code: Option<i64>, signal_code: Option<String> },
}

pub trait ChildProcess {
    fn pid(&self) -> Option<i64>;
    fn stdin_writable(&self) -> bool;
    /// `stdin.write(payload, cb)` — error write = Err.
    fn write_stdin(&mut self, payload: &str) -> Result<(), McpFailure>;
    /// `stdin.end()`.
    fn end_stdin(&mut self);
    fn poll_event(&mut self) -> Option<ChildEvent>;
    /// `child.exitCode !== null`.
    fn exit_code(&self) -> Option<i64>;
    /// `child.signalCode !== null`.
    fn signal_code(&self) -> Option<String>;
    fn kill(&mut self, signal: &str);
}

pub trait ProcessSpawner {
    fn spawn(&mut self, options: &StdioTransportOptions) -> Result<Box<dyn ChildProcess>, McpFailure>;
}

pub trait ProcessGroupKiller {
    fn kill_group(&mut self, pid: i64, signal: &str) -> bool;
}

pub trait ProcessGroupRegistry {
    fn add(&mut self, pid: i64);
    fn remove(&mut self, pid: i64);
}

pub trait CloseTimerWheel {
    fn schedule(&mut self, delay_ms: f64) -> u64;
    /// Cancel handle (`clearTimeout`).
    fn cancel(&mut self, handle: u64);
    fn note_kill(&mut self, pid: i64, signal: &str, via_group: bool) {
        let _ = (pid, signal, via_group);
    }
}

pub struct StdioTransport {
    pub options: StdioTransportOptions,
    spawner: Box<dyn ProcessSpawner>,
    killer: Box<dyn ProcessGroupKiller>,
    registry: Box<dyn ProcessGroupRegistry>,
    timers: Box<dyn CloseTimerWheel>,
    child: Option<Box<dyn ChildProcess>>,
    stdout_buffer: Vec<u8>,
    stderr_buffer: Vec<u8>,
    started: bool,
    closed: bool,
    /// onStderr option (stdio.ts:62).
    pub on_stderr: Option<Box<dyn FnMut(&str)>>,
    events: EventQueue,
    close_timers: Option<(u64, u64)>,
    closing: bool,
    registered_pid: Option<i64>,
}

impl StdioTransport {
    pub fn new(
        options: StdioTransportOptions,
        spawner: Box<dyn ProcessSpawner>,
        killer: Box<dyn ProcessGroupKiller>,
        registry: Box<dyn ProcessGroupRegistry>,
        timers: Box<dyn CloseTimerWheel>,
    ) -> Self {
        StdioTransport {
            options: StdioTransportOptions {
                args: options.frozen_args(),
                ..options
            },
            spawner,
            killer,
            registry,
            timers,
            child: None,
            stdout_buffer: Vec::new(),
            stderr_buffer: Vec::new(),
            started: false,
            closed: false,
            on_stderr: None,
            events: EventQueue::new(),
            close_timers: None,
            closing: false,
            registered_pid: None,
        }
    }

    pub fn pid(&self) -> Option<i64> {
        self.child.as_ref().and_then(|c| c.pid())
    }

    pub fn stderr(&self) -> String {
        utf8_lossy(&self.stderr_buffer)
    }

    /// `start` (stdio.ts:90) — spawn via trait; throw TS -> Result.
    pub fn start(&mut self) -> Result<(), McpFailure> {
        if self.started {
            return Err(McpFailure::error("MCP stdio transport already started"));
        }
        if self.closed {
            return Err(mcp_connection_closed_error());
        }
        self.started = true;
        let child = self.spawner.spawn(&self.options)?;
        if let Some(pid) = child.pid() {
            // installExitHook() + liveProcessGroups.add(pid)
            self.registry.add(pid);
            self.registered_pid = Some(pid);
        }
        self.child = Some(child);
        Ok(())
    }

    /// `send` (stdio.ts:143) — payload `JSON.stringify(message) + "\n"`.
    pub fn send(&mut self, message: &JsonRpcMessage) -> Result<(), McpFailure> {
        let writable = self
            .child
            .as_ref()
            .map(|c| c.stdin_writable())
            .unwrap_or(false);
        if !self.started || self.closed || !writable {
            return Err(mcp_connection_closed_error());
        }
        let mut payload = crate::jscompat::json_stringify(&message.to_value());
        payload.push('\n');
        match self.child.as_mut().unwrap().write_stdin(&payload) {
            Ok(()) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn close(&mut self) -> Result<(), McpFailure> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.closing = true;
        let has_child = self.child.is_some();
        if !has_child {
            self.events.push_close();
            return Ok(());
        }
        let child = self.child.as_mut().unwrap();
        if child.exit_code().is_some() || child.signal_code().is_some() {
            child.end_stdin();
            return Ok(());
        }
        let close_timeout_ms =
            self.options.close_timeout_ms.unwrap_or(DEFAULT_CLOSE_TIMEOUT_MS);
        let grace = STDIN_CLOSE_GRACE_MS.min(close_timeout_ms);
        let grace_handle = self.timers.schedule(grace);
        let kill_handle = self.timers.schedule(grace + close_timeout_ms);
        self.close_timers = Some((grace_handle, kill_handle));
        child.end_stdin();
        Ok(())
    }

    pub fn fire_close_timer(&mut self, handle: u64) {
        let Some((grace_handle, kill_handle)) = self.close_timers else {
            return;
        };
        let signal = if handle == grace_handle {
            SIGTERM
        } else if handle == kill_handle {
            SIGKILL
        } else {
            return;
        };
        if handle == kill_handle {
        }
        self.kill_process_tree(signal);
    }

    pub fn pump(&mut self) {
        loop {
            let event = self.child.as_mut().and_then(|c| c.poll_event());
            match event {
                Some(ChildEvent::Stdout(chunk)) => self.handle_stdout(chunk),
                Some(ChildEvent::Stderr(chunk)) => self.handle_stderr(chunk),
                Some(ChildEvent::Error(error)) => {
                    if !self.closed {
                        self.events.push_error(error);
                    }
                }
                Some(ChildEvent::Exit { exit_code, signal_code }) => {
                    let _ = (exit_code, signal_code);
                    self.handle_child_close();
                }
                None => return,
            }
        }
    }

    pub fn poll_event(&mut self) -> Option<IncomingEvent> {
        self.events.next()
    }

    pub fn kill_process_tree(&mut self, signal: &str) {
        let Some(child) = self.child.as_ref() else {
            return;
        };
        let Some(pid) = child.pid() else {
            return;
        };
        if child.exit_code().is_some() {
        }
        let via_group = self.killer.kill_group(pid, signal);
        self.timers.note_kill(pid, signal, via_group);
        if !via_group {
            if let Some(child) = self.child.as_mut() {
                child.kill(signal);
            }
        }
    }

    fn handle_child_close(&mut self) {
        if let Some(pid) = self.registered_pid.take() {
            self.registry.remove(pid);
        }
        if let Some((grace, kill)) = self.close_timers.take() {
            self.timers.cancel(grace);
            self.timers.cancel(kill);
            self.kill_process_tree(SIGTERM);
        }
        self.child = None;
        if !js_trim(&utf8_lossy(&self.stdout_buffer)).is_empty() {
            self.events.push_error(McpFailure::error(
                "MCP stdio server closed with an incomplete JSON-RPC message",
            ));
        }
        self.stdout_buffer = Vec::new();
        self.events.push_close();
    }

    /// `handleStdout` (stdio.ts:181) — framing newline + guard max bytes.
    pub fn handle_stdout(&mut self, chunk: Vec<u8>) {
        self.stdout_buffer.extend_from_slice(&chunk);
        let max_message_bytes =
            self.options.max_message_bytes.unwrap_or(crate::transports::transport::DEFAULT_MAX_MESSAGE_BYTES);
        loop {
            let newline = self.stdout_buffer.iter().position(|b| *b == 0x0a);
            let Some(newline) = newline else {
                if self.stdout_buffer.len() as f64 > max_message_bytes {
                    self.stdout_buffer = Vec::new();
                    self.events.push_error(McpFailure::error(format!(
                        "MCP stdio message exceeds {} bytes",
                        js_num_string(max_message_bytes)
                    )));
                }
                return;
            };
            let line: Vec<u8> = self.stdout_buffer[..newline].to_vec();
            self.stdout_buffer.drain(..newline + 1);
            if line.len() as f64 > max_message_bytes {
                self.events.push_error(McpFailure::error(format!(
                    "MCP stdio message exceeds {} bytes",
                    js_num_string(max_message_bytes)
                )));
                continue;
            }
            let text = strip_trailing_cr(&utf8_lossy(&line)).to_string();
            if is_blank_line(&text) {
                continue;
            }
            match parse_stdin_line(&text) {
                Ok(message) => self.events.push_message(message),
                Err(error) => self.events.push_error(error),
            }
        }
    }

    /// `handleStderr` (stdio.ts:209) — cap buffer (subarray(-max)) + callback.
    pub fn handle_stderr(&mut self, chunk: Vec<u8>) {
        let max_stderr_bytes =
            self.options.max_stderr_bytes.unwrap_or(DEFAULT_MAX_STDERR_BYTES);
        self.stderr_buffer.extend_from_slice(&chunk);
        if self.stderr_buffer.len() > max_stderr_bytes {
            let keep_from = self.stderr_buffer.len() - max_stderr_bytes;
            self.stderr_buffer.drain(..keep_from);
        }
        if let Some(on_stderr) = self.on_stderr.as_mut() {
            on_stderr(&utf8_lossy(&chunk));
        }
    }
}

fn parse_stdin_line(text: &str) -> Result<JsonRpcMessage, McpFailure> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| McpFailure::error("Unexpected token in JSON"))?;
    parse_json_rpc_message(&value)
}

impl McpTransport for StdioTransport {
    fn start(&mut self) -> Result<(), McpFailure> {
        StdioTransport::start(self)
    }

    fn send(
        &mut self,
        message: &JsonRpcMessage,
        _options: &McpTransportSendOptions,
    ) -> Result<(), McpFailure> {
        StdioTransport::send(self, message)
    }

    fn close(&mut self) -> Result<(), McpFailure> {
        StdioTransport::close(self)
    }

    fn poll_event(&mut self) -> Option<IncomingEvent> {
        StdioTransport::poll_event(self)
    }
}
