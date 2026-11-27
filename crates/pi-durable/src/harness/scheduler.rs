use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use pi_chord::context::{with_abort_signal, with_cancel, without_abort_signal, CancelHandle, Context};
use serde_json::{json, Map, Value};

use crate::errors::{error_message, JsError, ReadOnlySession, ThrownValue};
use crate::harness::agent::DEFAULT_RESTART_LIMIT;
use crate::harness::compaction::{
    CompactionAgent, CompactionCheckpoint, CompactionHookInput, CompactionInput, CompactionNext,
    CompactionRetryPolicy, CompactionRuntime, CompactionSettings, HookDecision, ModelCapabilities, ModelRef,
    RunningCompaction,
};
use crate::harness::context::{read_context_from, ContextRange, ContextViewWire};
use crate::harness::generation::{
    DriverTool, GenerationAgent, GenerationCheckpoint, GenerationModelCaps, GenerationNext, GenerationRuntime,
    GenerationSettings, OutcomeWire, ReportFrom, RunningGeneration, SectionBody, SectionSpec, StreamFixture,
};
use crate::harness::harness::{BoundConversation, SharedStorage};
use crate::harness::inbox::{QueueMode, QueueModes};
use crate::harness::live::{COMPACTION_TASK_KIND, GENERATION_TASK_KIND, TOOL_TASK_KIND};
use crate::harness::provider::{ensure_provider_session_id, ProviderRuntime};
use crate::harness::registry::{AnyTask, RegistrySnapshot};
use crate::harness::task_graph::BlockedReason;
use crate::harness::util::{closed_error, scan_all, Waiter, Waiters};
use crate::session::transaction::Transaction;
use crate::session::{
    cancellation_error, DocumentWatch, HostTimer, ObservedCommit, SessionContext, SessionImpl, TransactionScope,
};
use crate::types::{
    ConversationId, EntryId, Id, JsonObject, StorageWrite, SubmissionStatus, TaskId, TaskOutcome, TaskOutcomeError,
    TaskQuery, TaskRecord, TaskState, TaskStatus,
};

/// `SCAN_PAGE_SIZE` (scheduler.ts:67).
const SCAN_PAGE_SIZE: f64 = 256.0;

const LIVE_STATUSES: [TaskStatus; 5] = [
    TaskStatus::Pending,
    TaskStatus::Running,
    TaskStatus::Waiting,
    TaskStatus::Sleeping,
    TaskStatus::Completing,
];

fn checkpoint_phase(checkpoint: &Value) -> Option<String> {
    checkpoint.get("phase").and_then(Value::as_str).map(str::to_string)
}

/// `Resolution` (scheduler.ts:97-99).
enum Resolution {
    Ready { task: Rc<AnyTask>, record: TaskRecord },
    Blocked { reason: BlockedReason },
}

enum Fit {
    Task { task: Rc<AnyTask>, migrates: bool },
    Reason { reason: BlockedReason, error: Option<ThrownValue> },
}

/// `PhaseResult` (scheduler.ts:147).
struct PhaseResult {
    checkpoint: Value,
    failure: Option<ThrownValue>,
}

/// `Decision` (scheduler.ts:150) — `boolean | { fault: unknown }`.
enum Decision {
    End,
    Continue,
    Fault(ThrownValue),
}

pub type SchedulerOutcome = TaskOutcome;

pub struct InvocationBinding {
    pub signal: pi_chord::context::AbortState,
    pub check: Rc<dyn Fn() -> Result<(), ThrownValue>>,
}

/// `TaskNode` (scheduler.ts:159) — field ownership immutable task.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskNode {
    pub conversation_id: ConversationId,
    pub owner: Option<TaskId>,
    pub background: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Up {
    Task(TaskId),
    Conversation(ConversationId),
}

/// `Step` (scheduler.ts:165-168).
enum Step {
    Task { id: TaskId, node: TaskNode },
    Conversation(ConversationId),
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Task(TaskId),
    Conversation(ConversationId),
}

fn conversation_node(id: ConversationId) -> Node {
    Node::Conversation(id)
}

/// `conversationOf(node)` — `Number(node.slice(1))`.
fn conversation_of(node: &Node) -> ConversationId {
    match node {
        Node::Conversation(id) => *id,
        Node::Task(_) => unreachable!("conversationOf on task node"),
    }
}

fn parent_node(node: &TaskNode) -> Node {
    match node.owner {
        Some(owner) => Node::Task(owner),
        None => conversation_node(node.conversation_id),
    }
}

/// `Scope` (scheduler.ts:195).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scope {
    Conversation(ConversationId),
    Roots,
}

struct Overlay {
    tasks: Vec<(TaskId, TaskRecord)>,
    edges: Vec<(ConversationId, Option<TaskId>)>,
    links: RefCell<Option<Rc<Vec<(Node, Vec<Node>)>>>>,
}

pub struct Invocation {
    pub task_id: TaskId,
    pub kind: String,
    pub extension: Option<String>,
    pub conversation_id: ConversationId,
    pub mode: InvocationMode,
    /// `AbortController` → [`CancelHandle`].
    pub controller: CancelHandle,
    pub context: RefCell<SessionContext>,
    pub links: RefCell<Option<Vec<Value>>>,
    pub record: RefCell<Option<TaskRecord>>,
    pub fault: RefCell<Option<SchedulerOutcome>>,
    pub watches: RefCell<Vec<DocumentWatch>>,
    pub timers: RefCell<Vec<usize>>,
    pub ended: Cell<bool>,
    pub done: Waiter<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocationMode {
    Run,
    Abort,
}

pub struct Phase {
    snapshot: RefCell<Rc<RegistrySnapshot>>,
    task: Rc<AnyTask>,
    agent: RefCell<Option<Waiter<Value>>>,
}

/// `Reservation` (scheduler.ts:137-141).
#[derive(Clone)]
struct Reservation {
    invocation: Rc<Invocation>,
    task: Rc<AnyTask>,
    snapshot: Rc<RegistrySnapshot>,
}

struct ReportedTask {
    task: Option<Rc<AnyTask>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Reconcile,
    Drain,
    Wake,
    /// `queueMicrotask(() => this.#notifyBlocked())`.
    NotifyBlocked,
}

// ─────────────────────────────────────────────────────────────────────────
// Boundary host
// ─────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct RegistryReader {
    pub snapshot: Rc<dyn Fn() -> Result<Rc<RegistrySnapshot>, ThrownValue>>,
    pub subscribe: Rc<dyn Fn(Rc<dyn Fn()>) -> usize>,
    pub unsubscribe: Rc<dyn Fn(usize)>,
}

#[derive(Clone)]
pub struct SchedulerMetrics {
    /// `upDownCounter("pi.durable.tasks.active").add(delta, attrs)`.
    pub up_down_add: Rc<dyn Fn(f64, &Value)>,
    /// `histogram("pi.durable.phase.duration").record(value, attrs, span)`.
    pub histogram_record: Rc<dyn Fn(f64, &Value)>,
}

impl SchedulerMetrics {
    pub fn noop() -> SchedulerMetrics {
        SchedulerMetrics {
            up_down_add: Rc::new(|_delta: f64, _attrs: &Value| {}),
            histogram_record: Rc::new(|_value: f64, _attrs: &Value| {}),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerTimerJob {
    /// Foreground `#armTimer` — `#wakeDue()` + `#kick()`.
    SleepTimer,
    /// Background `#scheduleExpiry` — `#settleIdle()`.
    ExpiryTimer,
}

#[derive(Debug, Clone)]
pub struct SchedulerPendingTimer {
    pub job: SchedulerTimerJob,
    pub delay: f64,
    pub background: bool,
    pub disarmed: bool,
}

pub struct SchedulerTimers {
    host: HostTimer,
    reported: bool,
    pending: Vec<SchedulerPendingTimer>,
    report: Rc<dyn Fn(ThrownValue)>,
}

impl SchedulerTimers {
    fn new(host: HostTimer, report: Rc<dyn Fn(ThrownValue)>) -> SchedulerTimers {
        SchedulerTimers { host, reported: false, pending: Vec::new(), report }
    }

    fn foreground(&mut self, job: SchedulerTimerJob, delay: f64) -> usize {
        match self.host {
            HostTimer::Native => {}
            HostTimer::Decline => {
                if !self.reported {
                    self.reported = true;
                    (self.report)(plain_error(
                        "HarnessOptions.setTimer declined a timer that paces work; using setTimeout",
                    ));
                }
            }
        }
        self.pending.push(SchedulerPendingTimer { job, delay, background: false, disarmed: false });
        self.pending.len() - 1
    }

    fn background(&mut self, job: SchedulerTimerJob, delay: f64) -> Option<usize> {
        match self.host {
            HostTimer::Native => {
                self.pending.push(SchedulerPendingTimer { job, delay, background: true, disarmed: false });
                Some(self.pending.len() - 1)
            }
            HostTimer::Decline => None,
        }
    }

    fn disarm(&mut self, token: usize) {
        if let Some(timer) = self.pending.get_mut(token) {
            timer.disarmed = true;
        }
    }

    pub fn pending_timers(&self) -> Vec<SchedulerPendingTimer> {
        self.pending.iter().filter(|timer| !timer.disarmed).cloned().collect()
    }
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message: message.into() })
}

pub struct TaskSchedulerOptions {
    pub metrics: SchedulerMetrics,
    pub session: Option<SessionImpl>,
    pub storage: SharedStorage,
    pub registry: RegistryReader,
    pub models: Rc<dyn Fn() -> Value>,
    pub agent: Rc<dyn Fn(ConversationId, &Rc<RegistrySnapshot>, &SessionContext) -> Result<Value, ThrownValue>>,
    pub settings: Rc<dyn Fn() -> Result<Option<Value>, ThrownValue>>,
    /// `env: (conversationId, context) => Promise<ExecutionEnv | undefined>`.
    pub env: Rc<dyn Fn(ConversationId, &SessionContext) -> Result<Option<Value>, ThrownValue>>,
    pub now: Rc<dyn Fn() -> f64>,
    pub on_wake: Option<Rc<dyn Fn(&Value) -> Result<(), ThrownValue>>>,
    pub timers: HostTimer,
    pub write_at_close: Rc<dyn Fn(&dyn Fn() -> Result<Vec<StorageWrite>, ThrownValue>) -> Result<(), ThrownValue>>,
    pub report: Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>)>,
    /// `settleOutcome(tx, record, outcome)` — harness cleanup outcome
    /// scheduler (`settleSchedulerOutcome` live.ts).
    pub settle_outcome: Rc<dyn Fn(&mut Transaction, &TaskRecord, &SchedulerOutcome) -> Result<(), ThrownValue>>,
    /// `withdrawInputs(tx, conversationId)`.
    pub withdraw_inputs: Rc<dyn Fn(&mut Transaction, ConversationId) -> Result<(), ThrownValue>>,
    /// `conversation(id, binding, context)` — handle invocation-bound.
    pub conversation: Rc<dyn Fn(ConversationId, &InvocationBinding, &SessionContext) -> Result<Option<BoundConversation>, ThrownValue>>,
    pub context: SessionContext,
    pub read_only: bool,
}

// ─────────────────────────────────────────────────────────────────────────
// TaskScheduler
// ─────────────────────────────────────────────────────────────────────────

struct KeptContext {
    range: ContextRange,
    idle_since: Option<f64>,
}

/// `TaskScheduler` (scheduler.ts:259-2383).
pub struct TaskScheduler {
    metrics: SchedulerMetrics,
    session: RefCell<Option<SessionImpl>>,
    storage: SharedStorage,
    registry: RegistryReader,
    models: Rc<dyn Fn() -> Value>,
    agent: Rc<dyn Fn(ConversationId, &Rc<RegistrySnapshot>, &SessionContext) -> Result<Value, ThrownValue>>,
    settings: Rc<dyn Fn() -> Result<Option<Value>, ThrownValue>>,
    env: Rc<dyn Fn(ConversationId, &SessionContext) -> Result<Option<Value>, ThrownValue>>,
    now: Rc<dyn Fn() -> f64>,
    on_wake: Option<Rc<dyn Fn(&Value) -> Result<(), ThrownValue>>>,
    timers: RefCell<SchedulerTimers>,
    write_at_close: Rc<dyn Fn(&dyn Fn() -> Result<Vec<StorageWrite>, ThrownValue>) -> Result<(), ThrownValue>>,
    report: Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>)>,
    settle_outcome: Rc<dyn Fn(&mut Transaction, &TaskRecord, &SchedulerOutcome) -> Result<(), ThrownValue>>,
    withdraw_inputs: Rc<dyn Fn(&mut Transaction, ConversationId) -> Result<(), ThrownValue>>,
    conversation: Rc<dyn Fn(ConversationId, &InvocationBinding, &SessionContext) -> Result<Option<BoundConversation>, ThrownValue>>,
    context: SessionContext,
    read_only: bool,

    resumed: RefCell<Vec<TaskId>>,
    live: RefCell<Vec<(TaskId, TaskRecord)>>,
    contexts: RefCell<Vec<(ConversationId, KeptContext)>>,
    expiry: RefCell<Option<(f64, usize)>>,
    invocations: RefCell<Vec<(TaskId, Rc<Invocation>)>>,
    /// `#taskWaiters` — waiter SettledTask per task.
    task_waiters: RefCell<Waiters<TaskId, Value>>,
    idle_waiters: RefCell<Waiters<Option<ConversationId>, ()>>,
    failed_migrations: RefCell<Vec<(TaskId, Rc<AnyTask>, ThrownValue)>>,
    edges: RefCell<Vec<(ConversationId, Option<TaskId>)>>,
    settled: RefCell<Vec<(TaskId, TaskNode)>>,
    drop_queue: RefCell<Vec<Node>>,
    below: RefCell<Vec<(Node, Vec<Node>)>>,
    roots: RefCell<Vec<ConversationId>>,
    unloaded: RefCell<Vec<TaskId>>,
    intent: RefCell<Vec<TaskId>>,
    runnable: RefCell<Vec<TaskId>>,
    finalize_checks: RefCell<Vec<TaskId>>,
    waiters: RefCell<Vec<(TaskId, Vec<TaskId>)>>,
    fail_fast_checks: RefCell<Vec<TaskId>>,
    abandoned: RefCell<Vec<TaskId>>,
    sleeping: RefCell<Vec<TaskId>>,
    timer: RefCell<Option<(f64, usize)>>,
    last_wake: RefCell<Option<Value>>,
    wake_scheduled: Cell<bool>,
    /// `#blockedListeners` — token → listener (Set JS: insertion + delete).
    blocked_listeners: RefCell<Vec<(usize, Rc<dyn Fn()>)>>,
    next_blocked_token: Cell<usize>,
    snapshot_reported: Cell<bool>,
    parked_tasks: RefCell<Vec<TaskId>>,
    reconcile_scheduled: Cell<bool>,
    reconciling_work: Cell<f64>,
    sweep_scheduled: Cell<bool>,
    cascade_pending: Cell<bool>,
    /// Token unsubscribe registry.
    unsubscribe_registry: RefCell<Option<usize>>,
    enabled: Cell<bool>,
    closing: Cell<bool>,
    dirty: Cell<bool>,
    draining: Cell<bool>,
    jobs: RefCell<VecDeque<Job>>,
    self_weak: RefCell<Weak<TaskScheduler>>,
}

impl TaskScheduler {
    pub fn new(options: TaskSchedulerOptions) -> Rc<TaskScheduler> {
        let scheduler = Rc::new(TaskScheduler {
            metrics: options.metrics,
            session: RefCell::new(options.session),
            storage: options.storage,
            registry: options.registry,
            models: options.models,
            agent: options.agent,
            settings: options.settings,
            env: options.env,
            now: options.now,
            on_wake: options.on_wake,
            timers: RefCell::new(SchedulerTimers::new(options.timers, {
                let report = options.report.clone();
                Rc::new(move |error: ThrownValue| {
                    report(
                        &error,
                        &json!({ "type": "host_error", "callback": "setTimer" }),
                        None,
                    );
                })
            })),
            write_at_close: options.write_at_close,
            report: options.report,
            settle_outcome: options.settle_outcome,
            withdraw_inputs: options.withdraw_inputs,
            conversation: options.conversation,
            context: options.context,
            read_only: options.read_only,
            resumed: RefCell::new(Vec::new()),
            live: RefCell::new(Vec::new()),
            contexts: RefCell::new(Vec::new()),
            expiry: RefCell::new(None),
            invocations: RefCell::new(Vec::new()),
            task_waiters: RefCell::new(Waiters::new()),
            idle_waiters: RefCell::new(Waiters::new()),
            failed_migrations: RefCell::new(Vec::new()),
            edges: RefCell::new(Vec::new()),
            settled: RefCell::new(Vec::new()),
            drop_queue: RefCell::new(Vec::new()),
            below: RefCell::new(Vec::new()),
            roots: RefCell::new(Vec::new()),
            unloaded: RefCell::new(Vec::new()),
            intent: RefCell::new(Vec::new()),
            runnable: RefCell::new(Vec::new()),
            finalize_checks: RefCell::new(Vec::new()),
            waiters: RefCell::new(Vec::new()),
            fail_fast_checks: RefCell::new(Vec::new()),
            abandoned: RefCell::new(Vec::new()),
            sleeping: RefCell::new(Vec::new()),
            timer: RefCell::new(None),
            last_wake: RefCell::new(None),
            wake_scheduled: Cell::new(false),
            blocked_listeners: RefCell::new(Vec::new()),
            next_blocked_token: Cell::new(1),
            snapshot_reported: Cell::new(false),
            parked_tasks: RefCell::new(Vec::new()),
            reconcile_scheduled: Cell::new(false),
            reconciling_work: Cell::new(0.0),
            sweep_scheduled: Cell::new(false),
            cascade_pending: Cell::new(false),
            unsubscribe_registry: RefCell::new(None),
            enabled: Cell::new(false),
            closing: Cell::new(false),
            dirty: Cell::new(false),
            draining: Cell::new(false),
            jobs: RefCell::new(VecDeque::new()),
            self_weak: RefCell::new(Weak::new()),
        });
        *scheduler.self_weak.borrow_mut() = Rc::downgrade(&scheduler);
        scheduler
    }

    pub fn attach_session(&self, session: &SessionImpl) {
        *self.session.borrow_mut() = Some(session.clone());
    }

    pub fn session_handle(&self) -> Option<SessionImpl> {
        self.session.borrow().clone()
    }

    fn session(&self) -> SessionImpl {
        self.session.borrow().clone().expect("scheduler session attached")
    }

    pub fn pump(&self) {
        self.pump_jobs();
    }

    pub fn open(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        {
            let session = self.session();
            let scheduler = self.self_rc();
            session
                .observe_commits(Rc::new(
                    move |publication: &ObservedCommit, _ctx: &SessionContext| {
                        scheduler.observe(publication);
                    },
                ))
                .map_err(|error| error)?;
            let scheduler = self.self_rc();
            session
                .subscribe_close(Rc::new(move |_failure: Option<ThrownValue>| {
                    scheduler.seal();
                }))
                .map_err(|error| error)?;
        }
        let token = (self.registry.subscribe)({
            let scheduler = self.self_rc();
            Rc::new(move || {
                scheduler.notify_blocked();
                scheduler.kick();
            })
        });
        *self.unsubscribe_registry.borrow_mut() = Some(token);
        let limit = self.restart_limit();
        let parked: Rc<RefCell<Vec<TaskRecord>>> = Rc::new(RefCell::new(Vec::new()));
        let session = self.session();
        session
            .commit_with(
                {
                    let scheduler = self.self_rc();
                    let parked = Rc::clone(&parked);
                    move |tx: &mut Transaction| {
                        let mut scans: Vec<Vec<TaskRecord>> = Vec::new();
                        for status in LIVE_STATUSES {
                            let query =
                                TaskQuery { status: Some(status), ..TaskQuery::default() };
                            let items = scan_all(|cursor: Option<&crate::types::Cursor>| {
                                tx.scan_tasks(&query, SCAN_PAGE_SIZE, cursor)
                            })?;
                            scheduler.pump_jobs();
                            scans.push(items);
                        }
                        for records in &scans {
                            for record in records {
                                scheduler.track(None, record.clone());
                                scheduler.resumed.borrow_mut().push(record.base.id);
                                if scheduler.read_only {
                                    continue;
                                }
                                if record.base.abandon_on_restart == Some(true) {
                                    scheduler.abandoned.borrow_mut().push(record.base.id);
                                }
                                if record.state.is_running() {
                                    let checkpoint = task_checkpoint(record);
                                    let restarts = record.base.restarts.unwrap_or(0.0) + 1.0;
                                    let pending =
                                        with_state(record, TaskState::Pending { checkpoint });
                                    let mut pending = progressed(&pending);
                                    pending.base.restarts = Some(restarts);
                                    tx.set_task(pending)?;
                                    if restarts >= limit && !record.base.abort_requested {
                                        parked.borrow_mut().push(record.clone());
                                    }
                                }
                                if state_waiting_policy_fail_fast(&record.state) {
                                    scheduler.fail_fast_checks.borrow_mut().push(record.base.id);
                                }
                            }
                        }
                        Ok(())
                    }
                },
                context,
                TransactionScope::default(),
                None,
            )
            .map_err(|error| error)?;
        self.pump_jobs();
        for record in parked.borrow().iter() {
            let restarts = record.base.restarts.unwrap_or(0.0) + 1.0;
            let error = plain_error(format!(
                "Task {} ({}) was cut off {} times without progress; it is parked until retryTask()",
                record.base.id, record.base.kind, restarts
            ));
            (self.report)(
                &error,
                &{
                    let mut info = Map::new();
                    info.insert("type".to_string(), json!("task_parked"));
                    for (key, value) in self.about_task_owned(record) {
                        info.insert(key, value);
                    }
                    Value::Object(info)
                },
                None,
            );
        }
        if self.read_only {
            return Ok(());
        }
        self.cascade_pending.set(true);
        self.schedule_reconcile();
        self.schedule_wake();
        Ok(())
    }

    pub fn resume(&self) -> Result<(), ThrownValue> {
        if self.read_only {
            let error = ReadOnlySession { what: "running tasks".to_string() };
            return Err(ThrownValue::Error(JsError { name: error.name().to_string(), message: error.message() }));
        }
        self.enabled.set(true);
        self.wake_due();
        self.kick();
        Ok(())
    }

    /// `retry(id, context)` (scheduler.ts:445-454).
    pub fn retry(&self, id: TaskId, context: &SessionContext) -> Result<(), ThrownValue> {
        let session = self.session();
        let scheduler = self.self_rc();
        session
            .commit_with(
                move |tx: &mut Transaction| {
                    let current = tx.task(id)?;
                    let Some(current) = current else {
                        return Err(plain_error(format!("Task {} does not exist", id)));
                    };
                    let parked = if current.state.is_terminal() || current.state.is_completing() {
                        false
                    } else {
                        scheduler.parked_task(&current)
                    };
                    if !parked {
                        return Ok(());
                    }
                    tx.set_task(progressed(&current))
                },
                context,
                TransactionScope::default(),
                None,
            )
            .map_err(|error| error)?;
        self.pump_jobs();
        self.resume()?;
        Ok(())
    }

    pub fn blocked_reason(&self, record: &Value) -> Option<Value> {
        let status = record.get("status").and_then(Value::as_str).unwrap_or("");
        if matches!(status, "running" | "completing" | "terminal") {
            return None;
        }
        let abort_requested = record.get("abortRequested").and_then(Value::as_bool).unwrap_or(false);
        let abort_reason = record.get("abortReason").and_then(Value::as_str);
        if abort_requested && abort_reason.is_none() {
            return None;
        }
        if parked_wire(abort_requested, record.get("restarts"), self.restart_limit()) {
            return Some(json!("restart_limit"));
        }
        let Ok(snapshot) = (self.registry.snapshot)() else {
            if !self.snapshot_reported.get() {
                (self.report)(
                    &plain_error(REGISTRY_SNAPSHOT_FAILED.to_string()),
                    &json!({ "type": "host_error", "callback": "registry" }),
                    None,
                );
            }
            self.snapshot_reported.set(true);
            return None;
        };
        let kind = record.get("kind").and_then(Value::as_str).unwrap_or("");
        let version = record.get("version").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let id = record.get("id").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let fit = self.fit(id, version, snapshot.task(kind));
        match fit {
            Fit::Reason { reason, .. } => Some(json!(reason_wire(&reason))),
            Fit::Task { task, migrates } => {
                if migrates && definition_migrate(&task).is_none() {
                    Some(json!("migration_failed"))
                } else {
                    None
                }
            }
        }
    }

    pub fn subscribe_blocked(&self, listener: Rc<dyn Fn()>) -> usize {
        let token = self.next_blocked_token.get();
        self.next_blocked_token.set(token + 1);
        self.blocked_listeners.borrow_mut().push((token, listener));
        token
    }

    pub fn unsubscribe_blocked(&self, token: usize) {
        self.blocked_listeners.borrow_mut().retain(|(existing, _)| *existing != token);
    }

    pub fn wake(&self) -> Value {
        if self.read_only {
            return json!({ "active": false });
        }
        let now = (self.now)();
        let mut active =
            !self.invocations.borrow().is_empty() || self.reconciling_work.get() > 0.0 || self.reconcile_work();
        let mut at: Option<f64> = None;
        let mut snapshot: Option<Rc<RegistrySnapshot>> = None;
        let mut snapshot_failed = false;
        for (_, record) in self.live.borrow().clone() {
            if record.state.is_completing() {
                continue;
            }
            if let Some(on) = state_waiting_on(&record.state) {
                if !record.base.abort_requested && on.iter().any(|id| self.live_has(*id)) {
                    continue;
                }
            }
            if let Some(until) = state_sleeping_until(&record.state) {
                if !record.base.abort_requested && until > now {
                    at = Some(match at {
                        None => until,
                        Some(current) => {
                            if until < current {
                                until
                            } else {
                                current
                            }
                        }
                    });
                    continue;
                }
            }
            if active {
                continue;
            }
            if self.parked_task(&record) {
                continue;
            }
            if record.base.abort_requested && !self.waiting_on(&record, true).is_empty() {
                continue;
            }
            if !record.base.abort_requested || record.base.abort_reason.is_some() {
                if snapshot.is_none() && !snapshot_failed {
                    match (self.registry.snapshot)() {
                        Ok(found) => snapshot = Some(found),
                        Err(error) => {
                            snapshot_failed = true;
                            (self.report)(&error, &json!({ "type": "host_error", "callback": "registry" }), None);
                        }
                    }
                }
                if let Some(found) = &snapshot {
                    let kind = found.task(&record.base.kind);
                    if matches!(self.fit(record.base.id, record.base.version, kind), Fit::Reason { .. }) {
                        continue;
                    }
                }
            }
            active = true;
        }
        match at {
            None => json!({ "active": active }),
            Some(at) => json!({ "active": active, "at": at }),
        }
    }

    pub fn join(&self) -> Result<(), ThrownValue> {
        let stopped: Vec<Rc<Invocation>> = self.invocations.borrow().iter().map(|(_, i)| i.clone()).collect();
        for invocation in &stopped {
            invocation.controller.cancel(None);
        }
        if stopped.is_empty() {
            return Ok(());
        }
        let scheduler = self.self_rc();
        let stopped = stopped.clone();
        let writes = move || -> Result<Vec<StorageWrite>, ThrownValue> {
            let mut batch = Vec::new();
            for invocation in &stopped {
                let record = scheduler.live_get(invocation.task_id);
                if let Some(record) = record {
                    if record.state.is_running() {
                        let checkpoint = task_checkpoint(&record);
                        let value = with_state(
                            &record,
                            TaskState::Pending { checkpoint },
                        );
                        batch.push(StorageWrite::Task { value });
                    }
                }
            }
            Ok(batch)
        };
        let _ = (self.write_at_close)(&writes);
        Ok(())
    }

    pub fn abort(&self, id: TaskId, context: &SessionContext, keep_restart: bool) -> Result<String, ThrownValue> {
        struct AbortOutcome {
            result: &'static str,
            run_task: Option<TaskId>,
        }
        let session = self.session();
        let scheduler = self.self_rc();
        let marked: AbortOutcome = session
            .commit_with(
                move |tx: &mut Transaction| -> Result<AbortOutcome, ThrownValue> {
                    let current = tx.task(id)?;
                    let Some(current) = current else {
                        return Err(plain_error(format!("Task {} does not exist", id)));
                    };
                    if current.state.is_terminal() {
                        return Ok(AbortOutcome { result: "terminal", run_task: None });
                    }
                    let invocation = scheduler.invocation_of(id);
                    if keep_restart && current.base.abort_reason == Some(crate::types::AbortReason::Restart) {
                        return Ok(AbortOutcome { result: "marked", run_task: None });
                    }
                    if invocation.is_none() && !current.state.is_completing() {
                        scheduler.load_scopes(false)?;
                        if !scheduler.has_owned_live(id, None, None) {
                            let snapshot = (scheduler.registry.snapshot)()?;
                            let resolution = scheduler.resolve(&current, &snapshot);
                            if let Resolution::Blocked { reason } = resolution {
                                scheduler.terminate(
                                    tx,
                                    &current,
                                    TaskOutcome::Orphaned { reason: reason_wire(&reason).to_string() },
                                )?;
                                return Ok(AbortOutcome { result: "marked", run_task: None });
                            }
                        }
                    }
                    if !current.base.abort_requested || current.base.abort_reason.is_some() {
                        tx.set_task(with_abort_mark(&current, None))?;
                    }
                    Ok(AbortOutcome {
                        result: "marked",
                        run_task: invocation.filter(|i| i.mode == InvocationMode::Run).map(|i| i.task_id),
                    })
                },
                context,
                TransactionScope::default(),
                None,
            )
            .map_err(|error| error)?;
        self.pump_jobs();
        if let Some(task_id) = marked.run_task {
            let _ = task_id;
        }
        Ok(marked.result.to_string())
    }

    pub fn wait_for_task_handle(&self, id: TaskId, context: &SessionContext) -> Result<Waiter<Value>, ThrownValue> {
        let session = self.session();
        let scheduler = self.self_rc();
        let context = context.clone();
        session.read_on_line(move || {
            let failure = scheduler.session().failure();
            if scheduler.closing.get() {
                return Err(closed_error(failure.as_ref()));
            }
            if scheduler.live_has(id) {
                let waiter = scheduler.task_waiters.borrow_mut().add(id, &context.context);
                return Ok(waiter);
            }
            let record = scheduler
                .storage
                .borrow_mut()
                .task(id, &context.storage_ctx())
                .map_err(storage_thrown)?;
            match record {
                Some(record) => {
                    let waiter = Waiter::settled(Ok(record_wire(&record)));
                    Ok(waiter)
                }
                None => Err(plain_error(format!("Task {} does not exist", id))),
            }
        })
    }

    pub fn wait_for_task(&self, id: TaskId, context: &SessionContext) -> Result<Value, ThrownValue> {
        let waiter = self.wait_for_task_handle(id, context)?;
        Ok(waiter.result().and_then(|result| result.ok()).unwrap_or(Value::Null))
    }

    pub fn wait_for_idle_handle(
        &self,
        conversation_id: Option<ConversationId>,
        context: &SessionContext,
    ) -> Result<Option<Waiter<()>>, ThrownValue> {
        let failure = self.session().failure();
        if self.closing.get() {
            return Err(closed_error(failure.as_ref()));
        }
        if self.idle(conversation_id) {
            return Ok(None);
        }
        self.schedule_reconcile();
        Ok(Some(self.idle_waiters.borrow_mut().add(conversation_id, &context.context)))
    }

    pub fn wait_for_idle(
        &self,
        conversation_id: Option<ConversationId>,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        match self.wait_for_idle_handle(conversation_id, context)? {
            None => Ok(()),
            Some(waiter) => {
                let _ = waiter;
                Ok(())
            }
        }
    }

    pub fn abort_conversation(
        &self,
        conversation_id: ConversationId,
        background: bool,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        let session = self.session();
        let scheduler = self.self_rc();
        let reached: Vec<TaskId> = session
            .commit_with(
                move |tx: &mut Transaction| -> Result<Vec<TaskId>, ThrownValue> {
                    let queued = scheduler.load_scopes(true)?;
                    let scope = Scope::Conversation(conversation_id);
                    let mut reached: Vec<TaskId> = Vec::new();
                    let walk: Vec<(TaskId, TaskNode, Option<TaskRecord>)> = scheduler.walk_down_collect(
                        &conversation_node(conversation_id),
                        WalkOptions { overlay: None, cross_background: background, enter: None },
                    );
                    for (_id, node, live) in walk {
                        let Some(live) = live else { continue };
                        if node.background && !background {
                            continue;
                        }
                        reached.push(live.base.id);
                        if !live.base.abort_requested || live.base.abort_reason.is_some() {
                            tx.set_task(with_abort_mark(&live, None))?;
                        }
                    }
                    for id in queued {
                        if scheduler.in_scope(Up::Conversation(id), scope, background) == Some(true) {
                            (scheduler.withdraw_inputs)(tx, id)?;
                        }
                    }
                    Ok(reached)
                },
                context,
                TransactionScope::default(),
                None,
            )
            .map_err(|error| error)?;
        self.pump_jobs();
        if background {
            for id in &reached {
                let _ = self.wait_for_task_handle(*id, context)?;
            }
        }
        let _ = self.wait_for_idle_handle(Some(conversation_id), context)?;
        Ok(())
    }

    fn pump_jobs(&self) {
        loop {
            let job = self.jobs.borrow_mut().pop_front();
            let Some(job) = job else { return };
            match job {
                Job::Reconcile => self.reconcile_job(),
                Job::Drain => self.drain_job(),
                Job::Wake => self.wake_job(),
                Job::NotifyBlocked => self.notify_blocked(),
            }
        }
    }
}

#[derive(Default)]
struct WalkOptions<'a> {
    overlay: Option<&'a Overlay>,
    cross_background: bool,
    enter: Option<&'a dyn Fn(TaskId) -> bool>,
}

impl TaskScheduler {
    fn self_rc(&self) -> Rc<TaskScheduler> {
        self.self_weak
            .borrow()
            .upgrade()
            .expect("scheduler alive while listener closure attached")
    }

    // ─── Commit listener (scheduler.ts:638-718 #observe) ──────────────────

    fn observe(&self, publication: &crate::session::ObservedCommit) {
        let crate::session::ObservedCommit::Stored { changes, .. } = publication else { return };
        let mut updated: Vec<TaskRecord> = Vec::new();
        let mut failed: Vec<TaskId> = Vec::new();
        let mut changed = false;
        for change in changes {
            if let crate::types::CommitChange::Table(crate::types::TableCommitChange::Conversation { value }) = change {
                if self.edge_get(value.id).is_none() {
                    self.set_edge(value.id, value.owner.map(|owner| owner.task_id));
                }
            }
        }
        for change in changes {
            let crate::types::CommitChange::Table(crate::types::TableCommitChange::Task { value: record }) = change
            else {
                continue;
            };
            changed = true;
            let previous = self.live_get(record.base.id);
            if failed_outcome(record)
                && !previous.as_ref().map(failed_outcome).unwrap_or(false)
            {
                failed.push(record.base.id);
            }
            self.track(previous.clone(), record.clone());
            if matches!(record.state, TaskState::Terminal { .. }) {
                self.failed_migrations.borrow_mut().retain(|(id, _, _)| *id != record.base.id);
                self.fail_fast_checks.borrow_mut().retain(|id| *id != record.base.id);
                self.task_waiters
                    .borrow_mut()
                    .resolve(&record.base.id, record_wire(record));
                self.schedule_reconcile();
                continue;
            }
            if record.base.abort_requested && !previous.as_ref().map(|p| p.base.abort_requested).unwrap_or(false) {
                self.cascade_pending.set(true);
                if let Some(invocation) = self.invocation_of(record.base.id) {
                    if invocation.mode == InvocationMode::Run {
                        invocation.controller.cancel(None);
                    }
                }
            }
            if previous.as_ref().map(|p| p.base.abort_reason.is_some()).unwrap_or(false)
                && record.base.abort_reason.is_none()
            {
                self.cascade_pending.set(true);
            }
            if record.state.is_completing() {
                if !previous.as_ref().map(|p| p.state.is_completing()).unwrap_or(false) {
                    if cancellation_intent(record) {
                        self.cascade_pending.set(true);
                    }
                    self.schedule_reconcile();
                }
            } else if state_waiting_policy_fail_fast(&record.state)
                && !previous.as_ref().map(|p| p.state.is_waiting()).unwrap_or(false)
            {
                self.fail_fast_checks.borrow_mut().push(record.base.id);
                self.schedule_reconcile();
            }
            if previous.is_none() {
                updated.push(record.clone());
            }
        }
        for id in failed {
            for waiter in self.waiters_of(id).clone() {
                let state = self.live_get(waiter).map(|record| record.state);
                if state.as_ref().map(state_waiting_policy_fail_fast).unwrap_or(false) {
                    self.fail_fast_checks.borrow_mut().push(waiter);
                    self.schedule_reconcile();
                }
            }
        }
        for change in changes {
            let crate::types::CommitChange::Table(crate::types::TableCommitChange::Submission { value }) = change
            else {
                continue;
            };
            if value.status() != SubmissionStatus::Queued {
                continue;
            }
            if !matches!(value.payload, crate::types::SubmissionPayload::Input(_)) {
                continue;
            }
            if self.intent.borrow().is_empty() {
                continue;
            }
            let conversation = value.base.conversation_id;
            if !self.known(&conversation_node(conversation))
                || self.below_cancelled(Up::Conversation(conversation))
            {
                self.cascade_pending.set(true);
            }
        }
        for record in &updated {
            if self.unloaded.borrow().contains(&record.base.id) {
                self.schedule_reconcile();
            } else if !record.base.background
                && !record.base.abort_requested
                && self.below_cancelled(parent_of(record))
            {
                self.cascade_pending.set(true);
            }
        }
        if self.cascade_pending.get() {
            self.schedule_reconcile();
        }
        self.sweep();
        if !changed {
            return;
        }
        self.settle_idle();
        self.kick();
    }

    /// `#contextRetentionMs()` (scheduler.ts:724-731) — settings throw → 0.
    fn context_retention_ms(&self) -> f64 {
        match (self.settings)() {
            Ok(settings) => settings
                .as_ref()
                .and_then(|settings| settings.get("contextRetentionMs"))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
            Err(error) => {
                (self.report)(&error, &json!({ "type": "host_error", "callback": "settings" }), None);
                0.0
            }
        }
    }

    fn settle_idle(&self) {
        let keys = self.idle_waiters.borrow().keys();
        for key in keys {
            if self.idle(key) {
                self.idle_waiters.borrow_mut().resolve(&key, ());
            }
        }
        let now = (self.now)();
        let retention = self.context_retention_ms();
        let keys: Vec<ConversationId> = self.contexts.borrow().iter().map(|(id, _)| *id).collect();
        for conversation_id in keys {
            let expired = {
                let contexts = self.contexts.borrow();
                contexts
                    .iter()
                    .find(|(id, _)| *id == conversation_id)
                    .and_then(|(_, kept)| kept.idle_since)
                    .map(|idle_since| now - idle_since >= retention)
            };
            if expired == Some(true) {
                self.contexts.borrow_mut().retain(|(id, _)| *id != conversation_id);
                continue;
            }
            if !self.idle(Some(conversation_id)) {
                if let Some((_, kept)) =
                    self.contexts.borrow_mut().iter_mut().find(|(id, _)| *id == conversation_id)
                {
                    kept.idle_since = None;
                }
            } else if retention > 0.0 {
                if let Some((_, kept)) =
                    self.contexts.borrow_mut().iter_mut().find(|(id, _)| *id == conversation_id)
                {
                    kept.idle_since = Some(kept.idle_since.unwrap_or(now));
                }
            } else {
                self.contexts.borrow_mut().retain(|(id, _)| *id != conversation_id);
            }
        }
        self.schedule_expiry();
    }

    fn schedule_expiry(&self) {
        let retention = self.context_retention_ms();
        let mut at: Option<f64> = None;
        for (_, kept) in self.contexts.borrow().iter() {
            if let Some(idle_since) = kept.idle_since {
                if at.is_none() || idle_since + retention < at.unwrap() {
                    at = Some(idle_since + retention);
                }
            }
        }
        if let Some((existing_at, _)) = *self.expiry.borrow() {
            if Some(existing_at) == at {
                return;
            }
        }
        if let Some((_, token)) = *self.expiry.borrow() {
            self.timers.borrow_mut().disarm(token);
        }
        *self.expiry.borrow_mut() = None;
        let Some(at) = at else { return };
        if self.closing.get() {
            return;
        }
        let Some(token) =
            self.timers.borrow_mut().background(SchedulerTimerJob::ExpiryTimer, at - (self.now)())
        else {
            return;
        };
        *self.expiry.borrow_mut() = Some((at, token));
    }

    pub fn fire_timer(&self, token: usize) {
        let job = {
            let timers = self.timers.borrow();
            let Some(timer) = timers.pending.get(token) else { return };
            if timer.disarmed {
                return;
            }
            timer.job
        };
        match job {
            SchedulerTimerJob::ExpiryTimer => {
                *self.expiry.borrow_mut() = None;
                self.settle_idle();
            }
            SchedulerTimerJob::SleepTimer => {
                *self.timer.borrow_mut() = None;
                self.wake_due();
                self.kick();
            }
        }
        self.pump_jobs();
    }

    pub fn fire_sleep_timer(&self) {
        let token = self.timer.borrow().as_ref().map(|(_, token)| *token);
        if let Some(token) = token {
            self.fire_timer(token);
        }
    }

    // ─── Ownership (scheduler.ts:778-1305) ────────────────────────────────

    /// `#scheduleReconcile()` (scheduler.ts:780-785).
    fn schedule_reconcile(&self) {
        if self.reconcile_scheduled.get() || self.closing.get() || self.read_only {
            return;
        }
        self.reconcile_scheduled.set(true);
        self.jobs.borrow_mut().push_back(Job::Reconcile);
    }

    fn reconcile_job(&self) {
        self.reconcile_scheduled.set(false);
        let work = self.reconcile_work();
        if work {
            self.reconciling_work.set(self.reconciling_work.get() + 1.0);
        }
        let cascade = self.cascade_pending.get();
        self.cascade_pending.set(false);
        let checks: Vec<TaskId> = self.fail_fast_checks.borrow().clone();
        self.fail_fast_checks.borrow_mut().clear();
        let session = self.session();
        let scheduler = self.self_rc();
        let result: Result<(), ThrownValue> = session.commit_with(
            move |tx: &mut Transaction| -> Result<(), ThrownValue> {
                if scheduler.closing.get() {
                    return Ok(());
                }
                let queued = scheduler.load_scopes(cascade)?;
                let mut marks: Vec<(TaskId, TaskRecord, Option<&'static str>)> = Vec::new();
                let mut mark = |record: &TaskRecord, reason: Option<&'static str>| {
                    if let Some((_, _staged, staged_reason)) =
                        marks.iter().find(|(id, _, _)| *id == record.base.id)
                    {
                        if staged_reason.is_none() {
                            return;
                        }
                    }
                    if record.base.abort_requested
                        && (record.base.abort_reason.is_none() || reason.is_some())
                    {
                        return;
                    }
                    marks.retain(|(id, _, _)| *id != record.base.id);
                    marks.push((record.base.id, record.clone(), reason));
                };
                for id in scheduler.intent.borrow().clone() {
                    let Some(owner) = scheduler.live_get(id) else { continue };
                    let restart = owner.base.abort_reason == Some(crate::types::AbortReason::Restart) && !failed_outcome(&owner);
                    let reason: Option<&'static str> = if restart { Some("restart") } else { None };
                    let walk = scheduler.walk_down_collect(
                        &Node::Task(id),
                        WalkOptions {
                            overlay: None,
                            cross_background: false,
                            enter: Some(&|below: TaskId| !scheduler.intent_has(below)),
                        },
                    );
                    for (_id, node, live) in walk {
                        if let Some(live) = live {
                            if !node.background {
                                mark(&live, reason);
                            }
                        }
                    }
                }
                for id in checks {
                    let waiter = scheduler.live_get(id);
                    let Some(waiter) = waiter else { continue };
                    let Some(on) = state_waiting_on(&waiter.state) else { continue };
                    if !scheduler.any_failed(&on)? {
                        continue;
                    }
                    for member in on {
                        if let Some(record) = scheduler.live_get(member) {
                            if !failed_outcome(&record) {
                                mark(&record, None);
                            }
                        }
                    }
                }
                for (_, record, reason) in marks {
                    tx.set_task(with_abort_mark(&record, reason))?;
                }
                for id in queued {
                    if scheduler.below_cancelled(Up::Conversation(id)) {
                        (scheduler.withdraw_inputs)(tx, id)?;
                    }
                }
                scheduler.finalize(tx)?;
                Ok(())
            },
            &self.context,
            TransactionScope::default(),
            None,
        );
        if let Err(error) = result {
            self.fail_session(error, None);
        }
        if work {
            self.reconciling_work.set(self.reconciling_work.get() - 1.0);
        }
        self.schedule_wake();
        self.settle_idle();
    }

    /// `#reconcileWork()` (scheduler.ts:849-851).
    fn reconcile_work(&self) -> bool {
        self.cascade_pending.get()
            || !self.finalize_checks.borrow().is_empty()
            || !self.fail_fast_checks.borrow().is_empty()
    }

    fn any_failed(&self, ids: &[TaskId]) -> Result<bool, ThrownValue> {
        for id in ids {
            let record = match self.live_get(*id) {
                Some(record) => Some(record),
                None => self
                    .storage
                    .borrow_mut()
                    .task(*id, &self.context.storage_ctx())
                    .map_err(storage_thrown)?,
            };
            if let Some(record) = record {
                if failed_outcome(&record) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn finalize(&self, tx: &mut Transaction) -> Result<(), ThrownValue> {
        let mut round: Vec<TaskId> = self.finalize_checks.borrow().clone();
        self.finalize_checks.borrow_mut().clear();
        let mut done: Vec<TaskId> = Vec::new();
        let mut overlay = overlay_of(tx);
        while !round.is_empty() {
            let mut next: Vec<TaskId> = Vec::new();
            for id in &round {
                let record = match overlay_find_task(&overlay, *id).cloned() {
                    Some(record) => Some(record),
                    None => self.live_get(*id),
                };
                let Some(record) = record else { continue };
                if !record.state.is_completing() {
                    continue;
                }
                if done.contains(id) {
                    continue;
                }
                if self.has_owned_live(*id, Some(&overlay), Some(&done)) {
                    continue;
                }
                let (terminal_state, settle_typed) = match &record.state {
                    TaskState::Completing { outcome } => {
                        let typed = if matches!(outcome, TaskOutcome::Faulted { .. } | TaskOutcome::Orphaned { .. }) {
                            Some(outcome.clone())
                        } else {
                            None
                        };
                        (TaskState::Terminal { outcome: outcome.clone() }, typed)
                    }
                    TaskState::Raw(raw) => {
                        let outcome_val = raw.get("outcome").cloned().unwrap_or(Value::Null);
                        let typed = serde_json::from_value::<TaskOutcome>(outcome_val.clone()).ok().filter(|o| {
                            matches!(o, TaskOutcome::Faulted { .. } | TaskOutcome::Orphaned { .. })
                        });
                        (TaskState::Raw(json!({ "status": "terminal", "outcome": outcome_val })), typed)
                    }
                    _ => continue,
                };
                let terminal = with_state(&record, terminal_state);
                tx.set_task(terminal.clone())?;
                overlay_replace_task(&mut overlay, terminal.clone());
                done.push(*id);
                if let Some(outcome) = &settle_typed {
                    (self.settle_outcome)(tx, &record, outcome)?;
                }
                let above = self.nearest_live_above(&node_of(&record), Some(&overlay));
                if let Some(above) = above {
                    if above.state.is_completing() {
                        next.push(above.base.id);
                    }
                }
            }
            round = next;
        }
        Ok(())
    }

    fn load_scopes(&self, queued: bool) -> Result<Vec<ConversationId>, ThrownValue> {
        let unloaded: Vec<TaskId> = self.unloaded.borrow().clone();
        for id in unloaded {
            if self.unloaded.borrow().contains(&id) {
                self.load_chain(Up::Task(id), None)?;
            }
        }
        if !queued {
            return Ok(Vec::new());
        }
        let submissions = scan_all(|cursor: Option<&crate::types::Cursor>| {
            self.storage.borrow_mut().scan_submissions(
                &crate::types::SubmissionQuery { status: Some(SubmissionStatus::Queued), ..Default::default() },
                SCAN_PAGE_SIZE,
                cursor,
                &self.context.storage_ctx(),
            )
            .map_err(storage_thrown)
        })?;
        let conversations: Vec<ConversationId> = {
            let mut seen: Vec<ConversationId> = Vec::new();
            for submission in &submissions {
                if !matches!(submission.payload, crate::types::SubmissionPayload::Input(_)) {
                    continue;
                }
                let id = submission.base.conversation_id;
                if !seen.contains(&id) {
                    seen.push(id);
                }
            }
            seen
        };
        for id in &conversations {
            self.load_chain(Up::Conversation(*id), None)?;
        }
        Ok(conversations)
    }

    fn load_chain(&self, start: Up, overlay: Option<&Overlay>) -> Result<(), ThrownValue> {
        let mut passed: Vec<TaskId> = Vec::new();
        let mut at: Option<Up> = Some(start);
        while let Some(current) = at {
            match current {
                Up::Task(id) => {
                    let node = self.node_fields(id);
                    if node.is_none()
                        && overlay.map(|overlay| overlay_find_task(overlay, id).is_some()).unwrap_or(false)
                    {
                        break;
                    }
                    if node.is_some() && !self.unloaded.borrow().contains(&id) {
                        break;
                    }
                    if node.is_none() {
                        let record = self
                            .storage
                            .borrow_mut()
                            .task(id, &self.context.storage_ctx())
                            .map_err(storage_thrown)?;
                        let Some(record) = record else { return Ok(()) };
                        let node = node_of(&record);
                        if matches!(record.state, TaskState::Terminal { .. }) {
                            self.settle_node(id, node.clone());
                        }
                        self.schedule_reconcile();
                        at = Some(parent_up(&node));
                        passed.push(id);
                        continue;
                    }
                    passed.push(id);
                    at = node.map(|node| parent_up(&node));
                }
                Up::Conversation(conversation) => {
                    let edge = self.edge_get(conversation);
                    if edge.is_none() {
                        let record = self
                            .storage
                            .borrow_mut()
                            .conversation(conversation, &self.context.storage_ctx())
                            .map_err(storage_thrown)?;
                        let owner = record.and_then(|record| record.owner.map(|owner| owner.task_id));
                        self.set_edge(conversation, owner);
                        self.schedule_reconcile();
                    }
                    at = match self.edge_get(conversation) {
                        None => None,
                        Some(None) => None,
                        Some(Some(owner)) => Some(Up::Task(owner)),
                    };
                }
            }
        }
        self.unloaded.borrow_mut().retain(|id| !passed.contains(id));
        Ok(())
    }

    /// `#setEdge(conversationId, owner)` (scheduler.ts:958-963).
    fn set_edge(&self, conversation_id: ConversationId, owner: Option<TaskId>) {
        let mut edges = self.edges.borrow_mut();
        match edges.iter_mut().find(|(id, _)| *id == conversation_id) {
            Some((_, existing)) => *existing = owner,
            None => edges.push((conversation_id, owner)),
        }
        drop(edges);
        self.relist(&conversation_node(conversation_id));
        self.drop_if_unneeded(&conversation_node(conversation_id));
    }

    fn settle_node(&self, id: TaskId, node: TaskNode) {
        let mut settled = self.settled.borrow_mut();
        match settled.iter_mut().find(|(existing, _)| *existing == id) {
            Some((_, existing)) => *existing = node,
            None => settled.push((id, node)),
        }
        drop(settled);
        self.unloaded.borrow_mut().push(id);
        self.relist(&Node::Task(id));
        self.drop_if_unneeded(&Node::Task(id));
    }

    /// `#dropIfUnneeded(node)` (scheduler.ts:974-979).
    fn drop_if_unneeded(&self, node: &Node) {
        if let Node::Task(id) = node {
            if self.live_has(*id) {
                return;
            }
        }
        if self.below_has(node) {
            return;
        }
        let mut queue = self.drop_queue.borrow_mut();
        if !queue.contains(node) {
            queue.push(node.clone());
        }
        drop(queue);
        self.schedule_sweep();
    }

    fn schedule_sweep(&self) {
        if self.sweep_scheduled.get() || self.closing.get() {
            return;
        }
        self.sweep_scheduled.set(true);
        let scheduler = self.self_rc();
        let _ = self.session().read_on_line(move || {
            scheduler.sweep_scheduled.set(false);
            scheduler.sweep();
            Ok(())
        });
    }

    fn sweep(&self) {
        for node in self.drop_queue.borrow().clone() {
            if self.below_has(&node) {
                continue;
            }
            match node {
                Node::Conversation(id) => {
                    self.edges.borrow_mut().retain(|(existing, _)| *existing != id);
                    self.roots.borrow_mut().retain(|existing| *existing != id);
                }
                Node::Task(id) => {
                    if !self.live_has(id) {
                        self.settled.borrow_mut().retain(|(existing, _)| *existing != id);
                        self.unloaded.borrow_mut().retain(|existing| *existing != id);
                    }
                }
            }
        }
        self.drop_queue.borrow_mut().clear();
    }

    fn track(&self, previous: Option<TaskRecord>, record: TaskRecord) {
        let id = record.base.id;
        if let Some(invocation) = self.invocation_of(id) {
            *invocation.record.borrow_mut() = Some(record.clone());
        }
        if record.state.is_terminal() {
            if previous.is_some() && !self.closing.get() {
                (self.metrics.up_down_add)(-1.0, &json!({ "task": record.base.kind }));
            }
            self.resumed.borrow_mut().retain(|existing| *existing != id);
        } else if previous.is_none() && !self.closing.get() {
            (self.metrics.up_down_add)(1.0, &json!({ "task": record.base.kind }));
        }
        if let Some(on) = previous.as_ref().and_then(|p| state_waiting_on(&p.state)) {
            for on in on {
                delete_from(&mut self.waiters.borrow_mut(), on, id);
            }
        }
        if record.state.is_terminal() {
            let node = node_of(&record);
            self.live.borrow_mut().retain(|(existing, _)| *existing != id);
            self.sleeping.borrow_mut().retain(|existing| *existing != id);
            self.intent.borrow_mut().retain(|existing| *existing != id);
            self.runnable.borrow_mut().retain(|existing| *existing != id);
            self.finalize_checks.borrow_mut().retain(|existing| *existing != id);
            let mut settled = self.settled.borrow_mut();
            match settled.iter_mut().find(|(existing, _)| *existing == id) {
                Some((_, existing)) => *existing = node.clone(),
                None => settled.push((id, node.clone())),
            }
            drop(settled);
            self.release(&node, None);
            for waiter in self.waiters_of(id).clone() {
                self.runnable.borrow_mut().push(waiter);
            }
            self.relist(&Node::Task(id));
            self.drop_if_unneeded(&Node::Task(id));
            return;
        }
        let mut live = self.live.borrow_mut();
        match live.iter_mut().find(|(existing, _)| *existing == id) {
            Some((_, existing)) => *existing = record.clone(),
            None => live.push((id, record.clone())),
        }
        drop(live);
        if previous.is_none() {
            if !self.known(&parent_node(&node_of(&record))) {
                self.unloaded.borrow_mut().push(id);
            }
            self.relist(&Node::Task(id));
        }
        if cancellation_intent(&record) {
            if !self.intent.borrow().contains(&id) {
                self.intent.borrow_mut().push(id);
            }
        } else {
            self.intent.borrow_mut().retain(|existing| *existing != id);
        }
        if record.state.is_completing() {
            self.runnable.borrow_mut().retain(|existing| *existing != id);
            if !self.finalize_checks.borrow().contains(&id) {
                self.finalize_checks.borrow_mut().push(id);
            }
        } else if !self.runnable.borrow().contains(&id) {
            self.runnable.borrow_mut().push(id);
        }
        if let Some(on) = state_waiting_on(&record.state) {
            for on in on {
                add_to(&mut self.waiters.borrow_mut(), on, id);
            }
        }
        if record.state.is_sleeping() {
            if !self.sleeping.borrow().contains(&id) {
                self.sleeping.borrow_mut().push(id);
            }
        } else {
            self.sleeping.borrow_mut().retain(|existing| *existing != id);
        }
    }

    /// `#release(node, overlay?)` (scheduler.ts:1067-1072).
    fn release(&self, node: &TaskNode, overlay: Option<&Overlay>) -> Option<TaskRecord> {
        let above = self.nearest_live_above(node, overlay);
        if let Some(above) = &above {
            if above.state.is_completing() {
                if !self.finalize_checks.borrow().contains(&above.base.id) {
                    self.finalize_checks.borrow_mut().push(above.base.id);
                }
            } else if above.base.abort_requested {
                if !self.runnable.borrow().contains(&above.base.id) {
                    self.runnable.borrow_mut().push(above.base.id);
                }
            }
        }
        above
    }

    fn relist(&self, start: &Node) {
        let mut node = start.clone();
        loop {
            let needed = (matches!(node, Node::Task(id) if self.live_has(id))) || self.below_has(&node);
            enum Parent {
                Undefined,
                Null,
                At(Node),
            }
            let parent: Parent = match &node {
                Node::Conversation(id) => match self.edge_get(*id) {
                    None => Parent::Undefined,
                    Some(None) => Parent::Null,
                    Some(Some(owner)) => Parent::At(Node::Task(owner)),
                },
                Node::Task(id) => {
                    let Some(known) = self.node_fields(*id) else { return };
                    Parent::At(parent_node(&known))
                }
            };
            let next = match parent {
                Parent::Undefined => return,
                Parent::Null => {
                    let root = conversation_of(&node);
                    if needed {
                        if !self.roots.borrow().contains(&root) {
                            self.roots.borrow_mut().push(root);
                        }
                    } else {
                        self.roots.borrow_mut().retain(|existing| *existing != root);
                    }
                    return;
                }
                Parent::At(parent) => parent,
            };
            let listed =
                self.below_children(&next).map(|children| children.contains(&node)).unwrap_or(false);
            if listed == needed {
                return;
            }
            if needed {
                let first = !self.below_has(&next);
                add_to(&mut self.below.borrow_mut(), next.clone(), node.clone());
                if !first {
                    return;
                }
            } else {
                delete_from(&mut self.below.borrow_mut(), next.clone(), node.clone());
                if self.below_has(&next) {
                    return;
                }
                self.drop_if_unneeded(&next);
            }
            node = next;
        }
    }

    fn nearest_live_above(&self, node: &TaskNode, overlay: Option<&Overlay>) -> Option<TaskRecord> {
        let mut current = node.clone();
        while !current.background {
            let owner = match current.owner {
                Some(owner) => Some(Some(owner)),
                None => self.edge_of(current.conversation_id, overlay),
            };
            let owner = match owner {
                None => return None,
                Some(None) => return None,
                Some(Some(owner)) => owner,
            };
            let record = overlay
                .and_then(|overlay| overlay_find_task(overlay, owner).cloned())
                .or_else(|| self.live_get(owner));
            if let Some(record) = &record {
                if !matches!(record.state, TaskState::Terminal { .. }) {
                    return Some(record.clone());
                }
            }
            let above = record.as_ref().map(node_of).or_else(|| self.settled_get(owner));
            let Some(above) = above else { return None };
            current = above;
        }
        None
    }

    fn known(&self, node: &Node) -> bool {
        match node {
            Node::Task(id) => {
                (self.live_has(*id) || self.settled_has(*id)) && !self.unloaded.borrow().contains(id)
            }
            Node::Conversation(id) => match self.edge_get(*id) {
                None => false,
                Some(None) => true,
                Some(Some(owner)) => self.known(&Node::Task(owner)),
            },
        }
    }

    fn edge_of(&self, id: ConversationId, overlay: Option<&Overlay>) -> Option<Option<TaskId>> {
        if let Some(overlay) = overlay {
            if let Some((_, edge)) = overlay.edges.iter().find(|(existing, _)| *existing == id) {
                return Some(*edge);
            }
        }
        self.edge_get(id)
    }

    fn edge_get(&self, id: ConversationId) -> Option<Option<TaskId>> {
        self.edges.borrow().iter().find(|(existing, _)| *existing == id).map(|(_, owner)| *owner)
    }

    /// `#node(id, overlay?)` (scheduler.ts:1144-1146).
    fn node_of_id(&self, id: TaskId, overlay: Option<&Overlay>) -> Option<TaskNode> {
        if let Some(overlay) = overlay {
            if let Some((_, record)) = overlay.tasks.iter().find(|(existing, _)| *existing == id) {
                return Some(node_of(record));
            }
        }
        self.live_get(id).map(|record| node_of(&record)).or_else(|| self.settled_get(id))
    }

    fn above_collect(&self, start: Up, overlay: Option<&Overlay>) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut at = Some(start);
        while let Some(current) = at {
            match current {
                Up::Task(id) => {
                    let Some(node) = self.node_of_id(id, overlay) else {
                        steps.push(Step::Unknown);
                        return steps;
                    };
                    steps.push(Step::Task { id, node: node.clone() });
                    at = Some(parent_up(&node));
                }
                Up::Conversation(conversation) => {
                    steps.push(Step::Conversation(conversation));
                    match self.edge_of(conversation, overlay) {
                        None => {
                            steps.push(Step::Unknown);
                            return steps;
                        }
                        Some(None) => at = None,
                        Some(Some(owner)) => at = Some(Up::Task(owner)),
                    }
                }
            }
        }
        steps
    }

    fn walk_down_collect(&self, start: &Node, options: WalkOptions) -> Vec<(TaskId, TaskNode, Option<TaskRecord>)> {
        let WalkOptions { overlay, cross_background, enter } = options;
        let links = overlay.map(|overlay| self.links_of(overlay));
        let mut found = Vec::new();
        let mut pending: Vec<Node> = vec![start.clone()];
        while let Some(at) = pending.pop() {
            let children = [
                self.below_children(&at),
                links.as_ref().and_then(|links| {
                    links.iter().find(|(node, _)| *node == at).map(|(_, set)| set.clone())
                }),
            ];
            for children in children.into_iter().flatten() {
                for child in children {
                    match child {
                        Node::Conversation(_) => pending.push(child),
                        Node::Task(child_id) => {
                            let record = overlay
                                .and_then(|overlay| overlay_find_task(overlay, child_id).cloned())
                                .or_else(|| self.live_get(child_id));
                            let node = record.as_ref().map(node_of).or_else(|| self.settled_get(child_id));
                            let Some(node) = node else { continue };
                            let live =
                                record.filter(|record| !matches!(record.state, TaskState::Terminal { .. }));
                            let entered = (cross_background || !node.background)
                                && enter.map(|enter| enter(child_id)).unwrap_or(true);
                            found.push((child_id, node, live));
                            if entered {
                                pending.push(child);
                            }
                        }
                    }
                }
            }
        }
        found
    }

    fn links_of(&self, overlay: &Overlay) -> Rc<Vec<(Node, Vec<Node>)>> {
        if let Some(links) = overlay.links.borrow().as_ref() {
            return links.clone();
        }
        let mut links: Vec<(Node, Vec<Node>)> = Vec::new();
        for (_, record) in overlay.tasks.iter() {
            if self.live_has(record.base.id) || self.settled_has(record.base.id) {
                continue;
            }
            let mut child = Node::Task(record.base.id);
            let mut parent: Node = parent_node(&node_of(record));
            loop {
                let listed = links
                    .iter()
                    .find(|(node, _)| *node == parent)
                    .map(|(_, set)| set.contains(&child))
                    .unwrap_or(false);
                if listed {
                    break;
                }
                add_to(&mut links, parent.clone(), child.clone());
                if let Node::Task(parent_id) = &parent {
                    if self.live_has(*parent_id)
                        || overlay.tasks.iter().any(|(id, _)| id == parent_id)
                    {
                        break;
                    }
                }
                let above: Option<Node> = match &parent {
                    Node::Conversation(conversation) => match self.edge_of(*conversation, Some(overlay)) {
                        None => None,
                        Some(None) => None,
                        Some(Some(owner)) => Some(Node::Task(owner)),
                    },
                    Node::Task(parent_id) => match self.settled_get(*parent_id) {
                        None => None,
                        Some(fields) => Some(parent_node(&fields)),
                    },
                };
                match above {
                    Some(next) => {
                        // `above !== undefined && above !== null &&
                        // this.#below.get(above)?.has(parent) === true` → break.
                        if self
                            .below_children(&next)
                            .map(|set| set.contains(&parent))
                            .unwrap_or(false)
                        {
                            break;
                        }
                        child = parent.clone();
                        parent = next;
                    }
                    None => break,
                }
            }
        }
        let links = Rc::new(links);
        *overlay.links.borrow_mut() = Some(links.clone());
        links
    }

    fn owned_live(&self, owner: TaskId, overlay: Option<&Overlay>, first: bool, done: Option<&Vec<TaskId>>) -> Vec<TaskId> {
        let mut found: Vec<TaskId> = Vec::new();
        let enter: Option<Box<dyn Fn(TaskId) -> bool>> = done.map(|done| {
            let done = done.clone();
            Box::new(move |id: TaskId| !done.contains(&id)) as Box<dyn Fn(TaskId) -> bool>
        });
        let walk = self.walk_down_collect(
            &Node::Task(owner),
            WalkOptions {
                overlay,
                cross_background: false,
                enter: enter.as_ref().map(|enter| enter.as_ref()),
            },
        );
        for (id, node, live) in walk {
            let Some(_live) = live else { continue };
            if node.background {
                continue;
            }
            found.push(id);
            if first {
                break;
            }
        }
        found
    }

    /// `#hasOwnedLive(owner, overlay?, done?)` (scheduler.ts:1259-1266).
    fn has_owned_live(&self, owner: TaskId, overlay: Option<&Overlay>, done: Option<&Vec<TaskId>>) -> bool {
        !self.owned_live(owner, overlay, true, done).is_empty()
    }

    fn in_scope(&self, start: Up, scope: Scope, cross_background: bool) -> Option<bool> {
        for step in self.above_collect(start, None) {
            match step {
                Step::Unknown => return None,
                Step::Conversation(conversation) => {
                    if let Scope::Conversation(scope_id) = scope {
                        if conversation == scope_id {
                            return Some(true);
                        }
                    }
                }
                Step::Task { node, .. } => {
                    if node.background && !cross_background {
                        return Some(false);
                    }
                }
            }
        }
        Some(matches!(scope, Scope::Roots))
    }

    /// `#belowCancelled(start)` (scheduler.ts:1289-1291).
    fn below_cancelled(&self, start: Up) -> bool {
        self.cancelling_owner(start).is_some()
    }

    fn cancelling_owner(&self, start: Up) -> Option<TaskRecord> {
        if self.intent.borrow().is_empty() {
            return None;
        }
        for step in self.above_collect(start, None) {
            match step {
                Step::Unknown => return None,
                Step::Conversation(_) => continue,
                Step::Task { id, node } => {
                    if let Some(live) = self.live_get(id) {
                        if cancellation_intent(&live) {
                            return Some(live);
                        }
                    }
                    if node.background {
                        return None;
                    }
                }
            }
        }
        None
    }

    fn fail_session(&self, error: ThrownValue, context: Option<&SessionContext>) {
        if !self.closing.get() {
            self.session().fail(error);
            let _ = context;
        }
    }

    fn seal(&self) {
        for (_, record) in self.live.borrow().iter() {
            (self.metrics.up_down_add)(-1.0, &json!({ "task": record.base.kind }));
        }
        self.resumed.borrow_mut().clear();
        self.closing.set(true);
        if let Some(token) = self.unsubscribe_registry.borrow_mut().take() {
            (self.registry.unsubscribe)(token);
        }
        let error = closed_error(self.session().failure().as_ref());
        self.task_waiters.borrow_mut().reject_all(error.clone());
        self.idle_waiters.borrow_mut().reject_all(error);
        self.contexts.borrow_mut().clear();
        if let Some((_, token)) = self.expiry.borrow().as_ref() {
            self.timers.borrow_mut().disarm(*token);
        }
        *self.expiry.borrow_mut() = None;
        if let Some((_, token)) = self.timer.borrow().as_ref() {
            self.timers.borrow_mut().disarm(*token);
        }
        *self.timer.borrow_mut() = None;
    }

    fn schedule_wake(&self) {
        if self.wake_scheduled.get() || self.closing.get() || self.read_only {
            return;
        }
        self.wake_scheduled.set(true);
        self.jobs.borrow_mut().push_back(Job::Wake);
    }

    fn wake_job(&self) {
        self.wake_scheduled.set(false);
        if self.closing.get() {
            return;
        }
        let wake = self.wake();
        if self.on_wake.is_none() {
            self.arm_timer(if self.enabled.get() { wake.get("at").and_then(Value::as_f64) } else { None });
            return;
        }
        let last = self.last_wake.borrow().clone();
        if let Some(last) = last {
            if last.get("active") == wake.get("active") && last.get("at") == wake.get("at") {
                return;
            }
        }
        let on_wake = self.on_wake.as_ref().expect("onWake present");
        let delivered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_wake(&wake)));
        match delivered {
            Ok(Ok(())) => {
                *self.last_wake.borrow_mut() = Some(wake);
            }
            Ok(Err(error)) => {
                (self.report)(&error, &json!({ "type": "host_error", "callback": "onWake" }), None);
            }
            Err(_panic) => {
                (self.report)(
                    &plain_error("onWake panicked"),
                    &json!({ "type": "host_error", "callback": "onWake" }),
                    None,
                );
            }
        }
    }

    fn arm_timer(&self, at: Option<f64>) {
        if let Some((existing_at, _)) = *self.timer.borrow() {
            if Some(existing_at) == at {
                return;
            }
        }
        if let Some((_, token)) = self.timer.borrow().as_ref() {
            self.timers.borrow_mut().disarm(*token);
        }
        *self.timer.borrow_mut() = None;
        let Some(at) = at else { return };
        if self.closing.get() {
            return;
        }
        let token = self.timers.borrow_mut().foreground(SchedulerTimerJob::SleepTimer, at - (self.now)());
        *self.timer.borrow_mut() = Some((at, token));
    }

    fn wake_due(&self) {
        for id in self.sleeping.borrow().clone() {
            if let Some(record) = self.live_get(id) {
                if !self.not_due(&record) {
                    if !self.runnable.borrow().contains(&id) {
                        self.runnable.borrow_mut().push(id);
                    }
                }
            }
        }
    }

    fn parked_task(&self, record: &TaskRecord) -> bool {
        parked_wire(
            record.base.abort_requested,
            record.base.restarts.map(Value::from).as_ref(),
            self.restart_limit(),
        )
    }

    fn about_task_owned(&self, record: &TaskRecord) -> Vec<(String, Value)> {
        let mut out = vec![
            ("task".to_string(), report_task(record.base.id, &record.base.kind, record.base.conversation_id)),
        ];
        let extension = self.installer_for_kind(&record.base.kind);
        if let Some(extension) = extension {
            out.push(("extension".to_string(), json!(extension)));
        }
        out
    }

    fn installer_for_kind(&self, kind: &str) -> Option<String> {
        let Ok(snapshot) = (self.registry.snapshot)() else { return None };
        let task = snapshot.task(kind)?;
        installer_of(&snapshot, Some(task))
    }

    fn unpark_raised(&self) {
        let mut unparked = false;
        let parked_tasks: Vec<TaskId> = self.parked_tasks.borrow().clone();
        for id in parked_tasks {
            let record = self.live_get(id);
            if let Some(record) = &record {
                if self.parked_task(record) {
                    continue;
                }
            }
            self.parked_tasks.borrow_mut().retain(|existing| *existing != id);
            if record.is_none() {
                continue;
            }
            if !self.runnable.borrow().contains(&id) {
                self.runnable.borrow_mut().push(id);
            }
            unparked = true;
        }
        if unparked {
            self.jobs.borrow_mut().push_back(Job::NotifyBlocked);
        }
    }

    /// `#restartLimit()` (scheduler.ts:1427-1434).
    fn restart_limit(&self) -> f64 {
        match (self.settings)() {
            Ok(settings) => settings
                .as_ref()
                .and_then(|settings| settings.get("restartLimit"))
                .and_then(Value::as_f64)
                .unwrap_or(DEFAULT_RESTART_LIMIT),
            Err(error) => {
                (self.report)(&error, &json!({ "type": "host_error", "callback": "settings" }), None);
                DEFAULT_RESTART_LIMIT
            }
        }
    }

    /// `#notifyBlocked()` (scheduler.ts:1436-1444).
    pub(crate) fn notify_blocked(&self) {
        let listeners: Vec<Rc<dyn Fn()>> =
            self.blocked_listeners.borrow().iter().map(|(_, listener)| Rc::clone(listener)).collect();
        for listener in listeners {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener()));
            if let Err(_panic) = result {
                (self.report)(
                    &plain_error("blocked listener panicked"),
                    &json!({ "type": "listener_error" }),
                    None,
                );
            }
        }
    }

    fn not_due(&self, record: &TaskRecord) -> bool {
        match state_sleeping_until(&record.state) {
            Some(until) => !record.base.abort_requested && until > (self.now)(),
            None => false,
        }
    }

    /// `#kick()` (scheduler.ts:1454-1461).
    pub(crate) fn kick(&self) {
        self.schedule_wake();
        self.dirty.set(true);
        if self.draining.get() || !self.enabled.get() || self.closing.get() {
            return;
        }
        self.draining.set(true);
        self.jobs.borrow_mut().push_back(Job::Drain);
    }

    fn drain_job(&self) {
        let result: Result<(), ThrownValue> = (|| {
            let mut guard = DrainGuard { scheduler: self.self_rc(), done: false };
            while self.dirty.get() && self.enabled.get() && !self.closing.get() {
                self.dirty.set(false);
                let reservations = self.reserve()?;
                for reservation in reservations {
                    self.start(reservation);
                }
            }
            guard.done = true;
            Ok(())
        })();
        if let Err(error) = result {
            self.fail_session(error, None);
        }
        self.draining.set(false);
        if self.dirty.get() {
            self.kick();
        }
    }

    fn reserve(&self) -> Result<Vec<Reservation>, ThrownValue> {
        let reservations: Rc<RefCell<Vec<Reservation>>> = Rc::new(RefCell::new(Vec::new()));
        let faulted: Rc<RefCell<Vec<(TaskRecord, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let abandoned: Rc<RefCell<Vec<TaskId>>> = Rc::new(RefCell::new(Vec::new()));
        let session = self.session();
        let scheduler = self.self_rc();
        let reserve_result: Result<(), ThrownValue> = session.commit_with(
            {
                let reservations = Rc::clone(&reservations);
                let faulted = Rc::clone(&faulted);
                let abandoned = Rc::clone(&abandoned);
                move |tx: &mut Transaction| -> Result<(), ThrownValue> {
                    if !scheduler.enabled.get() || scheduler.closing.get() {
                        return Ok(());
                    }
                    for id in scheduler.abandoned.borrow().clone() {
                        if let Some(record) = scheduler.live_get(id) {
                            if !record.base.abort_requested {
                                tx.set_task(with_abort_mark(&record, Some("restart")))?;
                            }
                        }
                    }
                    if !scheduler.abandoned.borrow().is_empty() {
                        *abandoned.borrow_mut() = scheduler.abandoned.borrow().clone();
                        return Ok(());
                    }
                    scheduler.load_scopes(false)?;
                    scheduler.wake_due();
                    scheduler.unpark_raised();
                    let mut snapshot: Option<Rc<RegistrySnapshot>> = None;
                    let runnable_pass: Vec<TaskId> = scheduler.runnable.borrow().clone();
                    for id in runnable_pass {
                        let record = scheduler.live_get(id);
                        let Some(record) = record else {
                            scheduler.runnable_del(id);
                            continue;
                        };
                        if record.state.is_completing() || scheduler.invocation_of(id).is_some() {
                            scheduler.runnable_del(id);
                            continue;
                        }
                        if !scheduler.waiting_on(&record, true).is_empty() {
                            scheduler.runnable_del(id);
                            continue;
                        }
                        if scheduler.not_due(&record) {
                            scheduler.runnable_del(id);
                            continue;
                        }
                        if scheduler.parked_task(&record) {
                            scheduler.runnable_del(id);
                            if !scheduler.parked_tasks.borrow().contains(&id) {
                                scheduler.jobs.borrow_mut().push_back(Job::NotifyBlocked);
                            }
                            if !scheduler.parked_tasks.borrow().contains(&id) {
                                scheduler.parked_tasks.borrow_mut().push(id);
                            }
                            continue;
                        }
                        let mode = if record.base.abort_requested { InvocationMode::Abort } else { InvocationMode::Run };
                        if mode == InvocationMode::Run
                            && !record.base.background
                            && scheduler.below_cancelled(parent_of(&record))
                        {
                            scheduler.cascade_pending.set(true);
                            scheduler.schedule_reconcile();
                            continue;
                        }
                        if mode == InvocationMode::Abort
                            && record.base.restarts.unwrap_or(0.0) >= scheduler.restart_limit()
                        {
                            let message = format!(
                                "Abort handler of task {} ({}) was cut off {} times",
                                id,
                                record.base.kind,
                                record.base.restarts.unwrap_or(0.0)
                            );
                            scheduler.terminate(
                                tx,
                                &record,
                                TaskOutcome::Faulted {
                                    error: TaskOutcomeError {
                                        message: message.clone(),
                                        detail: Some(Some(json!({ "reason": "restart_limit" }))),
                                    },
                                },
                            )?;
                            faulted.borrow_mut().push((record.clone(), message));
                            continue;
                        }
                        if snapshot.is_none() {
                            snapshot = Some((scheduler.registry.snapshot)()?);
                        }
                        let found = snapshot.as_ref().expect("snapshot taken above");
                        let resolution = scheduler.resolve(&record, found);
                        if let Resolution::Blocked { reason } = resolution {
                            if mode == InvocationMode::Abort && record.base.abort_reason.is_none() {
                                scheduler.terminate(
                                    tx,
                                    &record,
                                    TaskOutcome::Orphaned { reason: reason_wire(&reason).to_string() },
                                )?;
                            }
                            continue;
                        }
                        let Resolution::Ready { task, record: ready_record } = resolution else {
                            unreachable!("Ready checked above")
                        };
                        if ready_record != record || !record.state.is_running() {
                            if ready_record.state.is_completing() || ready_record.state.is_terminal() {
                                unreachable!("ready is the only runnable state")
                            }
                            let checkpoint = task_checkpoint(&ready_record);
                            tx.set_task(with_state(&ready_record, TaskState::Running { checkpoint }))?;
                        }
                        scheduler.runnable_del(id);
                        let extension = installer_of(found, Some(&task));
                        let invocation = scheduler.create_invocation(&record, mode, extension);
                        reservations.borrow_mut().push(Reservation { invocation, task, snapshot: found.clone() });
                    }
                    Ok(())
                }
            },
            &self.context,
            TransactionScope::default(),
            None,
        );
        match reserve_result {
            Ok(()) => {}
            Err(error) => {
                for reservation in reservations.borrow().iter() {
                    self.invocations
                        .borrow_mut()
                        .retain(|(id, _)| *id != reservation.invocation.task_id);
                    if !self.runnable.borrow().contains(&reservation.invocation.task_id) {
                        self.runnable.borrow_mut().push(reservation.invocation.task_id);
                    }
                    reservation.invocation.done.settle(Ok(()));
                }
                return Err(error);
            }
        }
        for (record, message) in faulted.borrow().iter() {
            (self.report)(
                &plain_error(message.clone()),
                &{
                    let mut info = Map::new();
                    info.insert("type".to_string(), json!("task_faulted"));
                    for (key, value) in self.about_task_owned(record) {
                        info.insert(key, value);
                    }
                    info.insert("reason".to_string(), json!("restart_limit"));
                    Value::Object(info)
                },
                None,
            );
        }
        let abandoned = abandoned.borrow().clone();
        for id in &abandoned {
            self.abandoned.borrow_mut().retain(|existing| existing != id);
        }
        if !abandoned.is_empty() {
            self.dirty.set(true);
        }
        self.pump_jobs();
        let reservations = reservations.borrow().clone();
        Ok(reservations)
    }

    fn runnable_del(&self, id: TaskId) {
        self.runnable.borrow_mut().retain(|existing| *existing != id);
    }

    fn invocation_of(&self, id: TaskId) -> Option<Rc<Invocation>> {
        self.invocations.borrow().iter().find(|(existing, _)| *existing == id).map(|(_, i)| i.clone())
    }

    fn waiters_of(&self, id: TaskId) -> Vec<TaskId> {
        self.waiters
            .borrow()
            .iter()
            .find(|(on, _)| *on == id)
            .map(|(_, set)| set.clone())
            .unwrap_or_default()
    }

    fn intent_has(&self, id: TaskId) -> bool {
        self.intent.borrow().contains(&id)
    }

    fn live_has(&self, id: TaskId) -> bool {
        self.live.borrow().iter().any(|(existing, _)| *existing == id)
    }

    fn live_get(&self, id: TaskId) -> Option<TaskRecord> {
        self.live.borrow().iter().find(|(existing, _)| *existing == id).map(|(_, r)| r.clone())
    }

    fn settled_get(&self, id: TaskId) -> Option<TaskNode> {
        self.settled.borrow().iter().find(|(existing, _)| *existing == id).map(|(_, n)| n.clone())
    }

    fn settled_has(&self, id: TaskId) -> bool {
        self.settled.borrow().iter().any(|(existing, _)| *existing == id)
    }

    fn node_fields(&self, id: TaskId) -> Option<TaskNode> {
        self.live_get(id).map(|record| node_of(&record)).or_else(|| self.settled_get(id))
    }

    fn below_has(&self, node: &Node) -> bool {
        self.below.borrow().iter().any(|(existing, _)| existing == node)
    }

    fn below_children(&self, node: &Node) -> Option<std::vec::Vec<Node>> {
        self.below.borrow().iter().find(|(existing, _)| existing == node).map(|(_, set)| set.clone())
    }

    /// `#waitingOn(record, first)` (scheduler.ts:1597-1603).
    fn waiting_on(&self, record: &TaskRecord, first: bool) -> Vec<TaskId> {
        if record.base.abort_requested {
            return self.owned_live(record.base.id, None, first, None);
        }
        let Some(on) = state_waiting_on(&record.state) else { return Vec::new() };
        if !first {
            return on.into_iter().filter(|id| self.live_has(*id)).collect();
        }
        let live = on.into_iter().find(|id| self.live_has(*id));
        live.map(|id| vec![id]).unwrap_or_default()
    }

    fn resolve(&self, record: &TaskRecord, snapshot: &Rc<RegistrySnapshot>) -> Resolution {
        let fit = self.fit(record.base.id, record.base.version, snapshot.task(&record.base.kind));
        let (task, migrates) = match fit {
            Fit::Reason { reason, .. } => return Resolution::Blocked { reason },
            Fit::Task { task, migrates } => (task, migrates),
        };
        if !migrates {
            return Resolution::Ready { task, record: record.clone() };
        }
        match definition_migrate(&task) {
            None => {
                let error = missing_migration(record, &task);
                self.failed_migrations
                    .borrow_mut()
                    .push((record.base.id, task.clone(), error.clone()));
                self.notify_blocked();
                self.schedule_wake();
                let extension = installer_of(snapshot, Some(&task));
                let mut info = Map::new();
                info.insert("type".to_string(), json!("migration_failed"));
                if let Some(extension) = extension {
                    info.insert("extension".to_string(), json!(extension));
                }
                for (key, value) in self.about_task_owned(record) {
                    info.entry(key).or_insert(value);
                }
                (self.report)(&error, &Value::Object(info), None);
                Resolution::Blocked { reason: BlockedReason::MigrationFailed }
            }
            Some(_) => {
                Resolution::Blocked { reason: BlockedReason::MigrationFailed }
            }
        }
    }

    /// `#fit(record, task)` (scheduler.ts:1628-1636).
    fn fit(&self, id: TaskId, version: f64, task: Option<&Rc<AnyTask>>) -> Fit {
        let Some(task) = task else { return Fit::Reason { reason: BlockedReason::MissingTask, error: None } };
        let definition_version = task.definition.version;
        if definition_version == version {
            return Fit::Task { task: task.clone(), migrates: false };
        }
        if definition_version < version {
            return Fit::Reason { reason: BlockedReason::TaskTooOld, error: None };
        }
        let failed = self
            .failed_migrations
            .borrow()
            .iter()
            .find(|(existing, failed_task, _)| *existing == id && Rc::ptr_eq(failed_task, task))
            .cloned();
        if let Some((_, _, error)) = failed {
            return Fit::Reason { reason: BlockedReason::MigrationFailed, error: Some(error) };
        }
        Fit::Task { task: task.clone(), migrates: true }
    }

    pub fn index_sizes(&self) -> Value {
        let mut below = 0.0;
        for (_, children) in self.below.borrow().iter() {
            below += children.len() as f64;
        }
        json!({
            "live": self.live.borrow().len(),
            "settled": self.settled.borrow().len(),
            "edges": self.edges.borrow().len(),
            "below": below,
            "roots": self.roots.borrow().len(),
            "unloaded": self.unloaded.borrow().len(),
            "dropQueue": self.drop_queue.borrow().len(),
        })
    }

    pub fn inspect(&self, snapshot: &Rc<RegistrySnapshot>) -> Result<(Value, Value), ThrownValue> {
        self.load_scopes(false)?;
        let mut tasks: Vec<Value> = Vec::new();
        for (_, record) in self.live.borrow().clone() {
            tasks.push(json!({ "record": record_wire(&record), "state": self.inspect_task(&record, snapshot) }));
        }
        let scheduling = if self.closing.get() {
            "closing"
        } else if self.enabled.get() {
            "running"
        } else {
            "paused"
        };
        Ok((json!(scheduling), Value::Array(tasks)))
    }

    /// `#inspectTask(record, snapshot)` (scheduler.ts:1670-1683).
    fn inspect_task(&self, record: &TaskRecord, snapshot: &Rc<RegistrySnapshot>) -> Value {
        if self.invocation_of(record.base.id).is_some() {
            return json!({ "kind": "running" });
        }
        if record.state.is_completing() {
            return json!({ "kind": "completing" });
        }
        let on = self.waiting_on(record, false);
        if !on.is_empty() {
            return json!({ "kind": "waiting", "on": on });
        }
        if self.not_due(record) {
            if let Some(until) = state_sleeping_until(&record.state) {
                return json!({ "kind": "sleeping", "until": until });
            }
        }
        if self.parked_task(record) {
            return json!({ "kind": "blocked", "reason": "restart_limit" });
        }
        let fit = self.fit(record.base.id, record.base.version, snapshot.task(&record.base.kind));
        match fit {
            Fit::Reason { reason, error } => {
                let mut out = Map::new();
                out.insert("kind".to_string(), json!("blocked"));
                out.insert("reason".to_string(), json!(reason_wire(&reason)));
                if let Some(error) = error {
                    out.insert("error".to_string(), json!(error_message(&error)));
                }
                Value::Object(out)
            }
            Fit::Task { task, migrates } => {
                if migrates && definition_migrate(&task).is_none() {
                    let error = missing_migration(record, &task);
                    return json!({ "kind": "blocked", "reason": "migration_failed", "error": error_message(&error) });
                }
                json!({ "kind": "ready", "migrates": migrates })
            }
        }
    }

    /// `#createInvocation(record, mode, extension)` (scheduler.ts:1685-1706).
    fn create_invocation(&self, record: &TaskRecord, mode: InvocationMode, extension: Option<String>) -> Rc<Invocation> {
        let (context, controller) = with_cancel(with_abort_signal(
            pi_chord::context::AbortState::default(),
            self.context.context.clone(),
        ));
        let invocation = Rc::new(Invocation {
            task_id: record.base.id,
            kind: record.base.kind.clone(),
            extension,
            conversation_id: record.base.conversation_id,
            mode,
            controller,
            context: RefCell::new(SessionContext { context, telemetry: self.context.telemetry.clone() }),
            links: RefCell::new(if record.base.started_at.is_none() {
                record.base.links.clone().map(|carriers| {
                    carriers.iter().map(|carrier| serde_json::to_value(carrier).unwrap_or(Value::Null)).collect()
                })
            } else {
                None
            }),
            record: RefCell::new(Some(record.clone())),
            fault: RefCell::new(None),
            watches: RefCell::new(Vec::new()),
            timers: RefCell::new(Vec::new()),
            ended: Cell::new(false),
            done: Waiter::new(),
        });
        self.invocations.borrow_mut().push((record.base.id, invocation.clone()));
        invocation
    }

    fn start(&self, reservation: Reservation) {
        let invocation = reservation.invocation.clone();
        let result: Result<(), ThrownValue> = (|| {
            if invocation.mode == InvocationMode::Run {
                self.run(reservation)
            } else {
                self.run_abort(reservation)
            }
        })();
        if let Err(error) = result {
            let mut info = Map::new();
            info.insert("type".to_string(), json!("task_error"));
            for (key, value) in self.about_task_invocation(&invocation) {
                info.insert(key, value);
            }
            let context = invocation.context.borrow().clone();
            (self.report)(&error, &Value::Object(info), Some(&context));
        }
        self.end(&invocation);
        *invocation.record.borrow_mut() = None;
        *invocation.links.borrow_mut() = None;
        *invocation.fault.borrow_mut() = None;
        invocation.done.settle(Ok(()));
        self.kick();
    }

    fn run(&self, reservation: Reservation) -> Result<(), ThrownValue> {
        let invocation = reservation.invocation.clone();
        let state = Rc::new(RefCell::new(RunState {
            task: reservation.task.clone(),
            snapshot: reservation.snapshot.clone(),
            reported: None,
        }));
        let phase = Rc::new(Phase {
            snapshot: RefCell::new(reservation.snapshot.clone()),
            task: reservation.task.clone(),
            agent: RefCell::new(None),
        });
        let _runtime = self.runtime(&invocation, &phase);
        let scheduler = self.self_rc();
        let mut current = self.step(&invocation, {
            let state = state.clone();
            let invocation = invocation.clone();
            let scheduler = scheduler.clone();
            Box::new(move |tx: &mut Transaction, current: &TaskRecord| {
                scheduler.decide(tx, current, None, &state, invocation.extension.clone(), &invocation.context.borrow())
            })
        })?;
        while let Some(task) = current {
            if self.closing.get() {
                break;
            }
            let task_inner = task.clone();
            let phase_handler = self.phase(&invocation, &task, {
                let task = task_inner.clone();
                let state = state.clone();
                let phase = phase.clone();
                let scheduler = self.self_rc();
                let invocation = invocation.clone();
                move || {
                    let checkpoint = task_checkpoint(&task);
                    *phase.agent.borrow_mut() = None;
                    let previous: PhaseResult = {
                        let erased_task = state.borrow().task.clone();
                        match definition_phase(&erased_task, &checkpoint_phase(&checkpoint).unwrap_or_default()) {
                            None => {
                                let error = if definition_has_phases(&erased_task) {
                                    type_error(
                                        "erased(state.task).phases[checkpoint.phase] is not a function. (In 'erased(state.task).phases[checkpoint.phase](task, runtime, invocation.context)', 'erased(state.task).phases[checkpoint.phase]' is undefined)",
                                    )
                                } else {
                                    type_error(
                                        "undefined is not an object (evaluating 'erased(state.task).phases[checkpoint.phase]')",
                                    )
                                };
                                PhaseResult { checkpoint, failure: Some(error) }
                            }
                            Some(wired) => {
                                match scheduler.run_wired_phase(
                                    &invocation,
                                    &phase,
                                    wired,
                                    &task,
                                ) {
                                    Ok(()) => PhaseResult { checkpoint, failure: None },
                                    Err(error) => PhaseResult { checkpoint, failure: Some(error) },
                                }
                            }
                        }
                    };
                    scheduler.step(&invocation, {
                        let state = state.clone();
                        let invocation = invocation.clone();
                        let scheduler = scheduler.clone();
                        Box::new(move |tx: &mut Transaction, current: &TaskRecord| {
                            scheduler.decide(
                                tx,
                                current,
                                Some(&previous),
                                &state,
                                invocation.extension.clone(),
                                &invocation.context.borrow(),
                            )
                        })
                    })
                }
            })?;
            current = phase_handler;
        }
        Ok(())
    }

    fn phase<T>(
        &self,
        invocation: &Rc<Invocation>,
        task: &TaskRecord,
        run: impl FnOnce() -> Result<T, ThrownValue>,
    ) -> Result<T, ThrownValue> {
        let checkpoint = task_checkpoint(task);
        let attempt = checkpoint.get("attempt").cloned();
        let resumed = self.resumed_delete(task.base.id);
        let attributes = {
            let mut map = Map::new();
            map.insert("task.id".to_string(), json!(task.base.id));
            map.insert("task.name".to_string(), json!(task.base.kind));
            map.insert("phase".to_string(), checkpoint_phase(&checkpoint).map(Value::String).unwrap_or(Value::Null));
            map.insert("kind".to_string(), json!(invocation.mode_wire()));
            map.insert("resumed".to_string(), json!(resumed));
            if let Some(attempt) = attempt {
                map.insert("attempt".to_string(), attempt);
            }
            Value::Object(map)
        };
        let span: Rc<dyn pi_chord::context::TelemetrySpan> = Rc::new(pi_chord::context::NoopTelemetrySpan);
        let started = (self.now)();
        let previous_context = invocation.context.borrow().clone();
        let span_context = pi_chord::context::with_telemetry(span, previous_context.context.clone());
        *invocation.context.borrow_mut() =
            SessionContext { context: span_context, telemetry: previous_context.telemetry.clone() };
        let result = run();
        *invocation.context.borrow_mut() = previous_context;
        let state = invocation
            .record
            .borrow()
            .clone()
            .expect("invocation record available until phase end");
        let fault = invocation.fault.borrow().clone();
        let outcome = if let Some(fault) = &fault {
            match fault {
                TaskOutcome::Completed { .. } => json!("done"),
                TaskOutcome::Aborted { .. } => json!("aborted"),
                _ => json!("faulted"),
            }
        } else if state.state.is_terminal() || state.state.is_completing() {
            match state_outcome_status(&state.state).as_deref() {
                Some("completed") => json!("done"),
                Some("aborted") => json!("aborted"),
                _ => json!("faulted"),
            }
        } else if state.state.is_waiting() || state.state.is_sleeping() {
            json!(if state.state.is_waiting() { "waiting" } else { "sleeping" })
        } else if invocation.ended.get() || self.closing.get() {
            json!("aborted")
        } else {
            json!(format!("next={}", checkpoint_phase(&task_checkpoint(&state)).unwrap_or_default()))
        };
        (self.metrics.histogram_record)(
            (self.now)() - started,
            &json!({ "task": task.base.kind, "phase": checkpoint_phase(&checkpoint), "outcome": outcome }),
        );
        let _ = attributes;
        result
    }

    fn decide(
        &self,
        tx: &mut Transaction,
        current: &TaskRecord,
        previous: Option<&PhaseResult>,
        state: &Rc<RefCell<RunState>>,
        extension: Option<String>,
        context: &SessionContext,
    ) -> Result<Decision, ThrownValue> {
        if current.base.abort_requested {
            return Ok(Decision::End);
        }
        if !current.base.background && self.below_cancelled(parent_of(current)) {
            self.cascade_pending.set(true);
            self.schedule_reconcile();
            return Ok(Decision::End);
        }
        let Some(previous) = previous else { return Ok(Decision::Continue) };
        if let Some(failure) = &previous.failure {
            return Ok(Decision::Fault(failure.clone()));
        }
        if json_equal(&task_checkpoint(current), &previous.checkpoint) {
            let message = format!(
                "Task {} phase {} returned without durable progress",
                current.base.kind,
                checkpoint_phase(&previous.checkpoint).unwrap_or_default()
            );
            return Ok(Decision::Fault(plain_error(message)));
        }
        let snapshot = match (self.registry.snapshot)() {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Decision::Fault(error)),
        };
        {
            let mut run_state = state.borrow_mut();
            run_state.snapshot = snapshot.clone();
        }
        let next = snapshot.task(&current.base.kind).cloned();
        let current_task = state.borrow().task.clone();
        let same_task = next.as_ref().map(|next| Rc::ptr_eq(next, &current_task)).unwrap_or(false);
        if !same_task {
            if let Some(next) = &next {
                if can_reserve(next, current) {
                    let checkpoint = task_checkpoint(current);
                    tx.set_task(with_state(current, TaskState::Pending { checkpoint }))?;
                    return Ok(Decision::End);
                }
            }
            let mut run_state = state.borrow_mut();
            let needs_report = match &run_state.reported {
                None => true,
                Some(reported) => match (&reported.task, &next) {
                    (None, None) => false,
                    (None, Some(_)) | (Some(_), None) => true,
                    (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
                },
            };
            if needs_report {
                run_state.reported = Some(ReportedTask { task: next.clone() });
                drop(run_state);
                let reason = if next.is_none() { "missing_task" } else { "incompatible_task" };
                let mut info = Map::new();
                info.insert("type".to_string(), json!("task_outdated"));
                if let Some(extension) = &extension {
                    info.insert("extension".to_string(), json!(extension));
                }
                for (key, value) in self.about_task_owned(current) {
                    info.entry(key).or_insert(value);
                }
                info.insert("reason".to_string(), json!(reason));
                (self.report)(
                    &plain_error(format!(
                        "Task {} keeps running under its old {} definition",
                        current.base.id, current.base.kind
                    )),
                    &Value::Object(info),
                    Some(context),
                );
            }
        }
        Ok(Decision::Continue)
    }

    fn run_abort(&self, reservation: Reservation) -> Result<(), ThrownValue> {
        let invocation = reservation.invocation.clone();
        let Some(current) = self.live_get(invocation.task_id) else { return Ok(()) };
        if self.closing.get() {
            return Ok(());
        }
        let invocation = invocation.clone();
        self.phase(&invocation, &current, || {
            let mut failure: Option<ThrownValue> = None;
            {
                let phase = Rc::new(Phase {
                    snapshot: RefCell::new(reservation.snapshot.clone()),
                    task: reservation.task.clone(),
                    agent: RefCell::new(None),
                });
                let _runtime = self.runtime(&invocation, &phase);
                match definition_abort(&reservation.task) {
                    None => {
                        failure = Some(type_error(
                            "erased(reservation.task).abort is not a function. (In 'erased(reservation.task).abort(current, runtime, invocation.context)', 'erased(reservation.task).abort' is undefined)",
                        ));
                    }
                    Some(wired) => {
                        match self.run_wired_abort(&invocation, &phase, wired, &current) {
                            Ok(()) => {}
                            Err(error) => failure = Some(error),
                        }
                    }
                }
            }
            let message = format!(
                "Abort handler of task {} returned without a terminal outcome",
                invocation.task_id
            );
            let scheduler = self.self_rc();
            let invocation2 = invocation.clone();
            scheduler.step(&invocation2, {
                let failure = failure.clone();
                Box::new(move |_tx: &mut Transaction, _current: &TaskRecord| {
                    Ok(Decision::Fault(failure.unwrap_or_else(|| plain_error(message.clone()))))
                })
            })?;
            Ok(())
        })
    }

    fn step(
        &self,
        invocation: &Rc<Invocation>,
        decide: Box<dyn FnOnce(&mut Transaction, &TaskRecord) -> Result<Decision, ThrownValue>>,
    ) -> Result<Option<TaskRecord>, ThrownValue> {
        let fault_slot: Rc<RefCell<Option<ThrownValue>>> = Rc::new(RefCell::new(None));
        let scheduler = self.self_rc();
        let invocation2 = invocation.clone();
        let session = self.session();
        let step_context = without_abort_signal(invocation.context.borrow().context.clone());
        let step_context =
            SessionContext { context: step_context, telemetry: invocation.context.borrow().telemetry.clone() };
        let decided: Result<Option<TaskRecord>, ThrownValue> = session.commit_with(
            {
                let fault_slot = Rc::clone(&fault_slot);
                move |tx: &mut Transaction| -> Result<Option<TaskRecord>, ThrownValue> {
                    let found = scheduler.live_get(invocation2.task_id);
                    let current = found.filter(|record| record.state.is_running());
                    let decision = if current.is_some() && !scheduler.closing.get() {
                        decide(tx, current.as_ref().expect("current present"))?
                    } else {
                        Decision::End
                    };
                    match decision {
                        Decision::Continue => return Ok(current),
                        Decision::End => {
                            scheduler.end(&invocation2);
                            return Ok(None);
                        }
                        Decision::Fault(fault_value) => {
                            scheduler.end(&invocation2);
                            *fault_slot.borrow_mut() = Some(fault_value.clone());
                            let message = error_message(&fault_value);
                            let outcome =
                                TaskOutcome::Faulted { error: TaskOutcomeError { message, detail: None } };
                            *invocation2.fault.borrow_mut() = Some(outcome.clone());
                            scheduler.terminate(tx, current.as_ref().expect("fault requires current"), outcome)?;
                            return Ok(None);
                        }
                    }
                }
            },
            &step_context,
            TransactionScope::default(),
            None,
        );
        match decided {
            Ok(continued) => {
                if let Some(fault_value) = fault_slot.borrow_mut().take() {
                    let context = invocation.context.borrow().clone();
                    let mut info = Map::new();
                    info.insert("type".to_string(), json!("task_faulted"));
                    for (key, value) in self.about_task_invocation(invocation) {
                        info.insert(key, value);
                    }
                    info.insert("reason".to_string(), json!("threw"));
                    (self.report)(&fault_value, &Value::Object(info), Some(&context));
                }
                Ok(continued)
            }
            Err(error) => {
                self.end(invocation);
                let context = invocation.context.borrow().clone();
                self.fail_session(error, Some(&context));
                Ok(None)
            }
        }
    }

    fn terminate(&self, tx: &mut Transaction, record: &TaskRecord, outcome: SchedulerOutcome) -> Result<(), ThrownValue> {
        self.load_scopes(false)?;
        let overlay = overlay_of(tx);
        if self.has_owned_live(record.base.id, Some(&overlay), None) {
            tx.set_task(with_state(record, TaskState::Completing { outcome }))?;
            return Ok(());
        }
        tx.set_task(with_state(record, TaskState::Terminal { outcome: outcome.clone() }))?;
        (self.settle_outcome)(tx, record, &outcome)?;
        Ok(())
    }

    /// `#commitState(tx, invocation, current, next)` (scheduler.ts:1959-1980).
    fn commit_state(
        &self,
        tx: &mut Transaction,
        invocation: &Rc<Invocation>,
        current: &TaskRecord,
        next: TaskState,
    ) -> Result<(), ThrownValue> {
        match &next {
            TaskState::Waiting { on, policy, .. } => {
                self.validate_wait(tx, invocation, current, on, join_policy_wire(policy))?
            }
            TaskState::Sleeping { until, .. } => validate_sleep(invocation, current.base.id, *until)?,
            TaskState::Terminal { outcome } => {
                let overlay = overlay_of(tx);
                self.load_scopes(false)?;
                for (_, record) in overlay.tasks.clone() {
                    self.load_chain(parent_of(&record), Some(&overlay))?;
                }
                if self.has_owned_live(current.base.id, Some(&overlay), None) {
                    tx.set_task(with_state(
                        &progressed(current),
                        TaskState::Completing { outcome: outcome.clone() },
                    ))?;
                    return Ok(());
                }
            }
            _ => {}
        }
        let same = json_equal_state(&current.state, &next);
        let progressed = progressed(current);
        tx.set_task(with_state(if same { current } else { &progressed }, next))
    }

    #[cfg(test)]
    fn commit_state_raw(
        &self,
        tx: &mut Transaction,
        invocation: &Rc<Invocation>,
        current: &TaskRecord,
        next: Value,
    ) -> Result<(), ThrownValue> {
        let status = next.get("status").and_then(Value::as_str);
        match status {
            Some("waiting") => {
                self.validate_wait_raw(tx, invocation, current, next.get("on"), next.get("policy"))?;
            }
            Some("sleeping") => {
                let until_val = next.get("until");
                match until_val.and_then(Value::as_f64) {
                    Some(until) => validate_sleep(invocation, current.base.id, until)?,
                    None => {
                        if invocation.mode == InvocationMode::Abort {
                            return Err(plain_error(format!(
                                "Abort handler of task {} cannot sleep",
                                current.base.id
                            )));
                        }
                        let text = until_val
                            .map(pi_ai::jssemantics::js_value_to_string)
                            .unwrap_or_else(|| "undefined".to_string());
                        return Err(plain_error(format!(
                            "Task {} cannot sleep until {}: not a time in milliseconds",
                            current.base.id, text
                        )));
                    }
                }
            }
            Some("terminal") => {
                let overlay = overlay_of(tx);
                self.load_scopes(false)?;
                for (_, record) in overlay.tasks.clone() {
                    self.load_chain(parent_of(&record), Some(&overlay))?;
                }
                if self.has_owned_live(current.base.id, Some(&overlay), None) {
                    let outcome_val = next.get("outcome").cloned().unwrap_or(Value::Null);
                    let completing_state = match serde_json::from_value::<TaskOutcome>(outcome_val.clone()) {
                        Ok(outcome) => TaskState::Completing { outcome },
                        Err(_) => TaskState::Raw(json!({ "status": "completing", "outcome": outcome_val })),
                    };
                    tx.set_task(with_state(&progressed(current), completing_state))?;
                    return Ok(());
                }
            }
            _ => {}
        }
        let next_state = match serde_json::from_value::<TaskState>(next.clone()) {
            Ok(state) => state,
            Err(_) => TaskState::Raw(next.clone()),
        };
        let same = json_equal(&serde_json::to_value(&current.state).unwrap_or(Value::Null), &next);
        let progressed = progressed(current);
        tx.set_task(with_state(if same { current } else { &progressed }, next_state))
    }

    #[cfg(test)]
    fn validate_wait_raw(
        &self,
        tx: &mut Transaction,
        invocation: &Rc<Invocation>,
        current: &TaskRecord,
        on_val: Option<&Value>,
        policy_val: Option<&Value>,
    ) -> Result<(), ThrownValue> {
        if invocation.mode == InvocationMode::Abort {
            return Err(plain_error(format!("Abort handler of task {} cannot wait", current.base.id)));
        }
        let items: Vec<Value> = match on_val {
            None => return Err(type_error("undefined is not an object (evaluating 'on')")),
            Some(Value::Null) => return Err(type_error("null is not an object (evaluating 'on')")),
            Some(Value::Number(_)) => return Err(type_error("number is not iterable")),
            Some(Value::Bool(flag)) => {
                return Err(type_error(if *flag { "true is not iterable" } else { "false is not iterable" }))
            }
            Some(Value::Object(_)) => return Err(type_error("{} is not iterable")),
            Some(Value::String(text)) => {
                if let Some(first) = text.chars().next() {
                    return Err(plain_error(format!("Task {} does not exist", first)));
                }
                Vec::new()
            }
            Some(Value::Array(items)) => items.clone(),
        };
        let policy = policy_val.and_then(Value::as_str).unwrap_or("");
        let overlay = overlay_of(tx);
        let mut targets: Vec<TaskId> = Vec::new();
        for item in &items {
            let Some(id) = item.as_f64().filter(|id| id.is_finite()) else {
                return Err(plain_error(format!(
                    "Task {} does not exist",
                    pi_ai::jssemantics::js_value_to_string(item)
                )));
            };
            let member = match overlay_find_task(&overlay, id).cloned().or_else(|| self.live_get(id)) {
                Some(member) => Some(member),
                None => self
                    .storage
                    .borrow_mut()
                    .task(id, &self.context.storage_ctx())
                    .map_err(storage_thrown)?,
            };
            let Some(member) = member else {
                return Err(plain_error(format!(
                    "Task {} does not exist",
                    pi_ai::jssemantics::js_number_to_string(id)
                )));
            };
            if policy == "failFast" && member.base.owner != Some(current.base.id) {
                return Err(plain_error(format!(
                    "Task {} can wait failFast only on tasks it owns; {} is not one",
                    current.base.id, id
                )));
            }
            if !member.state.is_terminal() && member.base.owner != Some(current.base.id) {
                targets.push(id);
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        let cycle = self.wait_cycle(current.base.id, &targets, &overlay)?;
        if let Some(cycle) = cycle {
            return Err(plain_error(format!(
                "Task {} cannot wait on {}: {} is a wait cycle",
                current.base.id,
                cycle[0],
                {
                    let mut steps = vec![current.base.id];
                    steps.extend(cycle.iter().copied());
                    steps
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(" -> ")
                }
            )));
        }
        Ok(())
    }

    /// `#validateWait(tx, invocation, current, on, policy)` (scheduler.ts:1990-2017).
    fn validate_wait(
        &self,
        tx: &mut Transaction,
        invocation: &Rc<Invocation>,
        current: &TaskRecord,
        on: &[TaskId],
        policy: &str,
    ) -> Result<(), ThrownValue> {
        if invocation.mode == InvocationMode::Abort {
            return Err(plain_error(format!("Abort handler of task {} cannot wait", current.base.id)));
        }
        let overlay = overlay_of(tx);
        let mut targets: Vec<TaskId> = Vec::new();
        for id in on {
            let member = match overlay_find_task(&overlay, *id).cloned().or_else(|| self.live_get(*id)) {
                Some(member) => Some(member),
                None => self
                    .storage
                    .borrow_mut()
                    .task(*id, &self.context.storage_ctx())
                    .map_err(storage_thrown)?,
            };
            let Some(member) = member else {
                return Err(plain_error(format!("Task {} does not exist", id)));
            };
            if policy == "failFast" && member.base.owner != Some(current.base.id) {
                return Err(plain_error(format!(
                    "Task {} can wait failFast only on tasks it owns; {} is not one",
                    current.base.id, id
                )));
            }
            if !member.state.is_terminal() && member.base.owner != Some(current.base.id) {
                targets.push(*id);
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        let cycle = self.wait_cycle(current.base.id, &targets, &overlay)?;
        if let Some(cycle) = cycle {
            return Err(plain_error(format!(
                "Task {} cannot wait on {}: {} is a wait cycle",
                current.base.id,
                cycle[0],
                {
                    let mut steps = vec![current.base.id];
                    steps.extend(cycle.iter().copied());
                    steps
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(" -> ")
                }
            )));
        }
        Ok(())
    }

    fn wait_cycle(&self, task: TaskId, on: &[TaskId], overlay: &Overlay) -> Result<Option<Vec<TaskId>>, ThrownValue> {
        self.load_scopes(false)?;
        let from: RefCell<Vec<(TaskId, Option<TaskId>)>> = RefCell::new(Vec::new());
        let walked: RefCell<Vec<TaskId>> = RefCell::new(Vec::new());
        let pending: RefCell<Vec<TaskId>> = RefCell::new(Vec::new());
        let reach = |from: &RefCell<Vec<(TaskId, Option<TaskId>)>>,
                     pending: &RefCell<Vec<TaskId>>,
                     id: TaskId,
                     via: Option<TaskId>| {
            if from.borrow().iter().any(|(existing, _)| *existing == id) {
                return;
            }
            from.borrow_mut().push((id, via));
            pending.borrow_mut().push(id);
        };
        let path = |from: &RefCell<Vec<(TaskId, Option<TaskId>)>>, end: TaskId| -> Vec<TaskId> {
            let mut steps: Vec<TaskId> = Vec::new();
            let mut at = Some(end);
            while let Some(current) = at {
                steps.insert(0, current);
                at = from
                    .borrow()
                    .iter()
                    .find(|(id, _)| *id == current)
                    .and_then(|(_, via)| *via);
            }
            steps
        };
        for id in on {
            reach(&from, &pending, *id, None);
        }
        while let Some(id) = pending.borrow_mut().pop() {
            if id == task {
                return Ok(Some(path(&from, id)));
            }
            let record = overlay_find_task(overlay, id)
                .cloned()
                .or_else(|| self.live_get(id));
            let Some(record) = record else { continue };
            if matches!(record.state, TaskState::Terminal { .. }) {
                continue;
            }
            if let TaskState::Waiting { on: waiting_on, .. } = &record.state {
                if !record.base.abort_requested {
                    for member in waiting_on.clone() {
                        reach(&from, &pending, member, Some(id));
                    }
                }
            }
            if walked.borrow().contains(&id) {
                continue;
            }
            walked.borrow_mut().push(id);
            let mut found: Vec<TaskId> = Vec::new();
            let walk = self.walk_down_collect(
                &Node::Task(id),
                WalkOptions {
                    overlay: Some(overlay),
                    cross_background: false,
                    enter: Some(&|below: TaskId| !walked.borrow().contains(&below)),
                },
            );
            for (below, node, live) in walk {
                let Some(_live) = live else { continue };
                if node.background {
                    continue;
                }
                found.push(below);
                reach(&from, &pending, below, Some(id));
            }
            for below in found {
                walked.borrow_mut().push(below);
            }
        }
        Ok(None)
    }

    fn end(&self, invocation: &Rc<Invocation>) {
        if invocation.ended.get() {
            return;
        }
        invocation.ended.set(true);
        {
            let mut invocations = self.invocations.borrow_mut();
            let same = invocations
                .iter()
                .any(|(id, existing)| *id == invocation.task_id && Rc::ptr_eq(existing, invocation));
            if same {
                invocations.retain(|(id, existing)| !(*id == invocation.task_id && Rc::ptr_eq(existing, invocation)));
                if self.live_has(invocation.task_id)
                    && !self.runnable.borrow().contains(&invocation.task_id)
                {
                    self.runnable.borrow_mut().push(invocation.task_id);
                }
            }
        }
        for watch in invocation.watches.borrow().iter() {
            let _ = watch.stop();
        }
        for token in invocation.timers.borrow().iter() {
            self.timers.borrow_mut().disarm(*token);
        }
        invocation.timers.borrow_mut().clear();
        invocation.controller.cancel(Some(json!(format!(
            "Task {} invocation has ended",
            invocation.task_id
        ))));
    }

    fn idle(&self, conversation_id: Option<ConversationId>) -> bool {
        let scope = match conversation_id {
            None => Scope::Roots,
            Some(id) => Scope::Conversation(id),
        };
        for id in self.unloaded.borrow().clone() {
            if let Some(record) = self.live_get(id) {
                if !record.base.background && self.in_scope(parent_of(&record), scope, false) != Some(false) {
                    return false;
                }
            }
        }
        let starts: Vec<ConversationId> = match conversation_id {
            None => self.roots.borrow().clone(),
            Some(id) => vec![id],
        };
        for start in starts {
            for (_id, node, live) in
                self.walk_down_collect(&conversation_node(start), WalkOptions::default())
            {
                if live.is_some() && !node.background {
                    return false;
                }
            }
        }
        true
    }

    fn resumed_delete(&self, id: TaskId) -> bool {
        let before = self.resumed.borrow().contains(&id);
        self.resumed.borrow_mut().retain(|existing| *existing != id);
        before
    }

    fn about_task_invocation(&self, invocation: &Rc<Invocation>) -> Vec<(String, Value)> {
        let mut out = vec![(
            "task".to_string(),
            report_task(invocation.task_id, &invocation.kind, invocation.conversation_id),
        )];
        if let Some(extension) = &invocation.extension {
            out.push(("extension".to_string(), json!(extension)));
        }
        out
    }

    fn runtime(&self, invocation: &Rc<Invocation>, phase: &Rc<Phase>) -> RuntimeHandle {
        RuntimeHandle { scheduler: self.self_rc(), invocation: invocation.clone(), phase: phase.clone() }
    }

    fn run_wired_phase(
        &self,
        invocation: &Rc<Invocation>,
        phase: &Rc<Phase>,
        wired: WiredPhase,
        task: &TaskRecord,
    ) -> Result<(), ThrownValue> {
        let handle = self.runtime(invocation, phase);
        match wired {
            WiredPhase::CompactionSelect
            | WiredPhase::CompactionSummarize
            | WiredPhase::CompactionRetry => {
                let mut runtime = CompactionSchedulerRuntime::new(handle)?;
                let running = compaction_running_of(task)?;
                match wired {
                    WiredPhase::CompactionSelect => crate::harness::compaction::select_phase(&mut runtime, &running),
                    WiredPhase::CompactionSummarize => {
                        crate::harness::compaction::summarize_phase(&mut runtime, &running)
                    }
                    _ => crate::harness::compaction::retry_phase(&mut runtime, &running),
                }
            }
            WiredPhase::GenerationPrepare
            | WiredPhase::GenerationRequest
            | WiredPhase::GenerationRetry
            | WiredPhase::GenerationPoll
            | WiredPhase::GenerationTools => {
                let mut runtime = GenerationSchedulerRuntime::new(handle)?;
                let running = generation_running_of(task)?;
                match wired {
                    WiredPhase::GenerationPrepare => crate::harness::generation::prepare_phase(&mut runtime, &running),
                    WiredPhase::GenerationRequest => crate::harness::generation::request_phase(&mut runtime, &running),
                    WiredPhase::GenerationRetry => crate::harness::generation::retry_phase(&mut runtime, &running),
                    WiredPhase::GenerationPoll => crate::harness::generation::poll_phase(&mut runtime, &running),
                    _ => crate::harness::generation::tools_phase(&mut runtime, &running),
                }
            }
            WiredPhase::ToolCall => {
                let context = invocation.context.borrow().clone();
                let input = match &task.base.input {
                    Value::Object(map) => map.clone(),
                    Value::Null => {
                        return Err(type_error(
                            "null is not an object (evaluating 'input.kind')",
                        ))
                    }
                    _ => Map::new(),
                };
                crate::harness::tool::call_phase(&handle, &input, &context)
            }
            #[cfg(test)]
            WiredPhase::Scripted(script) => {
                let context = invocation.context.borrow().clone();
                run_scripted_phase(&handle, &script, &context)
            }
        }
    }

    fn run_wired_abort(
        &self,
        invocation: &Rc<Invocation>,
        phase: &Rc<Phase>,
        wired: WiredAbort,
        current: &TaskRecord,
    ) -> Result<(), ThrownValue> {
        let handle = self.runtime(invocation, phase);
        match wired {
            WiredAbort::Compaction => {
                let mut runtime = CompactionSchedulerRuntime::new(handle)?;
                let running = compaction_running_of(current)?;
                crate::harness::compaction::abort_phase(&mut runtime, &running)
            }
            WiredAbort::Generation => {
                let mut runtime = GenerationSchedulerRuntime::new(handle)?;
                let running = generation_running_of(current)?;
                crate::harness::generation::abort_phase(&mut runtime, &running)
            }
        }
    }
}

struct DrainGuard {
    scheduler: Rc<TaskScheduler>,
    done: bool,
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        if !self.done {
            self.scheduler.draining.set(false);
        }
    }
}

/// State `#run` (snapshot/task/reported — scheduler.ts:1730).
struct RunState {
    task: Rc<AnyTask>,
    snapshot: Rc<RegistrySnapshot>,
    reported: Option<ReportedTask>,
}

pub struct RuntimeHandle {
    scheduler: Rc<TaskScheduler>,
    invocation: Rc<Invocation>,
    phase: Rc<Phase>,
}

impl RuntimeHandle {
    /// `taskId`.
    pub fn task_id(&self) -> TaskId {
        self.invocation.task_id
    }

    /// `conversationId`.
    pub fn conversation_id(&self) -> ConversationId {
        self.invocation.conversation_id
    }

    pub fn signal(&self) -> pi_chord::context::AbortState {
        self.invocation.context.borrow().context.abort_state()
    }

    pub fn models(&self) -> Value {
        (self.scheduler.models)()
    }

    pub fn agent(&self, context: &SessionContext) -> Result<Value, ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        let mut agent_slot = self.phase.agent.borrow_mut();
        if agent_slot.is_none() {
            let snapshot = self.phase.snapshot.borrow().clone();
            let call_context = self.invocation.context.borrow().clone();
            let waiter = match (self.scheduler.agent)(self.invocation.conversation_id, &snapshot, &call_context) {
                Ok(agent) => {
                    let waiter = Waiter::<Value>::settled(Ok(agent));
                    waiter
                }
                Err(error) => Waiter::<Value>::settled(Err(error)),
            };
            *agent_slot = Some(waiter);
        }
        drop(agent_slot);
        let waiter = self.phase.agent.borrow().clone().expect("agent set above");
        let result = waiter.result().expect("agent resolves synchronously");
        result.map(|agent| {
            let _ = context;
            agent
        })
    }

    /// `get settings()` — settings host wire.
    pub fn settings(&self) -> Result<Option<Value>, ThrownValue> {
        (self.scheduler.settings)()
    }

    /// `env(context)`.
    pub fn env(&self, context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
        self.read(|| {
            (self.scheduler.env)(self.invocation.conversation_id, context)
        })
    }

    pub fn hooks_each(&self, name: &str, invoke: &mut dyn FnMut(Value) -> Result<(), ThrownValue>) -> Result<(), ThrownValue> {
        let agent = self.agent(&self.invocation.context.borrow())?;
        let task_name = json!(self.phase.task.definition.name.clone());
        for registration in crate::harness::agent::agent_hooks(&agent, &task_name)? {
            let extension = registration.get("extension").and_then(Value::as_str).map(str::to_string);
            let Some(handlers) = registration.get("handlers") else { continue };
            let Some(handler) = handlers.get(name) else { continue };
            if !handler.is_object() {
                continue;
            }
            let mut call = || -> Result<(), ThrownValue> { invoke(handler.clone()) };
            match call() {
                Ok(()) => {}
                Err(error) => {
                    if self.invocation.context.borrow().context.abort_state().aborted {
                        return Err(error);
                    }
                    let context = self.invocation.context.borrow().clone();
                    let mut info = Map::new();
                    info.insert("type".to_string(), json!("extension_error"));
                    if let Some(extension) = extension {
                        info.insert("extension".to_string(), json!(extension));
                    }
                    info.insert(
                        "task".to_string(),
                        report_task(self.invocation.task_id, &self.invocation.kind, self.invocation.conversation_id),
                    );
                    (self.scheduler.report)(&error, &Value::Object(info), Some(&context));
                }
            }
        }
        Ok(())
    }

    pub fn registry(&self) -> Rc<RegistrySnapshot> {
        self.phase.snapshot.borrow().clone()
    }

    pub fn commit(
        &self,
        change: &mut dyn FnMut(&mut Transaction, &TaskRecord) -> Result<Option<TaskState>, ThrownValue>,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        let scheduler = self.scheduler.clone();
        let invocation = self.invocation.clone();
        let checkpoint: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&checkpoint);
        self.gated(
            move |tx: &mut Transaction, current: &TaskRecord| {
                let next = change(tx, current)?;
                if let Some(next) = &next {
                    scheduler.commit_state(tx, &invocation, current, next.clone())?;
                }
                if let Some(TaskState::Running { checkpoint: next_checkpoint, .. }) = &next {
                    if task_checkpoint(current).get("phase") != next_checkpoint.get("phase") {
                        *slot.borrow_mut() = checkpoint_phase(next_checkpoint);
                    }
                }
                Ok(())
            },
            context,
        )?;
        let _ = checkpoint.borrow().clone();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn commit_raw(
        &self,
        change: &mut dyn FnMut(&mut Transaction, &TaskRecord) -> Result<Option<Value>, ThrownValue>,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        let scheduler = self.scheduler.clone();
        let invocation = self.invocation.clone();
        let checkpoint: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&checkpoint);
        self.gated(
            move |tx: &mut Transaction, current: &TaskRecord| {
                let next = change(tx, current)?;
                if let Some(next) = &next {
                    scheduler.commit_state_raw(tx, &invocation, current, next.clone())?;
                    if next.get("status").and_then(Value::as_str) == Some("running") {
                        let next_cp = next.get("checkpoint").unwrap_or(&Value::Null);
                        if task_checkpoint(current).get("phase") != next_cp.get("phase") {
                            *slot.borrow_mut() = checkpoint_phase(next_cp);
                        }
                    }
                }
                Ok(())
            },
            context,
        )?;
        let _ = checkpoint.borrow().clone();
        Ok(())
    }

    pub fn memo(&self, name: &str, candidate: Option<Value>, context: Option<&SessionContext>) -> Result<Value, ThrownValue> {
        match (candidate, context) {
            (None, _) => self.read(|| {
                let record = self.scheduler.live_get(self.invocation.task_id);
                Ok(memo_of(record.as_ref(), name).unwrap_or(Value::Null))
            }),
            (Some(candidate), Some(context)) => {
                let name = name.to_string();
                self.gated(
                    move |tx: &mut Transaction, current: &TaskRecord| {
                        if let Some(winner) = memo_of(Some(current), &name) {
                            return Ok(winner);
                        }
                        let mut memos = current.base_memos();
                        memos.insert(name.clone(), candidate.clone());
                        let mut next = current.clone();
                        next.memos = Some(memos);
                        tx.set_task(next)?;
                        Ok(candidate.clone())
                    },
                    context,
                )
            }
            (Some(_), None) => Err(plain_error("memo set requires context")),
        }
    }

    /// `sleepUntil(until, checkpoint, context)` — `#gated` + sleeping.
    pub fn sleep_until(&self, until: f64, checkpoint: Value, context: &SessionContext) -> Result<(), ThrownValue> {
        let scheduler = self.scheduler.clone();
        let invocation = self.invocation.clone();
        self.gated(
            move |tx: &mut Transaction, current: &TaskRecord| {
                scheduler.commit_state(
                    tx,
                    &invocation,
                    current,
                    TaskState::Sleeping { checkpoint, until },
                )
            },
            context,
        )
    }

    pub fn snapshot(
        &self,
        token: &crate::documents::DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.read(|| self.scheduler.session().snapshot(token, owner, key, context))
    }

    pub fn snapshot_as_of(
        &self,
        token: &crate::documents::DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        at: EntryId,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.read(|| self.scheduler.session().snapshot_as_of(token, owner, key, at, context))
    }

    /// `getTask(id, context)`.
    pub fn get_task(&self, id: TaskId, context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
        self.read(|| {
            self.scheduler
                .session()
                .read_on_line(|| {
                    self.scheduler
                        .storage
                        .borrow_mut()
                        .task(id, &context.storage_ctx())
                        .map_err(storage_thrown)
                        .map(|record| record.map(|record| record_wire(&record)))
                })
        })
    }

    /// `waitForTask(id, context)`.
    pub fn wait_for_task(&self, id: TaskId, context: &SessionContext) -> Result<Value, ThrownValue> {
        self.read(|| {
            let bound = with_abort_signal(
                self.invocation.context.borrow().context.abort_state(),
                context.context.clone(),
            );
            let bound = SessionContext { context: bound, telemetry: context.telemetry.clone() };
            self.scheduler.wait_for_task(id, &bound)
        })
    }

    pub fn owned_tasks(&self, context: &SessionContext) -> Result<Vec<Value>, ThrownValue> {
        self.read(|| {
            self.scheduler.session().read_on_line(|| {
                if self.invocation.ended.get() {
                    return Err(ended_error(&self.invocation));
                }
                let abort_state = context.context.abort_state();
                if abort_state.aborted {
                    return Err(crate::session::cancellation_error(&abort_state));
                }
                let mut owned: Vec<TaskRecord> = Vec::new();
                for node in self.scheduler.below_children(&Node::Task(self.invocation.task_id)).unwrap_or_default() {
                    let Node::Task(id) = node else { continue };
                    if let Some(record) = self.scheduler.live_get(id) {
                        if record.base.owner == Some(self.invocation.task_id) {
                            owned.push(record);
                        }
                    }
                }
                owned.sort_by(|a, b| a.base.id.partial_cmp(&b.base.id).unwrap_or(std::cmp::Ordering::Equal));
                Ok(owned.iter().map(record_wire).collect())
            })
        })
    }

    /// `abortOwned(id, context)`.
    pub fn abort_owned(&self, id: TaskId, context: &SessionContext) -> Result<(), ThrownValue> {
        self.read(|| {
            let bound = with_abort_signal(
                self.invocation.context.borrow().context.abort_state(),
                context.context.clone(),
            );
            let bound = SessionContext { context: bound, telemetry: context.telemetry.clone() };
            let record = self
                .scheduler
                .session()
                .read_on_line(|| {
                    self.scheduler
                        .storage
                        .borrow_mut()
                        .task(id, &bound.storage_ctx())
                        .map_err(storage_thrown)
                })?;
            if record.as_ref().map(|record| record.base.owner) != Some(Some(self.invocation.task_id)) {
                return Err(plain_error(format!(
                    "Task {} is not owned by task {}",
                    id, self.invocation.task_id
                )));
            }
            if let Some(record) = &record {
                if matches!(record.state, TaskState::Terminal { .. }) {
                    return Ok(());
                }
            }
            self.scheduler.abort(id, &bound, true)?;
            let _ = self.scheduler.wait_for_task_handle(id, &bound)?;
            Ok(())
        })
    }

    pub fn outcomes(&self, ids: &[TaskId], context: &SessionContext) -> Result<Vec<Value>, ThrownValue> {
        self.read(|| {
            self.scheduler.session().read_on_line(|| {
                let mut outcomes = Vec::new();
                for id in ids {
                    let state = self
                        .scheduler
                        .storage
                        .borrow_mut()
                        .task(*id, &context.storage_ctx())
                        .map_err(storage_thrown)?
                        .map(|record| record.state);
                    match state {
                        Some(TaskState::Terminal { outcome }) => outcomes.push(serde_json::to_value(outcome).unwrap_or(Value::Null)),
                        Some(TaskState::Raw(raw)) if raw.get("status").and_then(Value::as_str) == Some("terminal") => {
                            outcomes.push(raw.get("outcome").cloned().unwrap_or(Value::Null));
                        }
                        _ => return Err(plain_error(format!("Task {} is not terminal", id))),
                    }
                }
                Ok(outcomes)
            })
        })
    }

    /// `conversation(id, context)` — handle invocation-bound.
    pub fn conversation(&self, id: ConversationId, context: &SessionContext) -> Result<Option<BoundConversation>, ThrownValue> {
        self.read(|| {
            let binding = InvocationBinding {
                signal: self.invocation.context.borrow().context.abort_state(),
                check: {
                    let invocation = self.invocation.clone();
                    Rc::new(move || {
                        if invocation.ended.get() {
                            return Err(ended_error(&invocation));
                        }
                        Ok(())
                    })
                },
            };
            (self.scheduler.conversation)(id, &binding, context)
        })
    }

    pub fn entry(
        &self,
        token: Option<&Value>,
        id: EntryId,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.read(|| {
            let found = self.scheduler.session().read_on_line(|| {
                self.scheduler
                    .storage
                    .borrow_mut()
                    .entry_scoped(self.invocation.conversation_id, id, &context.storage_ctx())
                    .map_err(storage_thrown)
            })?;
            let entry = found.map(|found| {
                serde_json::to_value(&found.entry).unwrap_or(Value::Null)
            });
            match token {
                None => Ok(entry),
                Some(token) => {
                    let kind = token.get("kind").and_then(Value::as_str);
                    let entry_kind = entry.as_ref().and_then(|entry| entry.get("kind")).and_then(Value::as_str);
                    Ok(if kind == entry_kind { entry } else { None })
                }
            }
        })
    }

    pub fn context(
        &self,
        conversation_id: ConversationId,
        context: &SessionContext,
        at: Option<EntryId>,
    ) -> Result<Value, ThrownValue> {
        Ok(self.context_view(conversation_id, context, at)?.to_wire())
    }

    pub fn context_view(
        &self,
        conversation_id: ConversationId,
        context: &SessionContext,
        at: Option<EntryId>,
    ) -> Result<ContextViewWire, ThrownValue> {
        self.read(|| {
            let previous = self
                .scheduler
                .contexts
                .borrow()
                .iter()
                .find(|(id, _)| *id == conversation_id)
                .map(|(_, kept)| kept.range.clone());
            let (view, range) = read_context_from(
                &self.scheduler.session(),
                &mut *self.scheduler.storage.borrow_mut(),
                conversation_id,
                context,
                at,
                previous.as_ref(),
            )?;
            let kept = self
                .scheduler
                .contexts
                .borrow()
                .iter()
                .find(|(id, _)| *id == conversation_id)
                .map(|(_, kept)| kept.range.bounds.tail);
            let new_tail = range.as_ref().map(|range| range.bounds.tail);
            if let Some(tail) = new_tail {
                let better = kept.map(|kept| kept <= tail).unwrap_or(true);
                if better && !self.scheduler.closing.get() && !self.invocation.ended.get() {
                    if !self.scheduler.idle(Some(conversation_id)) {
                        self.scheduler.contexts.borrow_mut().retain(|(id, _)| *id != conversation_id);
                        self.scheduler.contexts.borrow_mut().push((
                            conversation_id,
                            KeptContext { range: range.expect("range present"), idle_since: None },
                        ));
                    } else if self.scheduler.context_retention_ms() > 0.0 {
                        let idle_since = {
                            let contexts = self.scheduler.contexts.borrow();
                            contexts
                                .iter()
                                .find(|(id, _)| *id == conversation_id)
                                .and_then(|(_, kept)| kept.idle_since)
                        };
                        self.scheduler.contexts.borrow_mut().retain(|(id, _)| *id != conversation_id);
                        self.scheduler.contexts.borrow_mut().push((
                            conversation_id,
                            KeptContext {
                                range: range.expect("range present"),
                                idle_since: Some(idle_since.unwrap_or_else(|| (self.scheduler.now)())),
                            },
                        ));
                        self.scheduler.schedule_expiry();
                    }
                }
            }
            Ok(view)
        })
    }

    /// `now()`.
    pub fn now(&self) -> Result<f64, ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        Ok((self.scheduler.now)())
    }

    pub fn set_timer(&self, delay_ms: f64) -> Result<Box<dyn FnOnce()>, ThrownValue> {
        if self.invocation.ended.get() {
            return Ok(Box::new(|| {}));
        }
        let scheduler = self.scheduler.clone();
        let invocation = self.invocation.clone();
        let token = scheduler.timers.borrow_mut().foreground(SchedulerTimerJob::SleepTimer, delay_ms);
        invocation.timers.borrow_mut().push(token);
        Ok(Box::new(move || {
            invocation.timers.borrow_mut().retain(|existing| *existing != token);
            scheduler.timers.borrow_mut().disarm(token);
        }))
    }

    /// `report(error, from?)`.
    pub fn report(&self, error: &ThrownValue, from: Option<&Value>) -> Result<(), ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        let task = report_task(self.invocation.task_id, &self.invocation.kind, self.invocation.conversation_id);
        let mut info = Map::new();
        match from {
            None => {
                info.insert("type".to_string(), json!("task_error"));
                for (key, value) in self.scheduler.about_task_invocation(&self.invocation) {
                    info.insert(key, value);
                }
            }
            Some(from) => {
                if from.get("type").and_then(Value::as_str) == Some("extension") {
                    info.insert("type".to_string(), json!("extension_error"));
                    info.insert("task".to_string(), task);
                    if let Some(extension) = from.get("extension") {
                        if !extension.is_null() {
                            info.insert("extension".to_string(), extension.clone());
                        }
                    }
                } else {
                    info.insert("type".to_string(), json!("host_error"));
                    info.insert("callback".to_string(), from.get("callback").cloned().unwrap_or(Value::Null));
                    info.insert("task".to_string(), task);
                }
            }
        }
        let context = self.invocation.context.borrow().clone();
        (self.scheduler.report)(error, &Value::Object(info), Some(&context));
        Ok(())
    }

    /// `#read` (scheduler.ts:2339-2342).
    fn read<T>(&self, read: impl FnOnce() -> Result<T, ThrownValue>) -> Result<T, ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        read()
    }

    /// `#gated(invocation, change, context, options?)` (scheduler.ts:2345-2369).
    fn gated<T>(
        &self,
        change: impl FnOnce(&mut Transaction, &TaskRecord) -> Result<T, ThrownValue>,
        context: &SessionContext,
    ) -> Result<T, ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        let scheduler = self.scheduler.clone();
        let invocation = self.invocation.clone();
        let session = scheduler.session();
        session.commit_with(
            move |tx: &mut Transaction| -> Result<T, ThrownValue> {
                if invocation.ended.get() {
                    return Err(ended_error(&invocation));
                }
                if scheduler.closing.get() {
                    let failure = scheduler.session().failure();
                    return Err(closed_error(failure.as_ref()));
                }
                let found = scheduler.live_get(invocation.task_id);
                let Some(found) = found else {
                    return Err(plain_error(format!("Task {} is terminal", invocation.task_id)));
                };
                let status = found.state.status_str().unwrap_or("");
                if status != "running" {
                    return Err(plain_error(format!("Task {} is {}", invocation.task_id, status)));
                }
                if invocation.mode == InvocationMode::Run && found.base.abort_requested {
                    return Err(plain_error(format!(
                        "Task {} has a durable abort mark",
                        invocation.task_id
                    )));
                }
                change(tx, &found)
            },
            context,
            TransactionScope {
                conversation_id: Some(self.invocation.conversation_id),
                task_id: Some(self.invocation.task_id),
            },
            None,
        )
    }

    /// `#watchDoc(invocation, args)` (scheduler.ts:2371-2382).
    pub fn watch_doc(
        &self,
        token: &crate::documents::DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        context: &SessionContext,
    ) -> Result<Option<DocumentWatch>, ThrownValue> {
        if self.invocation.ended.get() {
            return Err(ended_error(&self.invocation));
        }
        let watch = self.scheduler.session().watch_doc(token, owner, key, context)?;
        let Some(watch) = watch else { return Ok(None) };
        if self.invocation.ended.get() {
            let _ = watch.stop();
            return Err(ended_error(&self.invocation));
        }
        self.invocation.watches.borrow_mut().push(watch.clone());
        Ok(Some(watch))
    }
}

impl Invocation {
    fn mode_wire(&self) -> &'static str {
        match self.mode {
            InvocationMode::Run => "run",
            InvocationMode::Abort => "abort",
        }
    }
}

impl crate::harness::harness::HarnessScheduler for TaskScheduler {
    fn attach_session(&self, session: &SessionImpl) {
        TaskScheduler::attach_session(self, session);
    }
    fn open(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        let result = TaskScheduler::open(self, context);
        self.pump();
        result
    }
    fn resume(&self) {
        let _ = TaskScheduler::resume(self);
        self.pump();
    }
    fn wake(&self) -> Result<Value, ThrownValue> {
        Ok(TaskScheduler::wake(self))
    }
    fn abort(&self, id: TaskId, context: &SessionContext) -> Result<String, ThrownValue> {
        let result = TaskScheduler::abort(self, id, context, false);
        self.pump();
        result
    }
    fn abort_conversation(
        &self,
        id: ConversationId,
        background: bool,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        let result = TaskScheduler::abort_conversation(self, id, background, context);
        self.pump();
        result
    }
    fn retry(&self, id: TaskId, context: &SessionContext) -> Result<(), ThrownValue> {
        let result = TaskScheduler::retry(self, id, context);
        self.pump();
        result
    }
    fn wait_for_task(&self, id: TaskId, context: &SessionContext) -> Result<Value, ThrownValue> {
        TaskScheduler::wait_for_task(self, id, context)
    }
    fn wait_for_idle(&self, id: Option<ConversationId>, context: &SessionContext) -> Result<(), ThrownValue> {
        let result = TaskScheduler::wait_for_idle(self, id, context);
        self.pump();
        result
    }
    fn inspect(
        &self,
        registry: &Rc<RegistrySnapshot>,
        _context: &SessionContext,
    ) -> Result<(Value, Value), ThrownValue> {
        let result = TaskScheduler::inspect(self, registry);
        self.pump();
        result
    }
    fn join(&self) -> Result<(), ThrownValue> {
        let result = TaskScheduler::join(self);
        self.pump();
        result
    }
    fn blocked_reason(&self, record: &Value) -> Option<Value> {
        TaskScheduler::blocked_reason(self, record)
    }
    fn subscribe_blocked(&self, listener: Rc<dyn Fn()>) -> usize {
        TaskScheduler::subscribe_blocked(self, listener)
    }
    fn unsubscribe_blocked(&self, token: usize) {
        TaskScheduler::unsubscribe_blocked(self, token)
    }
    fn index_sizes(&self) -> Value {
        TaskScheduler::index_sizes(self)
    }
}

const REGISTRY_SNAPSHOT_FAILED: &str = "registry snapshot failed";

fn installer_of(snapshot: &RegistrySnapshot, task: Option<&Rc<AnyTask>>) -> Option<String> {
    let task = task?;
    let installed = snapshot.installed();
    for extension in installed.iter().rev() {
        if extension.tasks.iter().any(|candidate| Rc::ptr_eq(candidate, task)) {
            return Some(extension.name.clone());
        }
    }
    None
}

/// `reportTask(task)` (scheduler.ts:2396-2402).
fn report_task(task_id: TaskId, kind: &str, conversation_id: ConversationId) -> Value {
    json!({ "id": task_id, "kind": kind, "conversationId": conversation_id })
}

fn with_abort_mark(record: &TaskRecord, reason: Option<&str>) -> TaskRecord {
    let mut next = record.clone();
    next.base.abort_requested = true;
    next.base.abort_reason = reason.map(|_| crate::types::AbortReason::Restart);
    next.base.restarts = None;
    next
}

fn cancellation_intent(record: &TaskRecord) -> bool {
    !record.state.is_terminal()
        && (record.base.abort_requested || failed_outcome(record))
}

/// `failedOutcome(record)` (scheduler.ts:2424-2427).
fn failed_outcome(record: &TaskRecord) -> bool {
    match &record.state {
        TaskState::Completing { outcome } | TaskState::Terminal { outcome } => {
            !matches!(outcome, TaskOutcome::Completed { .. })
        }
        TaskState::Raw(value) if matches!(record.state.status_str(), Some("completing" | "terminal")) => {
            value
                .get("outcome")
                .and_then(|outcome| outcome.get("status"))
                .and_then(Value::as_str)
                != Some("completed")
        }
        _ => false,
    }
}

/// `parentOf(node)` (scheduler.ts:2429-2431).
fn parent_of(node: &TaskRecord) -> Up {
    match node.base.owner {
        Some(owner) => Up::Task(owner),
        None => Up::Conversation(node.base.conversation_id),
    }
}

fn parent_up(node: &TaskNode) -> Up {
    match node.owner {
        Some(owner) => Up::Task(owner),
        None => Up::Conversation(node.conversation_id),
    }
}

/// `nodeOf(record)` (scheduler.ts:2433-2439).
fn node_of(record: &TaskRecord) -> TaskNode {
    TaskNode {
        conversation_id: record.base.conversation_id,
        owner: record.base.owner,
        background: record.base.background,
    }
}

/// `overlayOf(tx)` (scheduler.ts:2441-2445).
fn overlay_of(tx: &Transaction) -> Overlay {
    let tasks = tx.staged_tasks().into_iter().map(|record| (record.base.id, record)).collect();
    let edges = tx
        .staged_conversations()
        .into_iter()
        .map(|record| (record.id, record.owner.map(|owner| owner.task_id)))
        .collect();
    Overlay { tasks, edges, links: RefCell::new(None) }
}

fn overlay_find_task<'a>(overlay: &'a Overlay, id: TaskId) -> Option<&'a TaskRecord> {
    overlay.tasks.iter().find(|(existing, _)| *existing == id).map(|(_, record)| record)
}

fn overlay_replace_task(overlay: &mut Overlay, terminal: TaskRecord) {
    if let Some((_, existing)) = overlay.tasks.iter_mut().find(|(id, _)| *id == terminal.base.id) {
        *existing = terminal;
    }
}

/// `addTo` / `deleteFrom` (scheduler.ts:2447-2458) — Map<K, Set<V>>.
fn add_to<K: PartialEq, V: PartialEq>(map: &mut Vec<(K, Vec<V>)>, key: K, value: V) {
    match map.iter_mut().find(|(existing, _)| *existing == key) {
        Some((_, set)) => {
            if !set.contains(&value) {
                set.push(value);
            }
        }
        None => map.push((key, vec![value])),
    }
}

fn delete_from<K: PartialEq, V: PartialEq>(map: &mut Vec<(K, Vec<V>)>, key: K, value: V) {
    if let Some(at) = map.iter().position(|(existing, _)| *existing == key) {
        let (_, set) = &mut map[at];
        set.retain(|existing| *existing != value);
        if set.is_empty() {
            map.remove(at);
        }
    }
}

fn memo_of(record: Option<&TaskRecord>, name: &str) -> Option<Value> {
    let memos = record?.memos.as_ref()?;
    memos.get(name).cloned()
}

/// `missingMigration(record, definition)` (scheduler.ts:2474-2476).
fn missing_migration(record: &TaskRecord, task: &AnyTask) -> ThrownValue {
    plain_error(format!(
        "Task {} version {} has no migration from {}",
        record.base.kind, task.definition.version, record.base.version
    ))
}

/// `endedError(invocation)` (scheduler.ts:2482-2484).
fn ended_error(invocation: &Invocation) -> ThrownValue {
    plain_error(format!("Task {} invocation has ended", invocation.task_id))
}

fn progressed(record: &TaskRecord) -> TaskRecord {
    let mut next = record.clone();
    next.base.restarts = None;
    next
}

fn with_state(record: &TaskRecord, state: TaskState) -> TaskRecord {
    let mut next = record.clone();
    next.state = state;
    if next.state.is_terminal() || next.state.is_completing() {
        next.memos = None;
        next.base.restarts = None;
    }
    next
}

fn can_reserve(task: &Rc<AnyTask>, record: &TaskRecord) -> bool {
    task.definition.version == record.base.version
        || (task.definition.version > record.base.version && definition_migrate(task).is_some())
}

/// `validateSleep(invocation, task, until)` (scheduler.ts:2509-2514).
fn validate_sleep(invocation: &Rc<Invocation>, task: TaskId, until: f64) -> Result<(), ThrownValue> {
    if invocation.mode == InvocationMode::Abort {
        return Err(plain_error(format!("Abort handler of task {} cannot sleep", task)));
    }
    if !until.is_finite() || until < 0.0 {
        return Err(plain_error(format!(
            "Task {} cannot sleep until {}: not a time in milliseconds",
            task, until
        )));
    }
    Ok(())
}

pub(crate) fn json_equal(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    match (left, right) {
        (Value::Array(left_items), Value::Array(right_items)) => {
            if left_items.len() != right_items.len() {
                return false;
            }
            left_items.iter().zip(right_items.iter()).all(|(a, b)| json_equal(a, b))
        }
        (Value::Object(left_map), Value::Object(right_map)) => {
            if left_map.len() != right_map.len() {
                return false;
            }
            left_map.iter().all(|(key, value)| {
                right_map.get(key).map(|other| json_equal(value, other)).unwrap_or(false)
            })
        }
        _ => false,
    }
}

fn json_equal_state(left: &TaskState, right: &TaskState) -> bool {
    let left = serde_json::to_value(left).unwrap_or(Value::Null);
    let right = serde_json::to_value(right).unwrap_or(Value::Null);
    json_equal(&left, &right)
}

fn record_wire(record: &TaskRecord) -> Value {
    serde_json::to_value(record).unwrap_or(Value::Null)
}

fn parked_wire(abort_requested: bool, restarts: Option<&Value>, limit: f64) -> bool {
    !abort_requested
        && restarts
            .and_then(Value::as_f64)
            .map(|restarts| restarts >= limit)
            .unwrap_or(false)
}

fn reason_wire(reason: &BlockedReason) -> &'static str {
    match reason {
        BlockedReason::MissingTask => "missing_task",
        BlockedReason::TaskTooOld => "task_too_old",
        BlockedReason::MigrationFailed => "migration_failed",
        BlockedReason::RestartLimit => "restart_limit",
    }
}

type MigrationFn = Rc<dyn Fn(&Value, &Value, f64) -> Result<(Value, Value), ThrownValue>>;
fn definition_migrate(_task: &AnyTask) -> Option<MigrationFn> {
    None
}

enum WiredPhase {
    CompactionSelect,
    CompactionSummarize,
    CompactionRetry,
    GenerationPrepare,
    GenerationRequest,
    GenerationRetry,
    GenerationPoll,
    GenerationTools,
    ToolCall,
    #[cfg(test)]
    Scripted(Rc<Vec<Value>>),
}

enum WiredAbort {
    Compaction,
    Generation,
}

fn definition_phase(task: &AnyTask, phase: &str) -> Option<WiredPhase> {
    #[cfg(test)]
    if let Some((_, script)) = task.definition.phases.iter().find(|(name, _)| name == phase) {
        return Some(WiredPhase::Scripted(Rc::new(script.clone())));
    }
    if task.definition.name == COMPACTION_TASK_KIND {
        return match phase {
            "select" => Some(WiredPhase::CompactionSelect),
            "summarize" => Some(WiredPhase::CompactionSummarize),
            "retry" => Some(WiredPhase::CompactionRetry),
            _ => None,
        };
    }
    if task.definition.name == GENERATION_TASK_KIND {
        return match phase {
            "prepare" => Some(WiredPhase::GenerationPrepare),
            "request" => Some(WiredPhase::GenerationRequest),
            "retry" => Some(WiredPhase::GenerationRetry),
            "poll" => Some(WiredPhase::GenerationPoll),
            "tools" => Some(WiredPhase::GenerationTools),
            _ => None,
        };
    }
    if task.definition.name == TOOL_TASK_KIND {
        return match phase {
            "call" => Some(WiredPhase::ToolCall),
            _ => None,
        };
    }
    None
}

fn definition_has_phases(task: &AnyTask) -> bool {
    !task.definition.phases.is_empty()
        || matches!(
            task.definition.name.as_str(),
            COMPACTION_TASK_KIND | GENERATION_TASK_KIND | TOOL_TASK_KIND
        )
}

fn definition_abort(task: &AnyTask) -> Option<WiredAbort> {
    if task.definition.name == COMPACTION_TASK_KIND {
        return Some(WiredAbort::Compaction);
    }
    if task.definition.name == GENERATION_TASK_KIND {
        return Some(WiredAbort::Generation);
    }
    None
}

#[cfg(test)]
fn run_scripted_phase(
    handle: &RuntimeHandle,
    script: &[Value],
    context: &SessionContext,
) -> Result<(), ThrownValue> {
    for op in script {
        let Some(map) = op.as_object() else {
            return Err(plain_error("invalid phase script op"));
        };
        if let Some(sleep) = map.get("sleep").filter(|v| !v.is_null()) {
            let Some(sleep_map) = sleep.as_object() else {
                return Err(plain_error("invalid sleep until"));
            };
            let Some(until) = sleep_map.get("until").and_then(Value::as_f64) else {
                return Err(plain_error("invalid sleep until"));
            };
            let checkpoint = sleep_map.get("checkpoint").cloned().unwrap_or(Value::Null);
            return handle.sleep_until(until, checkpoint, context);
        }
        if let Some(finish) = map.get("finish").filter(|v| !v.is_null()) {
            let next = json!({ "status": "terminal", "outcome": finish });
            return handle.commit_raw(
                &mut |_tx: &mut crate::session::transaction::Transaction, _current: &TaskRecord| {
                    Ok(Some(next.clone()))
                },
                context,
            );
        }
        if let Some(wait) = map.get("wait").filter(|v| !v.is_null()) {
            let Some(wait_map) = wait.as_object() else {
                return Err(plain_error("invalid wait op"));
            };
            let checkpoint = wait_map.get("checkpoint").cloned().unwrap_or(Value::Null);
            let on = wait_map
                .get("on")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!([]));
            let policy = wait_map
                .get("policy")
                .cloned()
                .unwrap_or_else(|| json!("allSettled"));
            let next = json!({
                "status": "waiting",
                "checkpoint": checkpoint,
                "on": on,
                "policy": policy,
            });
            return handle.commit_raw(
                &mut |_tx: &mut crate::session::transaction::Transaction, _current: &TaskRecord| {
                    Ok(Some(next.clone()))
                },
                context,
            );
        }
        if let Some(next) = map.get("next").filter(|v| !v.is_null()) {
            return handle.commit_raw(
                &mut |_tx: &mut crate::session::transaction::Transaction, _current: &TaskRecord| {
                    Ok(Some(next.clone()))
                },
                context,
            );
        }
        let first_key = map
            .keys()
            .next()
            .map(String::as_str)
            .unwrap_or("undefined");
        return Err(plain_error(format!("Unknown phase script op: {}", first_key)));
    }
    Ok(())
}

struct CompactionSchedulerRuntime {
    handle: RuntimeHandle,
    compaction: CompactionSettings,
    stream: Map<String, Value>,
    retry: CompactionRetryPolicy,
    queue_modes: QueueModes,
}

impl CompactionSchedulerRuntime {
    fn new(handle: RuntimeHandle) -> Result<CompactionSchedulerRuntime, ThrownValue> {
        let Some(settings) = handle.settings()? else {
            return Err(type_error(
                "undefined is not an object (evaluating 'runtime.settings.compaction')",
            ));
        };
        let compaction = compaction_settings_lenient(settings.get("compaction").unwrap_or(&Value::Null));
        let stream = match settings.get("stream") {
            None | Some(Value::Null) => Map::new(),
            Some(value) if value.is_object() => value.as_object().cloned().unwrap_or_default(),
            Some(_) => Map::new(),
        };
        let retry = compaction_retry_lenient(settings.get("retry").unwrap_or(&Value::Null));
        let mode = |key: &str| match settings.get(key) {
            Some(Value::String(text)) if text == "one-at-a-time" => QueueMode::OneAtATime,
            _ => QueueMode::All,
        };
        Ok(CompactionSchedulerRuntime {
            handle,
            compaction,
            stream,
            retry,
            queue_modes: QueueModes { steering_mode: mode("steeringMode"), follow_up_mode: mode("followUpMode") },
        })
    }

    fn current_context(&self) -> Result<SessionContext, ThrownValue> {
        Ok(self.handle.invocation.context.borrow().clone())
    }
}

fn compaction_settings_lenient(value: &Value) -> CompactionSettings {
    let empty = Map::new();
    let map = value.as_object().unwrap_or(&empty);
    let opt_of = |entry: &Map<String, Value>, key: &str| match entry.get(key) {
        None => crate::harness::compaction::JsOpt::Absent,
        Some(Value::Null) => crate::harness::compaction::JsOpt::Null,
        Some(field) => crate::harness::compaction::JsOpt::Val(field.clone()),
    };
    let policy_of = |entry: &Map<String, Value>| crate::harness::compaction::CompactionPolicy {
        enabled: opt_of(entry, "enabled"),
        reserve_tokens: opt_of(entry, "reserveTokens"),
        keep_recent_tokens: opt_of(entry, "keepRecentTokens"),
        background_tokens: opt_of(entry, "backgroundTokens"),
    };
    let model_overrides = match map.get("modelOverrides") {
        Some(Value::Object(entries)) => {
            let mut overrides = std::collections::BTreeMap::new();
            for (key, entry) in entries {
                let policy = entry.as_object().map(policy_of);
                overrides.insert(key.clone(), policy);
            }
            Some(overrides)
        }
        _ => None,
    };
    CompactionSettings {
        enabled: opt_of(map, "enabled"),
        reserve_tokens: opt_of(map, "reserveTokens"),
        keep_recent_tokens: opt_of(map, "keepRecentTokens"),
        background_tokens: opt_of(map, "backgroundTokens"),
        model_overrides,
    }
}

fn compaction_retry_lenient(value: &Value) -> CompactionRetryPolicy {
    let empty = Map::new();
    let map = value.as_object().unwrap_or(&empty);
    let opt = |key: &str| match map.get(key) {
        None => crate::harness::compaction::JsOpt::Absent,
        Some(Value::Null) => crate::harness::compaction::JsOpt::Null,
        Some(field) => crate::harness::compaction::JsOpt::Val(field.clone()),
    };
    CompactionRetryPolicy {
        enabled: opt("enabled"),
        max_retries: opt("maxRetries"),
        base_delay_ms: opt("baseDelayMs"),
        max_agent_delay_ms: opt("maxAgentDelayMs"),
    }
}

fn compaction_agent_lenient(agent: &Value) -> Result<CompactionAgent, ThrownValue> {
    let model = match agent.get("model") {
        None => None,
        Some(Value::Null) => {
            return Err(type_error("null is not an object (evaluating 'ref.provider')"));
        }
        Some(value) => {
            let prop = |map: Option<&Map<String, Value>>, key: &str| match map.and_then(|m| m.get(key)) {
                None => "undefined".to_string(),
                Some(Value::Null) => "null".to_string(),
                Some(other) => pi_ai::jssemantics::js_value_to_string(other),
            };
            match value {
                Value::Object(map) => {
                    Some(ModelRef { provider: prop(Some(map), "provider"), model_id: prop(Some(map), "modelId") })
                }
                _ => Some(ModelRef { provider: "undefined".to_string(), model_id: "undefined".to_string() }),
            }
        }
    };
    let thinking_level = match agent.get("thinkingLevel") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => "off".to_string(),
        Some(other) => pi_ai::jssemantics::js_value_to_string(other),
    };
    Ok(CompactionAgent { model, thinking_level })
}

fn compaction_input_lenient(input: &Value) -> CompactionInput {
    let map = input.as_object();
    let reason = match map.and_then(|entries| entries.get("reason")) {
        None => "undefined".to_string(),
        Some(value) => pi_ai::jssemantics::js_value_to_string(value),
    };
    let instructions =
        map.and_then(|entries| entries.get("instructions")).and_then(Value::as_str).map(str::to_string);
    CompactionInput { reason, instructions }
}

fn compaction_running_of(record: &TaskRecord) -> Result<RunningCompaction, ThrownValue> {
    let checkpoint: CompactionCheckpoint = serde_json::from_value(task_checkpoint(record))
        .map_err(|_| plain_error("invalid checkpoint"))?;
    Ok(RunningCompaction {
        task_id: record.base.id,
        conversation_id: record.base.conversation_id,
        input: compaction_input_lenient(&record.base.input),
        checkpoint,
        owner: record.base.owner,
    })
}

fn compaction_next_to_state(next: CompactionNext) -> Result<TaskState, ThrownValue> {
    Ok(match next {
        CompactionNext::Running { checkpoint } => {
            TaskState::Running { checkpoint: serde_json::to_value(checkpoint).map_err(plain_serde)? }
        }
        CompactionNext::Sleeping { checkpoint, until } => {
            TaskState::Sleeping { checkpoint: serde_json::to_value(checkpoint).map_err(plain_serde)?, until }
        }
        CompactionNext::Terminal { outcome } => TaskState::Terminal { outcome },
    })
}

fn plain_serde(error: serde_json::Error) -> ThrownValue {
    plain_error(error.to_string())
}

impl ProviderRuntime for RuntimeHandle {
    fn provider_conversation_id(&self) -> ConversationId {
        self.conversation_id()
    }
    fn provider_snapshot(
        &self,
        doc: &crate::documents::DocToken,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.snapshot(doc, Some(self.conversation_id()), None, context)
    }
    fn provider_commit_doc(
        &self,
        doc: &crate::documents::DocToken,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        let conversation_id = self.conversation_id();
        let created: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&created);
        self.commit(
            &mut move |tx: &mut Transaction, _current: &TaskRecord| {
                let draft = tx.doc(doc, Some(conversation_id), None, None)?;
                let session_id = draft
                    .read_value(&[pi_chord::delta::Seg::Key("sessionId".to_string())])
                    .map_err(|failure| plain_error(failure.message()))?;
                *slot.borrow_mut() = Some(session_id.unwrap_or(Value::Null));
                Ok(None)
            },
            context,
        )?;
        let created = created.borrow().clone();
        Ok(created)
    }
}

impl CompactionRuntime for CompactionSchedulerRuntime {
    fn conversation_id(&self) -> ConversationId {
        self.handle.conversation_id()
    }
    fn task_id(&self) -> TaskId {
        self.handle.task_id()
    }
    fn now(&self) -> f64 {
        self.handle.now().expect("invocation alive during phase")
    }
    fn compaction_settings(&self) -> &CompactionSettings {
        &self.compaction
    }
    fn stream_options(&self) -> &Map<String, Value> {
        &self.stream
    }
    fn retry_policy(&self) -> &CompactionRetryPolicy {
        &self.retry
    }
    fn queue_modes(&self) -> QueueModes {
        self.queue_modes.clone()
    }
    fn agent(&mut self) -> Result<CompactionAgent, ThrownValue> {
        let context = self.current_context()?;
        let agent = self.handle.agent(&context)?;
        compaction_agent_lenient(&agent)
    }
    fn get_model(&mut self, model: &ModelRef) -> Option<ModelCapabilities> {
        let key = format!("{}/{}", model.provider, model.model_id);
        let models = self.handle.models();
        let caps = models.get(&key)?;
        Some(ModelCapabilities { max_tokens: caps.get("maxTokens").and_then(Value::as_f64).unwrap_or(f64::NAN) })
    }
    fn context(&mut self, at: Option<EntryId>) -> Result<crate::harness::compaction::ContextView, ThrownValue> {
        let conversation_id = self.handle.conversation_id();
        let context = self.current_context()?;
        let view = self.handle.context_view(conversation_id, &context, at)?;
        Ok(crate::harness::compaction::ContextView {
            head: view.head,
            entries: view.entries,
            contributions: view.contributions,
            messages: view.messages,
        })
    }
    fn each_before_compact(
        &mut self,
        _compaction: &CompactionHookInput,
    ) -> Result<Option<HookDecision>, ThrownValue> {
        let context = self.current_context()?;
        let agent = self.handle.agent(&context)?;
        let task_name = json!(self.handle.phase.task.definition.name.clone());
        let registrations = crate::harness::agent::agent_hooks(&agent, &task_name)?;
        for registration in &registrations {
            let _ = registration.get("handlers");
        }
        Ok(None)
    }
    fn commit(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningCompaction) -> Result<Option<CompactionNext>, ThrownValue>,
    ) -> Result<(), ThrownValue> {
        let context = self.current_context()?;
        self.handle.commit(
            &mut move |tx: &mut Transaction, current: &TaskRecord| {
                let running = compaction_running_of(current)?;
                let next = change(tx, &running)?;
                Ok(next.map(compaction_next_to_state).transpose()?)
            },
            &context,
        )
    }
    fn throw_if_aborted(&self) -> Result<(), ThrownValue> {
        let signal = self.handle.signal();
        if signal.aborted {
            return Err(cancellation_error(&signal));
        }
        Ok(())
    }
    fn complete_simple(
        &mut self,
        _model: &ModelRef,
        _messages: &[pi_ai::types::Message],
        _options: &crate::harness::compaction::ConversationStreamOptions,
    ) -> Result<pi_ai::types::AssistantMessage, ThrownValue> {
        Err(plain_error("no models"))
    }
    fn ensure_provider_session_id(&mut self) -> Result<String, ThrownValue> {
        let context = self.current_context()?;
        let value = ensure_provider_session_id(&self.handle, &context)?;
        match value {
            Value::String(text) => Ok(text),
            other => Ok(pi_ai::jssemantics::js_value_to_string(&other)),
        }
    }
    fn sleep_until(&mut self, until: f64, checkpoint: &CompactionCheckpoint) -> Result<(), ThrownValue> {
        let context = self.current_context()?;
        let checkpoint = serde_json::to_value(checkpoint).map_err(plain_serde)?;
        self.handle.sleep_until(until, checkpoint, &context)
    }
}

fn generation_running_of(record: &TaskRecord) -> Result<RunningGeneration, ThrownValue> {
    let checkpoint: GenerationCheckpoint = serde_json::from_value(task_checkpoint(record))
        .map_err(|_| plain_error("invalid checkpoint"))?;
    Ok(RunningGeneration {
        task_id: record.base.id,
        conversation_id: record.base.conversation_id,
        checkpoint,
        owner: record.base.owner,
    })
}

fn generation_next_to_state(next: GenerationNext) -> Result<TaskState, ThrownValue> {
    Ok(match next {
        GenerationNext::Running { checkpoint } => {
            TaskState::Running { checkpoint: serde_json::to_value(checkpoint).map_err(plain_serde)? }
        }
        GenerationNext::Waiting { checkpoint, on, policy } => {
            TaskState::Waiting { checkpoint: serde_json::to_value(checkpoint).map_err(plain_serde)?, on, policy }
        }
        GenerationNext::Sleeping { checkpoint, until } => {
            TaskState::Sleeping { checkpoint: serde_json::to_value(checkpoint).map_err(plain_serde)?, until }
        }
        GenerationNext::Terminal { outcome } => TaskState::Terminal { outcome },
    })
}

fn report_from_wire(from: Option<&ReportFrom>) -> Option<Value> {
    from.map(|from| match from {
        ReportFrom::Extension { extension } => {
            let mut info = Map::new();
            info.insert("type".to_string(), json!("extension"));
            if let Some(extension) = extension {
                info.insert("extension".to_string(), json!(extension));
            }
            Value::Object(info)
        }
        ReportFrom::Host { callback } => json!({ "type": "host", "callback": callback }),
    })
}

fn generation_settings_lenient(settings: &Value) -> GenerationSettings {
    let compaction = compaction_settings_lenient(settings.get("compaction").unwrap_or(&Value::Null));
    let stream = match settings.get("stream") {
        None | Some(Value::Null) => Map::new(),
        Some(value) if value.is_object() => value.as_object().cloned().unwrap_or_default(),
        Some(_) => Map::new(),
    };
    let retry = compaction_retry_lenient(settings.get("retry").unwrap_or(&Value::Null));
    let mode = |key: &str| match settings.get(key) {
        Some(Value::String(text)) if text == "one-at-a-time" => QueueMode::OneAtATime,
        _ => QueueMode::All,
    };
    GenerationSettings {
        stream,
        retry,
        compaction,
        tool_execution: settings.get("toolExecution").and_then(Value::as_str).map(str::to_string),
        after_failed_run: settings.get("afterFailedRun").and_then(Value::as_str).map(str::to_string),
        queue_modes: QueueModes { steering_mode: mode("steeringMode"), follow_up_mode: mode("followUpMode") },
    }
}

fn generation_agent_lenient(agent: &Value) -> Result<GenerationAgent, ThrownValue> {
    let model = match agent.get("model") {
        None => None,
        Some(Value::Null) => {
            return Err(type_error("null is not an object (evaluating 'model.provider')"));
        }
        Some(value) => {
            let prop = |map: Option<&Map<String, Value>>, key: &str| match map.and_then(|m| m.get(key)) {
                None => "undefined".to_string(),
                Some(Value::Null) => "null".to_string(),
                Some(other) => pi_ai::jssemantics::js_value_to_string(other),
            };
            match value {
                Value::Object(map) => {
                    Some(ModelRef { provider: prop(Some(map), "provider"), model_id: prop(Some(map), "modelId") })
                }
                _ => Some(ModelRef { provider: "undefined".to_string(), model_id: "undefined".to_string() }),
            }
        }
    };
    let thinking_level = match agent.get("thinkingLevel") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => "off".to_string(),
        Some(other) => pi_ai::jssemantics::js_value_to_string(other),
    };
    let sections: Vec<SectionSpec> = match agent.get("sections") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("key").and_then(Value::as_str).map(|key| SectionSpec {
                key: key.to_string(),
                tag: None,
                body: SectionBody::Throw {
                    name: "TypeError".to_string(),
                    message: "section.render is not a function".to_string(),
                },
            }))
            .collect(),
        _ => Vec::new(),
    };
    let tools: Vec<DriverTool> = match agent.get("tools") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|tool| {
                Some(DriverTool {
                    name: tool.get("name").map(|name| pi_ai::jssemantics::js_value_to_string(name))?,
                    execution_mode: tool.get("executionMode").and_then(Value::as_str).map(str::to_string),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    let extensions: Vec<crate::harness::agent::SectionExtensionInfo> = match agent.get("extensions") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|extension| {
                Some(crate::harness::agent::SectionExtensionInfo {
                    name: extension.get("name").map(|name| pi_ai::jssemantics::js_value_to_string(name))?,
                    section_keys: extension
                        .get("sections")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|section| section.get("key").and_then(Value::as_str).map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                    wrapped_section_keys: extension
                        .get("wraps")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|wrap| wrap.get("section").and_then(Value::as_str).map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(GenerationAgent { model, thinking_level, sections, tools, extensions })
}

struct GenerationSchedulerRuntime {
    handle: RuntimeHandle,
    settings: GenerationSettings,
}

impl GenerationSchedulerRuntime {
    fn new(handle: RuntimeHandle) -> Result<GenerationSchedulerRuntime, ThrownValue> {
        let Some(settings) = handle.settings()? else {
            return Err(type_error(
                "undefined is not an object (evaluating 'runtime.settings.compaction')",
            ));
        };
        Ok(GenerationSchedulerRuntime { handle, settings: generation_settings_lenient(&settings) })
    }

    fn current_context(&self) -> Result<SessionContext, ThrownValue> {
        Ok(self.handle.invocation.context.borrow().clone())
    }
}

impl GenerationRuntime for GenerationSchedulerRuntime {
    fn conversation_id(&self) -> ConversationId {
        self.handle.conversation_id()
    }
    fn task_id(&self) -> TaskId {
        self.handle.task_id()
    }
    fn now(&self) -> f64 {
        self.handle.now().expect("invocation alive during phase")
    }
    fn settings(&self) -> &GenerationSettings {
        &self.settings
    }
    fn chord_context(&self) -> Context {
        self.handle.invocation.context.borrow().context.clone()
    }
    fn agent(&mut self) -> Result<GenerationAgent, ThrownValue> {
        let context = self.current_context()?;
        let agent = self.handle.agent(&context)?;
        generation_agent_lenient(&agent)
    }
    fn get_model(&mut self, model: &ModelRef) -> Option<GenerationModelCaps> {
        let key = format!("{}/{}", model.provider, model.model_id);
        let models = self.handle.models();
        let caps = models.get(&key)?;
        Some(GenerationModelCaps { raw: caps.clone() })
    }
    fn context(&mut self, at: Option<EntryId>) -> Result<crate::harness::compaction::ContextView, ThrownValue> {
        let conversation_id = self.handle.conversation_id();
        let context = self.current_context()?;
        let view = self.handle.context_view(conversation_id, &context, at)?;
        Ok(crate::harness::compaction::ContextView {
            head: view.head,
            entries: view.entries,
            contributions: view.contributions,
            messages: view.messages,
        })
    }
    fn env(&mut self) -> Result<Value, ThrownValue> {
        let context = self.current_context()?;
        Ok(self.handle.env(&context)?.unwrap_or(Value::Null))
    }
    fn signal_aborted(&self) -> bool {
        self.handle.signal().aborted
    }
    fn throw_if_aborted(&self) -> Result<(), ThrownValue> {
        let signal = self.handle.signal();
        if signal.aborted {
            return Err(cancellation_error(&signal));
        }
        Ok(())
    }
    fn report(&mut self, error: &ThrownValue, from: Option<&ReportFrom>) {
        let from = report_from_wire(from);
        let _ = self.handle.report(error, from.as_ref());
    }
    fn outcomes(&mut self, ids: &[Value]) -> Result<Vec<OutcomeWire>, ThrownValue> {
        let context = self.current_context()?;
        let ids: Vec<TaskId> = ids.iter().map(|id| id.as_f64().unwrap_or(f64::NAN)).collect();
        let values = self.handle.outcomes(&ids, &context)?;
        values
            .into_iter()
            .map(|value| serde_json::from_value(value).map_err(plain_serde))
            .collect()
    }
    fn each_before_request(&mut self, _messages: &[pi_ai::types::Message]) -> Result<Vec<Option<Vec<pi_ai::types::Message>>>, ThrownValue> {
        Ok(Vec::new())
    }
    fn each_after_response(&mut self, _message: &pi_ai::types::AssistantMessage) -> Result<(), ThrownValue> {
        Ok(())
    }
    fn each_on_yield(&mut self, _message: &pi_ai::types::AssistantMessage) -> Result<Vec<Option<Value>>, ThrownValue> {
        Ok(Vec::new())
    }
    fn each_after_tools(&mut self, _assistant: EntryId, _results: &[Value]) -> Result<(), ThrownValue> {
        Ok(())
    }
    fn commit(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningGeneration) -> Result<Option<GenerationNext>, ThrownValue>,
    ) -> Result<(), ThrownValue> {
        let context = self.current_context()?;
        self.handle.commit(
            &mut move |tx: &mut Transaction, current: &TaskRecord| {
                let running = generation_running_of(current)?;
                let next = change(tx, &running)?;
                Ok(next.map(generation_next_to_state).transpose()?)
            },
            &context,
        )
    }
    fn commit_progress(
        &mut self,
        change: &mut dyn FnMut(&mut Transaction, &RunningGeneration) -> Result<Option<GenerationNext>, ThrownValue>,
    ) -> Result<(), ThrownValue> {
        self.commit(change)
    }
    fn sleep_until(&mut self, until: f64, checkpoint: &GenerationCheckpoint) -> Result<(), ThrownValue> {
        let context = self.current_context()?;
        let checkpoint = serde_json::to_value(checkpoint).map_err(plain_serde)?;
        self.handle.sleep_until(until, checkpoint, &context)
    }
    fn stream_simple(
        &mut self,
        _model: &ModelRef,
        _messages: &[pi_ai::types::Message],
        _options: &crate::harness::compaction::ConversationStreamOptions,
    ) -> Result<StreamFixture, ThrownValue> {
        Err(plain_error("no models"))
    }
    fn fetch_deferred(&mut self, _model: &ModelRef, _handle: &Value) -> Result<(pi_ai::types::AssistantMessage, Value), ThrownValue> {
        Err(plain_error("no models"))
    }
    fn cancel_deferred(&mut self, _model: &ModelRef, _handle: &Value) -> Result<(), ThrownValue> {
        Err(plain_error("no models"))
    }
    fn ensure_provider_session_id(&mut self) -> Result<String, ThrownValue> {
        let context = self.current_context()?;
        let value = ensure_provider_session_id(&self.handle, &context)?;
        match value {
            Value::String(text) => Ok(text),
            other => Ok(pi_ai::jssemantics::js_value_to_string(&other)),
        }
    }
    fn snapshot_live(&mut self) -> Result<Option<Value>, ThrownValue> {
        let context = self.current_context()?;
        self.handle.snapshot(&crate::harness::live::live_doc(), Some(self.handle.conversation_id()), None, &context)
    }
    fn entry_record(&mut self, id: EntryId, kind: &str) -> Result<Option<crate::types::EntryRecord>, ThrownValue> {
        let context = self.current_context()?;
        let token = json!({ "kind": kind });
        let entry = self.handle.entry(Some(&token), id, &context)?;
        match entry {
            None => Ok(None),
            Some(entry) => Ok(Some(serde_json::from_value(entry).map_err(plain_serde)?)),
        }
    }
}

fn task_checkpoint(record: &TaskRecord) -> Value {
    record.state.checkpoint_value().cloned().unwrap_or(Value::Null)
}

fn state_waiting_on(state: &TaskState) -> Option<Vec<TaskId>> {
    match state {
        TaskState::Waiting { on, .. } => Some(on.clone()),
        TaskState::Raw(value) if state.is_waiting() => Some(
            value
                .get("on")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default(),
        ),
        _ => None,
    }
}

fn state_waiting_policy_fail_fast(state: &TaskState) -> bool {
    match state {
        TaskState::Waiting { policy, .. } => *policy == crate::types::JoinPolicy::FailFast,
        TaskState::Raw(value) if state.is_waiting() => {
            value.get("policy").and_then(Value::as_str) == Some("failFast")
        }
        _ => false,
    }
}

fn state_sleeping_until(state: &TaskState) -> Option<f64> {
    match state {
        TaskState::Sleeping { until, .. } => Some(*until),
        TaskState::Raw(value) if state.is_sleeping() => value.get("until").and_then(Value::as_f64),
        _ => None,
    }
}

fn state_outcome_status(state: &TaskState) -> Option<String> {
    match state {
        TaskState::Completing { outcome } | TaskState::Terminal { outcome } => {
            serde_json::to_value(outcome)
                .ok()
                .and_then(|val| val.get("status").and_then(Value::as_str).map(str::to_string))
        }
        TaskState::Raw(value) if state.is_completing() || state.is_terminal() => value
            .get("outcome")
            .and_then(|outcome| outcome.get("status"))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn storage_thrown(error: crate::session::StorageCallError) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: error.message() })
}

/// Helper wire `JoinPolicy`.
fn join_policy_wire(policy: &crate::types::JoinPolicy) -> &'static str {
    match policy {
        crate::types::JoinPolicy::FailFast => "failFast",
        crate::types::JoinPolicy::AllSettled => "allSettled",
    }
}

impl TaskRecord {
    fn base_memos(&self) -> JsonObject {
        self.memos.clone().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::registry::Extension;
    use serde_json::json;

    fn ext_with_task(name: &str, task_name: &str) -> Extension {
        Extension {
            name: name.to_string(),
            tools: Vec::new(),
            sections: Vec::new(),
            tasks: vec![Rc::new(AnyTask {
                definition: crate::session::transaction::TaskDefinitionRef {
                    name: task_name.to_string(),
                    version: 1.0,
                    initial: Rc::new(|_input: &Value| Ok(json!({}))),
                    phases: Rc::new(Vec::new()),
                },
            })],
            hooks: Vec::new(),
            wraps: Vec::new(),
            wire: Value::Null,
        }
    }

    #[test]
    fn installer_of_identity_rc_shared_snapshot() {
        let snapshot = RegistrySnapshot::new(vec![Rc::new(ext_with_task("ext1", "x.t"))]).expect("snapshot");
        let task = snapshot.task("x.t").expect("task registered");
        assert_eq!(installer_of(&snapshot, Some(task)).as_deref(), Some("ext1"));
        let builtin = snapshot.task("pi.generation").expect("builtin registered");
        assert_eq!(installer_of(&snapshot, Some(builtin)), None);
        assert_eq!(installer_of(&snapshot, None), None);
    }

    #[test]
    fn installer_of_distinguishes_identity_from_value() {
        let snapshot = RegistrySnapshot::new(vec![Rc::new(ext_with_task("ext1", "x.t"))]).expect("snapshot");
        let task = snapshot.task("x.t").expect("task registered");
        let cloned = Rc::clone(task);
        assert!(Rc::ptr_eq(task, &cloned));
        assert_eq!(installer_of(&snapshot, Some(&cloned)).as_deref(), Some("ext1"));
        let by_value: Rc<AnyTask> = Rc::new(task.as_ref().clone());
        assert!(!Rc::ptr_eq(task, &by_value));
        assert_eq!(installer_of(&snapshot, Some(&by_value)), None);
    }

    fn make_test_scheduler() -> Rc<TaskScheduler> {
        TaskScheduler::new(TaskSchedulerOptions {
            metrics: SchedulerMetrics::noop(),
            session: None,
            storage: Rc::new(RefCell::new(crate::storage::memory::MemoryStorage::new())),
            registry: RegistryReader {
                snapshot: Rc::new(|| Ok(Rc::new(RegistrySnapshot::without_builtins()))),
                subscribe: Rc::new(|_listener| 0),
                unsubscribe: Rc::new(|_token| ()),
            },
            models: Rc::new(|| json!({})),
            agent: Rc::new(
                |_id: f64, _snapshot: &Rc<RegistrySnapshot>, _context: &SessionContext| Ok(json!({})),
            ),
            settings: Rc::new(|| Ok(Some(crate::harness::agent::resolve_settings(None)))),
            env: Rc::new(|_id: f64, _context: &SessionContext| Ok(None)),
            now: Rc::new(|| 0.0),
            on_wake: None,
            timers: HostTimer::Native,
            write_at_close: Rc::new(|_writes| Ok(())),
            report: Rc::new(|_error: &ThrownValue, _info: &Value, _context: Option<&SessionContext>| ()),
            settle_outcome: Rc::new(crate::harness::live::settle_scheduler_outcome),
            withdraw_inputs: Rc::new(|_tx: &mut Transaction, _id: f64| Ok(())),
            conversation: Rc::new(
                |_id: f64, _binding: &InvocationBinding, _context: &SessionContext| Ok(None),
            ),
            context: SessionContext::background(),
            read_only: false,
        })
    }

    #[test]
    fn settle_idle_resolve_waiter_without_panic_borrow_mut() {
        let scheduler = make_test_scheduler();
        let waiter = scheduler
            .idle_waiters
            .borrow_mut()
            .add(Some(7.0), &scheduler.context.context);
        assert!(!waiter.is_settled(), "new waiter not yet settled");
        scheduler.settle_idle();
        assert!(waiter.is_settled(), "idle waiter must resolve");
        assert!(waiter.result().and_then(|result| result.ok()).is_some());
        assert!(scheduler.idle_waiters.borrow().keys().is_empty());
    }
    #[test]
    fn settle_idle_set_empty_without_panic() {
        let scheduler = make_test_scheduler();
        scheduler.settle_idle();
        assert!(scheduler.idle_waiters.borrow().keys().is_empty());
    }

    use crate::harness::compaction::{CompactionCheckpoint, CompactionNext, JsOpt, SummaryRequest};
    use crate::harness::generation::GenerationNext;
    use crate::types::JoinPolicy;

    #[test]
    fn compaction_settings_lenient_matrix() {
        let settings = compaction_settings_lenient(&json!({
            "enabled": true,
            "modelOverrides": {"p1/m1": {"enabled": false, "reserveTokens": 5}}
        }));
        let overrides = settings.model_overrides.expect("overrides present");
        let policy = overrides.get("p1/m1").and_then(|policy| policy.as_ref()).expect("policy");
        assert_eq!(policy.enabled, JsOpt::Val(json!(false)));
        assert_eq!(policy.reserve_tokens, JsOpt::Val(json!(5)));
        assert_eq!(policy.keep_recent_tokens, JsOpt::Absent);
        let settings = compaction_settings_lenient(&json!({"modelOverrides": {"p1/x": 5}}));
        let overrides = settings.model_overrides.expect("map present");
        assert!(overrides.get("p1/x").and_then(|policy| policy.as_ref()).is_none());
        for hostile in [json!(5), json!(null)] {
            let settings = compaction_settings_lenient(&json!({"modelOverrides": hostile}));
            assert!(settings.model_overrides.is_none());
        }
        let settings = compaction_settings_lenient(&json!({}));
        assert!(settings.model_overrides.is_none());
        let settings = compaction_settings_lenient(&json!({"enabled": null}));
        assert_eq!(settings.enabled, JsOpt::Null);
    }

    #[test]
    fn compaction_agent_lenient_model_matrix() {
        let agent = compaction_agent_lenient(&json!({"thinkingLevel": "off"})).expect("agent");
        assert!(agent.model.is_none());
        let agent = compaction_agent_lenient(&json!({"model": {"provider": 5, "modelId": null}})).expect("agent");
        let model = agent.model.expect("model");
        assert_eq!(model.provider, "5");
        assert_eq!(model.model_id, "null");
        let agent = compaction_agent_lenient(&json!({"model": {"provider": "p1"}})).expect("agent");
        let model = agent.model.expect("model");
        assert_eq!(model.provider, "p1");
        assert_eq!(model.model_id, "undefined");
        let agent = compaction_agent_lenient(&json!({"model": 5})).expect("agent");
        let model = agent.model.expect("model");
        assert_eq!(model.provider, "undefined");
        assert_eq!(model.model_id, "undefined");
        let error = compaction_agent_lenient(&json!({"model": null})).expect_err("null");
        assert_eq!(
            crate::errors::error_message(&error),
            "null is not an object (evaluating 'ref.provider')"
        );
        let agent = compaction_agent_lenient(&json!({"thinkingLevel": 5})).expect("agent");
        assert_eq!(agent.thinking_level, "5");
    }

    #[test]
    fn generation_agent_lenient_model_null_message_site_generation() {
        let error = generation_agent_lenient(&json!({"model": null})).expect_err("null");
        assert_eq!(
            crate::errors::error_message(&error),
            "null is not an object (evaluating 'model.provider')"
        );
        let agent = generation_agent_lenient(&json!({"thinkingLevel": null})).expect("agent");
        assert_eq!(agent.thinking_level, "off");
    }

    #[test]
    fn compaction_next_round_trip_checkpoint() {
        let request = SummaryRequest {
            attempt: 2.0,
            model: ModelRef { provider: "p1".to_string(), model_id: "m1".to_string() },
            thinking_level: "off".to_string(),
            stream_options: Map::new(),
            max_tokens: 1024.0,
            tail: 9.0,
            first_kept: 3.0,
        };
        let next = CompactionNext::Running { checkpoint: CompactionCheckpoint::Summarize(request.clone()) };
        let state = compaction_next_to_state(next).expect("state");
        let wire = serde_json::to_value(&state).expect("wire");
        let serde_json::Value::Object(map) = &wire else { panic!("not an object") };
        let checkpoint = map.get("checkpoint").expect("checkpoint present");
        let reparsed: CompactionCheckpoint = serde_json::from_value(checkpoint.clone()).expect("re-parse");
        assert_eq!(reparsed, CompactionCheckpoint::Summarize(request.clone()));
        // Sleeping.
        let next = CompactionNext::Sleeping {
            checkpoint: CompactionCheckpoint::Retry { until: 5.0, request: request.clone() },
            until: 5.0,
        };
        match compaction_next_to_state(next).expect("state") {
            TaskState::Sleeping { until, .. } => assert_eq!(until, 5.0),
            other => panic!("not sleeping: {other:?}"),
        }
    }

    #[test]
    fn generation_next_round_trip_waiting() {
        let checkpoint = json!({"phase": "prepare", "attempt": 1.0});
        let next = GenerationNext::Waiting {
            checkpoint: serde_json::from_value(checkpoint.clone()).expect("checkpoint"),
            on: vec![9.0],
            policy: JoinPolicy::AllSettled,
        };
        match generation_next_to_state(next).expect("state") {
            TaskState::Waiting { checkpoint: wire, on, policy } => {
                assert_eq!(wire, checkpoint);
                assert_eq!(on, vec![9.0]);
                assert_eq!(policy, JoinPolicy::AllSettled);
            }
            other => panic!("not waiting: {other:?}"),
        }
    }

    #[test]
    fn generation_settings_lenient_extraction() {
        let settings = generation_settings_lenient(&json!({
            "stream": {"temperature": 0.5},
            "toolExecution": "sequential",
            "afterFailedRun": "withdraw",
            "steeringMode": "one-at-a-time"
        }));
        assert_eq!(settings.tool_execution.as_deref(), Some("sequential"));
        assert_eq!(settings.after_failed_run.as_deref(), Some("withdraw"));
        assert_eq!(settings.queue_modes.steering_mode, QueueMode::OneAtATime);
        assert_eq!(settings.queue_modes.follow_up_mode, QueueMode::All);
        assert!(settings.stream.get("temperature") == Some(&json!(0.5)));
        let settings = generation_settings_lenient(&json!({"toolExecution": 5}));
        assert!(settings.tool_execution.is_none());
    }
}
