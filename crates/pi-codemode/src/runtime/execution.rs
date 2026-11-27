use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use serde_json::{Map, Value};

use crate::identifier::to_codemode_identifier;
use crate::jscompat::{js_is_integer, js_json_parse, js_json_stringify, js_number_to_string, js_string_of};
use crate::types::{
    Call, CodemodeError, CodemodeResult, During, ErrorKind, HostCall, Outcome, StoreWrites,
};
use crate::runtime::protocol::{
    is_worker_to_host_message, parse_worker_to_host, HostToWorkerMessage, VmDeterministicSpec,
    VmGlobalSpec, VmStartData, VmToolSpec,
};

/// `DEFAULT_TIMEOUT_MS` — 300_000.
pub const DEFAULT_TIMEOUT_MS: f64 = 300_000.0;

pub const RESERVED_GLOBALS: [&str; 9] =
    ["tools", "ALL_TOOLS", "console", "text", "image", "exit", "globalThis", "store", "load"];

#[derive(Debug, Clone)]
pub struct AbortState {
    pub aborted: bool,
    pub reason_error_message: Option<String>,
}

impl AbortState {
    pub fn fresh() -> AbortState {
        AbortState { aborted: false, reason_error_message: None }
    }

    pub fn aborted_with(reason_error_message: Option<String>) -> AbortState {
        AbortState { aborted: true, reason_error_message }
    }
}

pub enum ToolCallResult {
    Sync(Result<Option<Value>, String>),
    Async(Result<Option<Value>, String>),
    Unresolved,
}

pub trait ToolExecutor {
    fn execute(&self, args: Option<Value>, signal: Rc<AbortState>) -> ToolCallResult;
}

#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Option<Value>,
    pub output_schema: Option<Value>,
    pub spread: bool,
    pub signature: Option<String>,
    pub executor: Rc<dyn ToolExecutor>,
}

pub struct ControlCallbacks {
    pub on_started: Option<Rc<dyn Fn(Value)>>,
    pub on_call: Option<Rc<dyn Fn(HostCall)>>,
    pub on_idle: Option<Rc<dyn Fn(Value, Value)>>,
}

pub enum VmEvent {
    Message(Value),
    Failure(CodemodeError),
}

pub trait VmChannel {
    fn post(&self, message: &HostToWorkerMessage);
    fn stop(&self) -> Result<(), String>;
}

#[derive(Clone)]
pub struct EventSink {
    queue: Rc<RefCell<VecDeque<Microtask>>>,
}

impl EventSink {
    pub fn message(&self, message: Value) {
        self.queue.borrow_mut().push_back(Microtask::Event(VmEvent::Message(message)));
    }

    pub fn failure(&self, error: CodemodeError) {
        self.queue.borrow_mut().push_back(Microtask::Event(VmEvent::Failure(error)));
    }

    pub fn defer(&self, task: Box<dyn FnOnce()>) {
        self.queue.borrow_mut().push_back(Microtask::Deferred(task));
    }
}

pub trait LauncherSink {
    fn message(&self, message: Value);
    fn failure(&self, error: CodemodeError);
    /// `queueMicrotask(task)`.
    fn defer(&self, task: Box<dyn FnOnce()>);
    fn clone_box(&self) -> Rc<dyn LauncherSink>;
}

impl LauncherSink for EventSink {
    fn message(&self, message: Value) {
        EventSink::message(self, message);
    }

    fn failure(&self, error: CodemodeError) {
        EventSink::failure(self, error);
    }

    fn defer(&self, task: Box<dyn FnOnce()>) {
        EventSink::defer(self, task);
    }

    fn clone_box(&self) -> Rc<dyn LauncherSink> {
        Rc::new(self.clone())
    }
}

pub trait VmLauncher {
    fn launch(&self, data: &VmStartData, events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String>;
}

pub fn error_message(message: &str) -> String {
    message.to_string()
}

pub fn serialize_store(store: Option<&Map<String, Value>>) -> Map<String, Value> {
    let mut serialized = Map::new();
    if let Some(store) = store {
        for (key, value) in store {
            serialized.insert(key.clone(), Value::String(js_json_stringify(value)));
        }
    }
    serialized
}

enum HandleError {
    Bridge(String),
}

fn bridge(message: impl Into<String>) -> HandleError {
    HandleError::Bridge(message.into())
}

fn parse_bridge_json(json: &Value, what: &str) -> Result<Value, HandleError> {
    let text = js_string_of(json);
    match js_json_parse(&text) {
        Ok(v) => Ok(v),
        Err(_) => Err(bridge(format!("{what} is not valid JSON"))),
    }
}

fn parse_store_writes(json: Option<&Value>) -> Result<StoreWrites, HandleError> {
    let entries = match json {
        Some(v) => parse_bridge_json(v, "store writes")?,
        None => return Err(bridge("store writes is not valid JSON")),
    };
    let Some(entries) = entries.as_array() else {
        return Err(bridge("store writes are not an array"));
    };
    let mut writes = StoreWrites::default();
    for entry in entries {
        // !Array.isArray(entry) || typeof entry[0] !== "string" ||
        // (entry.length === 2 ? typeof entry[1] !== "string" : entry.length !== 1)
        let Some(items) = entry.as_array() else {
            return Err(bridge("store writes contain a malformed entry"));
        };
        let key_ok = items.first().map_or(false, Value::is_string);
        let len = items.len();
        let value_ok = if len == 2 {
            items[1].is_string()
        } else {
            len == 1
        };
        if !key_ok || !value_ok {
            return Err(bridge("store writes contain a malformed entry"));
        }
        let key = items[0].as_str().expect("string checked above");
        match items.get(1) {
            // [key] → delete (value undefined).
            None => writes.delete.push(key.to_string()),
            Some(json) => {
                let what = format!("store value for {}", js_json_quote_key(key));
                writes.set.insert(key.to_string(), parse_bridge_json(json, &what)?);
            }
        }
    }
    Ok(writes)
}

fn js_json_quote_key(key: &str) -> String {
    crate::jscompat::js_json_quote(key)
}

fn parse_script_error(json: Option<&Value>) -> Result<CodemodeError, HandleError> {
    let Some(json) = json else {
        return Err(bridge("script error is not valid JSON"));
    };
    let parsed = parse_bridge_json(json, "script error")?;
    let typeof_object = parsed.is_object() || parsed.is_array();
    if !typeof_object || parsed.is_null() {
        return Err(bridge("script error is not an object"));
    }
    let m = parsed.as_object();
    let name = m.and_then(|m| m.get("name"));
    let message = m.and_then(|m| m.get("message"));
    let stack = m.and_then(|m| m.get("stack"));
    let name_present = m.map_or(false, |m| m.contains_key("name"));
    let stack_present = m.map_or(false, |m| m.contains_key("stack"));
    let bad = !message.map_or(false, Value::is_string)
        || (name_present && !name.map_or(false, Value::is_string))
        || (stack_present && !stack.map_or(false, Value::is_string));
    if bad {
        return Err(bridge("script error is malformed"));
    }
    Ok(CodemodeError {
        kind: "script".into(),
        name: name.and_then(Value::as_str).map(String::from),
        message: message.cloned(),
        stack: stack.and_then(Value::as_str).map(String::from),
    })
}

pub fn check_globals(globals: &[crate::types::DeclaredGlobal]) -> Result<(), String> {
    let mut names: Vec<String> = Vec::new();
    let mut namespaces: Vec<String> = Vec::new();
    for global in globals {
        let parts: Vec<&str> = global.name.split('.').collect();
        let all_identifiers = parts.iter().all(|p| crate::jscompat::is_identifier(p));
        let reserved = RESERVED_GLOBALS.contains(&parts[0]);
        if parts.len() > 2 || !all_identifiers || reserved {
            return Err(format!("Invalid global name \"{}\"", global.name));
        }
        if names.iter().any(|n| n == &global.name) {
            return Err(format!("Global \"{}\" is already registered", global.name));
        }
        if parts.len() == 2 {
            namespaces.push(parts[0].to_string());
        }
        names.push(global.name.clone());
    }
    for name in &namespaces {
        if names.iter().any(|n| n == name) {
            return Err(format!(
                "Global \"{name}\" conflicts with the namespace \"{name}\""
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
enum PendingKey {
    Num(f64),
    Other(Value),
}

impl PendingKey {
    fn of(v: &Value) -> PendingKey {
        match v.as_f64() {
            Some(f) => PendingKey::Num(f),
            None => PendingKey::Other(v.clone()),
        }
    }
}

struct PendingCall {
    id: Value,
    record: Option<Rc<RefCell<Call>>>,
    started_tick: u64,
}

enum Microtask {
    ChannelReady(Rc<dyn VmChannel>),
    LaunchFailed(String),
    Event(VmEvent),
    ToolSettle { key: PendingKey, ok: bool, payload: Option<Value> },
    /// Kontinuasi `channel.stop().then(() => resolveResult(result))`.
    StopCompleted,
    Deferred(Box<dyn FnOnce()>),
}

#[derive(Debug, Clone, Default)]
pub struct StartToolSpec {
    pub name: String,
    pub js_name: Option<String>,
    pub description: Option<String>,
    pub spread: bool,
}

pub struct ExecutionOptions {
    pub code: String,
    pub tools: Vec<StartToolSpec>,
    pub globals: Vec<StartToolSpec>,
    pub executors: Vec<(String, Rc<dyn ToolExecutor>)>,
    pub executors_globals: Vec<(String, Rc<dyn ToolExecutor>)>,
    pub timeout_ms: f64,
    pub signal: Option<Rc<AbortState>>,
    pub memory_limit_bytes: Option<f64>,
    pub store: Map<String, Value>,
    pub deterministic: Option<VmDeterministicSpec>,
    pub control: Option<ControlCallbacks>,
    pub launch: Rc<dyn VmLauncher>,
}

pub struct Execution {
    executors: Vec<(String, Rc<dyn ToolExecutor>)>,
    executors_globals: Vec<(String, Rc<dyn ToolExecutor>)>,
    control: Option<ControlCallbacks>,
    signal: Option<Rc<AbortState>>,
    timeout_ms: f64,
    timer_armed: bool,
    channel: Option<Rc<dyn VmChannel>>,
    unsent: Vec<HostToWorkerMessage>,
    delivered: Vec<f64>,
    output: Vec<Value>,
    calls: Vec<Rc<RefCell<Call>>>,
    pending: Vec<(PendingKey, PendingCall)>,
    finished: bool,
    result_out: Option<CodemodeResult>,
    microtasks: Rc<RefCell<VecDeque<Microtask>>>,
    tick: u64,
}

impl Execution {
    pub fn new(options: ExecutionOptions) -> Execution {
        let microtasks = Rc::new(RefCell::new(VecDeque::new()));
        let mut this = Execution {
            executors: options.executors,
            executors_globals: options.executors_globals,
            control: options.control,
            signal: options.signal.clone(),
            timeout_ms: options.timeout_ms,
            timer_armed: false,
            channel: None,
            unsent: Vec::new(),
            delivered: Vec::new(),
            output: Vec::new(),
            calls: Vec::new(),
            pending: Vec::new(),
            finished: false,
            result_out: None,
            microtasks: microtasks.clone(),
            tick: 0,
        };

        if this.timeout_ms.is_finite() {
            this.timer_armed = true;
        }

        if let Some(signal) = &options.signal {
            if signal.aborted {
                this.on_abort();
            }
        }
        if this.finished {
            return this;
        }

        let data = build_start_data(
            &options.code,
            &options.tools,
            &options.globals,
            options.memory_limit_bytes,
            &options.store,
            options.deterministic,
        );
        let events = EventSink { queue: microtasks };
        match options.launch.launch(&data, &events as &dyn LauncherSink) {
            Ok(channel) => this.microtasks.borrow_mut().push_back(Microtask::ChannelReady(channel)),
            Err(error) => this.microtasks.borrow_mut().push_back(Microtask::LaunchFailed(error)),
        }
        this
    }

    pub fn deliver(
        &mut self,
        seq: &Value,
        now: &Value,
        id: &Value,
        outcome: &Outcome,
    ) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        let now_f = now.as_f64();
        if !now_f.map_or(false, |f| f.is_finite()) {
            return Err(format!(
                "The clock value of result {} is not a finite number",
                js_string_of(seq)
            ));
        }
        let seq_f = seq.as_f64();
        let seq_ok = seq_f.map_or(false, |f| js_is_integer(f) && f >= 1.0)
            && !self.delivered.contains(&seq_f.expect("already a number"));
        if !seq_ok {
            return Err(format!(
                "Result number {} is not a positive integer used once",
                js_string_of(seq)
            ));
        }
        let key = PendingKey::of(id);
        if self.pending_index(&key).is_none() {
            return Err(format!("Call {} is not waiting for a result", js_string_of(id)));
        }
        if let Outcome::Err { properties: Some(properties), .. } = outcome {
            // typeof properties !== "object" || null || array
            let typeof_object = properties.is_object() || properties.is_array();
            if !typeof_object || properties.is_null() {
                return Err(format!(
                    "The properties of result {} are not an object",
                    js_string_of(seq)
                ));
            }
        }
        let ok = matches!(outcome, Outcome::Ok { .. });
        let payload = match outcome {
            Outcome::Ok { value: Some(value) } => Some(Value::String(js_json_stringify(value))),
            Outcome::Ok { value: None } => None,
            Outcome::Err { message, .. } => message.clone(),
        };
        let properties = match outcome {
            Outcome::Err { properties: Some(properties), .. } => {
                Some(js_json_stringify(properties))
            }
            _ => None,
        };
        self.delivered.push(seq_f.expect("already a number"));
        let idx = self.pending_index(&key).expect("checked above");
        let (_, pending) = self.pending.remove(idx);
        if let Some(record) = &pending.record {
            let mut r = record.borrow_mut();
            r.status = if ok { "ok" } else { "error" }.into();
            r.duration_ms = (self.tick - pending.started_tick) as f64;
        }
        self.post(HostToWorkerMessage {
            id: id.clone(),
            ok,
            payload,
            seq: Some(seq.clone()),
            now: Some(now.clone()),
            properties,
        });
        Ok(())
    }

    pub fn abort(&mut self, message: &str) {
        self.finish(
            Some(CodemodeError::new(ErrorKind::Aborted, message)),
            None,
            None,
            None,
        );
    }

    pub fn fire_timer(&mut self) {
        if !self.timer_armed || self.finished {
            return;
        }
        self.finish(
            Some(CodemodeError::new(
                ErrorKind::Timeout,
                format!(
                    "Execution timed out after {} ms",
                    js_number_to_string(self.timeout_ms)
                ),
            )),
            None,
            None,
            None,
        );
    }

    fn on_abort(&mut self) {
        let reason = self.signal.as_ref().and_then(|s| s.reason_error_message.clone());
        self.finish(
            Some(CodemodeError::new(
                ErrorKind::Aborted,
                reason.unwrap_or_else(|| "Execution aborted".to_string()),
            )),
            None,
            None,
            None,
        );
    }

    pub fn abort_signal(&mut self) {
        if !self.finished {
            self.on_abort();
        }
    }

    fn post(&mut self, message: HostToWorkerMessage) {
        if let Some(channel) = &self.channel {
            channel.post(&message);
        } else {
            self.unsent.push(message);
        }
    }

    fn receive(&mut self, message: Value) {
        match self.handle_message(message) {
            Ok(()) => {}
            Err(HandleError::Bridge(msg)) => self.finish(
                Some(CodemodeError::new(
                    ErrorKind::Sandbox,
                    format!(
                        "Sandbox bridge broken: {msg}. The script may have modified built-ins such as a prototype's toJSON."
                    ),
                )),
                None,
                None,
                None,
            ),
        }
    }

    fn handle_message(&mut self, message: Value) -> Result<(), HandleError> {
        if self.finished {
            return Ok(());
        }
        if !is_worker_to_host_message(&message) {
            return Err(bridge("unknown message from the worker"));
        }
        let parsed = parse_worker_to_host(&message).expect("type validated above");
        match parsed {
            crate::runtime::protocol::WorkerToHostMessage::Output { item } => {
                self.output.push(item.unwrap_or(Value::Null));
            }
            crate::runtime::protocol::WorkerToHostMessage::Call { id, target, name, args } => {
                let key = PendingKey::of(&id);
                if self.pending_index(&key).is_some() {
                    return Err(bridge(format!("duplicate call id {}", js_string_of(&id))));
                }
                if self.control.is_some() {
                    self.forward_call(id, target, name, args)?;
                } else {
                    self.handle_call(id, target, name, args);
                }
            }
            crate::runtime::protocol::WorkerToHostMessage::Started { fingerprint } => {
                if let Some(control) = &self.control {
                    if let Some(on_started) = &control.on_started {
                        on_started(fingerprint);
                    }
                }
            }
            crate::runtime::protocol::WorkerToHostMessage::Idle { seq, issued } => {
                if let Some(control) = &self.control {
                    if let Some(on_idle) = &control.on_idle {
                        on_idle(seq, issued);
                    }
                }
            }
            crate::runtime::protocol::WorkerToHostMessage::Done { ok, value, writes, error, during } => {
                self.handle_done(ok, value, writes, error, during)?;
            }
            crate::runtime::protocol::WorkerToHostMessage::Crash { message } => {
                self.finish(
                    Some(CodemodeError {
                        kind: "sandbox".into(),
                        name: None,
                        message: message.map(|m| match m {
                            Value::String(s) => Value::String(s),
                            other => Value::String(js_string_of(&other)),
                        }),
                        stack: None,
                    }),
                    None,
                    None,
                    None,
                );
            }
        }
        Ok(())
    }

    fn handle_done(
        &mut self,
        ok: bool,
        value: Option<Value>,
        writes: Option<Value>,
        error: Option<Value>,
        during: Option<Value>,
    ) -> Result<(), HandleError> {
        let during = during.as_ref().map(parse_during);
        if !ok {
            let error = parse_script_error(error.as_ref())?;
            self.finish(Some(error), None, None, during);
            return Ok(());
        }
        let value = match value {
            None => None,
            Some(v) => Some(parse_bridge_json(&v, "return value")?),
        };
        let writes = parse_store_writes(writes.as_ref())?;
        self.finish(None, value, Some(writes), during);
        Ok(())
    }

    fn forward_call(
        &mut self,
        id: Value,
        target: Value,
        name: Value,
        args: Option<Value>,
    ) -> Result<(), HandleError> {
        let is_tool = target.as_str() == Some("tool");
        let args = match args {
            None => None,
            Some(a) => Some(parse_bridge_json(&a, "call arguments")?),
        };
        let record = if is_tool { Some(Rc::new(RefCell::new(Call::cancelled(js_string_of(&name))))) } else { None };
        if let Some(record) = &record {
            self.calls.push(record.clone());
        }
        let key = PendingKey::of(&id);
        self.pending.push((
            key,
            PendingCall { id: id.clone(), record: record.clone(), started_tick: self.tick },
        ));
        if let Some(control) = &self.control {
            if let Some(on_call) = &control.on_call {
                on_call(HostCall { id, target, name, args });
            }
        }
        Ok(())
    }

    fn handle_call(&mut self, id: Value, target: Value, name: Value, args: Option<Value>) {
        let is_tool = target.as_str() == Some("tool");
        let record =
            if is_tool { Some(Rc::new(RefCell::new(Call::cancelled(js_string_of(&name))))) } else { None };
        if let Some(record) = &record {
            self.calls.push(record.clone());
        }
        let key = PendingKey::of(&id);
        self.pending.push((
            key.clone(),
            PendingCall { id: id.clone(), record: record.clone(), started_tick: self.tick },
        ));

        let attempted: Result<ToolCallResult, String> = (|| {
            let table = if is_tool { &self.executors } else { &self.executors_globals };
            let executor = match name.as_str() {
                Some(n) => table.iter().find(|(k, _)| k == n).map(|(_, e)| e.clone()),
                None => None,
            };
            let Some(executor) = executor else {
                return Err(format!(
                    "Unknown {} \"{}\"",
                    if is_tool { "tool" } else { "global" },
                    js_string_of(&name)
                ));
            };
            let args_parsed = match args {
                None => None,
                Some(a) => match js_json_parse(&js_string_of(&a)) {
                    Ok(v) => Some(v),
                    Err(_) => return Err("Unexpected token in JSON".to_string()),
                },
            };
            Ok(executor.execute(args_parsed, Rc::new(AbortState::fresh())))
        })();

        match attempted {
            // catch (error): reply = errorMessage(error), status = error.
            Err(message) => {
                self.complete_call(&key, false, Some(Value::String(message)), "error");
            }
            Ok(ToolCallResult::Sync(result)) | Ok(ToolCallResult::Async(result)) => {
                let (ok, payload) = match result {
                    Ok(value) => (true, value.map(|v| Value::String(js_json_stringify(&v)))),
                    Err(message) => (false, Some(Value::String(message))),
                };
                self.microtasks.borrow_mut().push_back(Microtask::ToolSettle { key, ok, payload });
            }
            Ok(ToolCallResult::Unresolved) => {
            }
        }
    }

    fn complete_call(&mut self, key: &PendingKey, ok: bool, payload: Option<Value>, status: &'static str) {
        let Some(idx) = self.pending_index(key) else { return };
        let (_, pending) = self.pending.remove(idx);
        if let Some(record) = &pending.record {
            let mut r = record.borrow_mut();
            r.status = status.into();
            r.duration_ms = (self.tick - pending.started_tick) as f64;
        }
        self.post(HostToWorkerMessage::result(pending.id, ok, payload));
    }

    fn finish(
        &mut self,
        error: Option<CodemodeError>,
        value: Option<Value>,
        writes: Option<StoreWrites>,
        during: Option<During>,
    ) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.timer_armed = false;

        let now = self.tick;
        for (_, pending) in self.pending.drain(..) {
            if let Some(record) = &pending.record {
                record.borrow_mut().duration_ms = (now - pending.started_tick) as f64;
            }
        }
        self.unsent.clear();

        let result = match error {
            Some(error) => CodemodeResult::Err {
                error,
                output: self.output.clone(),
                calls: self.calls_snapshot(),
                during,
            },
            None => CodemodeResult::Ok {
                value,
                output: self.output.clone(),
                calls: self.calls_snapshot(),
                store_writes: writes.unwrap_or_default(),
                during,
            },
        };
        self.result_out = Some(result);
        if self.channel.is_none() {
            return;
        }
        let channel = self.channel.as_ref().expect("channel exists");
        let _ = channel.stop(); // .catch(() => undefined)
        self.microtasks.borrow_mut().push_back(Microtask::StopCompleted);
    }

    fn pending_index(&self, key: &PendingKey) -> Option<usize> {
        self.pending.iter().position(|(k, _)| k == key)
    }

    fn calls_snapshot(&self) -> Vec<Call> {
        self.calls.iter().map(|c| c.borrow().clone()).collect()
    }

    pub fn pump(&mut self) {
        loop {
            let Some(task) = self.microtasks.borrow_mut().pop_front() else { break };
            self.tick += 1;
            match task {
                Microtask::ChannelReady(channel) => {
                    if self.finished {
                        // void channel.stop().catch(() => undefined)
                        let _ = channel.stop();
                    } else {
                        self.channel = Some(channel);
                        for message in std::mem::take(&mut self.unsent) {
                            self.post(message);
                        }
                    }
                }
                Microtask::LaunchFailed(error) => {
                    // .then(undefined, error): message = errorMessage(error).
                    self.finish(
                        Some(CodemodeError::new(ErrorKind::Sandbox, error)),
                        None,
                        None,
                        None,
                    );
                }
                Microtask::Event(VmEvent::Message(message)) => self.receive(message),
                Microtask::Event(VmEvent::Failure(error)) => {
                    self.finish(Some(error), None, None, None);
                }
                Microtask::ToolSettle { key, ok, payload } => {
                    self.complete_call(&key, ok, payload, if ok { "ok" } else { "error" });
                }
                Microtask::StopCompleted => {
                }
                Microtask::Deferred(task) => task(),
            }
        }
    }

    pub fn result(&self) -> Option<CodemodeResult> {
        self.result_out.clone()
    }

    /// `execution.finished` (getter CodemodeRun.finished).
    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn timer_armed(&self) -> bool {
        self.timer_armed
    }
}

fn parse_during(during: &Value) -> During {
    let m = during.as_object();
    During {
        seq: m.and_then(|m| m.get("seq")).cloned().unwrap_or(Value::Null),
        issued: m.and_then(|m| m.get("issued")).cloned().unwrap_or(Value::Null),
        has_seq: m.map_or(false, |m| m.contains_key("seq")),
        has_issued: m.map_or(false, |m| m.contains_key("issued")),
    }
}

fn build_start_data(
    code: &str,
    tools: &[StartToolSpec],
    globals: &[StartToolSpec],
    memory_limit_bytes: Option<f64>,
    store: &Map<String, Value>,
    deterministic: Option<VmDeterministicSpec>,
) -> VmStartData {
    VmStartData {
        code: code.to_string(),
        tools: tools
            .iter()
            .map(|tool| VmToolSpec {
                name: tool.name.clone(),
                js_name: tool
                    .js_name
                    .clone()
                    .unwrap_or_else(|| to_codemode_identifier(&tool.name)),
                description: tool.description.clone().unwrap_or_default(),
            })
            .collect(),
        globals: globals
            .iter()
            .map(|global| VmGlobalSpec { name: global.name.clone(), spread: global.spread })
            .collect(),
        memory_limit_bytes,
        store: store.clone(),
        deterministic,
    }
}

#[derive(Default)]
pub struct SandboxOptions {
    pub tools: Vec<Tool>,
    pub globals: Vec<Tool>,
    pub timeout_ms: Option<f64>,
    pub memory_limit_bytes: Option<f64>,
}

#[derive(Default)]
pub struct ExecuteOptions {
    pub signal: Option<Rc<AbortState>>,
    pub timeout_ms: Option<f64>,
    pub store: Option<Map<String, Value>>,
}

pub struct RunOptions {
    pub started_at: Value,
    pub seed: Value,
    pub tools: Vec<crate::types::DeclaredTool>,
    pub globals: Vec<crate::types::DeclaredGlobal>,
    pub store: Option<Map<String, Value>>,
    pub signal: Option<Rc<AbortState>>,
    pub timeout_ms: Option<f64>,
    /// `onStarted`/`onCall`/`onIdle` — callback host-controlled run.
    pub control: Option<ControlCallbacks>,
}

pub struct CodemodeSandboxBase {
    tools_by_name: Vec<(String, Rc<Tool>)>,
    globals_by_name: Vec<(String, Rc<Tool>)>,
    timeout_ms: f64,
    memory_limit_bytes: Option<f64>,
    launch: Rc<dyn VmLauncher>,
    running: RefCell<Vec<Rc<RefCell<Execution>>>>,
    closed: bool,
}

impl CodemodeSandboxBase {
    pub fn new(options: SandboxOptions, launch: Rc<dyn VmLauncher>) -> Result<CodemodeSandboxBase, String> {
        let mut this = CodemodeSandboxBase {
            tools_by_name: Vec::new(),
            globals_by_name: Vec::new(),
            timeout_ms: options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
            memory_limit_bytes: options.memory_limit_bytes,
            launch,
            running: RefCell::new(Vec::new()),
            closed: false,
        };
        for tool in options.tools {
            this.register_tool(tool)?;
        }
        let declared_globals: Vec<crate::types::DeclaredGlobal> = options
            .globals
            .iter()
            .map(|g| crate::types::DeclaredGlobal { name: g.name.clone(), spread: g.spread })
            .collect();
        check_globals(&declared_globals)?;
        for global in options.globals {
            this.globals_by_name.push((global.name.clone(), Rc::new(global)));
        }
        Ok(this)
    }

    pub fn register_tool(&mut self, tool: Tool) -> Result<(), String> {
        if self.tools_by_name.iter().any(|(n, _)| n == &tool.name) {
            return Err(format!("Tool \"{}\" is already registered", tool.name));
        }
        self.tools_by_name.push((tool.name.clone(), Rc::new(tool)));
        Ok(())
    }

    pub fn unregister_tool(&mut self, name: &str) -> bool {
        let Some(idx) = self.tools_by_name.iter().position(|(n, _)| n == name) else {
            return false;
        };
        self.tools_by_name.remove(idx);
        true
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools_by_name.iter().map(|(n, _)| n.clone()).collect()
    }

    /// Getter `globals`.
    pub fn global_names(&self) -> Vec<String> {
        self.globals_by_name.iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn execute(
        &self,
        code: &str,
        options: ExecuteOptions,
    ) -> Result<Rc<RefCell<Execution>>, String> {
        if self.closed {
            return Err("Sandbox is closed".to_string());
        }
        let tools: Vec<StartToolSpec> = self
            .tools_by_name
            .iter()
            .map(|(name, tool)| StartToolSpec {
                name: name.clone(),
                js_name: None,
                description: tool.description.clone(),
                spread: false,
            })
            .collect();
        let globals: Vec<StartToolSpec> = self
            .globals_by_name
            .iter()
            .map(|(name, tool)| StartToolSpec {
                name: name.clone(),
                js_name: None,
                description: None,
                spread: tool.spread,
            })
            .collect();
        let executors = self
            .tools_by_name
            .iter()
            .map(|(n, t)| (n.clone(), t.executor.clone()))
            .collect();
        let executors_globals = self
            .globals_by_name
            .iter()
            .map(|(n, t)| (n.clone(), t.executor.clone()))
            .collect();
        let execution = Rc::new(RefCell::new(Execution::new(ExecutionOptions {
            code: code.to_string(),
            tools,
            globals,
            executors,
            executors_globals,
            timeout_ms: options.timeout_ms.unwrap_or(self.timeout_ms),
            signal: options.signal,
            memory_limit_bytes: self.memory_limit_bytes,
            store: serialize_store(options.store.as_ref()),
            deterministic: None,
            control: None,
            launch: self.launch.clone(),
        })));
        self.running.borrow_mut().push(execution.clone());
        Ok(execution)
    }

    pub fn start(&self, code: &str, options: RunOptions) -> Result<Rc<RefCell<Execution>>, String> {
        if self.closed {
            return Err("Sandbox is closed".to_string());
        }
        let started_f = options.started_at.as_f64();
        if !started_f.map_or(false, |f| f.is_finite()) || started_f.map_or(true, |f| f < 0.0) {
            return Err(
                "startedAt must be a non-negative number of milliseconds since the epoch"
                    .to_string(),
            );
        }
        let started_f = started_f.expect("finite checked above");
        let seed_f = options.seed.as_f64();
        if !seed_f.map_or(false, |f| js_is_integer(f) && f >= 0.0 && f <= 4_294_967_295.0) {
            return Err("seed must be a 32-bit unsigned integer".to_string());
        }
        let seed_f = seed_f.expect("valid checked above");
        let tools = options.tools;
        let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        names.sort_unstable();
        if names.windows(2).any(|w| w[0] == w[1]) {
            return Err("Tool names must be unique".to_string());
        }
        let script_names: Vec<String> = tools
            .iter()
            .map(|tool| {
                tool.js_name
                    .clone()
                    .unwrap_or_else(|| to_codemode_identifier(&tool.name))
            })
            .collect();
        let mut sorted_script_names = script_names.clone();
        sorted_script_names.sort();
        if sorted_script_names.windows(2).any(|w| w[0] == w[1]) {
            return Err("Tool script names must be unique".to_string());
        }
        let globals = options.globals;
        check_globals(&globals)?;
        let tool_specs: Vec<StartToolSpec> = tools
            .iter()
            .map(|tool| StartToolSpec {
                name: tool.name.clone(),
                js_name: tool.js_name.clone(),
                description: tool.description.clone(),
                spread: false,
            })
            .collect();
        let global_specs: Vec<StartToolSpec> = globals
            .iter()
            .map(|g| StartToolSpec { name: g.name.clone(), js_name: None, description: None, spread: g.spread })
            .collect();
        let execution = Rc::new(RefCell::new(Execution::new(ExecutionOptions {
            code: code.to_string(),
            tools: tool_specs,
            globals: global_specs,
            executors: Vec::new(),
            executors_globals: Vec::new(),
            timeout_ms: options.timeout_ms.unwrap_or(f64::INFINITY),
            signal: options.signal,
            memory_limit_bytes: self.memory_limit_bytes,
            store: serialize_store(options.store.as_ref()),
            deterministic: Some(VmDeterministicSpec { started_at: started_f, seed: seed_f }),
            control: options.control,
            launch: self.launch.clone(),
        })));
        self.running.borrow_mut().push(execution.clone());
        Ok(execution)
    }

    pub fn close(&mut self) {
        self.closed = true;
        let running = self.running.borrow().clone();
        for execution in running {
            execution.borrow_mut().abort("Sandbox closed");
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct SilentLauncher;
    struct SilentChannel;
    impl VmChannel for SilentChannel {
        fn post(&self, _message: &HostToWorkerMessage) {}
        fn stop(&self) -> Result<(), String> {
            Ok(())
        }
    }
    impl VmLauncher for SilentLauncher {
        fn launch(&self, _data: &VmStartData, _events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String> {
            Ok(Rc::new(SilentChannel))
        }
    }

    fn base() -> CodemodeSandboxBase {
        CodemodeSandboxBase::new(SandboxOptions::default(), Rc::new(SilentLauncher)).unwrap()
    }

    #[test]
    fn check_globals_message_identical() {
        let g = |name: &str| crate::types::DeclaredGlobal { name: name.into(), spread: false };
        assert_eq!(
            check_globals(&[g("a.b"), g("bad name")]).unwrap_err(),
            "Invalid global name \"bad name\""
        );
        assert_eq!(
            check_globals(&[g("tools")]).unwrap_err(),
            "Invalid global name \"tools\""
        );
        assert_eq!(
            check_globals(&[g("x"), g("x")]).unwrap_err(),
            "Global \"x\" is already registered"
        );
        assert_eq!(
            check_globals(&[g("ns.a"), g("ns")]).unwrap_err(),
            "Global \"ns\" conflicts with the namespace \"ns\""
        );
        assert!(check_globals(&[g("a.b"), g("c")]).is_ok());
        assert_eq!(check_globals(&[g("a..b")]).unwrap_err(), "Invalid global name \"a..b\"");
    }

    #[test]
    fn sandbox_closed_and_startedat_seed() {
        let mut sandbox = base();
        let exec = sandbox.execute("return 1;", ExecuteOptions::default()).unwrap();
        exec.borrow_mut().pump();
        sandbox.close();
        assert_eq!(sandbox.execute("return 1;", ExecuteOptions::default()).err().unwrap(), "Sandbox is closed");
        let r = exec.borrow().result().unwrap();
        assert_eq!(
            crate::jscompat::js_json_stringify(&r.to_value()),
            r#"{"ok":false,"error":{"kind":"aborted","message":"Sandbox closed"},"output":[],"calls":[]}"#
        );
        let err = |started: Value, seed: Value| {
            base()
                .start(
                    "return 1;",
                    RunOptions {
                        started_at: started,
                        seed,
                        tools: vec![],
                        globals: vec![],
                        store: None,
                        signal: None,
                        timeout_ms: None,
                        control: None,
                    },
                )
                .err()
                .unwrap()
        };
        assert_eq!(err(json!(-1), json!(1)), "startedAt must be a non-negative number of milliseconds since the epoch");
        assert_eq!(err(json!("x"), json!(1)), "startedAt must be a non-negative number of milliseconds since the epoch");
        assert_eq!(err(json!(1000), json!(1.5)), "seed must be a 32-bit unsigned integer");
        assert_eq!(err(json!(1000), json!(4294967296u64)), "seed must be a 32-bit unsigned integer");
    }

    #[test]
    fn pre_aborted_signal_fail_before_launch() {
        struct CountingLauncher(Rc<RefCell<u32>>);
        impl VmLauncher for CountingLauncher {
            fn launch(&self, _data: &VmStartData, _events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String> {
                *self.0.borrow_mut() += 1;
                Ok(Rc::new(SilentChannel))
            }
        }
        let count = Rc::new(RefCell::new(0));
        let sandbox = CodemodeSandboxBase::new(
            SandboxOptions::default(),
            Rc::new(CountingLauncher(count.clone())),
        )
        .unwrap();
        let signal = Rc::new(AbortState::aborted_with(Some("stop".into())));
        let exec = sandbox.execute("return 1;", ExecuteOptions { signal: Some(signal), ..Default::default() }).unwrap();
        assert_eq!(*count.borrow(), 0, "launch was not called");
        exec.borrow().result();
        let r = exec.borrow().result().unwrap();
        assert_eq!(
            crate::jscompat::js_json_stringify(&r.to_value()),
            r#"{"ok":false,"error":{"kind":"aborted","message":"stop"},"output":[],"calls":[]}"#
        );
        let signal = Rc::new(AbortState::aborted_with(None));
        let exec = sandbox.execute("", ExecuteOptions { signal: Some(signal), ..Default::default() }).unwrap();
        let r = exec.borrow().result().unwrap();
        assert!(crate::jscompat::js_json_stringify(&r.to_value()).contains("\"message\":\"Execution aborted\""));
    }

    #[test]
    fn store_snapshot_serialized() {
        let mut store = Map::new();
        store.insert("a".into(), json!({"b": [1, "x", null]}));
        store.insert("n".into(), json!(1e21));
        let serialized = serialize_store(Some(&store));
        assert_eq!(serialized["a"], r#"{"b":[1,"x",null]}"#);
        assert_eq!(serialized["n"], "1e+21");
        assert!(serialize_store(None).is_empty());
    }

    #[test]
    fn parse_store_writes_path_error() {
        let e = |v: Value| match parse_store_writes(Some(&v)) {
            Err(HandleError::Bridge(m)) => m,
            Ok(w) => format!("ok set={} delete={:?}", js_json_stringify(&Value::Object(w.set)), w.delete),
        };
        assert_eq!(e(json!("null")), "store writes are not an array");
        assert_eq!(e(json!([1])), "store writes are not an array");
        assert_eq!(e(json!([["k"]])), "store writes is not valid JSON");
        assert_eq!(e(json!([[5, "1"]])), "store writes is not valid JSON");
        assert_eq!(e(json!([["k", "1", "x"]])), "store writes is not valid JSON");
        assert_eq!(e(json!("[[\"k\"]]")), r#"ok set={} delete=["k"]"#);
        assert_eq!(
            e(json!("[[\"k\", \"{\\\"x\\\":2}\"]]")),
            r#"ok set={"k":{"x":2}} delete=[]"#
        );
        assert_eq!(parse_store_writes(None).unwrap_err_message(), "store writes is not valid JSON");
    }

    trait UnwrapErrMessage {
        fn unwrap_err_message(&self) -> String;
    }
    impl UnwrapErrMessage for Result<StoreWrites, HandleError> {
        fn unwrap_err_message(&self) -> String {
            match self {
                Err(HandleError::Bridge(m)) => m.clone(),
                Ok(_) => panic!("must be Err"),
            }
        }
    }
}
