use pi_chord::types::Ctx;
use pi_durable::env::{
    DurableResult, FileError, FileErrorCode, FileWatcher, WatchChange, WatchTarget, WatcherMode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connection::{is_connection_lost, Connection, Json, RemoteError, RequestOptions};
use crate::errors::{to_file_error, EnvError};

/// How the daemon watches, like `NodeExecutionEnv`'s `NodeWatchOptions`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWatchOptions {
    /// Force a mode; by default Windows and file systems that do not
    /// report remote changes poll.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Interval between snapshots in `polling` mode; default 2000 ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_interval_ms: Option<f64>,
    /// Most directories one watcher covers; default 10,000.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_directories: Option<f64>,
}

const RECONNECT_FIRST_MS: f64 = 1000.0;
const RECONNECT_MAX_MS: f64 = 30_000.0;

pub type Pause<'p> = &'p mut dyn FnMut(f64);

struct WatchCore<'a> {
    on_change: &'a mut dyn FnMut(&WatchChange),
    mode: WatcherMode,
    closed: bool,
    ready: bool,
}

impl WatchCore<'_> {
    fn handle_event(&mut self, event: &Json) {
        match event.get("kind").and_then(Value::as_str) {
            Some("ready") => {
                self.ready = true;
                self.mode = if event.get("mode").and_then(Value::as_str) == Some("polling") {
                    WatcherMode::Polling
                } else {
                    WatcherMode::Native
                };
            }
            Some("change") => {
                if event.get("mode").and_then(Value::as_str) == Some("polling") {
                    self.mode = WatcherMode::Polling;
                }
                if event.get("overflow") == Some(&Value::Bool(true)) {
                    self.deliver(&WatchChange::Overflow { overflow: true });
                } else {
                    let paths = match event.get("paths") {
                        Some(Value::Array(paths)) => paths
                            .iter()
                            .filter_map(|path| path.as_str().map(str::to_string))
                            .collect(),
                        _ => Vec::new(),
                    };
                    self.deliver(&WatchChange::Paths { paths });
                }
            }
            Some("error") => {
                let code =
                    if event.get("code").and_then(Value::as_str) == Some("permission_denied") {
                        FileErrorCode::PermissionDenied
                    } else {
                        FileErrorCode::Invalid
                    };
                let message = match event.get("message") {
                    Some(Value::String(message)) => message.clone(),
                    Some(other) => js_value_string_of(other),
                    None => "undefined".to_string(),
                };
                self.deliver(&WatchChange::Error { error: FileError::new(code, message, None) });
                self.closed = true;
            }
            _ => {}
        }
    }

    fn deliver(&mut self, change: &WatchChange) {
        if self.closed {
            return;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (self.on_change)(change);
        }));
    }
}

/// A watcher running in the daemon. When the connection is lost, it is
/// opened again once the connection can be started again, and reports
/// `overflow`: changes in between were not seen.
pub struct RemoteWatcher<'c> {
    connection: &'c mut dyn Connection,
    targets: Vec<WatchTarget>,
    options: RemoteWatchOptions,
    mode: WatcherMode,
    closed: bool,
}

impl<'c> RemoteWatcher<'c> {
    pub fn open(
        connection: &'c mut dyn Connection,
        targets: Vec<WatchTarget>,
        mut on_change: Box<dyn FnMut(&WatchChange)>,
        options: RemoteWatchOptions,
        pause: Pause<'_>,
    ) -> Result<RemoteWatcher<'c>, RemoteError> {
        let mut watcher = RemoteWatcher {
            connection,
            targets,
            options,
            mode: WatcherMode::Native,
            closed: false,
        };
        let mut core =
            WatchCore { on_change: &mut *on_change, mode: watcher.mode, closed: false, ready: false };
        let result = watcher.start_once(&mut core);
        watcher.mode = core.mode;
        watcher.closed = core.closed;
        match result {
            Ok(()) => Ok(watcher),
            Err(error) => {
                if !core.ready {
                    return Err(error);
                }
                watcher.reconnect_if_lost(on_change, pause)?;
                Ok(watcher)
            }
        }
    }

    fn start_once(
        &mut self,
        core: &mut WatchCore<'_>,
    ) -> Result<(), RemoteError> {
        let json = self.watch_json();
        let mut on_event = |event: &Json, _payload: &[u8]| core.handle_event(event);
        let mut options = RequestOptions::default();
        options.on_event = Some(&mut on_event);
        let result = self.connection.request("watch", json, options);
        match result {
            Ok(_) => Ok(()),
            Err(error) => {
                if !core.ready_marker() {
                    return Err(error);
                }
                if core.closed {
                    return Ok(());
                }
                if is_connection_lost(&error) {
                    Err(error)
                } else {
                    let failure = to_file_error(&EnvError::Remote(error), None);
                    core.deliver(&WatchChange::Error { error: failure });
                    core.closed = true;
                    Ok(())
                }
            }
        }
    }

    fn reconnect_if_lost(
        &mut self,
        mut on_change: Box<dyn FnMut(&WatchChange)>,
        pause: Pause<'_>,
    ) -> Result<(), RemoteError> {
        // `for (let delay = RECONNECT_FIRST_MS; !this.#closed; delay = min(delay*2, MAX))`.
        let mut delay = RECONNECT_FIRST_MS;
        while !self.closed {
            pause(delay);
            delay = (delay * 2.0).min(RECONNECT_MAX_MS);
            let mut core = WatchCore {
                on_change: &mut *on_change,
                mode: self.mode,
                closed: self.closed,
                ready: false,
            };
            let result = self.start_once(&mut core);
            self.mode = core.mode;
            self.closed = core.closed;
            match result {
                Ok(()) => {
                    // Changes while disconnected were not seen.
                    core.deliver(&WatchChange::Overflow { overflow: true });
                    return Ok(());
                }
                Err(error) => {
                    if is_connection_lost(&error) {
                        continue;
                    }
                    let failure = to_file_error(&EnvError::Remote(error), None);
                    core.deliver(&WatchChange::Error { error: failure });
                    self.closed = true;
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn watch_json(&self) -> Json {
        let mut json = Json::new();
        let targets: Vec<Value> = self
            .targets
            .iter()
            .map(|target| {
                let mut entry = Json::new();
                entry.insert("path".to_string(), Value::String(target.path.clone()));
                entry.insert("recursive".to_string(), Value::Bool(target.recursive == Some(true)));
                let mut exclude = Json::new();
                let hidden = target.exclude.as_ref().and_then(|ex| ex.hidden).unwrap_or(false);
                exclude.insert("hidden".to_string(), Value::Bool(hidden));
                let names: Vec<Value> = target
                    .exclude
                    .as_ref()
                    .and_then(|ex| ex.names.clone())
                    .unwrap_or_default()
                    .iter()
                    .map(|name| Value::String(name.clone()))
                    .collect();
                exclude.insert("names".to_string(), Value::Array(names));
                entry.insert("exclude".to_string(), Value::Object(exclude));
                Value::Object(entry)
            })
            .collect();
        json.insert("targets".to_string(), Value::Array(targets));
        if let Some(mode) = &self.options.mode {
            json.insert("mode".to_string(), Value::String(mode.clone()));
        }
        if let Some(poll_interval_ms) = self.options.poll_interval_ms {
            json.insert("pollIntervalMs".to_string(), serde_json::json!(poll_interval_ms));
        }
        if let Some(max_directories) = self.options.max_directories {
            json.insert("maxDirectories".to_string(), serde_json::json!(max_directories));
        }
        json
    }
}

impl WatchCore<'_> {
    fn ready_marker(&self) -> bool {
        self.ready
    }
}

fn js_value_string_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(number) => number.to_string(),
        Value::Null => "null".to_string(),
        _ => "[object Object]".to_string(),
    }
}

impl<'c> FileWatcher for RemoteWatcher<'c> {
    fn mode(&self) -> WatcherMode {
        self.mode
    }

    fn close(&mut self, _context: &Ctx) -> DurableResult<(), FileError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        Ok(())
    }
}
