pub mod forks;
pub mod transaction;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use pi_ai::jssemantics::js_number_to_string;
use pi_chord::context::{without_abort_signal, Context};
use pi_chord::delta::PendingOps;
use pi_chord::types::Ctx;
use pi_chord::watch::Watch;
use serde_json::Value;

use crate::documents::{
    check_record_scope, check_record_version, materialize_document, resolve_address,
    AnyDocDefinition, DocToken,
};
use crate::errors::{error_message, JsError, ReadOnlySession, SessionFailed, StorageRequestError, ThrownValue};
use crate::storage::memory::{EntryWithCommitSeq, MemoryStorage, MemoryStorageError};
use crate::types::{
    CommitChange, CommitOptions, CommitPersistence, CommitPublication, ConversationId,
    ConversationQuery, ConversationRecord, Cursor, DocumentAddress, DocumentCommitChange,
    DocumentId, DocumentPoint, DocumentQuery, DocumentRecord, EntryId, EntryQuery, EntryRecord,
    Id, Page, Seq, SessionEnd, StoredDocument, SubmissionId, SubmissionQuery, SubmissionRecord,
    TaskId, TaskQuery, TaskRecord, StorageWrite,
};
use crate::session::transaction::{
    store_held, HeldDocument, IdKey, LoadedDocument, Transaction,
};
pub use crate::session::transaction::TransactionScope;

#[derive(Debug, Clone)]
pub enum StorageCallError {
    /// `StorageRequestError`.
    Request(StorageRequestError),
    Error(String),
}

impl StorageCallError {
    /// `error.message`.
    pub fn message(&self) -> String {
        match self {
            StorageCallError::Request(request) => request.message.clone(),
            StorageCallError::Error(message) => message.clone(),
        }
    }
}

impl From<MemoryStorageError> for StorageCallError {
    fn from(error: MemoryStorageError) -> Self {
        match error {
            MemoryStorageError::Request(request) => StorageCallError::Request(request),
            MemoryStorageError::Error(message) => StorageCallError::Error(message),
        }
    }
}

pub trait Storage {
    fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        context: &Ctx,
    ) -> Result<Seq, StorageCallError>;
    fn mint_id(&mut self, context: &Ctx) -> Result<Id, StorageCallError>;
    fn conversation(
        &mut self,
        id: ConversationId,
        context: &Ctx,
    ) -> Result<Option<ConversationRecord>, StorageCallError>;
    fn scan_conversations(
        &mut self,
        query: &ConversationQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<ConversationRecord>, StorageCallError>;
    fn entry(&mut self, id: EntryId, context: &Ctx) -> Result<Option<EntryWithCommitSeq>, StorageCallError>;
    fn entry_scoped(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, StorageCallError>;
    fn find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        context: &Ctx,
    ) -> Result<Option<EntryRecord>, StorageCallError>;
    fn scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<EntryRecord>, StorageCallError>;
    fn task(&mut self, id: TaskId, context: &Ctx) -> Result<Option<TaskRecord>, StorageCallError>;
    fn scan_tasks(
        &mut self,
        query: &TaskQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<TaskRecord>, StorageCallError>;
    fn submission(&mut self, id: SubmissionId, context: &Ctx) -> Result<Option<SubmissionRecord>, StorageCallError>;
    fn scan_submissions(
        &mut self,
        query: &SubmissionQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<SubmissionRecord>, StorageCallError>;
    /// Submission by conversation-scoped request ID.
    fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, StorageCallError>;
    fn find_document(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<DocumentRecord>, StorageCallError>;
    fn document(
        &mut self,
        id: DocumentId,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<StoredDocument>, StorageCallError>;
    fn scan_documents(
        &mut self,
        query: &DocumentQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<DocumentRecord>, StorageCallError>;
    fn close(&mut self, context: &Ctx) -> Result<(), StorageCallError>;
}

fn number_value(value: f64) -> Value {
    serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
}

impl Storage for MemoryStorage {
    fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        context: &Ctx,
    ) -> Result<Seq, StorageCallError> {
        MemoryStorage::commit(self, writes, |seq| adopt(seq), context).map_err(StorageCallError::from)
    }

    fn mint_id(&mut self, _context: &Ctx) -> Result<Id, StorageCallError> {
        MemoryStorage::mint_id(self).map_err(StorageCallError::from)
    }

    fn conversation(
        &mut self,
        id: ConversationId,
        context: &Ctx,
    ) -> Result<Option<ConversationRecord>, StorageCallError> {
        MemoryStorage::conversation(self, &number_value(id), context).map_err(StorageCallError::from)
    }

    fn scan_conversations(
        &mut self,
        query: &ConversationQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<ConversationRecord>, StorageCallError> {
        let query = serde_json::to_value(query).unwrap_or_default();
        MemoryStorage::scan_conversations(self, &query, limit, cursor, context)
            .map_err(StorageCallError::from)
    }

    fn entry(&mut self, id: EntryId, context: &Ctx) -> Result<Option<EntryWithCommitSeq>, StorageCallError> {
        MemoryStorage::entry(self, &number_value(id), context).map_err(StorageCallError::from)
    }

    fn entry_scoped(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, StorageCallError> {
        MemoryStorage::entry_scoped(self, &number_value(conversation_id), &number_value(id), context)
            .map_err(StorageCallError::from)
    }

    fn find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        context: &Ctx,
    ) -> Result<Option<EntryRecord>, StorageCallError> {
        MemoryStorage::find_latest_head_marker(
            self,
            Some(&number_value(conversation_id)),
            at_or_before_entry_id,
            context,
        )
        .map_err(StorageCallError::from)
    }

    fn scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<EntryRecord>, StorageCallError> {
        let query = serde_json::to_value(query).unwrap_or_default();
        MemoryStorage::scan_entries(self, &query, limit, cursor, context)
            .map_err(StorageCallError::from)
    }

    fn task(&mut self, id: TaskId, context: &Ctx) -> Result<Option<TaskRecord>, StorageCallError> {
        MemoryStorage::task(self, &number_value(id), context).map_err(StorageCallError::from)
    }

    fn scan_tasks(
        &mut self,
        query: &TaskQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<TaskRecord>, StorageCallError> {
        let query = serde_json::to_value(query).unwrap_or_default();
        MemoryStorage::scan_tasks(self, &query, limit, cursor, context).map_err(StorageCallError::from)
    }

    fn submission(
        &mut self,
        id: SubmissionId,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, StorageCallError> {
        MemoryStorage::submission(self, &number_value(id), context).map_err(StorageCallError::from)
    }

    fn scan_submissions(
        &mut self,
        query: &SubmissionQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<SubmissionRecord>, StorageCallError> {
        let query = serde_json::to_value(query).unwrap_or_default();
        MemoryStorage::scan_submissions(self, &query, limit, cursor, context)
            .map_err(StorageCallError::from)
    }

    fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, StorageCallError> {
        MemoryStorage::submission_by_request(
            self,
            &number_value(conversation_id),
            &Value::String(request_id.to_string()),
            context,
        )
        .map_err(StorageCallError::from)
    }

    fn find_document(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<DocumentRecord>, StorageCallError> {
        MemoryStorage::find_document(self, address, at, context).map_err(StorageCallError::from)
    }

    fn document(
        &mut self,
        id: DocumentId,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<StoredDocument>, StorageCallError> {
        MemoryStorage::document(self, &number_value(id), at, context).map_err(StorageCallError::from)
    }

    fn scan_documents(
        &mut self,
        query: &DocumentQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<DocumentRecord>, StorageCallError> {
        let query = serde_json::to_value(query).unwrap_or_default();
        MemoryStorage::scan_documents(self, &query, limit, cursor, context)
            .map_err(StorageCallError::from)
    }

    fn close(&mut self, context: &Ctx) -> Result<(), StorageCallError> {
        MemoryStorage::close(self, context);
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Context Session (chord Context + telemetry commit-event)
// ─────────────────────────────────────────────────────────────────────────

pub trait CommitTelemetry {
    /// `telemetry.addEvent(name, attributes)`.
    fn add_event(&self, name: &str, attributes: &Value);
}

pub struct NoopCommitTelemetry;

impl CommitTelemetry for NoopCommitTelemetry {
    fn add_event(&self, _name: &str, _attributes: &Value) {}
}

#[derive(Clone)]
pub struct SessionContext {
    pub context: Context,
    /// Telemetry commit-event.
    pub telemetry: Rc<dyn CommitTelemetry>,
}

impl SessionContext {
    pub fn new(context: Context) -> SessionContext {
        SessionContext { context, telemetry: Rc::new(NoopCommitTelemetry) }
    }

    /// `BACKGROUND_CONTEXT` + telemetry noop.
    pub fn background() -> SessionContext {
        SessionContext::new(pi_chord::context::background_context())
    }

    pub fn abort_state(&self) -> pi_chord::context::AbortState {
        self.context.abort_state()
    }

    pub fn storage_ctx(&self) -> Ctx {
        let state = self.abort_state();
        Ctx {
            aborted: state.aborted,
            abort_reason: state.reason,
            root_id: String::new(),
            code_version: 0,
            principal: Value::Null,
        }
    }
}

pub(crate) fn cancellation_error(signal: &pi_chord::context::AbortState) -> ThrownValue {
    let message = match &signal.reason {
        Some(reason) => pi_chord::jscompat::js_to_string(reason),
        None => "The operation was aborted".to_string(),
    };
    ThrownValue::Error(JsError { name: "AbortError".to_string(), message })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostTimer {
    Native,
    Decline,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Job {
    /// `#scheduleDocumentSweep` run — identity check by generation.
    Sweep { gen: u64 },
    /// `#armHoldTimer` run — identity check by generation.
    HoldStore { gen: u64 },
    CloseStore,
}

#[derive(Debug, Clone)]
pub struct PendingTimer {
    /// `options.background`.
    pub background: bool,
    pub job: Job,
    pub delay: f64,
    pub disarmed: bool,
}

#[derive(Debug, Clone)]
pub struct Timers {
    host: HostTimer,
    reported: bool,
    pending: Vec<PendingTimer>,
}

impl Timers {
    fn new(host: HostTimer) -> Timers {
        Timers { host, reported: false, pending: Vec::new() }
    }

    fn foreground(&mut self, job: Job, delay: f64) -> usize {
        match self.host {
            HostTimer::Native => {}
            HostTimer::Decline => {
                self.reported = true;
            }
        }
        self.arm(job, delay, false)
    }

    fn background(&mut self, job: Job, delay: f64) -> Option<usize> {
        match self.host {
            HostTimer::Native => Some(self.arm(job, delay, true)),
            HostTimer::Decline => None,
        }
    }

    fn arm(&mut self, job: Job, delay: f64, background: bool) -> usize {
        self.pending.push(PendingTimer { background, job, delay, disarmed: false });
        self.pending.len() - 1
    }

    fn disarm(&mut self, index: usize) {
        if let Some(timer) = self.pending.get_mut(index) {
            timer.disarmed = true;
        }
    }

    pub fn pending_timers(&self) -> Vec<PendingTimer> {
        self.pending.iter().filter(|timer| !timer.disarmed).cloned().collect()
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Session kernel
// ─────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum ObservedCommit {
    Stored { seq: Seq, changes: Vec<CommitChange> },
    Memory { changes: Vec<DocumentCommitChange> },
}

#[derive(Debug, Clone)]
pub struct ConversationDocumentOnLine {
    pub record: crate::types::DocumentRecord,
    /// `loaded.valueVersion`.
    pub version: f64,
    /// `loaded.tracker.value` (JsonObject).
    pub value: crate::types::JsonObject,
}

#[derive(Clone)]
pub struct DocumentWatch {
    slot: Rc<RefCell<Option<Watch>>>,
}

impl DocumentWatch {
    fn with_watch<T>(&self, f: impl FnOnce(&Watch) -> T) -> T {
        let slot = self.slot.borrow();
        let watch = slot.as_ref().expect("watch alive until session drop");
        f(watch)
    }

    /// `watch.value`.
    pub fn value(&self) -> Value {
        self.with_watch(|watch| watch.value())
    }

    pub fn closed(&self) -> Option<pi_chord::watch::WatchEnd> {
        self.with_watch(|watch| watch.closed())
    }

    /// `start(listener)`.
    pub fn start(
        &self,
        listener: pi_chord::watch::WatchListener,
    ) -> Result<(), pi_chord::errors::ChordFailure> {
        self.with_watch(|watch| watch.start(listener))
    }

    pub fn stop(&self) -> pi_chord::watch::WatchEnd {
        self.with_watch(|watch| watch.stop())
    }

    /// `cancel()`.
    pub fn cancel(&self) {
        self.with_watch(|watch| watch.cancel())
    }

    /// `observeCancellation(signal)`.
    pub fn observe_cancellation(
        &self,
        signal: &pi_chord::context::AbortState,
    ) -> Result<(), pi_chord::errors::ChordFailure> {
        self.with_watch(|watch| watch.observe_cancellation(signal))
    }

    /// Pump watch microtasks (delivery listener).
    pub fn pump(&self) {
        self.with_watch(|watch| watch.pump());
    }
}

/// `HoldTimer` (session.ts:91) — state timer store-holds.
struct HoldTimerState {
    at: f64,
    gen: u64,
    fired: bool,
    timer_index: Option<usize>,
}

/// `#documentSweep` — state sweep eviction.
struct SweepState {
    at: f64,
    gen: u64,
    timer_index: Option<usize>,
}

/// `documentCacheSizes` (session.ts:653-667).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct DocumentCacheSizes {
    pub cached: f64,
    pub idle: f64,
    pub attached: f64,
    pub sweeps: f64,
    pub held: f64,
}

pub struct SessionCore {
    pub(crate) storage_inner: Box<dyn Storage>,
    storage_closing: bool,
    failure: Option<ThrownValue>,
    documents: HashMap<String, LoadedDocument>,
    idle_documents: Vec<(String, f64)>,
    /// `#attachedDocuments`.
    attached_documents: HashMap<IdKey, f64>,
    /// `#holds`.
    pub(crate) holds: HashMap<IdKey, HeldDocument>,
    hold_timer: Option<HoldTimerState>,
    /// `#readOnly`.
    pub(crate) read_only: bool,
    pub(crate) now: Rc<dyn Fn() -> f64>,
    /// `#documentRetentionMs`.
    document_retention_ms: Rc<dyn Fn() -> f64>,
    /// `#persistWithinMs`.
    persist_within_ms: Rc<dyn Fn() -> f64>,
    document_sweep: Option<SweepState>,
    sweep_jobs: f64,
    document_timers_unavailable: bool,
    timers: Timers,
    jobs: VecDeque<Job>,
    closing: bool,
    closed: Option<SessionEnd>,
    closing_result: Option<Result<(), ThrownValue>>,
    commit_listeners: Vec<(usize, Rc<dyn Fn(&CommitPublication, &SessionContext)>)>,
    internal_listeners: Vec<(usize, Rc<dyn Fn(&ObservedCommit, &SessionContext)>)>,
    close_listeners: Vec<(usize, Rc<dyn Fn(Option<ThrownValue>)>)>,
    next_listener: usize,
    next_sweep_gen: u64,
    next_hold_gen: u64,
    conversation_created:
        Option<Rc<dyn Fn(&mut crate::session::transaction::Transaction, &crate::types::ConversationRecord) -> Result<(), ThrownValue>>>,
    before_close: Option<Rc<dyn Fn() -> Result<(), ThrownValue>>>,
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message: message.into() })
}

fn session_failed() -> ThrownValue {
    let error = SessionFailed;
    ThrownValue::Error(JsError {
        name: error.name().to_string(),
        message: error.message().to_string(),
    })
}

fn storage_thrown(error: StorageCallError) -> ThrownValue {
    match error {
        StorageCallError::Request(request) => ThrownValue::Error(JsError {
            name: request.name().to_string(),
            message: request.message,
        }),
        StorageCallError::Error(message) => plain_error(message),
    }
}

fn address_id_of_record(record: &DocumentRecord) -> String {
    crate::documents::address_id(&DocumentAddress {
        kind: record.kind.clone(),
        scope: record.scope.clone(),
        key: record.key.clone(),
    })
}

fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.is_finite() && value.abs() <= 9_007_199_254_740_991.0
}

fn status_json(status: crate::types::SubmissionStatus) -> &'static str {
    match status {
        crate::types::SubmissionStatus::Queued => "queued",
        crate::types::SubmissionStatus::Placed => "placed",
        crate::types::SubmissionStatus::Done => "done",
        crate::types::SubmissionStatus::Unanswered => "unanswered",
    }
}

fn write_answer(value: &crate::types::SubmissionRecord) -> Value {
    match &value.payload {
        crate::types::SubmissionPayload::Input(crate::types::SubmissionInput::Done { answer, .. }) => {
            number_value(*answer)
        }
        _ => Value::Null,
    }
}

fn ops_from_wire(ops: &[Value]) -> Vec<pi_chord::delta::Op> {
    ops.iter()
        .map(|op| pi_chord::delta::assert_valid_op(op).expect("published ops come from typed Op"))
        .collect()
}

impl SessionCore {
    fn clock(&self) -> f64 {
        (self.now)()
    }

    /// `#assertHealthy` (session.ts:1096-1098).
    pub(crate) fn assert_healthy(&self) -> Result<(), ThrownValue> {
        if self.failure.is_some() {
            return Err(session_failed());
        }
        Ok(())
    }

    /// `assertUsable` (session.ts:1091-1094).
    pub(crate) fn assert_usable(&self) -> Result<(), ThrownValue> {
        self.assert_healthy()?;
        if self.closing {
            return Err(plain_error("Session is closed"));
        }
        Ok(())
    }

    pub(crate) fn fail(&mut self, error: ThrownValue) -> Option<ThrownValue> {
        if self.failure.is_some() {
            return None;
        }
        self.failure = Some(error);
        let notify = if !self.closing {
            self.closing = true;
            self.failure.clone()
        } else {
            None
        };
        self.jobs.push_back(Job::CloseStore);
        notify
    }

    fn disarm_close_timers(&mut self) {
        if let Some(sweep) = &self.document_sweep {
            if let Some(index) = sweep.timer_index {
                self.timers.disarm(index);
            }
        }
        self.document_sweep = None;
        if let Some(timer) = &self.hold_timer {
            if let Some(index) = timer.timer_index {
                self.timers.disarm(index);
            }
        }
        self.hold_timer = None;
    }

    fn take_close_listeners(&mut self) -> Vec<(usize, Rc<dyn Fn(Option<ThrownValue>)>)> {
        std::mem::take(&mut self.close_listeners)
    }

    // ── Guarded storage calls ───────────────────────────────────────────

    pub(crate) fn guarded_call<T>(
        &mut self,
        read: Option<bool>,
        run: impl FnOnce(&mut dyn Storage, &Ctx) -> Result<T, StorageCallError>,
        context: &Ctx,
    ) -> Result<T, ThrownValue> {
        self.assert_healthy()?;
        if self.storage_closing {
            return Err(plain_error("Session is closed"));
        }
        match run(self.storage_inner.as_mut(), context) {
            Ok(value) => {
                self.assert_healthy()?;
                Ok(value)
            }
            Err(error) => {
                self.assert_healthy()?;
                let exempt = read.is_some()
                    && (matches!(error, StorageCallError::Request(_)) || read == Some(true));
                let thrown = storage_thrown(error);
                if !exempt {
                    self.fail(thrown.clone());
                }
                Err(thrown)
            }
        }
    }

    pub(crate) fn storage_commit(&mut self, writes: &[StorageWrite], context: &Ctx) -> Result<Seq, ThrownValue> {
        self.guarded_call(None, |storage, context| storage.commit(writes, &mut |_| {}, context), context)
    }

    pub(crate) fn storage_mint_id(&mut self, context: &Ctx) -> Result<Id, ThrownValue> {
        self.guarded_call(None, |storage, context| storage.mint_id(context), context)
    }

    pub(crate) fn storage_conversation(
        &mut self,
        id: ConversationId,
        context: &Ctx,
    ) -> Result<Option<ConversationRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.conversation(id, context), context)
    }

    pub(crate) fn storage_entry(
        &mut self,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.entry(id, context), context)
    }

    pub(crate) fn storage_task(
        &mut self,
        id: TaskId,
        context: &Ctx,
    ) -> Result<Option<TaskRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.task(id, context), context)
    }

    pub(crate) fn storage_submission(
        &mut self,
        id: SubmissionId,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.submission(id, context), context)
    }

    pub(crate) fn storage_find_document(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<DocumentRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.find_document(address, at, context), context)
    }

    pub(crate) fn storage_document(
        &mut self,
        id: DocumentId,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<StoredDocument>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| storage.document(id, at, context), context)
    }

    pub(crate) fn storage_find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before: Option<EntryId>,
        context: &Ctx,
    ) -> Result<Option<EntryRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.find_latest_head_marker(conversation_id, at_or_before, context)
        }, context)
    }

    pub(crate) fn storage_submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.submission_by_request(conversation_id, request_id, context)
        }, context)
    }

    pub(crate) fn storage_scan_conversations(
        &mut self,
        query: &ConversationQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<ConversationRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.scan_conversations(query, limit, cursor, context)
        }, context)
    }

    pub(crate) fn storage_scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<EntryRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.scan_entries(query, limit, cursor, context)
        }, context)
    }

    pub(crate) fn storage_scan_tasks(
        &mut self,
        query: &TaskQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<TaskRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.scan_tasks(query, limit, cursor, context)
        }, context)
    }

    pub(crate) fn storage_scan_documents(
        &mut self,
        query: &DocumentQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<DocumentRecord>, ThrownValue> {
        let aborted = context.aborted;
        self.guarded_call(Some(aborted), |storage, context| {
            storage.scan_documents(query, limit, cursor, context)
        }, context)
    }

    fn storage_close(&mut self, context: &Ctx) -> Result<(), ThrownValue> {
        self.storage_closing = true;
        self.storage_inner.close(context).map_err(storage_thrown)
    }

    pub(crate) fn guarded_storage<'a>(&'a mut self, context: &Ctx) -> GuardedStorageCall<'a> {
        GuardedStorageCall { core: self, aborted: context.aborted }
    }

    // ── Cache tracker ───────────────────────────────────────────────────

    /// `#touchDocument` (session.ts:670-684).
    pub(crate) fn touch_document(&mut self, address_id: &str) {
        let Some(cached) = self.documents.get(address_id) else { return };
        let record_id = cached.record_id();
        if self.attached_documents.contains_key(&IdKey::new(record_id)) {
            return;
        }
        let now = self.clock();
        let retention = (self.document_retention_ms)();
        if let Some((_, since)) = self.idle_documents.iter().find(|(id, _)| id == address_id) {
            let since = *since;
            if now - since < 1_000f64.min(retention / 10.0) {
                return;
            }
        }
        self.idle_documents.retain(|(id, _)| id != address_id);
        self.idle_documents.push((address_id.to_string(), now));
        let needs_sweep = match &self.document_sweep {
            Some(sweep) => sweep.at > now + retention,
            None => true,
        };
        if needs_sweep {
            self.schedule_document_sweep();
        }
    }

    /// `#dropDocument` (session.ts:686-689).
    fn drop_document(&mut self, address_id: &str) {
        self.documents.remove(address_id);
        self.idle_documents.retain(|(id, _)| id != address_id);
    }

    /// `#scheduleDocumentSweep` (session.ts:696-730).
    fn schedule_document_sweep(&mut self) {
        if self.closing {
            return;
        }
        let Some((_, oldest_since)) = self.idle_documents.first().cloned() else {
            return;
        };
        let at = oldest_since + (self.document_retention_ms)();
        if let Some(sweep) = &self.document_sweep {
            if sweep.at <= at {
                return;
            }
            if let Some(index) = sweep.timer_index {
                self.timers.disarm(index);
            }
        }
        self.next_sweep_gen += 1;
        let gen = self.next_sweep_gen;
        let run_delay = at - self.clock();
        self.document_sweep = Some(SweepState { at, gen, timer_index: None });
        if run_delay <= 0.0 {
            // queueMicrotask(run).
            self.jobs.push_back(Job::Sweep { gen });
            return;
        }
        if self.document_timers_unavailable {
            self.document_sweep = None;
            return;
        }
        let index = self.timers.background(Job::Sweep { gen }, run_delay);
        let Some(index) = index else {
            self.document_timers_unavailable = true;
            self.document_sweep = None;
            return;
        };
        if let Some(sweep) = self.document_sweep.as_mut() {
            sweep.timer_index = Some(index);
        }
    }

    pub(crate) fn sweep_documents(&mut self) {
        let expired = self.clock() - (self.document_retention_ms)();
        loop {
            let Some((address_id, since)) = self.idle_documents.first().cloned() else {
                break;
            };
            if since > expired {
                break;
            }
            self.drop_document(&address_id);
        }
        self.schedule_document_sweep();
    }

    pub(crate) fn pin_document(&mut self, address_id: &str, record_id: Id) {
        let count = self.attached_documents.get(&IdKey::new(record_id)).copied().unwrap_or(0.0) + 1.0;
        self.attached_documents.insert(IdKey::new(record_id), count);
        self.idle_documents.retain(|(id, _)| id != address_id);
    }

    pub(crate) fn unpin_document(&mut self, address_id: &str, record_id: Id) {
        let count = self.attached_documents.get(&IdKey::new(record_id)).copied().unwrap_or(1.0) - 1.0;
        if count > 0.0 {
            self.attached_documents.insert(IdKey::new(record_id), count);
            return;
        }
        self.attached_documents.remove(&IdKey::new(record_id));
        if self.documents.get(address_id).map(|doc| doc.record_id()) == Some(record_id) {
            self.touch_document(address_id);
        }
    }

    // ── Holds ───────────────────────────────────────────────────────────

    fn arm_hold_timer(&mut self) {
        if self.closing {
            return;
        }
        let mut at = f64::INFINITY;
        for hold in self.holds.values() {
            if hold.deadline < at {
                at = hold.deadline;
            }
        }
        if let Some(armed) = &self.hold_timer {
            if armed.fired || armed.at == at {
                return;
            }
            if let Some(index) = armed.timer_index {
                self.timers.disarm(index);
            }
        }
        self.hold_timer = None;
        if at == f64::INFINITY {
            return;
        }
        self.next_hold_gen += 1;
        let gen = self.next_hold_gen;
        let delay = (at - self.clock()).max(0.0);
        let index = self.timers.foreground(Job::HoldStore { gen }, delay);
        self.hold_timer = Some(HoldTimerState { at, gen, fired: false, timer_index: Some(index) });
    }

    fn release_holds(&mut self, holds: &[HeldDocument]) {
        for hold in holds {
            self.holds.remove(&IdKey::new(hold.loaded.record_id()));
            if hold.pinned {
                self.unpin_document(&hold.loaded.address_id, hold.loaded.record_id());
            }
        }
        self.arm_hold_timer();
    }

    pub(crate) fn store_holds_batch(
        &mut self,
        mut holds: Vec<HeldDocument>,
        session_context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        if holds.is_empty() {
            return Ok(());
        }
        let ctx = session_context.storage_ctx();
        let mut writes: Vec<StorageWrite> = Vec::new();
        let mut changes: Vec<DocumentCommitChange> = Vec::new();
        let mut base_flags: Vec<bool> = Vec::new();
        for hold in holds.iter_mut() {
            let record = hold.loaded.record();
            let value = hold.loaded.tracker().value();
            let version = hold.loaded.value_version();
            let stored = store_held(hold, &[], value.clone(), version);
            let is_base = matches!(stored.content, crate::types::DocumentContent::Base { .. });
            writes.push(StorageWrite::DocumentChange { id: record.id, content: stored.content });
            // Held documents = conversation documents.
            let conversation_id = match &record.scope {
                crate::types::DocumentScope::Conversation { conversation_id } => Some(*conversation_id),
                _ => None,
            };
            changes.push(DocumentCommitChange::Document {
                record,
                conversation_id,
                version: Some(version),
                value: Some(value.as_object().cloned().unwrap_or_default()),
                ops: stored.ops,
            });
            base_flags.push(is_base);
        }
        let seq = self.storage_commit(&writes, &ctx)?;
        // adopt callback: deltas per hold.
        for (index, hold) in holds.iter().enumerate() {
            if base_flags[index] {
                hold.loaded.reset_deltas_since_base();
            } else {
                hold.loaded.advance_deltas_since_base();
            }
        }
        self.release_holds(&holds);
        let publication = CommitPublication {
            seq,
            changes: changes.into_iter().map(CommitChange::Document).collect(),
        };
        let listeners: Vec<_> = self.commit_listeners.iter().map(|(_, l)| l.clone()).collect();
        for listener in listeners {
            listener(&publication, session_context);
        }
        Ok(())
    }

    // ── Host TransactionHost (transaction.ts:121-140) ───────────────────

    /// `host.cached(addressId)`.
    pub(crate) fn host_cached(&mut self, address_id: &str) -> Option<LoadedDocument> {
        let cached = self.documents.get(address_id).cloned();
        if cached.is_some() {
            self.touch_document(address_id);
        }
        cached
    }

    /// `host.load(definition, addressId, address, context)` — `#loadDocument`
    /// (session.ts:1045-1079).
    pub(crate) fn host_load(
        &mut self,
        definition: &dyn AnyDocDefinition,
        address_id: &str,
        address: &DocumentAddress,
        session_context: &SessionContext,
    ) -> Result<Option<LoadedDocument>, ThrownValue> {
        let ctx = session_context.storage_ctx();
        let fresh = self
            .documents
            .get(address_id)
            .map(|cached| cached.value_version() == definition.version())
            .unwrap_or(false);
        if fresh {
            self.touch_document(address_id);
            return Ok(self.documents.get(address_id).cloned());
        }
        if self.documents.contains_key(address_id) {
            let record_id = self.documents.get(address_id).expect("checked").record_id();
            if let Some(hold) = self.holds.remove(&IdKey::new(record_id)) {
                self.store_holds_batch(vec![hold], session_context)?;
            }
            self.drop_document(address_id);
        }
        let record = self.guarded_call(Some(ctx.aborted), |storage, context| {
            storage.find_document(address, DocumentPoint::Current, context)
        }, &ctx)?;
        let Some(record) = record else { return Ok(None) };
        let stored = self.guarded_call(Some(ctx.aborted), |storage, context| {
            storage.document(record.id, DocumentPoint::Current, context)
        }, &ctx)?;
        let Some(stored) = stored else {
            return Err(plain_error(format!(
                "Current document {} ({}) cannot be read",
                js_number_to_string(record.id),
                record.kind
            )));
        };
        let value = materialize_document(definition, &stored)?;
        let loaded = LoadedDocument::new(
            address_id.to_string(),
            stored.record,
            stored.version,
            definition.version(),
            stored.deltas_since_base,
            Rc::new(pi_chord::delta::track(Value::Object(value)).expect("root object is always a container")),
        );
        self.documents.insert(address_id.to_string(), loaded.clone());
        self.touch_document(address_id);
        Ok(Some(loaded))
    }

    /// `host.install(document)`.
    pub(crate) fn host_install(&mut self, document: LoadedDocument) {
        let address_id = document.address_id.clone();
        self.documents.insert(address_id.clone(), document);
        self.touch_document(&address_id);
    }

    /// `host.evict(addressId, recordId)`.
    pub(crate) fn host_evict(&mut self, address_id: &str, record_id: Id) {
        if self.documents.get(address_id).map(|doc| doc.record_id()) == Some(record_id) {
            self.drop_document(address_id);
        }
    }

    // ── Attach watch ────────────────────────────────────────────────────

    fn attach_document(
        &mut self,
        core_rc: &Rc<RefCell<SessionCore>>,
        definition: &dyn AnyDocDefinition,
        loaded: LoadedDocument,
    ) -> DocumentWatch {
        check_record_scope(definition, &loaded.record()).expect("attach requires matching record");
        check_record_version(definition, &loaded.record(), loaded.stored_version())
            .expect("attach requires matching version");
        let record_id = loaded.record_id();
        let address_id = loaded.address_id.clone();
        self.pin_document(&address_id, record_id);
        let value = loaded.tracker().value();

        let observer_slot: Rc<RefCell<Option<Watch>>> = Rc::new(RefCell::new(None));
        let ids_slot: Rc<RefCell<Option<(usize, usize)>>> = Rc::new(RefCell::new(None));
        let pinned: Rc<std::cell::Cell<bool>> = Rc::new(std::cell::Cell::new(true));

        let internal_listener: Rc<dyn Fn(&ObservedCommit, &SessionContext)> = {
            let observer_slot = observer_slot.clone();
            let observed = Rc::new(std::cell::Cell::new(loaded.value_version()));
            let record_id = record_id;
            let core_rc = core_rc.clone();
            let pinned = pinned.clone();
            let address_id = address_id.clone();
            Rc::new(move |publication: &ObservedCommit, context: &SessionContext| {
                let changes: Vec<&DocumentCommitChange> = match publication {
                    ObservedCommit::Stored { changes, .. } => changes
                        .iter()
                        .filter_map(|change| match change {
                            CommitChange::Document(document) => Some(document),
                            _ => None,
                        })
                        .collect(),
                    ObservedCommit::Memory { changes } => changes.iter().collect(),
                };
                for change in changes {
                    let DocumentCommitChange::Document { record, version, value, ops, .. } = change
                    else {
                        continue;
                    };
                    if record.id != record_id {
                        continue;
                    }
                    let Some(value) = value else {
                        if pinned.get() {
                            pinned.set(false);
                            if let Ok(mut core) = core_rc.try_borrow_mut() {
                                core.unpin_document(&address_id, record_id);
                            }
                        }
                        if let Some(observer) = observer_slot.borrow().as_ref() {
                            observer.retire(context.context.clone());
                        }
                        continue;
                    };
                    let (value, ops) = if *version == Some(observed.get()) {
                        (Value::Object(value.clone()), ops_from_wire(ops))
                    } else {
                        observed.set(version.expect("document change always has version"));
                        (Value::Object(value.clone()), vec![pi_chord::delta::Op::Replace(Value::Object(value.clone()))])
                    };
                    if ops.is_empty() {
                        continue;
                    }
                    if let Some(observer) = observer_slot.borrow().as_ref() {
                        observer.advance(value, &ops, context.context.clone());
                    }
                }
            })
        };
        let internal_id = self.next_listener;
        self.next_listener += 1;
        self.internal_listeners.push((internal_id, internal_listener));

        // Listener close: observer.end(failure).
        let close_listener: Rc<dyn Fn(Option<ThrownValue>)> = {
            let observer_slot = observer_slot.clone();
            Rc::new(move |failure: Option<ThrownValue>| {
                if let Some(observer) = observer_slot.borrow().as_ref() {
                    observer.end(failure.as_ref().map(error_message));
                }
            })
        };
        let close_id = self.next_listener;
        self.next_listener += 1;
        self.close_listeners.push((close_id, close_listener));
        *ids_slot.borrow_mut() = Some((internal_id, close_id));

        let detach: pi_chord::watch::Detach = {
            let core_rc = core_rc.clone();
            let ids_slot = ids_slot.clone();
            let pinned = pinned.clone();
            let address_id = address_id.clone();
            Box::new(move || {
                let Some((internal_id, close_id)) = *ids_slot.borrow() else { return };
                if let Ok(mut core) = core_rc.try_borrow_mut() {
                    core.internal_listeners.retain(|(id, _)| *id != internal_id);
                    core.close_listeners.retain(|(id, _)| *id != close_id);
                    if pinned.get() {
                        pinned.set(false);
                        core.unpin_document(&address_id, record_id);
                    }
                }
            })
        };
        let observer = Watch::new(value, Some(detach), None);
        *observer_slot.borrow_mut() = Some(observer);
        DocumentWatch { slot: observer_slot }
    }

    fn run_close_job(&mut self, context: &SessionContext) -> Result<(), ThrownValue> {
        let cleanup_ctx = without_abort_signal(context.context.clone());
        let cleanup = context.storage_ctx();
        let _ = cleanup_ctx;
        let mut unstored: Option<ThrownValue> = None;
        if self.failure.is_none() && !self.holds.is_empty() {
            let holds: Vec<HeldDocument> = self.holds.drain().map(|(_, hold)| hold).collect();
            if let Err(error) = self.store_holds_batch(holds, &SessionContext::background()) {
                unstored = Some(error);
            }
        }
        self.commit_listeners.clear();
        self.internal_listeners.clear();
        self.documents.clear();
        self.idle_documents.clear();
        self.attached_documents.clear();
        self.holds.clear();
        let set_end = |core: &mut SessionCore| {
            core.closed = Some(match &core.failure {
                None => SessionEnd::Closed,
                Some(failure) => SessionEnd::Failed { error: failure.clone() },
            });
        };
        match self.storage_close(&cleanup) {
            Ok(()) => {}
            Err(error) => {
                if self.failure.is_none() {
                    self.failure = Some(error.clone());
                }
                set_end(self);
                self.closing_result = Some(Err(error.clone()));
                return Err(error);
            }
        }
        if let Some(error) = unstored {
            set_end(self);
            self.closing_result = Some(Err(error.clone()));
            return Err(error);
        }
        set_end(self);
        self.closing_result = Some(Ok(()));
        Ok(())
    }
}

pub struct GuardedStorageCall<'a> {
    core: &'a mut SessionCore,
    aborted: bool,
}

impl Storage for GuardedStorageCall<'_> {
    fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        context: &Ctx,
    ) -> Result<Seq, StorageCallError> {
        let seq = self
            .core
            .guarded_call(None, |storage, context| storage.commit(writes, adopt, context), context)
            .map_err(thrown_to_storage)?;
        Ok(seq)
    }

    fn mint_id(&mut self, context: &Ctx) -> Result<Id, StorageCallError> {
        self.core
            .guarded_call(None, |storage, context| storage.mint_id(context), context)
            .map_err(thrown_to_storage)
    }

    fn conversation(
        &mut self,
        id: ConversationId,
        context: &Ctx,
    ) -> Result<Option<ConversationRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| storage.conversation(id, context), context)
            .map_err(thrown_to_storage)
    }

    fn scan_conversations(
        &mut self,
        query: &ConversationQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<ConversationRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.scan_conversations(query, limit, cursor, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn entry(&mut self, id: EntryId, context: &Ctx) -> Result<Option<EntryWithCommitSeq>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| storage.entry(id, context), context)
            .map_err(thrown_to_storage)
    }

    fn entry_scoped(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.entry_scoped(conversation_id, id, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        context: &Ctx,
    ) -> Result<Option<EntryRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.find_latest_head_marker(conversation_id, at_or_before_entry_id, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<EntryRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.scan_entries(query, limit, cursor, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn task(&mut self, id: TaskId, context: &Ctx) -> Result<Option<TaskRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| storage.task(id, context), context)
            .map_err(thrown_to_storage)
    }

    fn scan_tasks(
        &mut self,
        query: &TaskQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<TaskRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.scan_tasks(query, limit, cursor, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn submission(
        &mut self,
        id: SubmissionId,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| storage.submission(id, context), context)
            .map_err(thrown_to_storage)
    }

    fn scan_submissions(
        &mut self,
        query: &SubmissionQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<SubmissionRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.scan_submissions(query, limit, cursor, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.submission_by_request(conversation_id, request_id, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn find_document(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<DocumentRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.find_document(address, at, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn document(
        &mut self,
        id: DocumentId,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<StoredDocument>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| storage.document(id, at, context), context)
            .map_err(thrown_to_storage)
    }

    fn scan_documents(
        &mut self,
        query: &DocumentQuery,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<DocumentRecord>, StorageCallError> {
        self.core
            .guarded_call(Some(self.aborted), |storage, context| {
                storage.scan_documents(query, limit, cursor, context)
            }, context)
            .map_err(thrown_to_storage)
    }

    fn close(&mut self, context: &Ctx) -> Result<(), StorageCallError> {
        self.core
            .guarded_call(None, |storage, context| storage.close(context), context)
            .map_err(thrown_to_storage)
    }
}

fn thrown_to_storage(error: ThrownValue) -> StorageCallError {
    StorageCallError::Error(error_message(&error))
}

#[derive(Clone)]
pub struct SessionImpl {
    core: Rc<RefCell<SessionCore>>,
}

pub struct SessionOptions {
    pub now: Option<Rc<dyn Fn() -> f64>>,
    /// `options.documentRetentionMs`.
    pub document_retention_ms: Option<f64>,
    /// `options.setTimer`.
    pub set_timer: Option<HostTimer>,
    /// `options.persistWithinMs`.
    pub persist_within_ms: Option<f64>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions { now: None, document_retention_ms: None, set_timer: None, persist_within_ms: None }
    }
}

impl SessionImpl {
    pub fn new(
        storage: Box<dyn Storage>,
        now: Rc<dyn Fn() -> f64>,
        document_retention_ms: Option<Rc<dyn Fn() -> Option<f64>>>,
        set_timer: Option<HostTimer>,
        read_only: bool,
        persist_within_ms: Option<Rc<dyn Fn() -> Option<f64>>>,
    ) -> SessionImpl {
        let document_retention_ms: Rc<dyn Fn() -> f64> = match document_retention_ms {
            Some(provider) => Rc::new(move || document_retention(provider())),
            None => Rc::new(|| default_document_retention()),
        };
        let persist_within_ms: Rc<dyn Fn() -> f64> = match persist_within_ms {
            Some(provider) => Rc::new(move || persist_within(provider())),
            None => Rc::new(|| DEFAULT_PERSIST_WITHIN_MS),
        };
        SessionImpl {
            core: Rc::new(RefCell::new(SessionCore {
                storage_inner: storage,
                storage_closing: false,
                failure: None,
                documents: HashMap::new(),
                idle_documents: Vec::new(),
                attached_documents: HashMap::new(),
                holds: HashMap::new(),
                hold_timer: None,
                read_only,
                now,
                document_retention_ms,
                persist_within_ms,
                document_sweep: None,
                sweep_jobs: 0.0,
                document_timers_unavailable: false,
                timers: Timers::new(set_timer.unwrap_or(HostTimer::Native)),
                jobs: VecDeque::new(),
                closing: false,
                closed: None,
                closing_result: None,
                commit_listeners: Vec::new(),
                internal_listeners: Vec::new(),
                close_listeners: Vec::new(),
                next_listener: 0,
                next_sweep_gen: 0,
                next_hold_gen: 0,
                conversation_created: None,
                before_close: None,
            })),
        }
    }

    pub fn set_conversation_created(
        &self,
        hook: Option<
            Rc<dyn Fn(&mut crate::session::transaction::Transaction, &crate::types::ConversationRecord) -> Result<(), ThrownValue>>,
        >,
    ) {
        self.core.borrow_mut().conversation_created = hook;
    }

    pub fn set_before_close(&self, hook: Option<Rc<dyn Fn() -> Result<(), ThrownValue>>>) {
        self.core.borrow_mut().before_close = hook;
    }

    pub(crate) fn assert_usable_impl(&self) -> Result<(), ThrownValue> {
        let core = self.core.borrow();
        core.assert_usable()
    }

    /// `createSession(storage, options)` (session.ts:105-125).
    pub fn create(storage: Box<dyn Storage>, options: SessionOptions) -> SessionImpl {
        let now: Rc<dyn Fn() -> f64> = options.now.unwrap_or_else(|| Rc::new(js_date_now));
        let retention = options.document_retention_ms;
        let within = options.persist_within_ms;
        SessionImpl::new(
            storage,
            now,
            Some(Rc::new(move || retention)),
            options.set_timer,
            false,
            Some(Rc::new(move || within)),
        )
    }

    fn core(&self) -> std::cell::RefMut<'_, SessionCore> {
        self.core.borrow_mut()
    }

    fn run_job(&self, job: Job) {
        match job {
            Job::Sweep { gen } => {
                let mut core = self.core();
                core.sweep_jobs += 1.0;
                if core.document_sweep.as_ref().map(|sweep| sweep.gen) == Some(gen) {
                    core.document_sweep = None;
                }
                if !core.closing {
                    core.sweep_documents();
                }
            }
            Job::HoldStore { gen } => {
                let notify = {
                    let mut core = self.core();
                    if core.hold_timer.as_ref().map(|timer| timer.gen) == Some(gen) {
                        core.hold_timer = None;
                    }
                    if core.closing || core.failure.is_some() {
                        return;
                    }
                    let holds: Vec<HeldDocument> = core.holds.drain().map(|(_, hold)| hold).collect();
                    match core.store_holds_batch(holds, &SessionContext::background()) {
                        Err(error) => core.fail(error),
                        Ok(()) => None,
                    }
                };
                if let Some(failure) = notify {
                    self.notify_close(Some(failure));
                }
            }
            Job::CloseStore => {
                let mut core = self.core();
                let _ = core.run_close_job(&SessionContext::background());
            }
        }
    }

    pub fn pump(&self) {
        loop {
            let job = self.core.borrow_mut().jobs.pop_front();
            let Some(job) = job else { break };
            self.run_job(job);
        }
    }

    pub fn fire_all_timers(&self) -> usize {
        let indexes: Vec<usize> = {
            let core = self.core.borrow();
            core.timers
                .pending
                .iter()
                .enumerate()
                .filter(|(_, timer)| !timer.disarmed)
                .map(|(index, _)| index)
                .collect()
        };
        let count = indexes.len();
        for index in indexes {
            let job = {
                let mut core = self.core();
                let job = core.timers.pending.get(index).map(|timer| timer.job);
                if let Some(timer) = core.timers.pending.get_mut(index) {
                    if !timer.disarmed {
                        timer.disarmed = true;
                    }
                }
                job
            };
            if let Some(job) = job {
                self.run_job(job);
            }
        }
        self.pump();
        count
    }

    pub fn pending_timers(&self) -> Vec<PendingTimer> {
        self.core.borrow().timers.pending_timers()
    }

    pub fn read_on_line<T>(&self, job: impl FnOnce() -> Result<T, ThrownValue>) -> Result<T, ThrownValue> {
        {
            let core = self.core();
            core.assert_usable()?;
        }
        {
            let core = self.core();
            core.assert_healthy()?;
        }
        job()
    }

    pub fn commit<T>(
        &self,
        change: impl FnOnce(&mut Transaction) -> Result<T, ThrownValue>,
        context: &SessionContext,
        options: Option<CommitOptions>,
    ) -> Result<T, ThrownValue> {
        self.commit_with(change, context, TransactionScope::default(), options)
    }

    pub fn commit_with<T>(
        &self,
        change: impl FnOnce(&mut Transaction) -> Result<T, ThrownValue>,
        context: &SessionContext,
        scope: TransactionScope,
        options: Option<CommitOptions>,
    ) -> Result<T, ThrownValue> {
        let within_ms = {
            let core = self.core();
            core.assert_usable()?;
            match options.as_ref().and_then(|options| options.persistence) {
                Some(CommitPersistence::Deferred { within_ms }) => match within_ms {
                    None => Some((core.persist_within_ms)()),
                    Some(ms) if ms >= 0.0 => Some(ms),
                    Some(_) => {
                        return Err(type_error(
                            "CommitPersistence.withinMs must be a number of milliseconds, 0 or more",
                        ))
                    }
                },
                _ => None,
            }
        };
        self.run_commit(change, context, scope, within_ms)
    }

    /// `#runCommit` (session.ts:760-843).
    fn run_commit<T>(
        &self,
        change: impl FnOnce(&mut Transaction) -> Result<T, ThrownValue>,
        context: &SessionContext,
        scope: TransactionScope,
        within_ms: Option<f64>,
    ) -> Result<T, ThrownValue> {
        {
            let core = self.core.borrow();
            core.assert_healthy()?;
        }
        let abort_state = context.abort_state();
        if abort_state.aborted {
            return Err(cancellation_error(&abort_state));
        }
        let mut tx = Transaction::new(self.core.clone(), context.clone(), scope);
        let result = match change(&mut tx) {
            Ok(result) => result,
            Err(error) => {
                tx.settle_failure();
                self.core.borrow_mut().sweep_documents();
                return Err(error);
            }
        };
        if self.core.borrow().assert_healthy().is_err() {
            tx.settle_failure();
            self.core.borrow_mut().sweep_documents();
            return Err(session_failed());
        }
        if let Err(error) = tx.settle_success() {
            self.core.borrow_mut().sweep_documents();
            return Err(error);
        }
        if tx.writes_len() == 0 {
            tx.discard();
            self.core.borrow_mut().sweep_documents();
            return Ok(result);
        }
        if self.core.borrow().read_only {
            tx.discard();
            self.core.borrow_mut().sweep_documents();
            let error = ReadOnlySession { what: "a commit with writes".to_string() };
            return Err(ThrownValue::Error(JsError {
                name: error.name().to_string(),
                message: error.message(),
            }));
        }
        if let Some(within) = within_ms {
            let held = tx.holdable();
            if let Some(held) = held {
                self.hold(&mut tx, held, within, context)?;
                self.core.borrow_mut().sweep_documents();
                return Ok(result);
            }
        }
        let taken = {
            let mut core = self.core();
            tx.take_held(&mut core.holds)
        };
        let writes = tx.take_writes();
        let seq = {
            let mut core = self.core();
            match core.storage_commit(&writes, &context.storage_ctx()) {
                Ok(seq) => seq,
                Err(error) => {
                    let failure = core.failure.clone();
                    drop(core);
                    tx.discard();
                    if let Some(failure) = failure {
                        self.notify_close(Some(failure));
                    }
                    return Err(error);
                }
            }
        };
        let documents = match tx.adopt(seq) {
            Ok(documents) => documents,
            Err(error) => {
                let notify = self.core.borrow_mut().fail(error.clone());
                if let Some(failure) = notify {
                    self.notify_close(Some(failure));
                }
                return Err(error);
            }
        };
        if !taken.is_empty() {
            self.core.borrow_mut().release_holds(&taken);
        }
        for document in &documents.stored {
            if let DocumentCommitChange::Document { record, .. } = document {
                self.core.borrow_mut().touch_document(&address_id_of_record(record));
            }
        }
        self.publish(seq, &writes, &documents, context);
        self.core.borrow_mut().sweep_documents();
        Ok(result)
    }

    fn hold(
        &self,
        tx: &mut Transaction,
        held: Vec<crate::session::transaction::HoldableChange>,
        within_ms: f64,
        context: &SessionContext,
    ) -> Result<(), ThrownValue> {
        let documents = tx.adopt_held()?;
        let deadline = {
            let core = self.core.borrow();
            (core.now)() + within_ms
        };
        {
            let mut core = self.core();
            for change in held {
                let id = change.loaded.record_id();
                if !core.holds.contains_key(&IdKey::new(id)) {
                    core.pin_document(&change.loaded.address_id, id);
                    core.holds.insert(
                        IdKey::new(id),
                        HeldDocument {
                            loaded: change.loaded.clone(),
                            pending: PendingOps::new(),
                            base: false,
                            deadline,
                            pinned: true,
                        },
                    );
                }
                let hold = core.holds.get_mut(&IdKey::new(id)).expect("inserted above");
                hold.pending.push(&change.ops);
                if change.base {
                    hold.base = true;
                }
                if deadline < hold.deadline {
                    hold.deadline = deadline;
                }
            }
            core.arm_hold_timer();
        }
        let publication = ObservedCommit::Memory { changes: documents };
        let listeners: Vec<_> = {
            let core = self.core.borrow();
            core.internal_listeners.iter().map(|(_, l)| l.clone()).collect()
        };
        for listener in listeners {
            listener(&publication, context);
        }
        Ok(())
    }

    fn publish(
        &self,
        seq: Seq,
        writes: &[StorageWrite],
        documents: &crate::session::transaction::AdoptedDocuments,
        context: &SessionContext,
    ) {
        let (observed, observed_publication, stored_publication) = {
            let core = self.core.borrow();
            let has_listeners =
                !core.commit_listeners.is_empty() || !core.internal_listeners.is_empty();
            let mut changes: Vec<CommitChange> = Vec::new();
            for write in writes {
                match write {
                    StorageWrite::Entry { value } => {
                        context.telemetry.add_event(
                            "pi.durable.entry",
                            &serde_json::json!({
                                "entry.id": value.id,
                                "entry.kind": value.kind,
                            }),
                        );
                        if has_listeners {
                            changes.push(CommitChange::Table(
                                crate::types::TableCommitChange::Entry { value: value.clone() },
                            ));
                        }
                    }
                    StorageWrite::Submission { value } => {
                        let status = value.status();
                        if matches!(
                            status,
                            crate::types::SubmissionStatus::Done
                                | crate::types::SubmissionStatus::Unanswered
                        ) {
                            context.telemetry.add_event(
                                "pi.durable.submission",
                                &serde_json::json!({
                                    "submission.id": value.base.id,
                                    "status": status_json(status),
                                    "answer.entry_id": write_answer(value),
                                }),
                            );
                        }
                        if has_listeners {
                            changes.push(CommitChange::Table(
                                crate::types::TableCommitChange::Submission { value: value.clone() },
                            ));
                        }
                    }
                    StorageWrite::Conversation { value } => {
                        if has_listeners {
                            changes.push(CommitChange::Table(
                                crate::types::TableCommitChange::Conversation { value: value.clone() },
                            ));
                        }
                    }
                    StorageWrite::Task { value } => {
                        if has_listeners {
                            changes.push(CommitChange::Table(
                                crate::types::TableCommitChange::Task { value: value.clone() },
                            ));
                        }
                    }
                    _ => {}
                }
            }
            if !has_listeners {
                return;
            }
            let tables = changes.len();
            for document in &documents.observed {
                changes.push(CommitChange::Document(document.clone()));
            }
            let observed = ObservedCommit::Stored { seq, changes: changes.clone() };
            let stored_publication = if documents.stored_is_observed {
                None
            } else {
                let mut stored_changes: Vec<CommitChange> = changes[..tables].to_vec();
                for document in &documents.stored {
                    stored_changes.push(CommitChange::Document(document.clone()));
                }
                Some(CommitPublication { seq, changes: stored_changes })
            };
            let observed_publication = CommitPublication { seq, changes };
            (observed, observed_publication, stored_publication)
        };
        let internal_listeners: Vec<_> = {
            let core = self.core.borrow();
            core.internal_listeners.iter().map(|(_, l)| l.clone()).collect()
        };
        for listener in internal_listeners {
            listener(&observed, context);
        }
        let stored = stored_publication.unwrap_or_else(|| observed_publication.clone());
        let commit_listeners: Vec<_> = {
            let core = self.core.borrow();
            core.commit_listeners.iter().map(|(_, l)| l.clone()).collect()
        };
        for listener in commit_listeners {
            listener(&stored, context);
        }
    }

    pub fn fail(&self, error: ThrownValue) {
        let notify = self.core.borrow_mut().fail(error);
        if let Some(failure) = notify {
            self.notify_close(Some(failure));
        }
    }

    fn notify_close(&self, failure: Option<ThrownValue>) {
        let listeners = {
            let mut core = self.core();
            core.disarm_close_timers();
            core.take_close_listeners()
        };
        for (_, listener) in listeners {
            listener(failure.clone());
        }
    }

    pub fn failure(&self) -> Option<ThrownValue> {
        self.core.borrow().failure.clone()
    }

    /// `close(context)` (session.ts:519-564) — seal admission, settle
    /// admitted commits, close Storage.
    pub fn close(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        let notify: Option<Option<ThrownValue>> = {
            let mut core = self.core();
            if !core.closing {
                core.closing = true;
                Some(core.failure.clone())
            } else {
                None
            }
        };
        let first = notify.is_some();
        if let Some(failure) = notify {
            self.notify_close(failure);
        }
        if first {
            let before_close = self.core.borrow().before_close.clone();
            if let Some(before_close) = before_close {
                before_close()?;
            }
            let mut core = self.core();
            core.run_close_job(&SessionContext::background())?;
        }
        let abort_state = context.abort_state();
        if abort_state.aborted {
            return Err(cancellation_error(&abort_state));
        }
        let result = self.core.borrow().closing_result.clone();
        result.unwrap_or(Ok(()))
    }

    pub fn closed(&self) -> Option<SessionEnd> {
        self.core.borrow().closed.clone()
    }

    pub fn subscribe_commits(
        &self,
        listener: Rc<dyn Fn(&CommitPublication, &SessionContext)>,
    ) -> Result<usize, ThrownValue> {
        let mut core = self.core();
        core.assert_usable()?;
        let id = core.next_listener;
        core.next_listener += 1;
        core.commit_listeners.push((id, listener));
        Ok(id)
    }

    /// `observeCommits` (session.ts:624-628) — listener internal Session.
    pub fn observe_commits(
        &self,
        listener: Rc<dyn Fn(&ObservedCommit, &SessionContext)>,
    ) -> Result<usize, ThrownValue> {
        let mut core = self.core();
        core.assert_usable()?;
        let id = core.next_listener;
        core.next_listener += 1;
        core.internal_listeners.push((id, listener));
        Ok(id)
    }

    pub fn subscribe_close(&self, listener: Rc<dyn Fn(Option<ThrownValue>)>) -> Result<usize, ThrownValue> {
        let mut core = self.core();
        core.assert_usable()?;
        let id = core.next_listener;
        core.next_listener += 1;
        core.close_listeners.push((id, listener));
        Ok(id)
    }

    pub fn unsubscribe(&self, kind: ListenerKind, id: usize) {
        let mut core = self.core();
        match kind {
            ListenerKind::Commits => core.commit_listeners.retain(|(existing, _)| *existing != id),
            ListenerKind::Internal => core.internal_listeners.retain(|(existing, _)| *existing != id),
            ListenerKind::Close => core.close_listeners.retain(|(existing, _)| *existing != id),
        }
    }

    pub fn snapshot(
        &self,
        token: &DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        {
            let core = self.core.borrow();
            core.assert_usable()?;
        }
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), owner, key)?;
        let loaded = self.snapshot_loaded(definition.as_ref(), &resolved.id, &resolved.address, context)?;
        let Some(loaded) = loaded else { return Ok(None) };
        check_record_scope(definition.as_ref(), &loaded.record())?;
        check_record_version(definition.as_ref(), &loaded.record(), loaded.stored_version())?;
        Ok(Some(loaded.tracker().value()))
    }

    pub fn conversation_document_on_line(
        &self,
        token: &DocToken,
        conversation_id: Id,
        context: &SessionContext,
    ) -> Result<Option<ConversationDocumentOnLine>, ThrownValue> {
        {
            let core = self.core.borrow();
            core.assert_usable()?;
        }
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), Some(conversation_id), None)?;
        let loaded = self.snapshot_loaded(definition.as_ref(), &resolved.id, &resolved.address, context)?;
        let Some(loaded) = loaded else { return Ok(None) };
        check_record_scope(definition.as_ref(), &loaded.record())?;
        check_record_version(definition.as_ref(), &loaded.record(), loaded.stored_version())?;
        Ok(Some(ConversationDocumentOnLine {
            record: loaded.record(),
            version: loaded.value_version(),
            value: loaded.tracker().value().as_object().cloned().unwrap_or_default(),
        }))
    }

    pub fn report(&self, _error: &ThrownValue) {}

    fn snapshot_loaded(
        &self,
        definition: &dyn AnyDocDefinition,
        address_id: &str,
        address: &DocumentAddress,
        context: &SessionContext,
    ) -> Result<Option<LoadedDocument>, ThrownValue> {
        let mut core = self.core();
        core.assert_healthy()?;
        let fresh = core
            .documents
            .get(address_id)
            .map(|cached| cached.value_version() == definition.version())
            .unwrap_or(false);
        if fresh {
            core.touch_document(address_id);
            return Ok(core.documents.get(address_id).cloned());
        }
        core.host_load(definition, address_id, address, context)
    }

    pub fn snapshot_as_of(
        &self,
        token: &DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        at: EntryId,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        {
            let core = self.core.borrow();
            core.assert_usable()?;
        }
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), owner, key)?;
        if !matches!(resolved.address.scope, crate::types::DocumentScope::Conversation { .. }) {
            return Err(type_error("Session.snapshotAsOf() requires a conversation document"));
        }
        if !is_safe_integer(at) {
            return Err(type_error("Session.snapshotAsOf() requires an entry ID"));
        }
        let conversation_id = match &resolved.address.scope {
            crate::types::DocumentScope::Conversation { conversation_id } => *conversation_id,
            _ => unreachable!("checked above"),
        };
        let mut core = self.core();
        core.assert_healthy()?;
        let ctx = context.storage_ctx();
        let stored_entry = core.guarded_call(Some(ctx.aborted), |storage, context| {
            storage.entry_scoped(conversation_id, at, context)
        }, &ctx)?;
        let Some(stored_entry) = stored_entry else {
            return Err(plain_error(format!(
                "Entry {} is not visible from conversation {}",
                js_number_to_string(at),
                js_number_to_string(conversation_id)
            )));
        };
        let mut address = resolved.address.clone();
        address.scope = crate::types::DocumentScope::Conversation {
            conversation_id: stored_entry.entry.conversation_id,
        };
        let record = core.guarded_call(Some(ctx.aborted), |storage, context| {
            storage.find_document(&address, DocumentPoint::Seq(stored_entry.commit_seq), context)
        }, &ctx)?;
        let Some(record) = record else { return Ok(None) };
        let stored = core.guarded_call(Some(ctx.aborted), |storage, context| {
            storage.document(record.id, DocumentPoint::Seq(stored_entry.commit_seq), context)
        }, &ctx)?;
        let Some(stored) = stored else {
            return Err(plain_error(format!(
                "Historical document {} ({}) cannot be read",
                js_number_to_string(record.id),
                record.kind
            )));
        };
        materialize_document(definition.as_ref(), &stored).map(|value| Some(Value::Object(value)))
    }

    pub fn watch_doc(
        &self,
        token: &DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        context: &SessionContext,
    ) -> Result<Option<DocumentWatch>, ThrownValue> {
        {
            let core = self.core.borrow();
            core.assert_usable()?;
        }
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), owner, key)?;
        let mut core = self.core();
        core.assert_healthy()?;
        let aborted = context.abort_state();
        if aborted.aborted {
            return Err(cancellation_error(&aborted));
        }
        let loaded = core.host_load(definition.as_ref(), &resolved.id, &resolved.address, context)?;
        let aborted = context.abort_state();
        if aborted.aborted {
            return Err(cancellation_error(&aborted));
        }
        let Some(loaded) = loaded else { return Ok(None) };
        let _ = context;
        Ok(Some(core.attach_document(&self.core, definition.as_ref(), loaded)))
    }

    pub fn unload_documents(&self) -> Result<(), ThrownValue> {
        let mut core = self.core();
        if core.failure.is_none() {
            let holds: Vec<HeldDocument> = core.holds.drain().map(|(_, hold)| hold).collect();
            core.store_holds_batch(holds, &SessionContext::background())?;
        }
        core.documents.clear();
        core.idle_documents.clear();
        Ok(())
    }

    pub fn document_cache_sizes(&self) -> DocumentCacheSizes {
        let core = self.core.borrow();
        DocumentCacheSizes {
            cached: core.documents.len() as f64,
            idle: core.idle_documents.len() as f64,
            attached: core.attached_documents.len() as f64,
            sweeps: core.sweep_jobs,
            held: core.holds.len() as f64,
        }
    }

    pub fn sweep_jobs(&self) -> f64 {
        self.core.borrow().sweep_jobs
    }

    pub fn close_backend_storage(&self) {
        let mut core = self.core();
        let context = SessionContext::background();
        let _ = core.storage_inner.close(&context.storage_ctx());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerKind {
    Commits,
    Internal,
    Close,
}

use std::sync::atomic::{AtomicU64, Ordering};

static DEFAULT_RETENTION_BITS: AtomicU64 = AtomicU64::new(600_000f64.to_bits());

/// `DEFAULT_PERSIST_WITHIN_MS` (session.ts:144).
pub const DEFAULT_PERSIST_WITHIN_MS: f64 = 1_000.0;

pub fn set_default_document_retention(ms: f64) {
    DEFAULT_RETENTION_BITS.store(ms.to_bits(), Ordering::Relaxed);
}

pub fn default_document_retention() -> f64 {
    f64::from_bits(DEFAULT_RETENTION_BITS.load(Ordering::Relaxed))
}

pub fn document_retention(ms: Option<f64>) -> f64 {
    match ms {
        Some(ms) if ms >= 0.0 => ms,
        _ => default_document_retention(),
    }
}

pub fn persist_within(ms: Option<f64>) -> f64 {
    match ms {
        Some(ms) if ms >= 0.0 => ms,
        _ => DEFAULT_PERSIST_WITHIN_MS,
    }
}

/// `Date.now()` default.
pub fn js_date_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

pub type TelemetryLogAlias = Rc<RefCell<Vec<(String, Value)>>>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::{address_id, AnyDocDefinition, DocToken};
    use crate::session::transaction::chord_thrown;
    use crate::types::{
        ConversationOwnership, DocumentHistory, DocumentFork, DocumentScope, EntryDraft,
        TaskOwnership, TaskOptions, TaskState,
    };
    use serde_json::{json, Value};

    struct TestDef {
        kind: String,
        version: f64,
        scope: &'static str,
        history: Option<DocumentHistory>,
        fork: Option<DocumentFork>,
        family: bool,
        migrate_older: bool,
    }

    impl TestDef {
        fn conversation() -> TestDef {
            TestDef {
                kind: "notes".into(),
                version: 1.0,
                scope: "conversation",
                history: Some(DocumentHistory::Latest),
                fork: Some(DocumentFork::Initial),
                family: false,
                migrate_older: false,
            }
        }

        fn token() -> DocToken {
            DocToken { definition: Rc::new(TestDef::conversation()) }
        }
    }

    impl AnyDocDefinition for TestDef {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn version(&self) -> f64 {
            self.version
        }
        fn scope(&self) -> &str {
            self.scope
        }
        fn history(&self) -> Option<DocumentHistory> {
            self.history
        }
        fn fork(&self) -> Option<DocumentFork> {
            self.fork
        }
        fn family(&self) -> bool {
            self.family
        }
        fn initial(&self, seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
            let mut value = serde_json::Map::new();
            value.insert("text".into(), json!(""));
            if let Some(seed) = seed {
                value.insert("seed".into(), seed.clone());
            }
            Ok(value)
        }
        fn has_migrate(&self) -> bool {
            self.migrate_older
        }
        fn migrate(
            &self,
            mut value: crate::types::JsonObject,
            from_version: f64,
        ) -> Result<crate::types::JsonObject, ThrownValue> {
            value.insert("migratedFrom".into(), json!(from_version));
            Ok(value)
        }
        fn checkpoint_when(
            &self,
            _value: &crate::types::JsonObject,
            _ops: &[pi_chord::delta::Op],
            _info: crate::types::CheckpointInfo,
        ) -> bool {
            false
        }
    }

    fn session() -> (SessionImpl, Rc<RefCell<MemoryStorage>>) {
        let boxed: Box<dyn Storage> = Box::new(MemoryStorage::new());
        let storage = Rc::new(RefCell::new(MemoryStorage::new()));
        let session = SessionImpl::create(
            boxed,
            SessionOptions { now: Some(Rc::new(|| 1000.0)), ..SessionOptions::default() },
        );
        (session, storage)
    }

    fn thrown_message(error: &ThrownValue) -> String {
        crate::errors::error_message(error)
    }

    #[test]
    fn address_id_shape_json_stringify() {
        // ["notes","conversation",2,"k1"] / ["settings","session",null,null]
        assert_eq!(
            address_id(&DocumentAddress {
                kind: "notes".into(),
                scope: DocumentScope::Conversation { conversation_id: 2.0 },
                key: Some("k1".into()),
            }),
            r#"["notes","conversation",2,"k1"]"#
        );
        assert_eq!(
            address_id(&DocumentAddress {
                kind: "settings".into(),
                scope: DocumentScope::Session,
                key: None,
            }),
            r#"["settings","session",null,null]"#
        );
    }

    #[test]
    fn resolve_address_validation_owner() {
        let def = TestDef::conversation();
        let error = resolve_address(&def, Some(2.5), None).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Document notes requires a conversation ID"
        );
        let error = resolve_address(&def, None, None).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Document notes requires a conversation ID"
        );
        let resolved = resolve_address(&def, Some(2.0), None).unwrap();
        assert_eq!(resolved.id, r#"["notes","conversation",2,null]"#);
        assert_eq!(resolved.next_argument, 1);
    }

    #[test]
    fn create_conversation_and_append_entry() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let result = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(ConversationOwnership::Ownerless)?;
                    let entry = tx.append_entry(
                        conv.id,
                        EntryDraft {
                            kind: "pi.user".into(),
                            model: None,
                            data: Some(json!({"text": "hello"})),
                            edits: None,
                            head: None,
                        },
                    )?;
                    Ok((conv.id, entry.id, entry.data.clone()))
                },
                &ctx,
                None,
            )
            .unwrap();
        assert_eq!(result.0, 2.0);
        assert_eq!(result.1, 3.0);
        assert_eq!(result.2, Some(json!({"text": "hello"})));
    }

    #[test]
    fn unknown_conversation_message_byte_identical() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let error = session
            .commit(
                |tx| {
                    tx.append_entry(42.0, EntryDraft { kind: "x".into(), model: None, data: None, edits: None, head: None })?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(thrown_message(&error), "Conversation 42 does not exist");
    }

    #[test]
    fn read_after_write_guard() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let error = session
            .commit(
                |tx| {
                    tx.create_conversation(ConversationOwnership::Ownerless)?;
                    tx.entry(999.0)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Tx.entry() cannot read tables after the first table write"
        );
    }

    #[test]
    fn doc_and_snapshot_with_draft_same() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let conv_id = session
            .commit(
                |tx| Ok(tx.create_conversation(ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .unwrap();
        let token = TestDef::token();
        session
            .commit(
                |tx| {
                    let draft = tx.doc(&token, Some(conv_id), None, None)?;
                    draft.set(&[pi_chord::delta::Seg::Key("text".into())], json!("v1")).map_err(chord_thrown)?;
                    let draft2 = tx.doc(&token, Some(conv_id), None, None)?;
                    assert!(Rc::ptr_eq(&draft, &draft2) || draft.set(&[], json!(1)).is_err() == draft2.set(&[], json!(1)).is_err());
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap();
        let value = session.snapshot(&token, Some(conv_id), None, &ctx).unwrap();
        assert_eq!(value, Some(json!({"text": "v1"})));
        let sizes = session.document_cache_sizes();
        assert_eq!(sizes.cached, 1.0);
        assert_eq!(sizes.held, 0.0);
    }

    #[test]
    fn deferred_commit_holds_and_commit_next_stores() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let conv_id = session
            .commit(
                |tx| Ok(tx.create_conversation(ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .unwrap();
        let token = TestDef::token();
        session
            .commit(
                |tx| {
                    tx.doc(&token, Some(conv_id), None, None)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap();
        session
            .commit(
                |tx| {
                    let draft = tx.doc(&token, Some(conv_id), None, None)?;
                    draft.set(&[pi_chord::delta::Seg::Key("text".into())], json!("held1")).map_err(chord_thrown)?;
                    Ok(())
                },
                &ctx,
                Some(CommitOptions {
                    persistence: Some(CommitPersistence::Deferred { within_ms: None }),
                }),
            )
            .unwrap();
        let sizes = session.document_cache_sizes();
        assert_eq!(sizes.held, 1.0);
        assert_eq!(sizes.attached, 1.0);
        session
            .commit(
                |tx| {
                    let draft = tx.doc(&token, Some(conv_id), None, None)?;
                    draft.set(&[pi_chord::delta::Seg::Key("text".into())], json!("touched")).map_err(chord_thrown)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap();
        let sizes = session.document_cache_sizes();
        assert_eq!(sizes.held, 0.0);
        let value = session.snapshot(&token, Some(conv_id), None, &ctx).unwrap();
        assert_eq!(value, Some(json!({"text": "touched"})));
    }

    #[test]
    fn within_ms_invalid_message_type_error() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let error = session
            .commit(|_tx| Ok(()), &ctx, Some(CommitOptions {
                persistence: Some(CommitPersistence::Deferred { within_ms: Some(-5.0) }),
            }))
            .unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "CommitPersistence.withinMs must be a number of milliseconds, 0 or more"
        );
    }

    #[test]
    fn fork_copies_asof_and_current_not_initial() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();

        struct AsOfDef;
        impl AnyDocDefinition for AsOfDef {
            fn kind(&self) -> &str { "journal" }
            fn version(&self) -> f64 { 1.0 }
            fn scope(&self) -> &str { "conversation" }
            fn history(&self) -> Option<DocumentHistory> { Some(DocumentHistory::Rewindable) }
            fn fork(&self) -> Option<DocumentFork> { Some(DocumentFork::AsOf) }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(&self, value: crate::types::JsonObject, _from: f64) -> Result<crate::types::JsonObject, ThrownValue> { Ok(value) }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }
        struct CurDef;
        impl AnyDocDefinition for CurDef {
            fn kind(&self) -> &str { "scratch" }
            fn version(&self) -> f64 { 1.0 }
            fn scope(&self) -> &str { "conversation" }
            fn history(&self) -> Option<DocumentHistory> { Some(DocumentHistory::Latest) }
            fn fork(&self) -> Option<DocumentFork> { Some(DocumentFork::Current) }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(&self, value: crate::types::JsonObject, _from: f64) -> Result<crate::types::JsonObject, ThrownValue> { Ok(value) }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }
        struct InitDef;
        impl AnyDocDefinition for InitDef {
            fn kind(&self) -> &str { "notes" }
            fn version(&self) -> f64 { 1.0 }
            fn scope(&self) -> &str { "conversation" }
            fn history(&self) -> Option<DocumentHistory> { Some(DocumentHistory::Latest) }
            fn fork(&self) -> Option<DocumentFork> { Some(DocumentFork::Initial) }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(&self, value: crate::types::JsonObject, _from: f64) -> Result<crate::types::JsonObject, ThrownValue> { Ok(value) }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }

        let root = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(ConversationOwnership::Ownerless)?;
                    let entry = tx.append_entry(conv.id, EntryDraft { kind: "pi.user".into(), model: None, data: None, edits: None, head: None })?;
                    tx.doc(&DocToken { definition: Rc::new(AsOfDef) }, Some(conv.id), None, None)?;
                    tx.doc(&DocToken { definition: Rc::new(CurDef) }, Some(conv.id), None, None)?;
                    tx.doc(&DocToken { definition: Rc::new(InitDef) }, Some(conv.id), None, None)?;
                    Ok((conv.id, entry.id))
                },
                &ctx,
                None,
            )
            .unwrap();
        let child_id = session
            .commit(
                |tx| {
                    let child = tx.fork_conversation(root.0, root.1, ConversationOwnership::Ownerless)?;
                    Ok(child.id)
                },
                &ctx,
                None,
            )
            .unwrap();
        let mut core = session.core.borrow_mut();
        let ctx_view = ctx.storage_ctx();
        let page = core
            .guarded_storage(&ctx_view)
            .scan_documents(
                &crate::types::DocumentQuery {
                    scope: DocumentScope::Conversation { conversation_id: child_id },
                    at: DocumentPoint::Current,
                    kind: None,
                },
                50.0,
                None,
                &ctx_view,
            )
            .unwrap();
        let mut kinds: Vec<&str> = page.items.iter().map(|record| record.kind.as_str()).collect();
        kinds.sort();
        assert_eq!(kinds, vec!["journal", "scratch"]);
    }

    #[test]
    fn fork_entry_parent_invisible() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let error = session
            .commit(
                |tx| {
                    tx.create_conversation(ConversationOwnership::Ownerless)?;
                    tx.fork_conversation(5.0, 9.0, ConversationOwnership::Ownerless)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(thrown_message(&error), "Unknown conversation: 5");
    }

    #[test]
    fn submissions_lifecycle_place_and_settle() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let result: (f64, f64, f64) = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(ConversationOwnership::Ownerless)?;
                    let entry = tx.append_entry(conv.id, EntryDraft { kind: "pi.user".into(), model: None, data: None, edits: None, head: None })?;
                    let sub = tx.create_submission(conv.id, None, None, crate::types::SubmissionPayload::Input(crate::types::SubmissionInput::Queued))?;
                    tx.place_submission(sub.base.id, entry.id)?;
                    let entry2 = tx.append_entry(conv.id, EntryDraft { kind: "pi.assistant".into(), model: None, data: None, edits: None, head: None })?;
                    let answer = entry2.id;
                    tx.settle_submission(sub.base.id, crate::types::SubmissionSettlement::Done { answer })?;
                    Ok((sub.base.id, entry.id, answer))
                },
                &ctx,
                None,
            )
            .unwrap();
        let stored = {
            let mut core = session.core.borrow_mut();
            let ctx_view = ctx.storage_ctx();
            core.storage_submission(result.0, &ctx_view).unwrap()
        };
        let stored = stored.expect("submission stored");
        assert_eq!(stored.status(), crate::types::SubmissionStatus::Done);
        match &stored.payload {
            crate::types::SubmissionPayload::Input(crate::types::SubmissionInput::Done { entry, answer }) => {
                assert_eq!(*entry, result.1);
                assert_eq!(*answer, result.2);
            }
            other => panic!("invalid status payload: {other:?}"),
        }
    }

    #[test]
    fn set_task_terminal_retires_task_doc() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();

        struct ProgressDef;
        impl AnyDocDefinition for ProgressDef {
            fn kind(&self) -> &str { "progress" }
            fn version(&self) -> f64 { 1.0 }
            fn scope(&self) -> &str { "task" }
            fn history(&self) -> Option<DocumentHistory> { None }
            fn fork(&self) -> Option<DocumentFork> { None }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(&self, value: crate::types::JsonObject, _from: f64) -> Result<crate::types::JsonObject, ThrownValue> { Ok(value) }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }
        let gen = crate::session::transaction::TaskDefinitionRef {
            name: "gen".into(),
            version: 1.0,
            initial: Rc::new(|input: &Value| Ok(json!({"phase": "start", "input": input}))),
            phases: Rc::new(Vec::new()),
        };
        let progress_token = DocToken { definition: Rc::new(ProgressDef) };
        let task_id = session
            .commit(
                |tx| {
                    let conv = tx.create_conversation(ConversationOwnership::Ownerless)?;
                    let id = tx.create_task(
                        &gen,
                        json!({}),
                        crate::session::transaction::TaskCreationOptions {
                            options: TaskOptions {
                                trace: None,
                                links: None,
                                ownership: TaskOwnership::Conversation,
                                conversation_id: Some(conv.id),
                                background: None,
                                abandon_on_restart: None,
                            },
                            submission_ids: None,
                        },
                    )?;
                    let draft = tx.doc(&progress_token, Some(id), None, None)?;
                    draft.set(&[pi_chord::delta::Seg::Key("text".into())], json!("prog")).map_err(chord_thrown)?;
                    Ok(id)
                },
                &ctx,
                None,
            )
            .unwrap();
        session
            .commit(
                |tx| {
                    let task = tx.task(task_id)?.expect("task exists");
                    let mut replaced = task;
                    replaced.state = TaskState::Terminal {
                        outcome: crate::types::TaskOutcome::Completed { result: json!(1) },
                    };
                    tx.set_task(replaced)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap();
        let value = session
            .snapshot(&progress_token, Some(task_id), None, &ctx)
            .unwrap();
        assert_eq!(value, None, "task doc dipensiunkan terminal settlement");
    }

    #[test]
    fn task_owner_missing_message() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let error = session
            .commit(
                |tx| {
                    tx.create_task(
                        &crate::session::transaction::TaskDefinitionRef {
                            name: "gen".into(),
                            version: 1.0,
                            initial: Rc::new(|_| Ok(json!({}))),
                            phases: Rc::new(Vec::new()),
                        },
                        json!({}),
                        crate::session::transaction::TaskCreationOptions {
                            options: TaskOptions {
                                trace: None,
                                links: None,
                                ownership: TaskOwnership::Task { task_id: 999.0 },
                                conversation_id: None,
                                background: None,
                                abandon_on_restart: None,
                            },
                            submission_ids: None,
                        },
                    )?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(thrown_message(&error), "Task owner 999 does not exist");
    }

    #[test]
    fn sweep_retention_zero_evict_and_sweep_jobs_ascending() {
        let storage: Box<dyn Storage> = Box::new(MemoryStorage::new());
        let session = SessionImpl::create(
            storage,
            SessionOptions {
                now: Some(Rc::new(|| 1000.0)),
                document_retention_ms: Some(0.0),
                ..SessionOptions::default()
            },
        );
        let ctx = SessionContext::background();
        session
            .commit(
                |tx| {
                    tx.create_conversation(ConversationOwnership::Ownerless)?;
                    tx.doc(&TestDef::token(), Some(2.0), None, None)?;
                    Ok(())
                },
                &ctx,
                None,
            )
            .unwrap();
        let sizes = session.document_cache_sizes();
        assert_eq!(sizes.cached, 0.0, "commit-end sweep evicts idle");
        let value = session.snapshot(&TestDef::token(), Some(2.0), None, &ctx).unwrap();
        assert_eq!(value, Some(json!({"text": ""})));
        session.pump();
        assert!(session.sweep_jobs() >= 1.0);
    }

    #[test]
    fn close_and_closed() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        session.close(&ctx).unwrap();
        assert!(matches!(session.closed(), Some(SessionEnd::Closed)));
        let error = session
            .commit(|_tx| Ok(()), &ctx, None)
            .unwrap_err();
        assert_eq!(thrown_message(&error), "Session is closed");
        let error = session.snapshot(&TestDef::token(), Some(2.0), None, &ctx).unwrap_err();
        assert_eq!(thrown_message(&error), "Session is closed");
    }

    #[test]
    fn storage_fail_fails_session() {
        let boxed: Box<dyn Storage> = Box::new(MemoryStorage::new());
        let session = SessionImpl::create(
            boxed,
            SessionOptions { now: Some(Rc::new(|| 1000.0)), ..SessionOptions::default() },
        );
        let ctx = SessionContext::background();
        session
            .commit(
                |tx| Ok(tx.create_conversation(ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .unwrap();
        session.close_backend_storage();
        let error = session
            .commit(
                |tx| Ok(tx.create_conversation(ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(thrown_message(&error), "MemoryStorage is closed");
        session.pump();
        match session.closed() {
            Some(SessionEnd::Failed { error }) => {
                assert_eq!(crate::errors::error_message(&error), "MemoryStorage is closed");
            }
            other => panic!("unexpected closed state: {other:?}"),
        }
        let error = session.snapshot(&TestDef::token(), Some(2.0), None, &ctx).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Session failed after a storage error; close and reopen it"
        );
    }

    #[test]
    fn read_only_rejects_commit_with_writes() {
        let boxed: Box<dyn Storage> = Box::new(MemoryStorage::new());
        let session = SessionImpl::new(
            boxed,
            Rc::new(|| 1000.0),
            None,
            None,
            true,
            None,
        );
        let ctx = SessionContext::background();
        let error = session
            .commit(
                |tx| Ok(tx.create_conversation(ConversationOwnership::Ownerless)?.id),
                &ctx,
                None,
            )
            .unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Read-only Harness: a commit with writes refused"
        );
        session.commit(|_tx| Ok(()), &ctx, None).unwrap();
    }

    #[test]
    fn document_retention_and_persist_within_helpers() {
        assert_eq!(document_retention(None), 600_000.0);
        assert_eq!(document_retention(Some(5.0)), 5.0);
        assert_eq!(document_retention(Some(-1.0)), 600_000.0);
        assert_eq!(persist_within(None), 1_000.0);
        assert_eq!(persist_within(Some(7.0)), 7.0);
        assert_eq!(persist_within(Some(-2.0)), 1_000.0);
        set_default_document_retention(1234.0);
        assert_eq!(document_retention(None), 1234.0);
        set_default_document_retention(600_000.0);
    }

    #[test]
    fn check_record_version_newer_and_requires_migration() {
        let def = TestDef::conversation();
        let record = crate::types::DocumentRecord {
            id: 4.0,
            kind: "mig".into(),
            key: None,
            created_at: 1.0,
            retired_at: None,
            scope: DocumentScope::Conversation { conversation_id: 2.0 },
            history: Some(DocumentHistory::Latest),
            fork: Some(DocumentFork::Initial),
        };
        let error = check_record_version(&def, &record, 2.0).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Document 4 (mig) has newer version 2 than 1"
        );
        struct NewerNoMigrateDef;
        impl AnyDocDefinition for NewerNoMigrateDef {
            fn kind(&self) -> &str { "mig" }
            fn version(&self) -> f64 { 3.0 }
            fn scope(&self) -> &str { "conversation" }
            fn history(&self) -> Option<DocumentHistory> { Some(DocumentHistory::Latest) }
            fn fork(&self) -> Option<DocumentFork> { Some(DocumentFork::Initial) }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(&self, value: crate::types::JsonObject, _from: f64) -> Result<crate::types::JsonObject, ThrownValue> { Ok(value) }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }
        struct NewerDef;
        impl AnyDocDefinition for NewerDef {
            fn has_migrate(&self) -> bool { true }
            fn kind(&self) -> &str { "mig" }
            fn version(&self) -> f64 { 3.0 }
            fn scope(&self) -> &str { "conversation" }
            fn history(&self) -> Option<DocumentHistory> { Some(DocumentHistory::Latest) }
            fn fork(&self) -> Option<DocumentFork> { Some(DocumentFork::Initial) }
            fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
                Ok(serde_json::Map::new())
            }
            fn migrate(
                &self,
                mut value: crate::types::JsonObject,
                from_version: f64,
            ) -> Result<crate::types::JsonObject, ThrownValue> {
                value.insert("migratedFrom".into(), json!(from_version));
                Ok(value)
            }
            fn checkpoint_when(&self, _: &crate::types::JsonObject, _: &[pi_chord::delta::Op], _: crate::types::CheckpointInfo) -> bool { false }
        }
        let error = check_record_version(&NewerNoMigrateDef, &record, 1.0).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Document 4 (mig) requires migration from version 1"
        );
        let value = crate::documents::materialize_document_value(
            &NewerDef,
            &record,
            1.0,
            &serde_json::Map::new(),
        )
        .unwrap();
        assert_eq!(value.get("migratedFrom"), Some(&json!(1.0)));
    }

    #[test]
    fn snapshot_as_of_requires_conversation_and_entry_id() {
        let (session, _storage) = session();
        let ctx = SessionContext::background();
        let token = DocToken {
            definition: Rc::new(TestDef {
                kind: "notes".into(),
                version: 1.0,
                scope: "session",
                history: None,
                fork: None,
                family: false,
                migrate_older: false,
            }),
        };
        let error = session.snapshot_as_of(&token, None, None, 1.0, &ctx).unwrap_err();
        assert_eq!(
            thrown_message(&error),
            "Session.snapshotAsOf() requires a conversation document"
        );
        let conv_token = TestDef::token();
        let error = session
            .snapshot_as_of(&conv_token, Some(2.0), None, 1.5, &ctx)
            .unwrap_err();
        assert_eq!(thrown_message(&error), "Session.snapshotAsOf() requires an entry ID");
    }
}
