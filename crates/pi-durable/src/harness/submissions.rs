use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pi_chord::delta::Seg;
use serde_json::{json, Value};

use crate::errors::{ConversationBusy, JsError, ThrownValue};
use crate::harness::inbox::{
    append_input, apply_boundary, has_queued_reset, inbox_doc, is_display_only, is_stale, pick_input_entry,
    prepare_boundary, remove_inbox_item, Boundary, BoundaryAt, QueueModes,
};
use crate::harness::live::live_doc;
use crate::harness::util::{closed_error, Waiters};
use crate::session::transaction::{TaskCreationOptions, TaskDefinitionRef, Transaction};
use crate::session::{ObservedCommit, SessionImpl, SessionContext, Storage, StorageCallError};
use crate::types::{
    CommitChange, ConversationId, EntryDraft, EntryDraftHead, SubmissionId, SubmissionInput, SubmissionPayload,
    SubmissionRecord, SubmissionSettlement, SubmissionWrite, TableCommitChange, TaskId, TaskOptions,
    TaskOwnership, TaskRecord,
};
use pi_telemetry::TelemetryCarrier;

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message: message.into() })
}

fn storage_error(error: StorageCallError) -> ThrownValue {
    match error {
        StorageCallError::Request(request) => ThrownValue::Error(JsError {
            name: "StorageRequestError".to_string(),
            message: request.message.clone(),
        }),
        StorageCallError::Error(message) => ThrownValue::Error(JsError { name: "Error".to_string(), message }),
    }
}

fn live_failure(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

pub trait SubmissionSpan {
    fn inject_trace(&self) -> Option<TelemetryCarrier> {
        None
    }
    fn has_propagation(&self) -> bool {
        true
    }
    fn add_link(&self, _run_trace: &TelemetryCarrier) {}
    fn set_attributes(&self, _id: SubmissionId, _status: &str) {}
    fn set_status_error(&self) {}
}

pub struct NoopSubmissionSpan;

impl SubmissionSpan for NoopSubmissionSpan {}

#[derive(Debug, Clone)]
pub enum SubmissionDraft {
    /// `{type: "input", content, whenBusy?, entry?, requestId?}`.
    Input {
        request_id: Option<String>,
        content: Value,
        when_busy: Option<WhenBusy>,
        entry: Option<InputEntry>,
    },
    /// `{type: "write", entry, requestId?}`.
    Write {
        request_id: Option<String>,
        entry: EntryDraft,
    },
}

/// `whenBusy` (harness/types.ts:71).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenBusy {
    Steer,
    FollowUp,
    Reject,
}

#[derive(Debug, Clone)]
pub struct InputEntry {
    pub kind: String,
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Admission {
    pub id: SubmissionId,
    pub status: &'static str,
}

/// `AbortResult` (submissions.ts:30).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortResult {
    Aborted,
    AlreadyPlaced,
    Settled,
    NotFound,
}

impl AbortResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            AbortResult::Aborted => "aborted",
            AbortResult::AlreadyPlaced => "already_placed",
            AbortResult::Settled => "settled",
            AbortResult::NotFound => "not_found",
        }
    }
}

pub enum WaitOutcome {
    Settled(SubmissionRecord),
    Pending(Waiter),
}

pub type Waiter = crate::harness::util::Waiter<SubmissionRecord>;

/// `Submissions` (submissions.ts:34-145) — admission/waits/withdrawal.
pub struct Submissions {
    session: SessionImpl,
    storage: Box<dyn Storage>,
    now: Rc<dyn Fn() -> f64>,
    queue_modes: Rc<dyn Fn() -> QueueModes>,
    resume: Rc<dyn Fn()>,
    waiters: Rc<RefCell<Waiters<SubmissionId, SubmissionRecord>>>,
    closed: Rc<Cell<bool>>,
}

impl Submissions {
    pub fn new(
        session: SessionImpl,
        storage: Box<dyn Storage>,
        now: Rc<dyn Fn() -> f64>,
        queue_modes: Rc<dyn Fn() -> QueueModes>,
        resume: Rc<dyn Fn()>,
    ) -> Result<Submissions, ThrownValue> {
        let closed = Rc::new(Cell::new(false));
        let waiters = Rc::new(RefCell::new(Waiters::new()));
        {
            let waiters = Rc::clone(&waiters);
            session.observe_commits(Rc::new(move |publication: &ObservedCommit, _context| {
                let changes = match publication {
                    ObservedCommit::Memory { .. } => return,
                    ObservedCommit::Stored { changes, .. } => changes,
                };
                for change in changes {
                    let CommitChange::Table(TableCommitChange::Submission { value }) = change else {
                        continue;
                    };
                    if !is_settled(value) {
                        continue;
                    }
                    waiters.borrow_mut().resolve(&value.base.id, value.clone());
                }
            }))?;
        }
        {
            let waiters = Rc::clone(&waiters);
            let closed = Rc::clone(&closed);
            session.subscribe_close(Rc::new(move |failure: Option<crate::errors::ThrownValue>| {
                closed.set(true);
                let error = closed_error(failure.as_ref());
                waiters.borrow_mut().reject_all(error);
            }))?;
        }
        Ok(Submissions { session, storage, now, queue_modes, resume, waiters, closed })
    }

    pub fn submit(
        &mut self,
        conversation_id: ConversationId,
        draft: SubmissionDraft,
        context: &SessionContext,
        span: &dyn SubmissionSpan,
    ) -> Result<SubmissionId, ThrownValue> {
        self.submit_with_admission(conversation_id, draft, context, span).map(|admission| admission.id)
    }

    pub fn submit_with_admission(
        &mut self,
        conversation_id: ConversationId,
        draft: SubmissionDraft,
        context: &SessionContext,
        span: &dyn SubmissionSpan,
    ) -> Result<Admission, ThrownValue> {
        (self.resume)();
        let now = (self.now)();
        let queue_modes = (self.queue_modes)();
        self.session
            .commit_with(
                |tx: &mut Transaction| {
                    admit_submission(tx, conversation_id, &draft, now, queue_modes, Some(span)).map(|admission| {
                        span.set_attributes(admission.id, admission.status);
                        admission
                    })
                },
                context,
                Default::default(),
                None,
            )
            .map_err(|error| {
                span.set_status_error();
                error
            })
    }

    pub fn get(&mut self, id: SubmissionId, context: &SessionContext) -> Result<Option<SubmissionId>, ThrownValue> {
        let ctx = context.storage_ctx();
        self.session.read_on_line(|| {
            self.storage
                .submission(id, &ctx)
                .map_err(storage_error)
                .map(|record| record.map(|record| record.base.id))
        })
    }

    /// `status(id, context)` (submissions.ts:101-105).
    pub fn status(&mut self, id: SubmissionId, context: &SessionContext) -> Result<SubmissionRecord, ThrownValue> {
        let ctx = context.storage_ctx();
        self.session.read_on_line(|| {
            let record = self.storage.submission(id, &ctx).map_err(storage_error)?;
            record.ok_or_else(|| {
                plain_error(format!("Submission {} does not exist", pi_ai::jssemantics::js_number_to_string(id)))
            })
        })
    }

    pub fn wait(&mut self, id: SubmissionId, context: &SessionContext) -> Result<WaitOutcome, ThrownValue> {
        (self.resume)();
        let ctx = context.storage_ctx();
        self.session.read_on_line(|| {
            let record = self.storage.submission(id, &ctx).map_err(storage_error)?;
            let Some(record) = record else {
                return Err(plain_error(format!(
                    "Submission {} does not exist",
                    pi_ai::jssemantics::js_number_to_string(id)
                )));
            };
            if is_settled(&record) {
                return Ok(WaitOutcome::Settled(record));
            }
            if self.closed.get() {
                return Err(closed_error(self.session.failure().as_ref()));
            }
            let waiter = self.waiters.borrow_mut().add(id, &context.context);
            Ok(WaitOutcome::Pending(waiter))
        })
    }

    pub fn abort(
        &mut self,
        id: SubmissionId,
        context: &SessionContext,
        conversation_id: Option<ConversationId>,
    ) -> Result<AbortResult, ThrownValue> {
        self.session.commit_with(
            |tx: &mut Transaction| {
                let record = tx.submission(id)?;
                let not_found = match &record {
                    None => true,
                    Some(record) => match conversation_id {
                        Some(scope) => record.base.conversation_id != scope,
                        None => false,
                    },
                };
                if not_found {
                    return Ok(AbortResult::NotFound);
                }
                let record = record.expect("checked Some above");
                let queued = matches!(
                    &record.payload,
                    SubmissionPayload::Input(SubmissionInput::Queued) | SubmissionPayload::Write(SubmissionWrite::Queued)
                );
                if queued {
                    tx.settle_submission(
                        id,
                        SubmissionSettlement::Unanswered { reason: "aborted".to_string(), detail: None },
                    )?;
                    remove_inbox_item(tx, record.base.conversation_id, id)?;
                    return Ok(AbortResult::Aborted);
                }
                let placed = matches!(&record.payload, SubmissionPayload::Input(SubmissionInput::Placed { .. }));
                if placed {
                    return Ok(AbortResult::AlreadyPlaced);
                }
                Ok(AbortResult::Settled)
            },
            context,
            Default::default(),
            None,
        )
    }
}

/// `isSettled(record)` (submissions.ts:171-173).
pub fn is_settled(record: &SubmissionRecord) -> bool {
    matches!(
        &record.payload,
        SubmissionPayload::Write(SubmissionWrite::Done { .. })
            | SubmissionPayload::Write(SubmissionWrite::Unanswered { .. })
            | SubmissionPayload::Input(SubmissionInput::Done { .. })
            | SubmissionPayload::Input(SubmissionInput::Unanswered { .. })
    )
}

fn check_input_entry(entry: &InputEntry) -> Result<(), ThrownValue> {
    if entry.kind.is_empty() || entry.kind.starts_with("pi.") {
        return Err(type_error(format!(
            "An input entry's kind must be a non-empty string not starting with \"pi.\", got {}",
            pi_ai::jssemantics::js_value_to_string(&json!(entry.kind))
        )));
    }
    Ok(())
}

pub fn admit_submission(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    draft: &SubmissionDraft,
    now: f64,
    queue_modes: QueueModes,
    span: Option<&dyn SubmissionSpan>,
) -> Result<Admission, ThrownValue> {
    if let SubmissionDraft::Input { entry: Some(entry), .. } = draft {
        check_input_entry(entry)?;
    }
    let request_id = match draft {
        SubmissionDraft::Input { request_id, .. } | SubmissionDraft::Write { request_id, .. } => request_id.clone(),
    };
    if let Some(request_id) = &request_id {
        let existing = tx.submission_by_request(conversation_id, request_id)?;
        if let Some(existing) = existing {
            let existing_type = match &existing.payload {
                SubmissionPayload::Input(_) => "input",
                SubmissionPayload::Write(_) => "write",
            };
            let draft_type = match draft {
                SubmissionDraft::Input { .. } => "input",
                SubmissionDraft::Write { .. } => "write",
            };
            if existing_type != draft_type {
                return Err(plain_error(format!(
                    "Request {} already identifies a submission of type {}",
                    request_id, existing_type
                )));
            }
            let status = match &existing.payload {
                SubmissionPayload::Write(SubmissionWrite::Unanswered { .. })
                | SubmissionPayload::Input(SubmissionInput::Unanswered { .. }) => "done",
                _ => payload_status(&existing.payload),
            };
            return Ok(Admission { id: existing.base.id, status });
        }
    }
    let fields_request_id = request_id;
    let fields_trace = span.and_then(|span| span.inject_trace());
    if let SubmissionDraft::Write { entry, .. } = draft {
        if is_display_only(entry) {
            let items = read_inbox_items(tx, conversation_id)?;
            if !has_queued_reset(&items) {
                let entry_record = tx.append_entry(conversation_id, entry.clone())?;
                let record = tx.create_submission(
                    conversation_id,
                    fields_request_id,
                    fields_trace.clone(),
                    SubmissionPayload::Write(SubmissionWrite::Done { entry: entry_record.id }),
                )?;
                return Ok(Admission { id: record.base.id, status: "done" });
            }
        }
    }
    let live = tx.doc(&live_doc(), Some(conversation_id), None, None)?;
    let run = live.read_value(&[Seg::Key("run".to_string())]).map_err(live_failure)?;
    let run_task_id = run.and_then(|run| run.get("taskId").and_then(Value::as_f64));
    let busy = run_task_id.is_some();
    if let SubmissionDraft::Input { when_busy: Some(WhenBusy::Steer), .. } = draft {
        if run_task_id.is_some() && span.map(|span| span.has_propagation()).unwrap_or(false) {
            let run: Option<TaskRecord> = tx.task(run_task_id.expect("checked Some above"))?;
            if let Some(run_trace) = run.and_then(|run| run.base.trace) {
                if let Some(span) = span {
                    span.add_link(&run_trace);
                }
            }
        }
    }
    if let SubmissionDraft::Input { when_busy: Some(WhenBusy::Reject), .. } = draft {
        if busy {
            return Err(ThrownValue::Error(JsError {
                name: "ConversationBusy".to_string(),
                message: ConversationBusy { conversation_id }.message(),
            }));
        }
    }
    let boundary = if busy { None } else { Some(prepare_boundary(tx, conversation_id, queue_modes)?) };
    let inbox_empty = match &boundary {
        Some(boundary) => read_items_len(&boundary.inbox)? == 0,
        None => false,
    };
    if boundary.is_none() || !inbox_empty {
        let payload = match draft {
            SubmissionDraft::Input { .. } => SubmissionPayload::Input(SubmissionInput::Queued),
            SubmissionDraft::Write { .. } => SubmissionPayload::Write(SubmissionWrite::Queued),
        };
        let record = tx.create_submission(conversation_id, fields_request_id, fields_trace.clone(), payload)?;
        let item = match draft {
            SubmissionDraft::Write { entry, .. } => json!({
                "id": record.base.id,
                "mode": "write",
                "entry": draft_entry_wire(entry)?,
            }),
            SubmissionDraft::Input { content, when_busy, entry, .. } => {
                let mode = match when_busy {
                    Some(WhenBusy::Steer) => "steer",
                    _ => "followUp",
                };
                let mut item = json!({
                    "id": record.base.id,
                    "mode": mode,
                    "content": content,
                });
                if let Some(entry) = entry {
                    let data = entry.data.clone();
                    item["entry"] = pick_input_entry(&entry.kind, data.as_ref());
                }
                item
            }
        };
        let inbox = match &boundary {
            Some(boundary) => std::rc::Rc::clone(&boundary.inbox),
            None => tx.doc(&inbox_doc(), Some(conversation_id), None, None)?,
        };
        inbox.array_push(&[Seg::Key("items".to_string())], vec![item]).map_err(live_failure)?;
        if boundary.is_none() {
            return Ok(Admission { id: record.base.id, status: "queued" });
        }
        let mut boundary = boundary.expect("checked Some above");
        let result = apply_boundary(tx, &mut boundary, BoundaryAt::Final, now)?;
        if !result.users.is_empty() {
            start_run(tx, conversation_id, &live, &result.users)?;
        }
        let status = match draft {
            SubmissionDraft::Write { .. } => "done",
            SubmissionDraft::Input { .. } => {
                if result.users.last().copied() == Some(record.base.id) {
                    "placed"
                } else {
                    "queued"
                }
            }
        };
        return Ok(Admission { id: record.base.id, status });
    }
    if let SubmissionDraft::Write { entry, .. } = draft {
        let boundary = boundary.expect("checked Some above");
        if is_stale_wire(&boundary, entry) {
            let record = tx.create_submission(
                conversation_id,
                fields_request_id,
                fields_trace.clone(),
                SubmissionPayload::Write(SubmissionWrite::Unanswered { entry: None, reason: "stale".to_string(), detail: None }),
            )?;
            return Ok(Admission { id: record.base.id, status: "done" });
        }
        let entry_record = tx.append_entry(conversation_id, entry.clone())?;
        let record = tx.create_submission(
            conversation_id,
            fields_request_id,
            fields_trace.clone(),
            SubmissionPayload::Write(SubmissionWrite::Done { entry: entry_record.id }),
        )?;
        return Ok(Admission { id: record.base.id, status: "done" });
    }
    let SubmissionDraft::Input { content, entry, .. } = draft else {
        unreachable!("write handled above");
    };
    let entry_wire = entry.as_ref().map(|entry| {
        let mut object = serde_json::Map::new();
        object.insert("kind".to_string(), json!(entry.kind));
        if let Some(data) = &entry.data {
            object.insert("data".to_string(), data.clone());
        }
        Value::Object(object)
    });
    let entry_record = append_input(tx, conversation_id, Some(content.clone()), entry_wire, now)?;
    let record = tx.create_submission(
        conversation_id,
        fields_request_id,
        fields_trace,
        SubmissionPayload::Input(SubmissionInput::Placed { entry: entry_record.id }),
    )?;
    start_run(tx, conversation_id, &live, &[record.base.id])?;
    Ok(Admission { id: record.base.id, status: "placed" })
}

/// Status wire payload (`"queued" | "placed" | "done" | "unanswered"`).
fn payload_status(payload: &SubmissionPayload) -> &'static str {
    match payload {
        SubmissionPayload::Input(SubmissionInput::Queued) | SubmissionPayload::Write(SubmissionWrite::Queued) => "queued",
        SubmissionPayload::Input(SubmissionInput::Placed { .. }) => "placed",
        SubmissionPayload::Input(SubmissionInput::Done { .. }) | SubmissionPayload::Write(SubmissionWrite::Done { .. }) => "done",
        SubmissionPayload::Input(SubmissionInput::Unanswered { .. })
        | SubmissionPayload::Write(SubmissionWrite::Unanswered { .. }) => "unanswered",
    }
}

fn draft_entry_wire(entry: &EntryDraft) -> Result<Value, ThrownValue> {
    let mut object = serde_json::Map::new();
    object.insert("kind".to_string(), json!(entry.kind));
    if let Some(model) = &entry.model {
        object.insert(
            "model".to_string(),
            serde_json::to_value(model).map_err(|_| plain_error("entry model is not serializable"))?,
        );
    }
    if let Some(data) = &entry.data {
        object.insert("data".to_string(), data.clone());
    }
    if let Some(edits) = &entry.edits {
        object.insert(
            "edits".to_string(),
            serde_json::to_value(edits).map_err(|_| plain_error("entry edits are not serializable"))?,
        );
    }
    match entry.head {
        None => {}
        Some(EntryDraftHead::Self_) => {
            object.insert("head".to_string(), json!("self"));
        }
        Some(EntryDraftHead::Id(id)) => {
            object.insert("head".to_string(), json!(id));
        }
    }
    Ok(Value::Object(object))
}

fn is_stale_wire(boundary: &Boundary, entry: &EntryDraft) -> bool {
    let head = match entry.head {
        Some(EntryDraftHead::Id(id)) => Some(id),
        _ => None,
    };
    is_stale(boundary, &json!({ "head": head }))
}

fn read_items_len(inbox: &std::rc::Rc<pi_chord::delta::Draft>) -> Result<usize, ThrownValue> {
    let value = inbox.read_value(&[Seg::Key("items".to_string())]).map_err(live_failure)?;
    Ok(value.and_then(|value| value.as_array().map(Vec::len)).unwrap_or(0))
}

fn read_inbox_items(tx: &mut Transaction, conversation_id: ConversationId) -> Result<Vec<Value>, ThrownValue> {
    let inbox = tx.doc(&inbox_doc(), Some(conversation_id), None, None)?;
    let value = inbox.read_value(&[Seg::Key("items".to_string())]).map_err(live_failure)?;
    Ok(value.and_then(|value| value.as_array().cloned()).unwrap_or_default())
}

pub fn start_run(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    live: &std::rc::Rc<pi_chord::delta::Draft>,
    inputs: &[SubmissionId],
) -> Result<(), ThrownValue> {
    let task_id = create_generation(tx, conversation_id, Some(inputs.to_vec()))?;
    live.set(&[Seg::Key("run".to_string())], json!({"taskId": task_id, "inputs": inputs}))
        .map_err(live_failure)
}

pub(crate) fn create_generation(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    submission_ids: Option<Vec<SubmissionId>>,
) -> Result<TaskId, ThrownValue> {
    tx.create_task(
        &generation_task_ref(),
        json!({}),
        TaskCreationOptions {
            options: TaskOptions {
                trace: None,
                links: None,
                ownership: TaskOwnership::Conversation,
                conversation_id: Some(conversation_id),
                background: None,
                abandon_on_restart: None,
            },
            submission_ids,
        },
    )
}

pub fn generation_task_ref() -> TaskDefinitionRef {
    TaskDefinitionRef {
        name: "pi.generation".to_string(),
        version: 1.0,
        initial: Rc::new(|_input: &Value| Ok(json!({"phase": "prepare", "attempt": 1}))),
        phases: Rc::new(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record_with(payload: SubmissionPayload) -> SubmissionRecord {
        SubmissionRecord {
            base: crate::types::SubmissionBase { trace: None, id: 1.0, conversation_id: 1.0, request_id: None },
            payload,
        }
    }

    #[test]
    fn is_settled_four_statuses() {
        assert!(is_settled(&record_with(SubmissionPayload::Write(SubmissionWrite::Done { entry: 2.0 }))));
        assert!(is_settled(&record_with(SubmissionPayload::Write(SubmissionWrite::Unanswered {
            entry: None,
            reason: "stale".into(),
            detail: None,
        }))));
        assert!(!is_settled(&record_with(SubmissionPayload::Input(SubmissionInput::Queued))));
        assert!(!is_settled(&record_with(SubmissionPayload::Input(SubmissionInput::Placed { entry: 2.0 }))));
    }

    #[test]
    fn check_input_entry_prefix_pi() {
        assert!(check_input_entry(&InputEntry { kind: "app.note".into(), data: None }).is_ok());
        let error = check_input_entry(&InputEntry { kind: "pi.custom".into(), data: None }).unwrap_err();
        assert_eq!(
            crate::errors::error_message(&error),
            "An input entry's kind must be a non-empty string not starting with \"pi.\", got pi.custom"
        );
        let error = check_input_entry(&InputEntry { kind: String::new(), data: None }).unwrap_err();
        assert_eq!(
            crate::errors::error_message(&error),
            "An input entry's kind must be a non-empty string not starting with \"pi.\", got "
        );
        assert_eq!(error_name(&error), "TypeError");
    }

    fn error_name(error: &ThrownValue) -> &str {
        match error {
            ThrownValue::Error(error) => &error.name,
            _ => "",
        }
    }

    #[test]
    fn draft_entry_wire_head_shape() {
        let draft = EntryDraft {
            kind: "k".into(),
            model: None,
            data: Some(json!({"n": 1})),
            edits: None,
            head: Some(EntryDraftHead::Self_),
        };
        let wire = draft_entry_wire(&draft).unwrap();
        assert_eq!(wire.get("head"), Some(&json!("self")));
        assert_eq!(wire.get("data"), Some(&json!({"n": 1})));
        let draft = EntryDraft { head: Some(EntryDraftHead::Id(9.0)), ..draft };
        assert_eq!(draft_entry_wire(&draft).unwrap().get("head"), Some(&json!(9.0)));
    }

    #[test]
    fn generation_task_ref_shape() {
        let reference = generation_task_ref();
        assert_eq!(reference.name, "pi.generation");
        assert_eq!(reference.version, 1.0);
        let checkpoint = (reference.initial)(&json!({})).unwrap();
        assert_eq!(checkpoint, json!({"phase": "prepare", "attempt": 1}));
    }

    struct TracingSpan(pi_telemetry::TelemetryCarrier);

    impl SubmissionSpan for TracingSpan {
        fn inject_trace(&self) -> Option<TelemetryCarrier> {
            Some(self.0.clone())
        }
    }

    fn session_of() -> SessionImpl {
        let boxed: Box<dyn Storage> = Box::new(crate::storage::memory::MemoryStorage::new());
        SessionImpl::create(
            boxed,
            crate::session::SessionOptions { now: Some(Rc::new(|| 1000.0)), ..crate::session::SessionOptions::default() },
        )
    }

    fn write_draft() -> SubmissionDraft {
        SubmissionDraft::Write {
            request_id: None,
            entry: EntryDraft { kind: "side".into(), model: None, data: None, edits: None, head: None },
        }
    }

    fn queue_modes_all() -> QueueModes {
        QueueModes { steering_mode: crate::harness::inbox::QueueMode::All, follow_up_mode: crate::harness::inbox::QueueMode::All }
    }

    #[test]
    fn admit_submission_noop_trace_absent_wire() {
        let session = session_of();
        let ctx = SessionContext::background();
        let id = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(crate::types::ConversationOwnership::Ownerless)?;
                    let admission =
                        admit_submission(tx, conv.id, &write_draft(), 100.0, queue_modes_all(), Some(&NoopSubmissionSpan))?;
                    Ok(admission.id)
                },
                &ctx,
                None,
            )
            .expect("commit noop");
        assert!(id > 0.0);
        let wire = session
            .commit(
                |tx| {
                    let record = tx.submission(id)?.expect("record exists");
                    Ok(serde_json::to_value(&record).expect("serialize"))
                },
                &ctx,
                None,
            )
            .expect("commit read");
        assert!(wire.get("trace").is_none(), "wire noop: {wire}");
    }

    #[test]
    fn admit_submission_span_host_carries_trace() {
        let mut carrier = pi_telemetry::TelemetryCarrier::new();
        carrier.insert("traceparent", pi_telemetry::CarrierValue::Str("00-trace-span-01".into()));
        let span = TracingSpan(carrier.clone());
        let session = session_of();
        let ctx = SessionContext::background();
        let id = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(crate::types::ConversationOwnership::Ownerless)?;
                    let admission = admit_submission(tx, conv.id, &write_draft(), 100.0, queue_modes_all(), Some(&span))?;
                    Ok(admission.id)
                },
                &ctx,
                None,
            )
            .expect("commit span host");
        let carried = session
            .commit(|tx| Ok(tx.submission(id)?.expect("record exists").base.trace), &ctx, None)
            .expect("commit read");
        assert_eq!(carried, Some(carrier));
    }

    struct RecordingSpan(std::cell::RefCell<Option<TelemetryCarrier>>);

    impl SubmissionSpan for RecordingSpan {
        fn add_link(&self, run_trace: &TelemetryCarrier) {
            *self.0.borrow_mut() = Some(run_trace.clone());
        }
    }

    fn carrier_of(value: &str) -> TelemetryCarrier {
        let mut carrier = pi_telemetry::TelemetryCarrier::new();
        carrier.insert("traceparent", pi_telemetry::CarrierValue::Str(value.to_string()));
        carrier
    }

    fn input_draft(content: &str, when_busy: Option<WhenBusy>) -> SubmissionDraft {
        SubmissionDraft::Input {
            request_id: None,
            content: json!(content),
            when_busy,
            entry: None,
        }
    }

    fn busy_session(first_span: &dyn SubmissionSpan) -> (SessionImpl, SessionContext, ConversationId) {
        let session = session_of();
        let ctx = SessionContext::background();
        let conversation = session
            .commit(
                |tx| Ok(tx.create_conversation(crate::types::ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .expect("commit conversation");
        let placed = session
            .commit(
                |tx| {
                    Ok(admit_submission(
                        tx,
                        conversation,
                        &input_draft("start", None),
                        100.0,
                        queue_modes_all(),
                        Some(first_span),
                    )?
                    .status)
                },
                &ctx,
                None,
            )
            .expect("commit start run");
        assert_eq!(placed, "placed", "idle input on empty queue is placed");
        (session, ctx, conversation)
    }

    #[test]
    fn steer_busy_noop_add_link_without_panic() {
        let carrier = carrier_of("00-trace-run-01");
        let tracing = TracingSpan(carrier);
        let (session, ctx, conversation) = busy_session(&tracing);
        let status = session
            .commit(
                |tx| {
                    Ok(admit_submission(
                        tx,
                        conversation,
                        &input_draft("steer", Some(WhenBusy::Steer)),
                        100.0,
                        queue_modes_all(),
                        Some(&NoopSubmissionSpan),
                    )?
                    .status)
                },
                &ctx,
                None,
            )
            .expect("commit steer noop");
        assert_eq!(status, "queued", "steer on busy conversation is queued");
    }

    #[test]
    fn steer_busy_span_host_accepts_carrier_trace_run() {
        let carrier = carrier_of("00-trace-run-02");
        let tracing = TracingSpan(carrier.clone());
        let (session, ctx, conversation) = busy_session(&tracing);
        let recording = RecordingSpan(std::cell::RefCell::new(None));
        session
            .commit(
                |tx| {
                    admit_submission(
                        tx,
                        conversation,
                        &input_draft("steer", Some(WhenBusy::Steer)),
                        100.0,
                        queue_modes_all(),
                        Some(&recording),
                    )?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .expect("commit steer host");
        assert_eq!(
            recording.0.into_inner(),
            Some(carrier),
            "add_link accepts task run trace carrier (not span carrier)"
        );
    }

    #[test]
    fn steer_busy_run_without_trace_does_not_add_link() {
        let (session, ctx, conversation) = busy_session(&NoopSubmissionSpan);
        let recording = RecordingSpan(std::cell::RefCell::new(None));
        session
            .commit(
                |tx| {
                    admit_submission(
                        tx,
                        conversation,
                        &input_draft("steer", Some(WhenBusy::Steer)),
                        100.0,
                        queue_modes_all(),
                        Some(&recording),
                    )?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .expect("commit steer without run trace");
        assert!(recording.0.into_inner().is_none(), "without run.trace, add_link is not called");
    }
}
