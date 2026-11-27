use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use crate::jscompat::js_string_length;
use crate::runtime::engine::JsEngine;
use crate::runtime::execution::{CodemodeSandboxBase, LauncherSink, SandboxOptions, VmChannel, VmLauncher};
use crate::runtime::protocol::VmStartData;
use crate::runtime::inline::{inline_launcher, DEFAULT_INTERRUPT_BUDGET};
use crate::runtime::protocol::{HostToWorkerMessage, WorkerToHostMessage};
use crate::types::{CodemodeError, ErrorKind};
use serde_json::Value;

/// `CodemodeRemoteRequest`.
#[derive(Debug, Clone)]
pub struct CodemodeRemoteRequest {
    pub data: VmStartData,
    pub interrupt_budget: Option<f64>,
}

#[derive(Debug, Clone)]
pub enum RemoteMessage {
    Vm(WorkerToHostMessage),
    Failure(CodemodeError),
}

#[derive(Debug, Clone)]
pub enum RemoteReply {
    Result(HostToWorkerMessage),
    Stop,
    Null,
}

#[derive(Default)]
pub struct ReplySlot {
    value: RefCell<Option<RemoteReply>>,
}

impl ReplySlot {
    pub fn set(&self, reply: RemoteReply) {
        *self.value.borrow_mut() = Some(reply);
    }

    pub fn take(&self) -> Option<RemoteReply> {
        self.value.borrow_mut().take()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExchangeStatus {
    Completed,
    WaitingCall(Value),
    Failed,
}

pub trait Exchange {
    fn send(&self, messages: Vec<RemoteMessage>, slot: Rc<ReplySlot>) -> ExchangeStatus;
}

pub trait CodemodeRemote {
    fn execute(&self, request: &CodemodeRemoteRequest, exchange: Rc<dyn Exchange>) -> Result<(), String>;
}

pub struct CodemodeServeOptions {
    pub engine: Rc<dyn JsEngine>,
    pub max_interrupt_budget: Option<f64>,
    pub max_memory_limit_bytes: Option<f64>,
}

pub const FLUSH_ITEMS: f64 = 1_000.0;
/// `FLUSH_CHARS` — 1 << 20.
pub const FLUSH_CHARS: f64 = (1 << 20) as f64;

pub fn clamp_serve_limits(
    request_budget: Option<f64>,
    max_budget: Option<f64>,
    request_memory: Option<f64>,
    max_memory: Option<f64>,
) -> (f64, Option<f64>) {
    let max_budget = max_budget.unwrap_or(DEFAULT_INTERRUPT_BUDGET);
    let budget = f64::min(request_budget.unwrap_or(max_budget), max_budget);
    let memory_limit_bytes = match (request_memory, max_memory) {
        (None, max) => max,
        (Some(requested), None) => Some(requested),
        (Some(requested), Some(max)) => Some(f64::min(requested, max)),
    };
    (budget, memory_limit_bytes)
}

enum ServeTask {
    Message(Value),
    Failure(CodemodeError),
    Deferred(Box<dyn FnOnce()>),
}

#[derive(Clone)]
pub struct ServeSink {
    queue: Rc<RefCell<VecDeque<ServeTask>>>,
}

impl ServeSink {
    fn new() -> ServeSink {
        ServeSink { queue: Rc::new(RefCell::new(VecDeque::new())) }
    }
}

impl LauncherSink for ServeSink {
    fn message(&self, message: Value) {
        self.queue.borrow_mut().push_back(ServeTask::Message(message));
    }

    fn failure(&self, error: CodemodeError) {
        self.queue.borrow_mut().push_back(ServeTask::Failure(error));
    }

    fn defer(&self, task: Box<dyn FnOnce()>) {
        self.queue.borrow_mut().push_back(ServeTask::Deferred(task));
    }

    fn clone_box(&self) -> Rc<dyn LauncherSink> {
        Rc::new(self.clone())
    }
}

struct ServeInternals {
    exchange: Rc<dyn Exchange>,
    channel: Option<Rc<dyn VmChannel>>,
    ended: bool,
    buffered: Vec<RemoteMessage>,
    buffered_chars: f64,
    unsent: Vec<HostToWorkerMessage>,
    pending_slots: Vec<Rc<ReplySlot>>,
}

impl ServeInternals {
    fn take_buffer(&mut self) -> Vec<RemoteMessage> {
        self.buffered_chars = 0.0;
        std::mem::take(&mut self.buffered)
    }

    fn end(&mut self, terminal: Option<RemoteMessage>) {
        if self.ended {
            return;
        }
        self.ended = true;
        let mut batch = self.take_buffer();
        if let Some(terminal) = terminal {
            batch.push(terminal);
        }
        let _ = self.exchange.send(batch, Rc::new(ReplySlot::default()));
        if let Some(channel) = &self.channel {
            let _ = channel.stop();
        }
    }

    fn reply(&mut self, message: RemoteReply) {
        if self.ended {
            return;
        }
        match message {
            RemoteReply::Null => {}
            RemoteReply::Stop => self.end(None),
            RemoteReply::Result(result) => {
                if let Some(channel) = &self.channel {
                    channel.post(&result);
                } else {
                    self.unsent.push(result);
                }
            }
        }
    }

    fn flush_batch(&mut self, batch: Vec<RemoteMessage>) {
        let slot = Rc::new(ReplySlot::default());
        self.pending_slots.push(slot.clone());
        let status = self.exchange.send(batch, slot);
        if status == ExchangeStatus::Failed {
            self.end(None);
        }
    }

    fn on_message(&mut self, typed: WorkerToHostMessage) {
        if self.ended {
            return;
        }
        match &typed {
            WorkerToHostMessage::Output { item } => {
                // item.type === "text" ? item.text.length : item.data.length
                // (.length JS = UTF-16 — js_string_length).
                let chars = match item {
                    Some(Value::Object(m)) => {
                        let field = if m.get("type").and_then(Value::as_str) == Some("text") {
                            m.get("text")
                        } else {
                            m.get("data")
                        };
                        field.and_then(Value::as_str).map_or(0.0, |s| js_string_length(s) as f64)
                    }
                    _ => 0.0,
                };
                self.buffered.push(RemoteMessage::Vm(typed.clone()));
                self.buffered_chars += chars;
                if self.buffered.len() as f64 >= FLUSH_ITEMS || self.buffered_chars >= FLUSH_CHARS {
                    let batch = self.take_buffer();
                    self.flush_batch(batch);
                }
            }
            WorkerToHostMessage::Started { .. } => {
                self.buffered.push(RemoteMessage::Vm(typed.clone()));
            }
            WorkerToHostMessage::Call { .. } | WorkerToHostMessage::Idle { .. } => {
                let mut batch = self.take_buffer();
                batch.push(RemoteMessage::Vm(typed.clone()));
                self.flush_batch(batch);
            }
            // done / crash — terminal.
            _ => self.end(Some(RemoteMessage::Vm(typed.clone()))),
        }
    }

    fn on_failure(&mut self, error: CodemodeError) {
        self.end(Some(RemoteMessage::Failure(error)));
    }
}

pub struct ServeRemote {
    sink: ServeSink,
    internals: Rc<RefCell<ServeInternals>>,
}

impl ServeRemote {
    pub fn pump(&self) {
        loop {
            let ready: Vec<RemoteReply> = {
                let mut internals = self.internals.borrow_mut();
                let mut ready = Vec::new();
                let mut i = 0;
                while i < internals.pending_slots.len() {
                    if let Some(reply) = internals.pending_slots[i].take() {
                        ready.push(reply);
                        internals.pending_slots.remove(i);
                    } else {
                        i += 1;
                    }
                }
                ready
            };
            for reply in ready {
                self.internals.borrow_mut().reply(reply);
            }
            let Some(task) = self.sink.queue.borrow_mut().pop_front() else { break };
            match task {
                ServeTask::Message(value) => {
                    if let Some(parsed) =
                        crate::runtime::protocol::parse_worker_to_host(&value)
                    {
                        self.internals.borrow_mut().on_message(parsed);
                    }
                }
                ServeTask::Failure(error) => self.internals.borrow_mut().on_failure(error),
                ServeTask::Deferred(task) => task(),
            }
        }
    }

    pub fn is_done(&self) -> bool {
        self.internals.borrow().ended
    }
}

pub fn serve_codemode_remote(
    request: CodemodeRemoteRequest,
    exchange: Rc<dyn Exchange>,
    options: &CodemodeServeOptions,
) -> ServeRemote {
    let (budget, memory_limit_bytes) = clamp_serve_limits(
        request.interrupt_budget,
        options.max_interrupt_budget,
        request.data.memory_limit_bytes,
        options.max_memory_limit_bytes,
    );
    let mut data = request.data.clone();
    data.memory_limit_bytes = memory_limit_bytes;

    let sink = ServeSink::new();
    let internals = Rc::new(RefCell::new(ServeInternals {
        exchange,
        channel: None,
        ended: false,
        buffered: Vec::new(),
        buffered_chars: 0.0,
        unsent: Vec::new(),
        pending_slots: Vec::new(),
    }));

    let launch = inline_launcher(options.engine.clone(), budget);
    let launch_result = launch.launch(&data, &sink);
    match launch_result {
        Ok(started) => {
            let mut st = internals.borrow_mut();
            st.channel = Some(started.clone());
            if st.ended {
                drop(st);
                let _ = started.stop();
            } else {
                for message in std::mem::take(&mut st.unsent) {
                    started.post(&message);
                }
            }
        }
        Err(error) => {
            internals.borrow_mut().on_failure(CodemodeError::new(ErrorKind::Sandbox, error));
        }
    }

    ServeRemote { sink, internals }
}

pub fn remote_launcher(
    remote: Rc<dyn Fn() -> Result<Rc<dyn CodemodeRemote>, String>>,
    interrupt_budget: Option<f64>,
) -> impl VmLauncher {
    RemoteLauncher { remote, interrupt_budget }
}

struct RemoteLauncher {
    remote: Rc<dyn Fn() -> Result<Rc<dyn CodemodeRemote>, String>>,
    interrupt_budget: Option<f64>,
}

impl VmLauncher for RemoteLauncher {
    fn launch(&self, data: &VmStartData, events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String> {
        let stopped = Rc::new(Cell::new(false));
        let settled = Rc::new(Cell::new(false));
        let waiting: Rc<RefCell<Vec<(Value, Rc<ReplySlot>)>>> = Rc::new(RefCell::new(Vec::new()));

        let exchange: Rc<dyn Exchange> = {
            let stopped = stopped.clone();
            let settled = settled.clone();
            let waiting = waiting.clone();
            let sink = events.clone_box();
            Rc::new(ClientExchange { stopped, settled, waiting, sink })
        };

        let target = match (self.remote)() {
            Ok(t) => t,
            Err(error) => {
                return Err(format!("Failed to reach the remote sandbox: {error}"));
            }
        };
        let request = match self.interrupt_budget {
            None => CodemodeRemoteRequest { data: data.clone(), interrupt_budget: None },
            Some(budget) => CodemodeRemoteRequest { data: data.clone(), interrupt_budget: Some(budget) },
        };
        // Promise.resolve().then(() => target.execute(...)).then(ok, err)
        let execute_result = target.execute(&request, exchange);
        let stopped_err = stopped.clone();
        match execute_result {
            Ok(()) => {
                if !settled.get() && !stopped_err.get() {
                    events.failure(CodemodeError::new(
                        ErrorKind::Sandbox,
                        "Remote sandbox returned before the script settled",
                    ));
                }
            }
            Err(error) => {
                if !stopped_err.get() {
                    events.failure(CodemodeError::new(
                        ErrorKind::Sandbox,
                        format!("Remote sandbox failed: {error}"),
                    ));
                }
            }
        }

        Ok(Rc::new(RemoteChannel { stopped, waiting }))
    }
}

struct ClientExchange {
    stopped: Rc<Cell<bool>>,
    settled: Rc<Cell<bool>>,
    waiting: Rc<RefCell<Vec<(Value, Rc<ReplySlot>)>>>,
    sink: Rc<dyn LauncherSink>,
}

impl Exchange for ClientExchange {
    fn send(&self, messages: Vec<RemoteMessage>, slot: Rc<ReplySlot>) -> ExchangeStatus {
        if self.stopped.get() {
            slot.set(RemoteReply::Stop);
            return ExchangeStatus::Completed;
        }
        let call_id = messages.iter().find_map(|m| match m {
            RemoteMessage::Vm(w) => match w {
                WorkerToHostMessage::Call { id, .. } => Some(id.clone()),
                _ => None,
            },
            RemoteMessage::Failure(_) => None,
        });
        match &call_id {
            Some(id) => self.waiting.borrow_mut().push((id.clone(), slot.clone())),
            None => slot.set(RemoteReply::Null),
        }
        for message in messages {
            match message {
                RemoteMessage::Failure(error) => {
                    self.settled.set(true);
                    self.sink.failure(error);
                }
                RemoteMessage::Vm(w) => {
                    self.sink
                        .message(crate::runtime::engine::worker_to_host_value(&w));
                    if matches!(
                        &w,
                        WorkerToHostMessage::Done { .. } | WorkerToHostMessage::Crash { .. }
                    ) {
                        self.settled.set(true);
                    }
                }
            }
        }
        match call_id {
            Some(id) => ExchangeStatus::WaitingCall(id),
            None => ExchangeStatus::Completed,
        }
    }
}

struct RemoteChannel {
    stopped: Rc<Cell<bool>>,
    waiting: Rc<RefCell<Vec<(Value, Rc<ReplySlot>)>>>,
}

impl VmChannel for RemoteChannel {
    fn post(&self, message: &HostToWorkerMessage) {
        let mut waiting = self.waiting.borrow_mut();
        let Some(idx) = waiting.iter().position(|(id, _)| id == &message.id) else { return };
        let (_, slot) = waiting.remove(idx);
        slot.set(RemoteReply::Result(message.clone()));
    }

    fn stop(&self) -> Result<(), String> {
        self.stopped.set(true);
        let mut waiting = self.waiting.borrow_mut();
        for (_, slot) in waiting.drain(..) {
            slot.set(RemoteReply::Stop);
        }
        Ok(())
    }
}

pub struct RemoteCodemodeSandbox {
    pub base: CodemodeSandboxBase,
}

impl RemoteCodemodeSandbox {
    pub fn new(
        remote: Rc<dyn Fn() -> Result<Rc<dyn CodemodeRemote>, String>>,
        options: SandboxOptions,
        interrupt_budget: Option<f64>,
    ) -> Result<RemoteCodemodeSandbox, String> {
        Ok(RemoteCodemodeSandbox {
            base: CodemodeSandboxBase::new(options, Rc::new(remote_launcher(remote, interrupt_budget)))?,
        })
    }
}
