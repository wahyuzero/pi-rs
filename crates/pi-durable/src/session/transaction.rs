use std::cell::RefCell;
use std::rc::Rc;

use pi_ai::jssemantics::js_number_to_string;
use pi_chord::delta::index::op_to_json;
use pi_chord::delta::{track, Draft, PendingOps, Prepared, Tracker};
use pi_chord::delta::tracker::Change;

type SharedTracker = std::rc::Rc<Tracker>;
type SharedDraft = std::rc::Rc<Draft>;
use pi_telemetry::TelemetryCarrier;
use serde_json::Value;

use crate::documents::{
    check_record_scope, check_record_version, document_create, materialize_document_value,
    resolve_address, AnyDocDefinition, DocToken,
};
use crate::errors::{ReadAfterWrite, ThrownValue};
use crate::session::forks::prepare_fork_document_copies;
use crate::session::{SessionContext, SessionCore};
use crate::types::{
    ConversationId, ConversationOwnership, ConversationParent, ConversationRecord, Cursor,
    DocumentAddress, DocumentCommitChange, DocumentContent, DocumentCopySource, DocumentHistory,
    DocumentFork, DocumentPoint, DocumentQuery, DocumentRecord, DocumentScope, EntryDraft,
    EntryDraftHead, EntryId, EntryQuery, EntryRecord, Id, JsonObject, Page, ROOT_CONVERSATION_ID,
    Seq, SubmissionId, SubmissionRecord, SubmissionSettlement, SubmissionStatus, TaskId,
    TaskOptions, TaskQuery, TaskRecord, TaskState, TaskStatus, StorageWrite,
};

type AnyTaskRecord = TaskRecord;

#[derive(Debug, Clone)]
pub enum SubmissionChange {
    /// `SubmissionSettlement`.
    Settlement(SubmissionSettlement),
    /// `{ status: "placed", entry }`.
    Placed { entry: EntryId },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransactionScope {
    /// Conversation default `tx.createTask()`.
    pub conversation_id: Option<ConversationId>,
    pub task_id: Option<TaskId>,
}

#[derive(Debug, Clone)]
pub struct TaskCreationOptions {
    pub options: TaskOptions,
    pub submission_ids: Option<Vec<SubmissionId>>,
}

#[derive(Clone)]
pub struct TaskDefinitionRef {
    /// `definition.name` — kind persist.
    pub name: String,
    /// `definition.version`.
    pub version: f64,
    pub initial: Rc<dyn Fn(&Value) -> Result<Value, ThrownValue>>,
    pub phases: Rc<Vec<(String, Vec<Value>)>>,
}

#[derive(Clone)]
pub struct LoadedDocument {
    pub address_id: String,
    inner: Rc<RefCell<LoadedState>>,
}

struct LoadedState {
    record: DocumentRecord,
    stored_version: f64,
    value_version: f64,
    deltas_since_base: f64,
    tracker: SharedTracker,
}

impl LoadedDocument {
    pub fn new(
        address_id: String,
        record: DocumentRecord,
        stored_version: f64,
        value_version: f64,
        deltas_since_base: f64,
        tracker: SharedTracker,
    ) -> LoadedDocument {
        LoadedDocument {
            address_id,
            inner: Rc::new(RefCell::new(LoadedState {
                record,
                stored_version,
                value_version,
                deltas_since_base,
                tracker,
            })),
        }
    }

    /// `record`.
    pub fn record(&self) -> DocumentRecord {
        self.inner.borrow().record.clone()
    }

    /// `storedVersion`.
    pub fn stored_version(&self) -> f64 {
        self.inner.borrow().stored_version
    }

    /// `valueVersion`.
    pub fn value_version(&self) -> f64 {
        self.inner.borrow().value_version
    }

    /// `deltasSinceBase`.
    pub fn deltas_since_base(&self) -> f64 {
        self.inner.borrow().deltas_since_base
    }

    pub fn tracker(&self) -> SharedTracker {
        self.inner.borrow().tracker.clone()
    }

    pub fn record_id(&self) -> Id {
        self.inner.borrow().record.id
    }

    pub fn set_stored_version(&self, version: f64) {
        self.inner.borrow_mut().stored_version = version;
    }

    pub fn reset_deltas_since_base(&self) {
        self.inner.borrow_mut().deltas_since_base = 0.0;
    }

    pub fn advance_deltas_since_base(&self) {
        self.inner.borrow_mut().deltas_since_base += 1.0;
    }
}

pub struct HeldDocument {
    pub loaded: LoadedDocument,
    pub pending: PendingOps,
    pub base: bool,
    pub pinned: bool,
    pub deadline: f64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct IdKey(f64);

impl IdKey {
    pub(crate) fn new(value: Id) -> IdKey {
        IdKey(if value == 0.0 { 0.0 } else { value })
    }
}

impl PartialEq for IdKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for IdKey {}
impl std::hash::Hash for IdKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

/// `AdoptedDocuments` (transaction.ts:113-118).
#[derive(Debug, Clone)]
pub struct AdoptedDocuments {
    pub observed: Vec<DocumentCommitChange>,
    pub stored: Vec<DocumentCommitChange>,
    pub stored_is_observed: bool,
}

#[derive(Clone)]
pub struct HoldableChange {
    pub loaded: LoadedDocument,
    pub ops: Vec<pi_chord::delta::Op>,
    pub base: bool,
}

enum DocumentTarget {
    Loaded { document: LoadedDocument },
    Created { record: DocumentRecord, version: f64, tracker: SharedTracker },
    ForkCopy { record: DocumentRecord, source: DocumentCopySource },
    /// Pensiunan metadata-only.
    RetireOnly { record: DocumentRecord },
}

struct DocumentEntry {
    address_id: String,
    address: DocumentAddress,
    definition: Option<Rc<dyn AnyDocDefinition>>,
    draft: Option<SharedDraft>,
    target: Option<DocumentTarget>,
    change: Option<Change>,
    prepared: Option<Prepared>,
    retire_on_commit: bool,
}

enum PlanContent {
    /// `document.create`.
    Create { record: DocumentRecord, content: DocumentContent },
    /// `document.copy`.
    Copy { record: DocumentRecord, source: DocumentCopySource },
    /// `document.change`.
    Change { id: Id, content: DocumentContent },
}

impl PlanContent {
    fn to_write(&self) -> StorageWrite {
        match self {
            PlanContent::Create { record, content } => {
                StorageWrite::DocumentCreate { record: record.clone(), content: content.clone() }
            }
            PlanContent::Copy { record, source } => {
                StorageWrite::DocumentCopy { record: record.clone(), source: *source }
            }
            PlanContent::Change { id, content } => {
                StorageWrite::DocumentChange { id: *id, content: content.clone() }
            }
        }
    }

    fn is_change(&self) -> bool {
        matches!(self, PlanContent::Change { .. })
    }

    fn change_content(&self) -> Option<&DocumentContent> {
        match self {
            PlanContent::Change { content, .. } => Some(content),
            _ => None,
        }
    }
}

struct PlanChange {
    tracker: SharedTracker,
    prepared: Option<Prepared>,
    version: f64,
    loaded: Option<LoadedDocument>,
    definition: Option<Rc<dyn AnyDocDefinition>>,
}

struct PlanHeld {
    ops: Vec<Value>,
    observed: bool,
}

struct DocumentPlan {
    address_id: String,
    record: DocumentRecord,
    record_is_create: bool,
    retire: bool,
    content: Option<PlanContent>,
    change: Option<PlanChange>,
    conversation_id: Option<ConversationId>,
    held: Option<PlanHeld>,
}

struct TransactionTask {
    committed_read: Option<Result<Option<AnyTaskRecord>, ThrownValue>>,
    /// Write create/replace.
    write: Option<TaskWrite>,
    publication_conversation_id: Option<ConversationId>,
}

struct TaskWrite {
    kind: TaskWriteKind,
    record: AnyTaskRecord,
}

enum TaskWriteKind {
    Create,
    Replace,
}

pub struct Transaction {
    core: Rc<RefCell<SessionCore>>,
    context: SessionContext,
    scope: TransactionScope,
    sealed: bool,
    has_table_write: bool,
    writes: Vec<StorageWrite>,
    created_conversation_ids: Vec<Id>,
    fork_source_conversation_ids: Vec<Id>,
    fork_source_document_ids: Vec<Id>,
    tasks_by_id: Vec<(TaskId, TransactionTask)>,
    submissions: Vec<(SubmissionId, SubmissionRecord)>,
    submission_changes: Vec<(SubmissionId, SubmissionChange)>,
    plans: Vec<DocumentPlan>,
    documents: Vec<DocumentEntry>,
    latest_document_by_address: std::collections::HashMap<String, usize>,
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "Error".to_string(),
        message: message.into(),
    })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "TypeError".to_string(),
        message: message.into(),
    })
}

fn read_after_write(method: &str) -> ThrownValue {
    let error = ReadAfterWrite { method: method.to_string() };
    ThrownValue::Error(crate::errors::JsError {
        name: error.name().to_string(),
        message: error.message(),
    })
}

pub(crate) fn chord_thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError {
        name: "Error".to_string(),
        message: failure.message(),
    })
}

fn prepared_value_object(prepared: &Prepared) -> JsonObject {
    prepared.value.as_object().cloned().unwrap_or_default()
}

fn ops_to_json(ops: &[pi_chord::delta::Op]) -> Vec<Value> {
    ops.iter().map(op_to_json).collect()
}

fn task_state_is_terminal(record: &TaskRecord) -> bool {
    record.state.is_terminal()
}

fn task_state_status(state: &TaskState) -> TaskStatus {
    crate::storage::memory::task_state_status(state)
}

fn address_id_of_record(record: &DocumentRecord) -> String {
    crate::documents::address_id(&DocumentAddress {
        kind: record.kind.clone(),
        scope: record.scope.clone(),
        key: record.key.clone(),
    })
}

fn address_of_record(record: &DocumentRecord) -> DocumentAddress {
    DocumentAddress {
        kind: record.kind.clone(),
        scope: record.scope.clone(),
        key: record.key.clone(),
    }
}

fn write_change_id(write: &StorageWrite) -> Option<Id> {
    match write {
        StorageWrite::DocumentChange { id, .. } => Some(*id),
        _ => None,
    }
}

/// `#insertBeforeRetirement` (transaction.ts:835-841).
fn insert_before_retirement(writes: &mut Vec<StorageWrite>, write: StorageWrite, id: Id) {
    let at = writes.iter().position(|candidate| {
        matches!(candidate, StorageWrite::DocumentRetire { id: retire_id } if *retire_id == id)
    });
    match at {
        None => writes.push(write),
        Some(at) => writes.insert(at, write),
    }
}

impl Transaction {
    /// `new Transaction(host, context, scope)` (scope default {}).
    pub fn new(
        core: Rc<RefCell<SessionCore>>,
        context: SessionContext,
        scope: TransactionScope,
    ) -> Transaction {
        Transaction {
            core,
            context,
            scope,
            sealed: false,
            has_table_write: false,
            writes: Vec::new(),
            created_conversation_ids: Vec::new(),
            fork_source_conversation_ids: Vec::new(),
            fork_source_document_ids: Vec::new(),
            tasks_by_id: Vec::new(),
            submissions: Vec::new(),
            submission_changes: Vec::new(),
            plans: Vec::new(),
            documents: Vec::new(),
            latest_document_by_address: std::collections::HashMap::new(),
        }
    }

    // ─── Guard internal ─────────────────────────────────────────────────

    /// `#assertOpen` (transaction.ts:1037-1039).
    fn assert_open(&self) -> Result<(), ThrownValue> {
        if self.sealed {
            return Err(plain_error("Transaction has settled"));
        }
        Ok(())
    }

    /// `#assertTaskDocumentsOpen` (transaction.ts:1041-1046).
    fn assert_task_documents_open(&self, address: &DocumentAddress) -> Result<(), ThrownValue> {
        if let DocumentScope::Task { task_id } = &address.scope {
            if let Some((_, task)) = self.tasks_by_id.iter().find(|(id, _)| id == task_id) {
                if let Some(write) = &task.write {
                    if task_state_is_terminal(&write.record) {
                        return Err(plain_error(format!(
                            "Task {} is terminal",
                            js_number_to_string(*task_id)
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn read_guard(&self, method: &str) -> Result<(), ThrownValue> {
        self.assert_open()?;
        if self.has_table_write {
            return Err(read_after_write(method));
        }
        Ok(())
    }

    fn write_guard(&mut self) -> Result<(), ThrownValue> {
        self.assert_open()?;
        self.has_table_write = true;
        Ok(())
    }

    fn require_conversation(&mut self, id: ConversationId) -> Result<(), ThrownValue> {
        if self.created_conversation_ids.contains(&id) {
            return Ok(());
        }
        let found = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_conversation(id, &ctx)
        };
        match found? {
            Some(_) => Ok(()),
            None => Err(plain_error(format!(
                "Conversation {} does not exist",
                js_number_to_string(id)
            ))),
        }
    }

    /// `#taskEntry` (transaction.ts:1102-1109).
    fn task_entry(&mut self, id: TaskId) -> &mut TransactionTask {
        if let Some(position) = self.tasks_by_id.iter().position(|(existing, _)| *existing == id) {
            return &mut self.tasks_by_id[position].1;
        }
        self.tasks_by_id.push((id, TransactionTask {
            committed_read: None,
            write: None,
            publication_conversation_id: None,
        }));
        let last = self.tasks_by_id.len() - 1;
        &mut self.tasks_by_id[last].1
    }

    fn current_task(&mut self, id: TaskId) -> Result<Option<AnyTaskRecord>, ThrownValue> {
        if let Some((_, task)) = self.tasks_by_id.iter().find(|(existing, _)| *existing == id) {
            if let Some(write) = &task.write {
                return Ok(Some(write.record.clone()));
            }
        }
        self.committed_task(id)
    }

    /// `#committedTask` (transaction.ts:1116-1120) — memoized.
    fn committed_task(&mut self, id: TaskId) -> Result<Option<AnyTaskRecord>, ThrownValue> {
        let has_memo = self
            .tasks_by_id
            .iter()
            .find(|(existing, _)| *existing == id)
            .map(|(_, task)| task.committed_read.is_some())
            .unwrap_or(false);
        if !has_memo {
            let ctx = self.context.storage_ctx();
            let read = {
                let mut core = self.core.borrow_mut();
                core.storage_task(id, &ctx)
            };
            self.task_entry(id).committed_read = Some(read);
        }
        self.tasks_by_id
            .iter()
            .find(|(existing, _)| *existing == id)
            .and_then(|(_, task)| task.committed_read.as_ref())
            .expect("memo set above")
            .clone()
    }

    /// `#stampTimes` (transaction.ts:1089-1100) — startedAt/endedAt.
    fn stamp_times(&self, mut value: AnyTaskRecord, candidate: Option<&AnyTaskRecord>) -> AnyTaskRecord {
        let status_is_running = value.state.is_running();
        let status_is_terminal = value.state.is_terminal();
        let now = |stamps: bool| if stamps { Some((self.core.borrow().now)()) } else { None };
        let started_at = candidate
            .and_then(|candidate| candidate.base.started_at)
            .or(value.base.started_at)
            .or_else(|| now(status_is_running));
        let ended_at = candidate
            .and_then(|candidate| candidate.base.ended_at)
            .or(value.base.ended_at)
            .or_else(|| now(status_is_terminal));
        if started_at == value.base.started_at && ended_at == value.base.ended_at {
            return value;
        }
        value.base.started_at = started_at;
        value.base.ended_at = ended_at;
        value
    }

    // ─── Table reads (transaction.ts:259-308) ───────────────────────────

    /// `conversation(id)`.
    pub fn conversation(&mut self, id: ConversationId) -> Result<Option<ConversationRecord>, ThrownValue> {
        self.read_guard("conversation")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_conversation(id, &ctx)
    }

    pub fn entry(&mut self, id: EntryId) -> Result<Option<EntryRecord>, ThrownValue> {
        self.read_guard("entry")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        Ok(core.storage_entry(id, &ctx)?.map(|found| found.entry))
    }

    pub fn entry_typed(
        &mut self,
        kind: &str,
        id: EntryId,
    ) -> Result<Option<EntryRecord>, ThrownValue> {
        self.read_guard("entry")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        let found = core.storage_entry(id, &ctx)?;
        Ok(match found {
            Some(found) if found.entry.kind == kind => Some(found.entry),
            _ => None,
        })
    }

    /// `task(id)`.
    pub fn task(&mut self, id: TaskId) -> Result<Option<AnyTaskRecord>, ThrownValue> {
        self.read_guard("task")?;
        self.committed_task(id)
    }

    /// `scanConversations(query, limit, cursor?)`.
    pub fn scan_conversations(
        &mut self,
        query: &crate::types::ConversationQuery,
        limit: f64,
        cursor: Option<&Cursor>,
    ) -> Result<Page<ConversationRecord>, ThrownValue> {
        self.read_guard("scanConversations")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_scan_conversations(query, limit, cursor, &ctx)
    }

    /// `scanEntries(query, limit, cursor?)`.
    pub fn scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&Cursor>,
    ) -> Result<Page<EntryRecord>, ThrownValue> {
        self.read_guard("scanEntries")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_scan_entries(query, limit, cursor, &ctx)
    }

    /// `latestHeadMarker(conversationId)`.
    pub fn latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<Option<EntryRecord>, ThrownValue> {
        self.read_guard("latestHeadMarker")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_find_latest_head_marker(conversation_id, None, &ctx)
    }

    /// `scanTasks(query, limit, cursor?)`.
    pub fn scan_tasks(
        &mut self,
        query: &TaskQuery,
        limit: f64,
        cursor: Option<&Cursor>,
    ) -> Result<Page<AnyTaskRecord>, ThrownValue> {
        self.read_guard("scanTasks")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_scan_tasks(query, limit, cursor, &ctx)
    }

    pub fn submission(&mut self, id: SubmissionId) -> Result<Option<SubmissionRecord>, ThrownValue> {
        self.read_guard("submission")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_submission(id, &ctx)
    }

    /// `submissionByRequest(conversationId, requestId)`.
    pub fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
    ) -> Result<Option<SubmissionRecord>, ThrownValue> {
        self.read_guard("submissionByRequest")?;
        let ctx = self.context.storage_ctx();
        let mut core = self.core.borrow_mut();
        core.storage_submission_by_request(conversation_id, request_id, &ctx)
    }

    // ─── Table writes (transaction.ts:312-531) ──────────────────────────

    /// `createConversation(options)` (transaction.ts:312-314).
    pub fn create_conversation(
        &mut self,
        ownership: ConversationOwnership,
    ) -> Result<ConversationRecord, ThrownValue> {
        self.write_guard()?;
        self.stage_conversation(None, ownership, None)
    }

    /// `createRootConversation()` (transaction.ts:317-319) — bootstrap root.
    pub fn create_root_conversation(&mut self) -> Result<ConversationRecord, ThrownValue> {
        self.write_guard()?;
        self.stage_conversation(None, ConversationOwnership::Ownerless, Some(ROOT_CONVERSATION_ID))
    }

    /// `forkConversation(parentConversationId, at, options)`.
    pub fn fork_conversation(
        &mut self,
        parent_conversation_id: ConversationId,
        at: EntryId,
        ownership: ConversationOwnership,
    ) -> Result<ConversationRecord, ThrownValue> {
        self.write_guard()?;
        self.stage_conversation(
            Some(ConversationParent { conversation_id: parent_conversation_id, at }),
            ownership,
            None,
        )
    }

    /// `#stageConversation` (transaction.ts:331-373).
    fn stage_conversation(
        &mut self,
        parent: Option<ConversationParent>,
        ownership: ConversationOwnership,
        reserved_id: Option<ConversationId>,
    ) -> Result<ConversationRecord, ThrownValue> {
        let owner_task_id = match &ownership {
            ConversationOwnership::Task { task_id } => Some(*task_id),
            ConversationOwnership::Ownerless => None,
        };
        let id = match reserved_id {
            Some(reserved) => reserved,
            None => {
                let ctx = self.context.storage_ctx();
                let mut core = self.core.borrow_mut();
                core.storage_mint_id(&ctx)?
            }
        };
        self.assert_open()?;
        let mut owner: Option<crate::types::ConversationOwner> = None;
        if let Some(owner_task_id) = owner_task_id {
            let task = self.current_task(owner_task_id)?;
            self.assert_open()?;
            let Some(task) = task else {
                return Err(plain_error(format!(
                    "Conversation owner task {} does not exist",
                    js_number_to_string(owner_task_id)
                )));
            };
            owner = Some(crate::types::ConversationOwner {
                conversation_id: task.base.conversation_id,
                task_id: owner_task_id,
            });
        }
        let record = ConversationRecord { id, parent, owner };
        let copies = match &record.parent {
            None => Vec::new(),
            Some(parent) => {
                let ctx = self.context.storage_ctx();
                let mut core = self.core.borrow_mut();
                let mut guarded = core.guarded_storage(&ctx);
                prepare_fork_document_copies(&mut guarded, parent.conversation_id, parent.at, id, &ctx)?
            }
        };
        self.assert_open()?;
        for copy in copies {
            self.fork_source_document_ids.push(copy.source.id);
            let entry = DocumentEntry {
                address_id: address_id_of_record(&copy.record),
                address: address_of_record(&copy.record),
                definition: None,
                draft: None,
                target: Some(DocumentTarget::ForkCopy {
                    record: copy.record,
                    source: copy.source,
                }),
                change: None,
                prepared: None,
                retire_on_commit: false,
            };
            self.latest_document_by_address
                .insert(entry.address_id.clone(), self.documents.len());
            self.documents.push(entry);
        }
        if let Some(parent) = &record.parent {
            self.fork_source_conversation_ids.push(parent.conversation_id);
        }
        self.created_conversation_ids.push(id);
        self.writes.push(StorageWrite::Conversation { value: record.clone() });
        let hook = self.core.borrow().conversation_created.clone();
        if let Some(hook) = hook {
            hook(self, &record)?;
        }
        self.assert_open()?;
        Ok(record)
    }

    /// `appendEntry(conversationId, value)` (transaction.ts:375-411).
    pub fn append_entry(
        &mut self,
        conversation_id: ConversationId,
        value: EntryDraft,
    ) -> Result<EntryRecord, ThrownValue> {
        self.write_guard()?;
        self.require_conversation(conversation_id)?;
        self.assert_open()?;
        let id = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_mint_id(&ctx)?
        };
        self.assert_open()?;
        let head = match value.head {
            Some(EntryDraftHead::Self_) => Some(id),
            Some(EntryDraftHead::Id(head_id)) => Some(head_id),
            None => None,
        };
        let record = EntryRecord {
            id,
            conversation_id,
            kind: value.kind,
            model: value.model,
            data: value.data,
            edits: value.edits,
            head,
            by_task_id: self.scope.task_id,
        };
        self.writes.push(StorageWrite::Entry { value: record.clone() });
        Ok(record)
    }

    /// `createTask(task, input, options)` (transaction.ts:413-476).
    pub fn create_task(
        &mut self,
        definition: &TaskDefinitionRef,
        input: Value,
        mut options: TaskCreationOptions,
    ) -> Result<TaskId, ThrownValue> {
        self.write_guard()?;
        if let Some(submission_ids) = options.submission_ids.clone() {
            let mut trace: Option<crate::types::TaskTrace> = None;
            let mut links: Option<Vec<TelemetryCarrier>> = None;
            for (index, id) in submission_ids.iter().enumerate() {
                let submission = match self.submissions.iter().find(|(existing, _)| existing == id) {
                    Some((_, record)) => Some(record.clone()),
                    None => {
                        let ctx = self.context.storage_ctx();
                        let mut core = self.core.borrow_mut();
                        core.storage_submission(*id, &ctx)?
                    }
                };
                if index == 0 {
                    trace = Some(match submission.and_then(|record| record.base.trace) {
                        Some(carrier) => crate::types::TaskTrace::Carrier(carrier),
                        None => crate::types::TaskTrace::Root,
                    });
                } else if let Some(carrier) = submission.and_then(|record| record.base.trace) {
                    links.get_or_insert_with(Vec::new).push(carrier);
                }
            }
            options.options.trace = trace;
            options.options.links = links;
        }
        let ownership = options.options.ownership;
        let mut owner: Option<AnyTaskRecord> = None;
        if let crate::types::TaskOwnership::Task { task_id } = ownership {
            owner = self.current_task(task_id)?;
            self.assert_open()?;
            let Some(owner_record) = &owner else {
                return Err(plain_error(format!(
                    "Task owner {} does not exist",
                    js_number_to_string(task_id)
                )));
            };
            if options.options.background == Some(true) {
                return Err(type_error("A child task cannot be background"));
            }
            if let Some(conversation_id) = options.options.conversation_id {
                if conversation_id != owner_record.base.conversation_id {
                    return Err(plain_error(format!(
                        "A child task lives in its owner's conversation {}",
                        js_number_to_string(owner_record.base.conversation_id)
                    )));
                }
            }
        }
        let conversation_id = owner
            .as_ref()
            .map(|owner| owner.base.conversation_id)
            .or(options.options.conversation_id)
            .or(self.scope.conversation_id);
        let Some(conversation_id) = conversation_id else {
            return Err(type_error("Tx.createTask() requires options.conversationId"));
        };
        self.require_conversation(conversation_id)?;
        self.assert_open()?;
        let checkpoint = (definition.initial)(&input)?;
        let id = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_mint_id(&ctx)?
        };
        self.assert_open()?;
        let trace = match options.options.trace {
            Some(crate::types::TaskTrace::Root) | None => None,
            Some(crate::types::TaskTrace::Carrier(carrier)) => Some(carrier),
        };
        let record = AnyTaskRecord {
            base: crate::types::TaskRecordBase {
                trace,
                links: options.options.links.clone(),
                id,
                conversation_id,
                kind: definition.name.clone(),
                version: definition.version,
                input,
                owner: owner.as_ref().map(|owner| owner.base.id),
                background: options.options.background.unwrap_or(false),
                abort_requested: false,
                abort_reason: None,
                abandon_on_restart: if options.options.abandon_on_restart == Some(true) { Some(true) } else { None },
                started_at: None,
                ended_at: None,
                restarts: None,
            },
            state: TaskState::Pending { checkpoint },
            memos: None,
        };
        self.task_entry(id).write = Some(TaskWrite { kind: TaskWriteKind::Create, record });
        Ok(id)
    }

    pub fn create_submission(
        &mut self,
        conversation_id: ConversationId,
        request_id: Option<String>,
        trace: Option<TelemetryCarrier>,
        payload: crate::types::SubmissionPayload,
    ) -> Result<SubmissionRecord, ThrownValue> {
        self.write_guard()?;
        self.require_conversation(conversation_id)?;
        self.assert_open()?;
        let id = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_mint_id(&ctx)?
        };
        self.assert_open()?;
        let record = SubmissionRecord {
            base: crate::types::SubmissionBase {
                trace,
                id,
                conversation_id,
                request_id,
            },
            payload,
        };
        self.submissions.push((id, record.clone()));
        Ok(record)
    }

    /// `settleSubmission(id, settlement)` (transaction.ts:495-499).
    pub fn settle_submission(&mut self, id: SubmissionId, settlement: SubmissionSettlement) -> Result<(), ThrownValue> {
        self.assert_open()?;
        self.has_table_write = true;
        self.submission_changes.push((id, SubmissionChange::Settlement(settlement)));
        Ok(())
    }

    /// `placeSubmission(id, entry)` (transaction.ts:502-506).
    pub fn place_submission(&mut self, id: SubmissionId, entry: EntryId) -> Result<(), ThrownValue> {
        self.assert_open()?;
        self.has_table_write = true;
        self.submission_changes.push((id, SubmissionChange::Placed { entry }));
        Ok(())
    }

    /// `setTask(value)` (transaction.ts:509-524).
    pub fn set_task(&mut self, value: AnyTaskRecord) -> Result<(), ThrownValue> {
        self.assert_open()?;
        self.has_table_write = true;
        let id = value.base.id;
        let candidate = {
            let entry = self.task_entry(id);
            let candidate = entry.write.as_ref().map(|write| write.record.clone());
            if let Some(candidate) = &candidate {
                if task_state_is_terminal(candidate) {
                    return Err(plain_error(format!(
                        "Task {} already has a terminal candidate",
                        js_number_to_string(id)
                    )));
                }
                if candidate.base.conversation_id != value.base.conversation_id {
                    return Err(plain_error(format!(
                        "Task {} cannot change conversations",
                        js_number_to_string(id)
                    )));
                }
            }
            candidate
        };
        let kind = if self
            .tasks_by_id
            .iter()
            .find(|(existing, _)| *existing == id)
            .and_then(|(_, task)| task.write.as_ref())
            .map(|write| matches!(write.kind, TaskWriteKind::Create))
            .unwrap_or(false)
        {
            TaskWriteKind::Create
        } else {
            TaskWriteKind::Replace
        };
        let stamped = self.stamp_times(value, candidate.as_ref());
        self.task_entry(id).write = Some(TaskWrite { kind, record: stamped });
        Ok(())
    }

    /// `stagedTasks()` (transaction.ts:527-531).
    pub fn staged_tasks(&self) -> Vec<AnyTaskRecord> {
        self.tasks_by_id
            .iter()
            .filter_map(|(_, task)| task.write.as_ref().map(|write| write.record.clone()))
            .collect()
    }

    /// `stagedConversations()` (transaction.ts:534-538).
    pub fn staged_conversations(&self) -> Vec<ConversationRecord> {
        self.writes
            .iter()
            .filter_map(|write| match write {
                StorageWrite::Conversation { value } => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    // ─── Documents (transaction.ts:541-709) ─────────────────────────────

    pub fn doc(
        &mut self,
        token: &DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        seed: Option<&Value>,
    ) -> Result<SharedDraft, ThrownValue> {
        self.assert_open()?;
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), owner, key)?;
        self.assert_task_documents_open(&resolved.address)?;
        let mut skip_load = false;
        if let Some(&latest_index) = self.latest_document_by_address.get(&resolved.id) {
            let latest = &self.documents[latest_index];
            if !latest.retire_on_commit {
                if latest.draft.is_some() {
                    return Ok(latest.draft.clone().expect("checked Some"));
                }
                if matches!(latest.target, Some(DocumentTarget::ForkCopy { .. })) {
                    let (record, source) = match &latest.target {
                        Some(DocumentTarget::ForkCopy { record, source }) => {
                            (record.clone(), *source)
                        }
                        _ => unreachable!("checked above"),
                    };
                    return self.acquire_fork_copy(latest_index, definition, record, source);
                }
            }
            skip_load = latest.retire_on_commit;
        }
        let seed_value = if definition.family() {
            match seed {
                None => {
                    return Err(plain_error(
                        "Value contains a non-JSON undefined; expected strict JSON",
                    ));
                }
                Some(v) => Some(v.clone()),
            }
        } else {
            None
        };
        let entry = DocumentEntry {
            address_id: resolved.id.clone(),
            address: resolved.address.clone(),
            definition: Some(definition.clone()),
            draft: None,
            target: None,
            change: None,
            prepared: None,
            retire_on_commit: false,
        };
        self.latest_document_by_address
            .insert(entry.address_id.clone(), self.documents.len());
        self.documents.push(entry);
        let index = self.documents.len() - 1;
        self.acquire(index, seed_value, skip_load)
    }

    /// `retireDoc(token, ...args)` (transaction.ts:606-635).
    pub fn retire_doc(
        &mut self,
        token: &DocToken,
        owner: Option<Id>,
        key: Option<&str>,
    ) -> Result<(), ThrownValue> {
        self.assert_open()?;
        let definition = token.definition.clone();
        let resolved = resolve_address(definition.as_ref(), owner, key)?;
        if let Some(&latest_index) = self.latest_document_by_address.get(&resolved.id) {
            let latest = &self.documents[latest_index];
            if latest.retire_on_commit {
                return Ok(());
            }
            if let Some(DocumentTarget::ForkCopy { record, .. }) = &latest.target {
                check_record_scope(definition.as_ref(), record)?;
                self.documents[latest_index].retire_on_commit = true;
                return Ok(());
            }
            if latest.draft.is_some() {
                self.documents[latest_index].retire_on_commit = true;
                return Ok(());
            }
        }
        let entry = DocumentEntry {
            address_id: resolved.id.clone(),
            address: resolved.address.clone(),
            definition: Some(definition),
            draft: None,
            target: None,
            change: None,
            prepared: None,
            retire_on_commit: true,
        };
        self.latest_document_by_address
            .insert(entry.address_id.clone(), self.documents.len());
        self.documents.push(entry);
        let index = self.documents.len() - 1;
        self.find_retirement(index)
    }

    /// `#acquire` (transaction.ts:637-672).
    fn acquire(
        &mut self,
        index: usize,
        seed: Option<Value>,
        skip_load: bool,
    ) -> Result<SharedDraft, ThrownValue> {
        let definition = self.documents[index]
            .definition
            .clone()
            .expect("acquire always has definition");
        let loaded = if skip_load {
            None
        } else {
            let address_id = self.documents[index].address_id.clone();
            let address = self.documents[index].address.clone();
            let session_context = self.context.clone();
            let mut core = self.core.borrow_mut();
            core.host_load(definition.as_ref(), &address_id, &address, &session_context)?
        };
        self.assert_open()?;
        if let Some(loaded) = loaded {
            check_record_scope(definition.as_ref(), &loaded.record())?;
            check_record_version(definition.as_ref(), &loaded.record(), loaded.stored_version())?;
            let tracker = loaded.tracker();
            let change = tracker.begin_change();
            let draft = change.draft().map_err(chord_thrown)?;
            let draft = SharedDraft::new(draft);
            let entry = &mut self.documents[index];
            entry.target = Some(DocumentTarget::Loaded { document: loaded });
            entry.change = Some(change);
            entry.draft = Some(draft.clone());
            return Ok(draft);
        }
        let scope = self.documents[index].address.scope.clone();
        match &scope {
            DocumentScope::Conversation { conversation_id } => {
                self.require_conversation(*conversation_id)?;
            }
            DocumentScope::Task { task_id } => {
                let task = self.current_task(*task_id)?;
                let Some(task) = task else {
                    return Err(plain_error(format!(
                        "Task {} does not exist",
                        js_number_to_string(*task_id)
                    )));
                };
                if task_state_is_terminal(&task) {
                    return Err(plain_error(format!(
                        "Task {} is terminal",
                        js_number_to_string(*task_id)
                    )));
                }
            }
            DocumentScope::Session => {}
        }
        self.assert_open()?;
        let value: JsonObject = if definition.family() {
            definition.initial(seed.as_ref())?
        } else {
            definition.initial(None)?
        };
        let id = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_mint_id(&ctx)?
        };
        self.assert_open()?;
        let tracker: SharedTracker = Rc::new(track(Value::Object(value)).expect("root object is always a container"));
        let record = document_create(definition.as_ref(), &self.documents[index].address, id);
        let version = definition.version();
        let change = tracker.begin_change();
        let draft = change.draft().map_err(chord_thrown)?;
        let draft = SharedDraft::new(draft);
        let entry = &mut self.documents[index];
        entry.target = Some(DocumentTarget::Created { record, version, tracker });
        entry.change = Some(change);
        entry.draft = Some(draft.clone());
        Ok(draft)
    }

    /// `#acquireForkCopy` (transaction.ts:674-699).
    fn acquire_fork_copy(
        &mut self,
        index: usize,
        definition: Rc<dyn AnyDocDefinition>,
        record: DocumentRecord,
        source: DocumentCopySource,
    ) -> Result<SharedDraft, ThrownValue> {
        let stored = {
            let ctx = self.context.storage_ctx();
            let mut core = self.core.borrow_mut();
            core.storage_document(source.id, source.at, &ctx)?
        };
        self.assert_open()?;
        let Some(stored) = stored else {
            return Err(plain_error(format!(
                "Fork source document {} cannot be read",
                js_number_to_string(source.id)
            )));
        };
        let mismatch = !matches!(stored.record.scope, DocumentScope::Conversation { .. })
            || stored.record.kind != record.kind
            || stored.record.key != record.key
            || stored.record.history != record.history
            || stored.record.fork != record.fork;
        if mismatch {
            return Err(plain_error(format!(
                "Fork source document {} does not match the copied record",
                js_number_to_string(source.id)
            )));
        }
        let value =
            materialize_document_value(definition.as_ref(), &record, stored.version, &stored.value)?;
        let tracker: SharedTracker = Rc::new(track(Value::Object(value)).expect("root object is always a container"));
        let version = definition.version();
        let change = tracker.begin_change();
        let draft = change.draft().map_err(chord_thrown)?;
        let draft = SharedDraft::new(draft);
        let entry = &mut self.documents[index];
        entry.definition = Some(definition);
        entry.target = Some(DocumentTarget::Created { record, version, tracker });
        entry.change = Some(change);
        entry.draft = Some(draft.clone());
        Ok(draft)
    }

    /// `#findRetirement` (transaction.ts:701-709).
    fn find_retirement(&mut self, index: usize) -> Result<(), ThrownValue> {
        let address_id = self.documents[index].address_id.clone();
        let cached = {
            let mut core = self.core.borrow_mut();
            core.host_cached(&address_id)
        };
        let record = match cached {
            Some(loaded) => Some(loaded.record()),
            None => {
                let address = self.documents[index].address.clone();
                let ctx = self.context.storage_ctx();
                let mut core = self.core.borrow_mut();
                core.storage_find_document(&address, DocumentPoint::Current, &ctx)
                    ?
            }
        };
        self.assert_open()?;
        if let Some(record) = record {
            let definition = self.documents[index]
                .definition
                .clone()
                .expect("findRetirement always has definition");
            check_record_scope(definition.as_ref(), &record)?;
            self.documents[index].target = Some(DocumentTarget::RetireOnly { record });
        }
        Ok(())
    }

    // ─── Settlement (transaction.ts:713-898) ────────────────────────────

    /// `settleFailure()` (transaction.ts:714-719) — seal + abort.
    pub fn settle_failure(&mut self) {
        self.sealed = true;
        self.abort_changes();
        self.context = SessionContext::background();
    }

    pub fn settle_success(&mut self) -> Result<(), ThrownValue> {
        self.sealed = true;
        let result = (|| -> Result<(), ThrownValue> {
            for index in 0..self.documents.len() {
                if let Some(change) = self.documents[index].change.take() {
                    let prepared = change.prepare().map_err(chord_thrown)?;
                    self.documents[index].prepared = Some(prepared);
                }
            }
            self.assemble()
        })();
        match result {
            Ok(()) => {
                self.context = SessionContext::background();
                Ok(())
            }
            Err(error) => {
                self.abort_changes();
                self.context = SessionContext::background();
                Err(error)
            }
        }
    }

    pub fn writes_len(&self) -> usize {
        self.writes.len()
    }

    pub fn take_writes(&mut self) -> Vec<StorageWrite> {
        std::mem::take(&mut self.writes)
    }

    /// `discard()` (transaction.ts:748-750).
    pub fn discard(&mut self) {
        self.abort_changes();
    }

    /// `#abortChanges` (transaction.ts:1033-1035).
    fn abort_changes(&mut self) {
        for document in &mut self.documents {
            if let Some(change) = document.change.take() {
                change.abort();
            }
        }
    }

    /// `holdable()` (transaction.ts:757-774).
    pub fn holdable(&self) -> Option<Vec<HoldableChange>> {
        let all_document_changes =
            self.writes.iter().all(|write| matches!(write, StorageWrite::DocumentChange { .. }));
        if !all_document_changes {
            return None;
        }
        let mut held = Vec::new();
        for plan in &self.plans {
            let content = plan.content.as_ref();
            if content.is_none() && !plan.retire {
                continue;
            }
            let change = plan.change.as_ref();
            if plan.retire
                || change.map(|change| change.loaded.is_none()).unwrap_or(true)
                || !content.map(|content| content.is_change()).unwrap_or(false)
            {
                return None;
            }
            let change = change.expect("checked Some above");
            let loaded = change.loaded.as_ref().expect("checked Some above");
            let record = loaded.record();
            let holdable_scope = matches!(
                (&record.scope, record.history, record.fork),
                (DocumentScope::Conversation { .. }, Some(DocumentHistory::Latest), Some(DocumentFork::Initial))
            );
            if !holdable_scope {
                return None;
            }
            if loaded.stored_version() != change.version {
                return None;
            }
            let content = content.expect("checked Some above");
            let base = matches!(content.change_content(), Some(DocumentContent::Base { .. }));
            held.push(HoldableChange {
                loaded: loaded.clone(),
                ops: change.prepared.as_ref().expect("prepared exists").ops.clone(),
                base,
            });
        }
        Some(held)
    }

    pub fn adopt_held(&mut self) -> Result<Vec<DocumentCommitChange>, ThrownValue> {
        let mut publications = Vec::new();
        for plan_index in 0..self.plans.len() {
            let (tracker, version, conversation_id, record) = {
                let plan = &mut self.plans[plan_index];
                let change = plan.change.as_ref().expect("holdable() guarantees change");
                (
                    change.tracker.clone(),
                    change.version,
                    plan.conversation_id,
                    plan.record.clone(),
                )
            };
            let change = self.plans[plan_index].change.as_mut().expect("holdable() guarantees change");
            let Some(prepared) = change.prepared.take() else {
                continue;
            };
            if prepared.ops.is_empty() {
                prepared.abort();
                continue;
            }
            let value = prepared_value_object(&prepared);
            let ops_json = ops_to_json(&prepared.ops);
            tracker.adopt(prepared).map_err(chord_thrown)?;
            publications.push(DocumentCommitChange::Document {
                record,
                conversation_id,
                version: Some(version),
                value: Some(value),
                ops: ops_json,
            });
        }
        Ok(publications)
    }

    pub(crate) fn take_held(
        &mut self,
        holds: &mut std::collections::HashMap<IdKey, HeldDocument>,
    ) -> Vec<HeldDocument> {
        let mut taken: Vec<HeldDocument> = Vec::new();
        for plan_index in 0..self.plans.len() {
            if self.plans[plan_index].record_is_create {
                continue;
            }
            let plan_record_id = self.plans[plan_index].record.id;
            let Some(mut hold) = holds.remove(&IdKey::new(plan_record_id)) else {
                continue;
            };
            let own_content = match &self.plans[plan_index].content {
                Some(PlanContent::Change { content, .. }) => Some(content.clone()),
                _ => None,
            };
            let change_ops: Vec<pi_chord::delta::Op> = self.plans[plan_index]
                .change
                .as_ref()
                .and_then(|change| change.prepared.as_ref())
                .map(|prepared| prepared.ops.clone())
                .unwrap_or_default();
            let value = self
                .plans[plan_index]
                .change
                .as_ref()
                .and_then(|change| change.prepared.as_ref())
                .map(|prepared| Value::Object(prepared_value_object(prepared)))
                .unwrap_or_else(|| hold.loaded.tracker().value());
            let version = hold.loaded.value_version();
            let stored = store_held(&mut hold, &change_ops, value, version);
            let content = match &own_content {
                Some(content @ DocumentContent::Base { .. }) => content.clone(),
                _ => stored.content,
            };
            let write = StorageWrite::DocumentChange { id: plan_record_id, content: content.clone() };
            if own_content.is_some() {
                if let Some(position) = self
                    .writes
                    .iter()
                    .position(|write| write_change_id(write) == Some(plan_record_id))
                {
                    self.writes[position] = write.clone();
                }
            } else {
                insert_before_retirement(&mut self.writes, write.clone(), plan_record_id);
            }
            {
                let plan = &mut self.plans[plan_index];
                if !plan.retire {
                    plan.held = Some(PlanHeld { ops: stored.ops, observed: own_content.is_some() });
                }
                plan.content = Some(PlanContent::Change { id: plan_record_id, content });
                if let DocumentScope::Conversation { conversation_id } = plan.record.scope.clone() {
                    plan.conversation_id = Some(conversation_id);
                }
            }
            taken.push(hold);
        }
        taken
    }

    pub fn adopt(&mut self, seq: Seq) -> Result<AdoptedDocuments, ThrownValue> {
        let mut publications: Vec<DocumentCommitChange> = Vec::new();
        let mut stored: Option<Vec<DocumentCommitChange>> = None;
        let mut plans = std::mem::take(&mut self.plans);
        for plan_index in 0..plans.len() {
            let committed = !plans[plan_index].record_is_create;
            let publishes = publishes_plan(&plans[plan_index]);
            let mut record = plans[plan_index].record.clone();
            if !committed {
                record.created_at = seq;
            }
            if plans[plan_index].retire {
                record.retired_at = Some(seq);
            }
            let mut adopted: Option<(f64, JsonObject, Vec<Value>, bool)> = None;
            if let Some(change) = plans[plan_index].change.take() {
                let PlanChange { tracker, prepared, version, loaded, .. } = change;
                let prepared = prepared.expect("plan always prepared on adopt");
                let value = prepared_value_object(&prepared);
                let ops_json = ops_to_json(&prepared.ops);
                let loaded_is_some = loaded.is_some();
                let should_adopt = if !loaded_is_some { !plans[plan_index].retire } else { !prepared.ops.is_empty() };
                if should_adopt {
                    tracker.adopt(prepared).map_err(chord_thrown)?;
                } else {
                    prepared.abort();
                }
                if let Some(loaded) = &loaded {
                    if loaded.stored_version() < version {
                        loaded.set_stored_version(version);
                    }
                    if let Some(PlanContent::Change { content, .. }) = &plans[plan_index].content {
                        match content {
                            DocumentContent::Base { .. } => loaded.reset_deltas_since_base(),
                            DocumentContent::Delta { .. } => loaded.advance_deltas_since_base(),
                        }
                    }
                } else if !plans[plan_index].retire {
                    self.core.borrow_mut().host_install(LoadedDocument::new(
                        plans[plan_index].address_id.clone(),
                        record.clone(),
                        version,
                        version,
                        0.0,
                        tracker,
                    ));
                }
                adopted = Some((version, value, ops_json, loaded_is_some));
            }
            if plans[plan_index].retire && committed {
                self.core
                    .borrow_mut()
                    .host_evict(&plans[plan_index].address_id, plans[plan_index].record.id);
            }
            let publication = if plans[plan_index].retire {
                Some(DocumentCommitChange::Document {
                    record: record.clone(),
                    conversation_id: plans[plan_index].conversation_id,
                    version: None,
                    value: None,
                    ops: Vec::new(),
                })
            } else if let Some(PlanContent::Copy { source, .. }) = &plans[plan_index].content {
                Some(DocumentCommitChange::DocumentCopy {
                    record: record.clone(),
                    conversation_id: plans[plan_index]
                        .conversation_id
                        .expect("copy always has conversationId"),
                    source: *source,
                })
            } else {
                match adopted {
                    None => None,
                    Some((version, value, ops, loaded_is_some)) => {
                        if !publishes {
                            None
                        } else {
                            let ops = if !loaded_is_some { Vec::new() } else { ops };
                            Some(DocumentCommitChange::Document {
                                record: record.clone(),
                                conversation_id: plans[plan_index].conversation_id,
                                version: Some(version),
                                value: Some(value),
                                ops,
                            })
                        }
                    }
                }
            };
            let Some(publication) = publication else { continue };
            match plans[plan_index].held.take() {
                None => {
                    publications.push(publication.clone());
                    if let Some(stored) = stored.as_mut() {
                        stored.push(publication);
                    }
                }
                Some(held) => {
                    if stored.is_none() {
                        stored = Some(publications.clone());
                    }
                    if held.observed {
                        publications.push(publication.clone());
                    }
                    let stored_publication = match &publication {
                        DocumentCommitChange::Document { .. } => {
                            replace_document_ops(publication.clone(), held.ops)
                        }
                        _ => publication.clone(),
                    };
                    stored.as_mut().expect("set above").push(stored_publication);
                }
            }
        }
        let stored_is_observed = stored.is_none();
        Ok(AdoptedDocuments {
            observed: publications.clone(),
            stored: stored.unwrap_or(publications),
            stored_is_observed,
        })
    }

    fn assemble(&mut self) -> Result<(), ThrownValue> {
        let mut plans: Vec<DocumentPlan> = Vec::new();
        let documents = std::mem::take(&mut self.documents);
        for document in documents {
            if let Some(plan) = plan_document(document) {
                plans.push(plan);
            }
        }
        self.reject_fork_source_writes(&plans)?;
        self.validate_owners()?;
        for index in 0..self.tasks_by_id.len() {
            let (id, is_replace, candidate_conversation) = {
                let (id, task) = &self.tasks_by_id[index];
                let Some(write) = &task.write else { continue };
                (
                    *id,
                    matches!(write.kind, TaskWriteKind::Replace),
                    write.record.base.conversation_id,
                )
            };
            if !is_replace {
                continue;
            }
            let committed = self.committed_task(id)?;
            let Some(committed) = committed else {
                return Err(plain_error(format!(
                    "Task {} does not exist",
                    js_number_to_string(id)
                )));
            };
            if task_state_is_terminal(&committed) {
                return Err(plain_error(format!(
                    "Task {} is already terminal",
                    js_number_to_string(id)
                )));
            }
            if committed.base.conversation_id != candidate_conversation {
                return Err(plain_error(format!(
                    "Task {} cannot change conversations",
                    js_number_to_string(id)
                )));
            }
        }

        let mut terminal_task_ids: Vec<TaskId> = Vec::new();
        for (_, task) in &self.tasks_by_id {
            if let Some(write) = &task.write {
                if task_state_is_terminal(&write.record) {
                    terminal_task_ids.push(write.record.base.id);
                }
            }
        }
        if !terminal_task_ids.is_empty() {
            let mut retiring: Vec<Id> = Vec::new();
            for plan in &mut plans {
                if let DocumentScope::Task { task_id } = &plan.record.scope {
                    if terminal_task_ids.contains(task_id) {
                        plan.retire = true;
                        retiring.push(plan.record.id);
                    }
                }
            }
            for task_id in &terminal_task_ids {
                let is_create = self
                    .tasks_by_id
                    .iter()
                    .find(|(existing, _)| existing == task_id)
                    .and_then(|(_, task)| task.write.as_ref())
                    .map(|write| matches!(write.kind, TaskWriteKind::Create))
                    .unwrap_or(false);
                if is_create {
                    continue;
                }
                let mut cursor: Option<Cursor> = None;
                loop {
                    let query = DocumentQuery {
                        scope: DocumentScope::Task { task_id: *task_id },
                        at: DocumentPoint::Current,
                        kind: None,
                    };
                    let ctx = self.context.storage_ctx();
                    let page = {
                        let mut core = self.core.borrow_mut();
                        core.storage_scan_documents(&query, INTERNAL_SCAN_PAGE_SIZE, cursor.as_ref(), &ctx)
                            ?
                    };
                    for record in &page.items {
                        if retiring.contains(&record.id) {
                            continue;
                        }
                        plans.push(DocumentPlan {
                            address_id: address_id_of_record(record),
                            record: record.clone(),
                            record_is_create: false,
                            retire: true,
                            content: None,
                            change: None,
                            conversation_id: None,
                            held: None,
                        });
                        retiring.push(record.id);
                    }
                    cursor = page.next;
                    if cursor.is_none() {
                        break;
                    }
                }
            }
        }

        for plan_index in 0..plans.len() {
            if !publishes_plan(&plans[plan_index]) {
                continue;
            }
            let scope = plans[plan_index].record.scope.clone();
            if let DocumentScope::Conversation { conversation_id } = &scope {
                plans[plan_index].conversation_id = Some(*conversation_id);
            }
            if let DocumentScope::Task { task_id } = &scope {
                let task_id = *task_id;
                let needs_current = match self.tasks_by_id.iter().position(|(existing, _)| *existing == task_id) {
                    Some(position) => self.tasks_by_id[position].1.publication_conversation_id.is_none(),
                    None => true,
                };
                if needs_current {
                    let current = self.current_task(task_id)?;
                    if let Some(current) = current {
                        let position = self
                            .tasks_by_id
                            .iter()
                            .position(|(existing, _)| *existing == task_id)
                            .expect("current_task registers entry");
                        self.tasks_by_id[position].1.publication_conversation_id =
                            Some(current.base.conversation_id);
                    }
                }
                let publication_conversation_id = self
                    .tasks_by_id
                    .iter()
                    .find(|(existing, _)| *existing == task_id)
                    .and_then(|(_, task)| task.publication_conversation_id);
                plans[plan_index].conversation_id = publication_conversation_id;
            }
        }

        for (id, change) in std::mem::take(&mut self.submission_changes) {
            let current = match self.submissions.iter().find(|(existing, _)| *existing == id) {
                Some((_, record)) => Some(record.clone()),
                None => {
                    let ctx = self.context.storage_ctx();
                    let mut core = self.core.borrow_mut();
                    core.storage_submission(id, &ctx)?
                }
            };
            let Some(current) = current else {
                return Err(plain_error(format!(
                    "Submission {} does not exist",
                    js_number_to_string(id)
                )));
            };
            let next = apply_submission_change(&current, &change, id)?;
            if next != current {
                if let Some(position) =
                    self.submissions.iter().position(|(existing, _)| *existing == id)
                {
                    self.submissions[position].1 = next;
                } else {
                    self.submissions.push((id, next));
                }
            }
        }

        for (_, value) in &self.submissions {
            self.writes.push(StorageWrite::Submission { value: value.clone() });
        }
        for (_, task) in &self.tasks_by_id {
            if let Some(write) = &task.write {
                self.writes.push(StorageWrite::Task { value: write.record.clone() });
            }
        }
        for plan_index in 0..plans.len() {
            let should_checkpoint = match (&plans[plan_index].content, &plans[plan_index].change) {
                (Some(PlanContent::Change { content, .. }), Some(change))
                    if matches!(content, DocumentContent::Delta { .. }) && change.loaded.is_some() =>
                {
                    true
                }
                _ => false,
            };
            if should_checkpoint {
                let change = plans[plan_index].change.as_ref().expect("checked above");
                let loaded = change.loaded.as_ref().expect("checked above");
                let info = crate::types::CheckpointInfo { deltas_since_base: loaded.deltas_since_base() };
                let definition = change
                    .definition
                    .clone()
                    .expect("loaded plan always has definition");
                let Some(prepared) = &change.prepared else { continue };
                if definition.checkpoint_when(
                    &prepared_value_object(prepared),
                    &prepared.ops,
                    info,
                ) {
                    plans[plan_index].content = Some(PlanContent::Change {
                        id: plans[plan_index].record.id,
                        content: DocumentContent::Base {
                            version: change.version,
                            value: prepared_value_object(prepared),
                        },
                    });
                }
            }
            if let Some(content) = &plans[plan_index].content {
                self.writes.push(content.to_write());
            }
            if plans[plan_index].retire {
                self.writes.push(StorageWrite::DocumentRetire { id: plans[plan_index].record.id });
            }
        }
        self.plans = plans;
        Ok(())
    }

    /// `#validateOwners` (transaction.ts:992-1010).
    fn validate_owners(&mut self) -> Result<(), ThrownValue> {
        let mut owners: Vec<(&str, TaskId)> = Vec::new();
        for write in &self.writes {
            if let StorageWrite::Conversation { value } = write {
                if let Some(owner) = &value.owner {
                    owners.push(("Conversation owner task", owner.task_id));
                }
            }
        }
        for (_, task) in &self.tasks_by_id {
            if let Some(write) = &task.write {
                if matches!(write.kind, TaskWriteKind::Create) {
                    if let Some(owner) = write.record.base.owner {
                        owners.push(("Task owner", owner));
                    }
                }
            }
        }
        for (what, task_id) in owners {
            let task = self.current_task(task_id)?;
            let Some(task) = task else {
                return Err(plain_error(format!(
                    "{} {} does not exist",
                    what,
                    js_number_to_string(task_id)
                )));
            };
            let status = task_state_status(&task.state);
            if matches!(status, TaskStatus::Terminal | TaskStatus::Completing) {
                let status_text = match status {
                    TaskStatus::Pending => "pending",
                    TaskStatus::Running => "running",
                    TaskStatus::Waiting => "waiting",
                    TaskStatus::Sleeping => "sleeping",
                    TaskStatus::Completing => "completing",
                    TaskStatus::Terminal => "terminal",
                };
                return Err(plain_error(format!(
                    "{} {} is {}",
                    what,
                    js_number_to_string(task_id),
                    status_text
                )));
            }
            if task.base.abort_requested {
                return Err(plain_error(format!(
                    "{} {} is abort-marked",
                    what,
                    js_number_to_string(task_id)
                )));
            }
        }
        Ok(())
    }

    /// `#rejectForkSourceWrites` (transaction.ts:1012-1031).
    fn reject_fork_source_writes(&self, plans: &[DocumentPlan]) -> Result<(), ThrownValue> {
        for plan in plans {
            if plan.content.is_none() && !plan.retire {
                continue;
            }
            let record = &plan.record;
            if self.fork_source_document_ids.contains(&record.id) {
                return Err(plain_error(format!(
                    "Cannot change fork source document {} in the fork transaction",
                    js_number_to_string(record.id)
                )));
            }
            if let DocumentScope::Conversation { conversation_id } = &record.scope {
                if self.fork_source_conversation_ids.contains(conversation_id)
                    && record.fork == Some(DocumentFork::Current)
                {
                    return Err(plain_error(format!(
                        "Cannot fork conversation {} while changing its current-policy documents",
                        js_number_to_string(*conversation_id)
                    )));
                }
            }
        }
        Ok(())
    }
}

/// `INTERNAL_SCAN_PAGE_SIZE` (transaction.ts:84).
const INTERNAL_SCAN_PAGE_SIZE: f64 = 256.0;

fn apply_submission_change(
    current: &SubmissionRecord,
    change: &SubmissionChange,
    id: SubmissionId,
) -> Result<SubmissionRecord, ThrownValue> {
    if matches!(current.status(), SubmissionStatus::Done | SubmissionStatus::Unanswered) {
        return Ok(current.clone());
    }
    match change {
        SubmissionChange::Placed { entry } => {
            if current.status() != SubmissionStatus::Queued {
                return Err(plain_error(format!(
                    "Submission {} is not queued",
                    js_number_to_string(id)
                )));
            }
            let is_input = matches!(current.payload, crate::types::SubmissionPayload::Input(_));
            let mut next = current.clone();
            if is_input {
                next.payload = crate::types::SubmissionPayload::Input(
                    crate::types::SubmissionInput::Placed { entry: *entry },
                );
            } else {
                next.payload = crate::types::SubmissionPayload::Write(
                    crate::types::SubmissionWrite::Done { entry: *entry },
                );
            }
            Ok(next)
        }
        SubmissionChange::Settlement(settlement) => {
            if matches!(settlement, SubmissionSettlement::Done { .. })
                && current.status() != SubmissionStatus::Placed
            {
                return Err(plain_error(format!(
                    "Submission {} is not a placed input",
                    js_number_to_string(id)
                )));
            }
            let mut next = current.clone();
            let current_entry = match &current.payload {
                crate::types::SubmissionPayload::Input(crate::types::SubmissionInput::Placed { entry }) => Some(*entry),
                crate::types::SubmissionPayload::Write(crate::types::SubmissionWrite::Done { entry }) => Some(*entry),
                _ => None,
            };
            match settlement {
                SubmissionSettlement::Done { answer } => {
                    let entry = current_entry.expect("done requires placed");
                    next.payload = crate::types::SubmissionPayload::Input(
                        crate::types::SubmissionInput::Done { entry, answer: *answer },
                    );
                }
                SubmissionSettlement::Unanswered { reason, detail } => match &current.payload {
                    crate::types::SubmissionPayload::Input(_) => {
                        next.payload = crate::types::SubmissionPayload::Input(
                            crate::types::SubmissionInput::Unanswered {
                                entry: current_entry,
                                reason: reason.clone(),
                                detail: detail.clone(),
                            },
                        );
                    }
                    crate::types::SubmissionPayload::Write(_) => {
                        next.payload = crate::types::SubmissionPayload::Write(
                            crate::types::SubmissionWrite::Unanswered {
                                entry: current_entry,
                                reason: reason.clone(),
                                detail: detail.clone(),
                            },
                        );
                    }
                },
            }
            Ok(next)
        }
    }
}

/// `planDocument` (transaction.ts:1124-1171).
fn plan_document(document: DocumentEntry) -> Option<DocumentPlan> {
    let target = document.target?;
    let address_id = document.address_id.clone();
    let retire = document.retire_on_commit;
    match target {
        DocumentTarget::Created { record, version, tracker } => {
            let prepared = document.prepared.expect("created always prepared on plan");
            let content = DocumentContent::Base { version, value: prepared_value_object(&prepared) };
            let change = PlanChange {
                tracker,
                prepared: Some(prepared),
                version,
                loaded: None,
                definition: document.definition,
            };
            Some(DocumentPlan {
                address_id,
                record: record.clone(),
                record_is_create: true,
                retire,
                content: Some(PlanContent::Create { record, content }),
                change: Some(change),
                conversation_id: None,
                held: None,
            })
        }
        DocumentTarget::ForkCopy { record, source } => Some(DocumentPlan {
            address_id,
            record: record.clone(),
            record_is_create: true,
            retire,
            content: Some(PlanContent::Copy { record, source }),
            change: None,
            conversation_id: None,
            held: None,
        }),
        DocumentTarget::RetireOnly { record } => Some(DocumentPlan {
            address_id,
            record,
            record_is_create: false,
            retire,
            content: None,
            change: None,
            conversation_id: None,
            held: None,
        }),
        DocumentTarget::Loaded { document: loaded } => {
            let definition = document.definition.expect("loaded always has definition");
            let prepared = document.prepared.expect("loaded always prepared on plan");
            let version = definition.version();
            let id = loaded.record_id();
            let record = loaded.record();
            let content = if loaded.stored_version() < version {
                Some(PlanContent::Change {
                    id,
                    content: DocumentContent::Base { version, value: prepared_value_object(&prepared) },
                })
            } else if !prepared.ops.is_empty() {
                Some(PlanContent::Change {
                    id,
                    content: DocumentContent::Delta { version, ops: ops_to_json(&prepared.ops) },
                })
            } else {
                None
            };
            let change = PlanChange {
                tracker: loaded.tracker(),
                prepared: Some(prepared),
                version,
                loaded: Some(loaded),
                definition: Some(definition),
            };
            Some(DocumentPlan {
                address_id,
                record,
                record_is_create: false,
                retire,
                content,
                change: Some(change),
                conversation_id: None,
                held: None,
            })
        }
    }
}

pub fn store_held(
    hold: &mut HeldDocument,
    ops: &[pi_chord::delta::Op],
    value: Value,
    version: f64,
) -> StoreHeldResult {
    hold.pending.push(ops);
    let taken = hold.pending.take();
    match taken {
        pi_chord::delta::PendingTake::Replace => StoreHeldResult {
            content: DocumentContent::Base {
                version,
                value: value.as_object().cloned().unwrap_or_default(),
            },
            ops: vec![Value::Array(vec![Value::from("r"), value])],
        },
        pi_chord::delta::PendingTake::Ops { ops: taken_ops } => {
            let ops_json = ops_to_json(&taken_ops);
            if hold.base {
                StoreHeldResult {
                    content: DocumentContent::Base {
                        version,
                        value: value.as_object().cloned().unwrap_or_default(),
                    },
                    ops: ops_json,
                }
            } else {
                StoreHeldResult {
                    content: DocumentContent::Delta { version, ops: ops_json.clone() },
                    ops: ops_json,
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct StoreHeldResult {
    pub content: DocumentContent,
    pub ops: Vec<Value>,
}

fn publishes_plan(plan: &DocumentPlan) -> bool {
    plan.retire
        || plan.change.as_ref().map(|change| change.loaded.is_none()).unwrap_or(false)
        || plan.content.is_some()
}

fn replace_document_ops(publication: DocumentCommitChange, ops: Vec<Value>) -> DocumentCommitChange {
    match publication {
        DocumentCommitChange::Document { record, conversation_id, version, value, .. } => {
            DocumentCommitChange::Document { record, conversation_id, version, value, ops }
        }
        other => other,
    }
}
