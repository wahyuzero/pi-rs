use std::cell::RefCell;
use std::rc::Rc;

use pi_chord::delta::{apply_immutable, op_to_json, Op, Seg};
use serde_json::{json, Map, Value};

use crate::errors::{JsError, ThrownValue};
use crate::harness::util::{closed_error, scan_all};
use crate::session::{ObservedCommit, SessionContext, SessionImpl};
use crate::types::{
    CommitChange, ConversationId, TaskId, TaskRecord, TaskState, TaskStatus, TableCommitChange,
};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

fn js_number_to_string(value: f64) -> String {
    pi_ai::jssemantics::js_number_to_string(value)
}

// ── SUBSET scheduler.ts:71-95 ───────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct BlockedSubject {
    pub id: TaskId,
    pub kind: String,
    pub version: f64,
    pub abort_requested: bool,
    /// `record.abortReason === undefined` → absent.
    pub abort_reason: Option<crate::types::AbortReason>,
    /// `record.restarts === undefined` → absent.
    pub restarts: Option<f64>,
    pub status: TaskStatus,
}

impl BlockedSubject {
    pub fn to_wire(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_string(), json!(self.id));
        map.insert("kind".to_string(), json!(self.kind));
        map.insert("version".to_string(), json!(self.version));
        map.insert("abortRequested".to_string(), json!(self.abort_requested));
        if let Some(reason) = &self.abort_reason {
            map.insert("abortReason".to_string(), serde_json::to_value(reason).unwrap_or(Value::Null));
        }
        if let Some(restarts) = self.restarts {
            map.insert("restarts".to_string(), json!(restarts));
        }
        map.insert("status".to_string(), serde_json::to_value(self.status).unwrap_or(Value::Null));
        Value::Object(map)
    }
}

pub fn blocked_subject(record: &TaskRecord) -> BlockedSubject {
    BlockedSubject {
        id: record.base.id,
        kind: record.base.kind.clone(),
        version: record.base.version,
        abort_requested: record.base.abort_requested,
        abort_reason: record.base.abort_reason,
        restarts: record.base.restarts,
        status: task_status(&record.state),
    }
}

fn task_status(state: &TaskState) -> TaskStatus {
    crate::storage::memory::task_state_status(state)
}

/// `BlockedReason` (scheduler.ts:95) — union 4 literal; wire snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    MissingTask,
    TaskTooOld,
    MigrationFailed,
    RestartLimit,
}

impl BlockedReason {
    pub fn from_wire(value: &str) -> Option<BlockedReason> {
        match value {
            "missing_task" => Some(BlockedReason::MissingTask),
            "task_too_old" => Some(BlockedReason::TaskTooOld),
            "migration_failed" => Some(BlockedReason::MigrationFailed),
            "restart_limit" => Some(BlockedReason::RestartLimit),
            _ => None,
        }
    }
}

pub struct TaskGraphBlocking {
    pub blocked: Rc<dyn Fn(&BlockedSubject) -> Option<BlockedReason>>,
    pub subscribe_blocked: Rc<dyn Fn(Rc<dyn Fn()>) -> Rc<dyn Fn()>>,
}

const LIVE_STATUSES: [TaskStatus; 5] = [
    TaskStatus::Pending,
    TaskStatus::Running,
    TaskStatus::Waiting,
    TaskStatus::Sleeping,
    TaskStatus::Completing,
];

const SCAN_PAGE_SIZE: f64 = 256.0;

pub struct GraphObserver {
    pub advance: Rc<dyn Fn(&Value, &[Value], &SessionContext)>,
    pub end: Rc<dyn Fn(Option<&ThrownValue>)>,
}

struct Mount {
    value: Value,
    observers: Vec<(usize, Rc<GraphObserver>)>,
    next_observer: usize,
    /// `String(taskId)` → subject (Map insertion-order → Vec).
    records: Vec<(String, BlockedSubject)>,
}

type SharedMount = Rc<RefCell<Mount>>;

/// `TaskGraphView` (task-graph.ts:71-178).
pub struct TaskGraphView {
    session: SessionImpl,
    storage: Rc<RefCell<dyn crate::session::Storage>>,
    blocking: Rc<TaskGraphBlocking>,
    state: RefCell<GraphState>,
}

struct GraphState {
    mount: Option<SharedMount>,
    closed: bool,
}

impl TaskGraphView {
    /// `new TaskGraphView(session, storage, blocking)` (task-graph.ts:78-98).
    pub fn new(
        session: &SessionImpl,
        storage: Rc<RefCell<dyn crate::session::Storage>>,
        blocking: Rc<TaskGraphBlocking>,
    ) -> Rc<TaskGraphView> {
        let view = Rc::new(TaskGraphView {
            session: session.clone(),
            storage,
            blocking,
            state: RefCell::new(GraphState { mount: None, closed: false }),
        });
        let weak = Rc::downgrade(&view);
        session
            .observe_commits(Rc::new(move |publication: &ObservedCommit, context: &SessionContext| {
                let Some(view) = weak.upgrade() else { return };
                // A commit held in memory changes documents only, which the
                // graph does not show (task-graph.ts:83-84).
                if matches!(publication, ObservedCommit::Memory { .. }) {
                    return;
                }
                let mount = view.state.borrow().mount.clone();
                let Some(mount) = mount else { return };
                let blocking = Rc::clone(&view.blocking);
                let result = {
                    let mut mount = mount.borrow_mut();
                    advance(&mut mount, publication, context, &blocking)
                };
                if let Err(error) = result {
                    view.session.fail(error);
                }
            }))
            .expect("session healthy at task graph construction");
        {
            let weak = Rc::downgrade(&view);
            (view.blocking.subscribe_blocked)(Rc::new(move || {
                let Some(view) = weak.upgrade() else { return };
                view.refresh_blocked();
            }));
        }
        let weak = Rc::downgrade(&view);
        session
            .subscribe_close(Rc::new(move |failure: Option<ThrownValue>| {
                let Some(view) = weak.upgrade() else { return };
                let observers: Vec<Rc<GraphObserver>> = match view.state.borrow().mount.as_ref() {
                    Some(mount) => mount.borrow().observers.iter().map(|(_, observer)| Rc::clone(observer)).collect(),
                    None => Vec::new(),
                };
                view.state.borrow_mut().closed = true;
                for observer in observers {
                    (observer.end)(failure.as_ref());
                }
                view.state.borrow_mut().mount = None;
            }))
            .expect("session healthy at task graph construction");
        view
    }

    fn refresh_blocked(&self) {
        if self.state.borrow().mount.is_none() || self.state.borrow().closed {
            return;
        }
        let _: Result<(), ThrownValue> = self.session.read_on_line(|| {
            let Some(mount) = self.state.borrow().mount.clone() else { return Ok(()) };
            let mut mount = mount.borrow_mut();
            let mut ops: Vec<Op> = Vec::new();
            let records: Vec<(String, BlockedSubject)> =
                mount.records.iter().map(|(key, subject)| (key.clone(), subject.clone())).collect();
            for (key, subject) in records {
                let blocked = (self.blocking.blocked)(&subject);
                let current = mount
                    .value
                    .get("tasks")
                    .and_then(|tasks| tasks.get(&key))
                    .and_then(|node| node.get("blocked"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let blocked_string: Option<String> = blocked.map(|reason| {
                    serde_json::to_value(reason)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_default()
                });
                if blocked_string == current {
                    continue;
                }
                match blocked {
                    None => ops.push(Op::Delete(vec![seg("tasks"), Seg::Key(key.clone()), seg("blocked")])),
                    Some(reason) => ops.push(Op::Set(
                        vec![seg("tasks"), Seg::Key(key.clone()), seg("blocked")],
                        serde_json::to_value(reason).unwrap_or(Value::Null),
                    )),
                }
            }
            let background = SessionContext::new(pi_chord::context::background_context());
            publish(&mut mount, ops, &background);
            Ok(())
        });
    }

    fn build(&self, context: &SessionContext) -> Result<Mount, ThrownValue> {
        let ctx = &context.storage_ctx();
        let mut records: Vec<TaskRecord> = Vec::new();
        for status in LIVE_STATUSES {
            let query = crate::types::TaskQuery { status: Some(status), ..Default::default() };
            let scanned: Vec<TaskRecord> = scan_all(|cursor| {
                self.storage
                    .borrow_mut()
                    .scan_tasks(&query, SCAN_PAGE_SIZE, cursor, ctx)
                    .map_err(|error| plain_error(error.message()))
            })?;
            records.extend(scanned);
        }
        records.sort_by(|left, right| {
            left.base.id.partial_cmp(&right.base.id).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut tasks = Map::new();
        let mut live: Vec<(String, BlockedSubject)> = Vec::new();
        for record in &records {
            let query = crate::types::ConversationQuery {
                owner_task_id: Some(record.base.id),
                ..Default::default()
            };
            let owned: Vec<crate::types::ConversationRecord> = scan_all(|cursor| {
                self.storage
                    .borrow_mut()
                    .scan_conversations(&query, SCAN_PAGE_SIZE, cursor, ctx)
                    .map_err(|error| plain_error(error.message()))
            })?;
            let mut conversations: Vec<ConversationId> = owned.iter().map(|conversation| conversation.id).collect();
            conversations.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
            let subject = blocked_subject(record);
            let key = js_number_to_string(record.base.id);
            tasks.insert(key.clone(), node_of(record, &conversations, (self.blocking.blocked)(&subject))?);
            live.push((key, subject));
        }
        Ok(Mount {
            value: json!({ "tasks": Value::Object(tasks) }),
            observers: Vec::new(),
            next_observer: 0,
            records: live,
        })
    }

    pub fn attach(
        self: &Rc<Self>,
        create: Box<dyn FnOnce(&Value) -> Rc<GraphObserver>>,
        context: &SessionContext,
    ) -> Result<(Rc<GraphObserver>, Rc<dyn Fn()>), ThrownValue> {
        let view = Rc::clone(self);
        self.session.read_on_line(|| {
            let existing = view.state.borrow().mount.clone();
            let mount = match existing {
                Some(mount) => mount,
                None => {
                    let mount = Rc::new(RefCell::new(view.build(context)?));
                    view.state.borrow_mut().mount = Some(Rc::clone(&mount));
                    mount
                }
            };
            let weak = Rc::downgrade(&view);
            let slot: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
            let detach_mount = Rc::clone(&mount);
            let slot_for_detach = Rc::clone(&slot);
            let detach: Rc<dyn Fn()> = Rc::new(move || {
                let Some(observer_id) = *slot_for_detach.borrow() else { return };
                let Some(view) = weak.upgrade() else { return };
                let mut mount = detach_mount.borrow_mut();
                mount.observers.retain(|(existing, _)| *existing != observer_id);
                if mount.observers.is_empty() {
                    drop(mount);
                    let mut state = view.state.borrow_mut();
                    let still_current = state
                        .mount
                        .as_ref()
                        .map(|current| Rc::ptr_eq(current, &detach_mount))
                        .unwrap_or(false);
                    if still_current {
                        state.mount = None;
                    }
                }
            });
            let value = mount.borrow().value.clone();
            let observer = create(&value);
            if view.state.borrow().closed {
                return Err(closed_error(view.session.failure().as_ref()));
            }
            let abort = context.abort_state();
            if abort.aborted {
                return Err(cancellation_error(&abort));
            }
            let observer_id = {
                let mut mount = mount.borrow_mut();
                let id = mount.next_observer;
                mount.next_observer += 1;
                mount.observers.push((id, Rc::clone(&observer)));
                id
            };
            *slot.borrow_mut() = Some(observer_id);
            Ok((observer, detach))
        })
    }

    pub fn watch(self: &Rc<Self>, context: &SessionContext) -> Result<TaskGraphWatch, ThrownValue> {
        let slot: Rc<RefCell<Option<pi_chord::watch::Watch>>> = Rc::new(RefCell::new(None));
        let session = self.session.clone();
        let slot_for_create = Rc::clone(&slot);
        let slot_for_adapter = Rc::clone(&slot);
        let attached = self.attach(
            Box::new(move |value| {
                let handle = pi_chord::watch::Watch::new(
                    value.clone(),
                    None,
                    Some(Box::new(move |message: &str| {
                        session.report(&ThrownValue::Error(JsError {
                            name: "Error".to_string(),
                            message: message.to_string(),
                        }));
                    })),
                );
                *slot_for_create.borrow_mut() = Some(handle);
                let adapter_slot = Rc::clone(&slot_for_adapter);
                Rc::new(GraphObserver {
                    advance: Rc::new(move |value: &Value, ops: &[Value], _context: &SessionContext| {
                        let ops: Vec<Op> = ops.iter().filter_map(|op| pi_chord::delta::assert_valid_op(op).ok()).collect();
                        if let Some(watch) = adapter_slot.borrow().as_ref() {
                            watch.advance(value.clone(), &ops, pi_chord::context::background_context());
                        }
                    }),
                    end: Rc::new(|_failure| {}),
                })
            }),
            context,
        )?;
        let signal = context.abort_state();
        if signal.aborted {
            if let Some(watch) = slot.borrow().as_ref() {
                watch.cancel();
            }
            return Err(cancellation_error(&signal));
        }
        if let Some(watch) = slot.borrow().as_ref() {
            watch.observe_cancellation(&signal).map_err(|failure| plain_error(failure.message()))?;
        }
        drop(attached);
        Ok(TaskGraphWatch { slot })
    }
}

pub struct TaskGraphWatch {
    slot: Rc<RefCell<Option<pi_chord::watch::Watch>>>,
}

impl TaskGraphWatch {
    fn with_watch<T>(&self, f: impl FnOnce(&pi_chord::watch::Watch) -> T) -> T {
        let slot = self.slot.borrow();
        let watch = slot.as_ref().expect("watch alive until view drop");
        f(watch)
    }

    /// `watch.value`.
    pub fn value(&self) -> Value {
        self.with_watch(|watch| watch.value())
    }

    pub fn closed(&self) -> Option<pi_chord::watch::WatchEnd> {
        self.with_watch(|watch| watch.closed())
    }

    pub fn start(&self, listener: pi_chord::watch::WatchListener) -> Result<(), ThrownValue> {
        self.with_watch(|watch| watch.start(listener).map_err(|failure| plain_error(failure.message())))
    }

    pub fn pump(&self) {
        self.with_watch(|watch| watch.pump());
    }

    pub fn stop(&self) {
        self.with_watch(|watch| {
            watch.stop();
        });
    }

    /// `watch.cancel()`.
    pub fn cancel(&self) {
        self.with_watch(|watch| watch.cancel());
    }
}

fn cancellation_error(signal: &pi_chord::context::AbortState) -> ThrownValue {
    let message = match &signal.reason {
        Some(reason) => pi_chord::jscompat::js_to_string(reason),
        None => "The operation was aborted".to_string(),
    };
    ThrownValue::Error(JsError { name: "AbortError".to_string(), message })
}

fn advance(
    mount: &mut Mount,
    publication: &ObservedCommit,
    context: &SessionContext,
    blocking: &TaskGraphBlocking,
) -> Result<(), ThrownValue> {
    let mut ops: Vec<Op> = Vec::new();
    // Nodes this publication set or deleted, over the mount's value
    // (task-graph.ts:192-195) — Map insertion-order → Vec.
    let mut changed: Vec<(String, Option<Value>)> = Vec::new();
    let node = |changed: &[(String, Option<Value>)], key: &str| -> Option<Value> {
        match changed.iter().find(|(existing, _)| existing == key) {
            Some((_, value)) => value.clone(),
            None => mount.value.get("tasks").and_then(|tasks| tasks.get(key)).cloned(),
        }
    };
    let changes: Vec<&CommitChange> = match publication {
        ObservedCommit::Stored { changes, .. } => changes.iter().collect(),
        ObservedCommit::Memory { .. } => Vec::new(),
    };
    for change in &changes {
        let CommitChange::Table(TableCommitChange::Task { value: record }) = change else { continue };
        let key = js_number_to_string(record.base.id);
        let previous = node(&changed, &key);
        if record.state.is_terminal() {
            mount.records.retain(|(existing, _)| *existing != key);
            if previous.is_none() {
                continue;
            }
            ops.push(Op::Delete(vec![seg("tasks"), Seg::Key(key.clone())]));
            upsert(&mut changed, key.clone(), None);
            continue;
        }
        let subject = blocked_subject(record);
        upsert(&mut mount.records, key.clone(), subject.clone());
        let previous_conversations: Vec<ConversationId> = previous
            .as_ref()
            .and_then(|node| node.get("conversations"))
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
            .unwrap_or_default();
        let next = node_of(record, &previous_conversations, (blocking.blocked)(&subject))?;
        let next_value = serde_json::to_value(&next).unwrap_or(Value::Null);
        if let Some(previous) = &previous {
            if json_stringify(&next_value) == json_stringify(previous) {
                continue;
            }
        }
        ops.push(Op::Set(vec![seg("tasks"), Seg::Key(key.clone())], next_value.clone()));
        upsert(&mut changed, key.clone(), Some(next_value));
    }
    // After the tasks, so a conversation created with its owner task in one
    // commit finds the owner's node. Change order within a publication is
    // unspecified, so each owner's list is sorted again (task-graph.ts:215-217).
    let mut created: Vec<(String, Vec<ConversationId>)> = Vec::new();
    for change in &changes {
        let CommitChange::Table(TableCommitChange::Conversation { value }) = change else { continue };
        let Some(owner) = &value.owner else { continue };
        let key = js_number_to_string(owner.task_id);
        if node(&changed, &key).is_none() {
            continue;
        }
        match created.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, ids)) => ids.push(value.id),
            None => created.push((key, vec![value.id])),
        }
    }
    for (key, ids) in created {
        let Some(node_value) = node(&changed, &key) else { continue };
        let mut conversations: Vec<ConversationId> = node_value
            .get("conversations")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        conversations.extend(ids);
        conversations.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
        ops.push(Op::Set(
            vec![seg("tasks"), Seg::Key(key.clone()), seg("conversations")],
            json!(conversations),
        ));
    }
    publish(mount, ops, context);
    Ok(())
}

fn publish(mount: &mut Mount, ops: Vec<Op>, context: &SessionContext) {
    if ops.is_empty() {
        return;
    }
    let value = match apply_immutable(Some(mount.value.clone()), &ops) {
        Ok(value) => value,
        Err(_failure) => return,
    };
    mount.value = value;
    let frame_context = SessionContext::new(pi_chord::context::without_abort_signal(context.context.clone()));
    let observers: Vec<Rc<GraphObserver>> =
        mount.observers.iter().map(|(_, observer)| Rc::clone(observer)).collect();
    let ops_wire: Vec<Value> = ops.iter().map(op_to_json).collect();
    for observer in observers {
        (observer.advance)(&mount.value, &ops_wire, &frame_context);
    }
}

/// `nodeOf(record, conversations, blocked)` (task-graph.ts:239-255).
fn node_of(
    record: &TaskRecord,
    conversations: &[ConversationId],
    blocked: Option<BlockedReason>,
) -> Result<Value, ThrownValue> {
    let mut node = Map::new();
    node.insert("id".to_string(), json!(record.base.id));
    node.insert("kind".to_string(), json!(record.base.kind));
    node.insert("conversationId".to_string(), json!(record.base.conversation_id));
    if let Some(owner) = record.base.owner {
        node.insert("owner".to_string(), json!(owner));
    }
    node.insert("background".to_string(), json!(record.base.background));
    node.insert("abortRequested".to_string(), json!(record.base.abort_requested));
    node.insert("state".to_string(), state_of(&record.state)?);
    node.insert("conversations".to_string(), json!(conversations));
    if let Some(blocked) = blocked {
        node.insert("blocked".to_string(), serde_json::to_value(blocked).unwrap_or(Value::Null));
    }
    Ok(Value::Object(node))
}

/// `stateOf(record)` (task-graph.ts:257-272).
fn state_of(state: &TaskState) -> Result<Value, ThrownValue> {
    let mut state_value = Map::new();
    match state {
        TaskState::Pending { checkpoint } => {
            state_value.insert("status".to_string(), json!("pending"));
            insert_phase(&mut state_value, checkpoint)?;
        }
        TaskState::Running { checkpoint } => {
            state_value.insert("status".to_string(), json!("running"));
            insert_phase(&mut state_value, checkpoint)?;
        }
        TaskState::Waiting { checkpoint, on, policy } => {
            state_value.insert("status".to_string(), json!("waiting"));
            insert_phase(&mut state_value, checkpoint)?;
            state_value.insert("on".to_string(), json!(on));
            state_value.insert("policy".to_string(), serde_json::to_value(policy).unwrap_or(Value::Null));
        }
        TaskState::Sleeping { checkpoint, until } => {
            state_value.insert("status".to_string(), json!("sleeping"));
            insert_phase(&mut state_value, checkpoint)?;
            state_value.insert("until".to_string(), json!(until));
        }
        // Terminal records never reach here: they leave the graph (:267).
        TaskState::Completing { outcome } | TaskState::Terminal { outcome } => {
            state_value.insert("status".to_string(), json!("completing"));
            let status = serde_json::to_value(outcome)
                .unwrap_or(Value::Null)
                .get("status")
                .cloned()
                .unwrap_or(Value::Null);
            state_value.insert("outcome".to_string(), status);
        }
        TaskState::Raw(raw) => {
            let status = raw.get("status").and_then(Value::as_str).unwrap_or("");
            match status {
                "pending" | "running" => {
                    state_value.insert("status".to_string(), json!(status));
                    let cp = raw.get("checkpoint").unwrap_or(&Value::Null);
                    insert_phase(&mut state_value, cp)?;
                }
                "waiting" => {
                    state_value.insert("status".to_string(), json!("waiting"));
                    let cp = raw.get("checkpoint").unwrap_or(&Value::Null);
                    insert_phase(&mut state_value, cp)?;
                    if let Some(on) = raw.get("on") {
                        state_value.insert("on".to_string(), on.clone());
                    }
                    if let Some(policy) = raw.get("policy") {
                        state_value.insert("policy".to_string(), policy.clone());
                    }
                }
                "sleeping" => {
                    state_value.insert("status".to_string(), json!("sleeping"));
                    let cp = raw.get("checkpoint").unwrap_or(&Value::Null);
                    insert_phase(&mut state_value, cp)?;
                    if let Some(until) = raw.get("until") {
                        state_value.insert("until".to_string(), until.clone());
                    }
                }
                "completing" | "terminal" => {
                    state_value.insert("status".to_string(), json!("completing"));
                    let outcome_status = raw
                        .get("outcome")
                        .and_then(|o| o.get("status"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    state_value.insert("outcome".to_string(), outcome_status);
                }
                _ => {
                    state_value.insert("status".to_string(), json!(status));
                }
            }
        }
    }
    Ok(Value::Object(state_value))
}

fn checkpoint_phase_error() -> ThrownValue {
    ThrownValue::Error(JsError {
        name: "TypeError".to_string(),
        message: "null is not an object (evaluating 'checkpoint.phase')".to_string(),
    })
}

fn insert_phase(state_value: &mut Map<String, Value>, checkpoint: &Value) -> Result<(), ThrownValue> {
    if checkpoint.is_null() {
        return Err(checkpoint_phase_error());
    }
    if let Some(phase) = checkpoint.get("phase") {
        state_value.insert("phase".to_string(), phase.clone());
    }
    Ok(())
}

fn json_stringify(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn upsert<T>(items: &mut Vec<(String, T)>, key: String, value: T) {
    match items.iter_mut().find(|(existing, _)| *existing == key) {
        Some((_, slot)) => *slot = value,
        None => items.push((key, value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AbortReason, JoinPolicy, TaskRecordBase, TaskState};
    use serde_json::json;

    fn record(state: TaskState) -> TaskRecord {
        TaskRecord {
            base: TaskRecordBase {
                trace: None,
                links: None,
                id: 7.0,
                conversation_id: 1.0,
                kind: "k".to_string(),
                version: 2.0,
                input: Value::Null,
                owner: None,
                background: false,
                abort_requested: true,
                abort_reason: Some(AbortReason::Restart),
                abandon_on_restart: None,
                started_at: None,
                ended_at: None,
                restarts: Some(3.0),
            },
            state,
            memos: None,
        }
    }

    #[test]
    fn blocked_subject_wire_preserves_key_absent() {
        let subject = blocked_subject(&record(TaskState::Running { checkpoint: json!({}) }));
        assert_eq!(
            subject.to_wire(),
            json!({
                "id": 7.0, "kind": "k", "version": 2.0, "abortRequested": true,
                "abortReason": "restart", "restarts": 3.0, "status": "running"
            })
        );
        let mut plain = record(TaskState::Running { checkpoint: json!({}) });
        plain.base.abort_requested = false;
        plain.base.abort_reason = None;
        plain.base.restarts = None;
        let wire = blocked_subject(&plain).to_wire();
        assert!(wire.get("abortReason").is_none(), "undefined implies absent key: {wire}");
        assert!(wire.get("restarts").is_none());
    }

    #[test]
    fn state_of_phase_absent_and_shape_join() {
        assert_eq!(
            state_of(&TaskState::Pending { checkpoint: json!({ "phase": "prepare" }) }).unwrap(),
            json!({"status": "pending", "phase": "prepare"})
        );
        assert_eq!(state_of(&TaskState::Pending { checkpoint: json!({}) }).unwrap(), json!({"status": "pending"}));
        assert_eq!(
            state_of(&TaskState::Waiting {
                checkpoint: json!({ "phase": "p1" }),
                on: vec![5.0, 7.0],
                policy: JoinPolicy::AllSettled,
            })
            .unwrap(),
            json!({"status": "waiting", "phase": "p1", "on": [5.0, 7.0], "policy": "allSettled"})
        );
        assert_eq!(
            state_of(&TaskState::Sleeping { checkpoint: json!({ "phase": "p2" }), until: 5000.0 }).unwrap(),
            json!({"status": "sleeping", "phase": "p2", "until": 5000.0})
        );
    }

    #[test]
    fn state_of_checkpoint_null_throws_type_error() {
        for state in [
            TaskState::Pending { checkpoint: Value::Null },
            TaskState::Running { checkpoint: Value::Null },
            TaskState::Waiting { checkpoint: Value::Null, on: vec![1.0], policy: JoinPolicy::FailFast },
            TaskState::Sleeping { checkpoint: Value::Null, until: 1.0 },
        ] {
            let error = state_of(&state).unwrap_err();
            assert_eq!(
                crate::errors::error_message(&error),
                "null is not an object (evaluating 'checkpoint.phase')"
            );
        }
        assert_eq!(
            state_of(&TaskState::Running { checkpoint: json!(5) }).unwrap(),
            json!({"status": "running"})
        );
    }
}
