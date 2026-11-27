use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use pi_ai::jssemantics::{js_number_to_string, js_value_to_string};
use pi_chord::delta::{apply_immutable, assert_valid_op};
use pi_chord::types::Ctx;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::errors::StorageRequestError;
use crate::types::{
    ConversationRecord, Cursor, DocumentAddress, DocumentContent, DocumentHistory, DocumentPoint,
    DocumentRecord, DocumentScope, EntryRecord, Id, Page, ScanOrder, Seq, StoredDocument,
    SubmissionRecord, SubmissionStatus, TaskRecord, TaskState, TaskStatus, StorageWrite,
};
use crate::storage::scan::{next_cursor, scan_start, ScanStart};

fn js_arg_to_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(value) => js_value_to_string(value),
    }
}

#[derive(Debug, Clone)]
pub enum MemoryStorageError {
    Request(StorageRequestError),
    Error(String),
}

impl MemoryStorageError {
    /// `error.message`.
    pub fn message(&self) -> String {
        match self {
            MemoryStorageError::Request(error) => error.message.clone(),
            MemoryStorageError::Error(message) => message.clone(),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            MemoryStorageError::Request(_) => "StorageRequestError",
            MemoryStorageError::Error(_) => "Error",
        }
    }

    fn request(message: impl Into<String>) -> Self {
        MemoryStorageError::Request(StorageRequestError { message: message.into() })
    }

    fn error(message: impl Into<String>) -> Self {
        MemoryStorageError::Error(message.into())
    }
}

const DANGLING_PARENT_MESSAGE: &str =
    "undefined is not an object (evaluating 'conversation.parent')";

const EMPTY_PAGE_MESSAGE: &str = "undefined is not an object (evaluating 'items.at(-1).id')";

const UNKNOWN_STATUS_MESSAGE: &str = "undefined is not an object (evaluating 'ids.length')";

pub type StoredTask = TaskRecord;

/// `type TableName` (memory.ts:40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableName {
    Conversation,
    Entry,
    Task,
    Submission,
    Document,
}

impl TableName {
    fn as_str(self) -> &'static str {
        match self {
            TableName::Conversation => "conversation",
            TableName::Entry => "entry",
            TableName::Task => "task",
            TableName::Submission => "submission",
            TableName::Document => "document",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct JsKey(f64);

impl JsKey {
    fn new(value: f64) -> Self {
        JsKey(if value == 0.0 { 0.0 } else { value })
    }

    fn from_value(value: &Value) -> Option<Self> {
        value.as_f64().map(JsKey::new)
    }
}

impl PartialEq for JsKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for JsKey {}
impl Hash for JsKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

/// `type DocumentRevision = DocumentContent & { readonly seq: Seq }`
/// (memory.ts:41).
#[derive(Debug, Clone)]
struct DocumentRevision {
    content: DocumentContent,
    seq: Seq,
}

impl DocumentRevision {
    fn version(&self) -> f64 {
        match &self.content {
            DocumentContent::Base { version, .. } | DocumentContent::Delta { version, .. } => {
                *version
            }
        }
    }
}

/// `type StoredDocumentState` (memory.ts:42-45).
#[derive(Debug, Clone)]
struct StoredDocumentState {
    record: DocumentRecord,
    revisions: Vec<DocumentRevision>,
}

#[derive(Debug, Clone)]
pub(crate) struct DocumentAction {
    create: Option<(DocumentRecord, DocumentContent)>,
    content: Option<DocumentContent>,
    retire: bool,
}

/// `type DocumentAddressIndex` (memory.ts:67-70).
#[derive(Debug, Clone, Default)]
struct DocumentAddressIndex {
    ids: Vec<Id>,
    current_id: Option<Id>,
}

#[derive(Debug, Default)]
struct State {
    record_types: HashMap<JsKey, TableName>,
    conversations: HashMap<JsKey, ConversationRecord>,
    conversation_ids: Vec<Id>,
    conversation_ids_by_owner_conversation: HashMap<JsKey, Vec<Id>>,
    conversation_ids_by_owner_task: HashMap<JsKey, Vec<Id>>,
    entries: HashMap<JsKey, EntryRecord>,
    entry_ids: HashMap<JsKey, Vec<Id>>,
    head_entry_ids: HashMap<JsKey, Vec<Id>>,
    entry_commit_seqs: HashMap<JsKey, Seq>,
    tasks: HashMap<JsKey, StoredTask>,
    task_ids: Vec<Id>,
    task_ids_by_status: Vec<Vec<Id>>,
    submissions: HashMap<JsKey, SubmissionRecord>,
    submission_ids: Vec<Id>,
    submission_ids_by_status: Vec<Vec<Id>>,
    submission_ids_by_request: HashMap<JsKey, HashMap<String, Id>>,
    documents: HashMap<JsKey, StoredDocumentState>,
    document_addresses: HashMap<String, DocumentAddressIndex>,
    document_ids_by_scope: HashMap<String, Vec<Id>>,
}

fn scope_key(scope: &DocumentScope) -> String {
    match scope {
        DocumentScope::Session => "[\"session\"]".to_string(),
        DocumentScope::Conversation { conversation_id } => {
            format!("[\"conversation\",{}]", js_number_to_string(*conversation_id))
        }
        DocumentScope::Task { task_id } => format!("[\"task\",{}]", js_number_to_string(*task_id)),
    }
}

fn scope_key_from_value(scope: &Value) -> String {
    let Some(map) = scope.as_object() else { return "[null]".to_string() };
    match map.get("kind").and_then(Value::as_str) {
        Some("session") => "[\"session\"]".to_string(),
        Some("conversation") => match map.get("conversationId").and_then(Value::as_f64) {
            Some(id) => format!("[\"conversation\",{}]", js_number_to_string(id)),
            None => "[\"conversation\",null]".to_string(),
        },
        Some("task") => match map.get("taskId").and_then(Value::as_f64) {
            Some(id) => format!("[\"task\",{}]", js_number_to_string(id)),
            None => "[\"task\",null]".to_string(),
        },
        _ => "[null]".to_string(),
    }
}

/// `addressKey` (memory.ts:182-187).
fn address_key(kind: &str, scope: &DocumentScope, key: Option<&str>) -> String {
    let key_part = match key {
        None => "[\"singleton\"]".to_string(),
        Some(key) => format!("[\"family\",{}]", serde_json::to_string(key).unwrap_or_default()),
    };
    format!(
        "[{},{},{}]",
        serde_json::to_string(kind).unwrap_or_default(),
        scope_key(scope),
        key_part
    )
}

fn record_address_key(record: &DocumentRecord) -> String {
    address_key(&record.kind, &record.scope, record.key.as_deref())
}

/// `isAliveAt` (memory.ts:192-195).
fn is_alive_at(record: &DocumentRecord, at: &DocumentPoint) -> bool {
    match at {
        DocumentPoint::Current => record.retired_at.is_none(),
        DocumentPoint::Seq(seq) => {
            record.created_at <= *seq && record.retired_at.map_or(true, |retired| *seq < retired)
        }
    }
}

/// `isCurrentOnly` (memory.ts:197-198).
fn is_current_only(record: &DocumentRecord) -> bool {
    !matches!(record.scope, DocumentScope::Conversation { .. })
        || matches!(record.history, Some(DocumentHistory::Latest))
}

fn cursor_id(cursor: Option<&Cursor>) -> Result<Option<Id>, MemoryStorageError> {
    let Some(cursor) = cursor else { return Ok(None) };
    match cursor.get("after") {
        None => Ok(None),
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if is_safe_integer(value) {
                Ok(Some(value))
            } else {
                Err(MemoryStorageError::request("Invalid storage cursor"))
            }
        }
        Some(_) => Err(MemoryStorageError::request("Invalid storage cursor")),
    }
}

fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.is_finite() && value.abs() <= 9_007_199_254_740_991.0
}

/// `lowerBound` (memory.ts:130-139).
fn lower_bound(ids: &[Id], target: f64) -> usize {
    let mut low = 0usize;
    let mut high = ids.len();
    while low < high {
        let middle = (low + high) / 2;
        if ids[middle] < target {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// `upperBound` (memory.ts:141-150).
fn upper_bound(ids: &[Id], target: f64) -> usize {
    let mut low = 0usize;
    let mut high = ids.len();
    while low < high {
        let middle = (low + high) / 2;
        if ids[middle] <= target {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// `insertSorted` (memory.ts:152-155).
fn insert_sorted(ids: &mut Vec<Id>, id: Id) {
    if ids.is_empty() || ids[ids.len() - 1] < id {
        ids.push(id);
    } else {
        let position = lower_bound(ids, id);
        ids.insert(position, id);
    }
}

/// `removeSorted` (memory.ts:157-160).
fn remove_sorted(ids: &mut Vec<Id>, id: Id) {
    let index = lower_bound(ids, id);
    if ids.get(index) == Some(&id) {
        ids.remove(index);
    }
}

/// `insertMapId` (memory.ts:162-169).
fn insert_map_id(index: &mut HashMap<JsKey, Vec<Id>>, key: JsKey, id: Id) {
    insert_sorted(index.entry(key).or_default(), id);
}

fn js_slice_from_zero<T>(values: &[T], limit: f64) -> &[T] {
    let mut end = if limit.is_nan() { 0.0 } else { limit.trunc() };
    let len = values.len() as f64;
    if end < 0.0 {
        end = (len + end).max(0.0);
    } else {
        end = end.min(len);
    }
    &values[..end as usize]
}

trait RecordId {
    fn record_id(&self) -> Id;
}

impl RecordId for ConversationRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}
impl RecordId for EntryRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}
impl RecordId for StoredTask {
    fn record_id(&self) -> Id {
        self.base.id
    }
}
impl RecordId for SubmissionRecord {
    fn record_id(&self) -> Id {
        self.base.id
    }
}
impl RecordId for DocumentRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}

fn page<T: RecordId + Serialize + Clone>(
    values: &[T],
    limit: f64,
    order: Option<ScanOrder>,
) -> Result<Page<T>, MemoryStorageError> {
    let items = js_slice_from_zero(values, limit);
    if (values.len() as f64) <= limit {
        return Ok(Page { items: items.to_vec(), next: None });
    }
    match items.last() {
        Some(last) => {
            let cursor = next_cursor(last.record_id(), order.unwrap_or(ScanOrder::Ascending));
            let mut next = Map::new();
            next.insert(
                "after".to_string(),
                serde_json::Number::from_f64(cursor.after)
                    .map(Value::Number)
                    .unwrap_or(Value::Null),
            );
            next.insert("order".to_string(), Value::String(cursor.order.as_str().to_string()));
            Ok(Page { items: items.to_vec(), next: Some(next) })
        }
        None => Err(MemoryStorageError::error(EMPTY_PAGE_MESSAGE)),
    }
}

fn scan_indexes(ids: &[Id], start: &ScanStart) -> Vec<usize> {
    match start.order {
        ScanOrder::Ascending => {
            let first = match start.after {
                None => 0,
                Some(after) => upper_bound(ids, after),
            };
            (first..ids.len()).collect()
        }
        ScanOrder::Descending => {
            let end = match start.after {
                None => ids.len(),
                Some(after) => lower_bound(ids, after),
            };
            (0..end).rev().collect()
        }
    }
}

#[derive(Debug)]
pub struct PreparedMemoryCommit {
    /// Seq commit.
    pub seq: Seq,
    pub writes: Vec<StorageWrite>,
    pub(crate) actions: Vec<(Id, DocumentAction)>,
    pub(crate) applied: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryWithCommitSeq {
    pub entry: EntryRecord,
    #[serde(rename = "commitSeq")]
    pub commit_seq: Seq,
}

struct MaterializedDocument {
    record: DocumentRecord,
    version: f64,
    value: Map<String, Value>,
    deltas_since_base: f64,
}

#[derive(Debug)]
pub struct MemoryStorage {
    state: State,
    next_id: Id,
    next_seq: Seq,
    closed: bool,
}

impl Default for MemoryStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStorage {
    /// `nextId = 2` (ROOT_CONVERSATION_ID = 1 tercadang), `nextSeq = 1`.
    pub fn new() -> Self {
        MemoryStorage {
            state: State {
                task_ids_by_status: vec![Vec::new(); 6],
                submission_ids_by_status: vec![Vec::new(); 4],
                ..State::default()
            },
            next_id: 2.0,
            next_seq: 1.0,
            closed: false,
        }
    }

    fn assert_open(&self) -> Result<(), MemoryStorageError> {
        if self.closed {
            return Err(MemoryStorageError::error("MemoryStorage is closed"));
        }
        Ok(())
    }

    fn resolve_conversation_key(&self, value: Option<&Value>) -> Result<JsKey, MemoryStorageError> {
        let key = value.and_then(JsKey::from_value);
        key.filter(|key| self.state.conversations.contains_key(key))
            .ok_or_else(|| {
                MemoryStorageError::request(format!(
                    "Unknown conversation: {}",
                    js_arg_to_string(value)
                ))
            })
    }

    pub fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: impl FnOnce(Seq),
        _context: &Ctx,
    ) -> Result<Seq, MemoryStorageError> {
        let mut prepared = self.prepare_commit(writes, None)?;
        for write in &prepared.writes {
            if let StorageWrite::Task { value } = write {
                if task_state_status_opt(&value.state).is_none() {
                    return Err(MemoryStorageError::error(
                        "undefined is not an object (evaluating 'ids.length')",
                    ));
                }
            }
        }
        let seq = self.apply_prepared(&mut prepared);
        adopt(seq);
        Ok(seq)
    }

    pub fn prepare_commit(
        &mut self,
        writes: &[StorageWrite],
        seq: Option<Seq>,
    ) -> Result<PreparedMemoryCommit, MemoryStorageError> {
        self.assert_open()?;
        let seq = seq.unwrap_or(self.next_seq);
        if !is_safe_integer(seq) || seq < self.next_seq {
            return Err(MemoryStorageError::error(format!(
                "Commit sequence {} does not strictly increase",
                js_number_to_string(seq)
            )));
        }
        let detached_writes = self.resolve_document_copies(writes.to_vec())?;
        self.check_global_ids(&detached_writes)?;
        let document_actions = self.prepare_document_actions(&detached_writes)?;
        self.check_document_actions(&document_actions)?;
        Ok(PreparedMemoryCommit {
            seq,
            writes: detached_writes,
            actions: document_actions,
            applied: false,
        })
    }

    pub fn apply_prepared(&mut self, prepared: &mut PreparedMemoryCommit) -> Seq {
        if !prepared.applied {
            prepared.applied = true;
            self.apply_prepared_commit(&prepared.writes, &prepared.actions, prepared.seq);
        }
        prepared.seq
    }

    fn resolve_document_copies(
        &self,
        writes: Vec<StorageWrite>,
    ) -> Result<Vec<StorageWrite>, MemoryStorageError> {
        if !writes.iter().any(|write| matches!(write, StorageWrite::DocumentCopy { .. })) {
            return Ok(writes);
        }
        let mut changed_document_ids: std::collections::HashSet<JsKey> =
            std::collections::HashSet::new();
        for write in &writes {
            match write {
                StorageWrite::DocumentCreate { record, .. }
                | StorageWrite::DocumentCopy { record, .. } => {
                    changed_document_ids.insert(JsKey::new(record.id));
                }
                StorageWrite::DocumentChange { id, .. } | StorageWrite::DocumentRetire { id } => {
                    changed_document_ids.insert(JsKey::new(*id));
                }
                _ => {}
            }
        }
        let mut resolved = Vec::with_capacity(writes.len());
        for write in writes {
            let StorageWrite::DocumentCopy { record, source } = write else {
                resolved.push(write);
                continue;
            };
            let copied = (|| -> Result<DocumentContent, MemoryStorageError> {
                if changed_document_ids.contains(&JsKey::new(source.id)) {
                    return Err(MemoryStorageError::error(format!(
                        "Fork source document {} is changed in the copy batch",
                        js_number_to_string(source.id)
                    )));
                }
                let Some(stored) = self.materialize_document(source.id, &source.at)? else {
                    return Err(MemoryStorageError::error(format!(
                        "Fork source document {} cannot be read",
                        js_number_to_string(source.id)
                    )));
                };
                let scope_matches = matches!(stored.record.scope, DocumentScope::Conversation { .. })
                    && matches!(record.scope, DocumentScope::Conversation { .. });
                if !scope_matches
                    || stored.record.kind != record.kind
                    || stored.record.key != record.key
                    || stored.record.history != record.history
                    || stored.record.fork != record.fork
                {
                    return Err(MemoryStorageError::error(format!(
                        "Fork source document {} does not match the copied record",
                        js_number_to_string(source.id)
                    )));
                }
                Ok(DocumentContent::Base {
                    version: stored.version,
                    value: stored.value,
                })
            })();
            match copied {
                Ok(content) => resolved.push(StorageWrite::DocumentCreate { record, content }),
                Err(_) => {
                    return Err(MemoryStorageError::error(format!(
                        "Document copy {} was rejected",
                        js_number_to_string(record.id)
                    )))
                }
            }
        }
        Ok(resolved)
    }

    fn apply_prepared_commit(
        &mut self,
        prepared: &[StorageWrite],
        document_actions: &[(Id, DocumentAction)],
        seq: Seq,
    ) {
        for write in prepared {
            match write {
                StorageWrite::Conversation { value } => {
                    self.state.record_types.insert(JsKey::new(value.id), TableName::Conversation);
                    self.state.conversations.insert(JsKey::new(value.id), value.clone());
                    insert_sorted(&mut self.state.conversation_ids, value.id);
                    if let Some(owner) = value.owner {
                        insert_map_id(
                            &mut self.state.conversation_ids_by_owner_conversation,
                            JsKey::new(owner.conversation_id),
                            value.id,
                        );
                        insert_map_id(
                            &mut self.state.conversation_ids_by_owner_task,
                            JsKey::new(owner.task_id),
                            value.id,
                        );
                    }
                    self.next_id = self.next_id.max(value.id + 1.0);
                }
                StorageWrite::Entry { value } => {
                    self.state.record_types.insert(JsKey::new(value.id), TableName::Entry);
                    self.state.entries.insert(JsKey::new(value.id), value.clone());
                    self.state.entry_commit_seqs.insert(JsKey::new(value.id), seq);
                    insert_map_id(
                        &mut self.state.entry_ids,
                        JsKey::new(value.conversation_id),
                        value.id,
                    );
                    if value.head.is_some() {
                        insert_map_id(
                            &mut self.state.head_entry_ids,
                            JsKey::new(value.conversation_id),
                            value.id,
                        );
                    }
                    self.next_id = self.next_id.max(value.id + 1.0);
                }
                StorageWrite::Task { value } => {
                    self.state
                        .record_types
                        .insert(JsKey::new(value.base.id), TableName::Task);
                    let status = task_state_status_opt(&value.state)
                        .unwrap_or(TaskStatus::Pending) as usize;
                    let previous_status = self
                        .state
                        .tasks
                        .get(&JsKey::new(value.base.id))
                        .map(|previous| {
                            task_state_status_opt(&previous.state).unwrap_or(TaskStatus::Pending) as usize
                        });
                    match previous_status {
                        None => {
                            insert_sorted(&mut self.state.task_ids, value.base.id);
                            insert_sorted(
                                &mut self.state.task_ids_by_status[status],
                                value.base.id,
                            );
                        }
                        Some(previous) if previous != status => {
                            remove_sorted(
                                &mut self.state.task_ids_by_status[previous],
                                value.base.id,
                            );
                            insert_sorted(
                                &mut self.state.task_ids_by_status[status],
                                value.base.id,
                            );
                        }
                        _ => {}
                    }
                    self.state.tasks.insert(JsKey::new(value.base.id), value.clone());
                    self.next_id = self.next_id.max(value.base.id + 1.0);
                }
                StorageWrite::Submission { value } => {
                    self.state
                        .record_types
                        .insert(JsKey::new(value.base.id), TableName::Submission);
                    let status = value.status() as usize;
                    let previous = self.state.submissions.get(&JsKey::new(value.base.id));
                    let previous_status = previous.map(|previous| previous.status() as usize);
                    let previous_request = previous.and_then(|previous| {
                        previous
                            .base
                            .request_id
                            .clone()
                            .map(|request_id| (previous.base.conversation_id, request_id))
                    });
                    match previous_status {
                        None => {
                            insert_sorted(&mut self.state.submission_ids, value.base.id);
                            insert_sorted(
                                &mut self.state.submission_ids_by_status[status],
                                value.base.id,
                            );
                        }
                        Some(previous) if previous != status => {
                            remove_sorted(
                                &mut self.state.submission_ids_by_status[previous],
                                value.base.id,
                            );
                            insert_sorted(
                                &mut self.state.submission_ids_by_status[status],
                                value.base.id,
                            );
                        }
                        _ => {}
                    }
                    if let Some((conversation_id, request_id)) = previous_request {
                        let should_remove = match self
                            .state
                            .submission_ids_by_request
                            .get_mut(&JsKey::new(conversation_id))
                        {
                            Some(requests) if requests.get(&request_id) == Some(&value.base.id) => {
                                requests.remove(&request_id);
                                requests.is_empty()
                            }
                            _ => false,
                        };
                        if should_remove {
                            self.state
                                .submission_ids_by_request
                                .remove(&JsKey::new(conversation_id));
                        }
                    }
                    self.state.submissions.insert(JsKey::new(value.base.id), value.clone());
                    if let Some(request_id) = &value.base.request_id {
                        self.state
                            .submission_ids_by_request
                            .entry(JsKey::new(value.base.conversation_id))
                            .or_default()
                            .insert(request_id.clone(), value.base.id);
                    }
                    self.next_id = self.next_id.max(value.base.id + 1.0);
                }
                StorageWrite::DocumentCopy { .. } => {}
                StorageWrite::DocumentCreate { .. }
                | StorageWrite::DocumentChange { .. }
                | StorageWrite::DocumentRetire { .. } => {}
            }
        }
        self.apply_document_actions(document_actions, seq);
        self.next_seq = seq + 1.0;
    }

    /// `mintId` (memory.ts:429-433).
    pub fn mint_id(&mut self) -> Result<Id, MemoryStorageError> {
        self.assert_open()?;
        if !is_safe_integer(self.next_id) {
            return Err(MemoryStorageError::error("ID space is exhausted"));
        }
        let id = self.next_id;
        self.next_id += 1.0;
        Ok(id)
    }

    pub fn conversation(
        &self,
        id: &Value,
        _context: &Ctx,
    ) -> Result<Option<ConversationRecord>, MemoryStorageError> {
        self.assert_open()?;
        Ok(JsKey::from_value(id).and_then(|key| self.state.conversations.get(&key).cloned()))
    }

    pub fn scan_conversations(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<ConversationRecord>, MemoryStorageError> {
        self.assert_open()?;
        let ids: &[Id] = match query.get("ownerTaskId") {
            Some(owner_task_id) => JsKey::from_value(owner_task_id)
                .and_then(|key| self.state.conversation_ids_by_owner_task.get(&key))
                .map(|ids| ids.as_slice())
                .unwrap_or(&[]),
            None => match query.get("ownerConversationId") {
                Some(owner_conversation_id) => JsKey::from_value(owner_conversation_id)
                    .and_then(|key| self.state.conversation_ids_by_owner_conversation.get(&key))
                    .map(|ids| ids.as_slice())
                    .unwrap_or(&[]),
                None => &self.state.conversation_ids,
            },
        };
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(MemoryStorageError::Request)?;
        let mut values: Vec<ConversationRecord> = Vec::new();
        for index in scan_indexes(ids, &start) {
            if (values.len() as f64) > limit {
                break;
            }
            let Some(value) = self.state.conversations.get(&JsKey::new(ids[index])) else {
                continue;
            };
            if let Some(owner_conversation_id) = query.get("ownerConversationId") {
                let is_equal = match (value.owner, owner_conversation_id.as_f64()) {
                    (Some(owner), Some(expected)) => owner.conversation_id == expected,
                    _ => false,
                };
                if !is_equal {
                    continue;
                }
            }
            values.push(value.clone());
        }
        page(&values, limit, Some(start.order))
    }

    pub fn entry(
        &self,
        id: &Value,
        _context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, MemoryStorageError> {
        self.assert_open()?;
        let Some(key) = JsKey::from_value(id) else { return Ok(None) };
        let Some(entry) = self.state.entries.get(&key) else { return Ok(None) };
        let commit_seq = self.state.entry_commit_seqs.get(&key).copied().unwrap_or(0.0);
        Ok(Some(EntryWithCommitSeq { entry: entry.clone(), commit_seq }))
    }

    pub fn entry_scoped(
        &self,
        conversation_id: &Value,
        id: &Value,
        _context: &Ctx,
    ) -> Result<Option<EntryWithCommitSeq>, MemoryStorageError> {
        self.assert_open()?;
        let Some(id) = id.as_f64() else {
            return Err(MemoryStorageError::request(
                "Storage.entry() requires an entry ID",
            ));
        };
        let conversation = self.resolve_conversation_key(Some(conversation_id))?;
        let mut visible = VisibleEntries::new(&self.state, conversation, id, id);
        match visible.next() {
            Some(Ok(entry)) => {
                let commit_seq =
                    self.state.entry_commit_seqs.get(&JsKey::new(id)).copied().unwrap_or(0.0);
                Ok(Some(EntryWithCommitSeq { entry: entry.clone(), commit_seq }))
            }
            Some(Err(error)) => Err(error),
            None => Ok(None),
        }
    }

    pub fn find_latest_head_marker(
        &self,
        conversation_id: Option<&Value>,
        at_or_before_entry_id: Option<Id>,
        _context: &Ctx,
    ) -> Result<Option<EntryRecord>, MemoryStorageError> {
        self.assert_open()?;
        let mut current_id = self.resolve_conversation_key(conversation_id)?;
        let mut upper_entry_id = at_or_before_entry_id.unwrap_or(f64::INFINITY);
        loop {
            let ids = self
                .state
                .head_entry_ids
                .get(&current_id)
                .map(|ids| ids.as_slice())
                .unwrap_or(&[]);
            let index = upper_bound(ids, upper_entry_id) as isize - 1;
            if index >= 0 {
                if let Some(entry) = self.state.entries.get(&JsKey::new(ids[index as usize])) {
                    return Ok(Some(entry.clone()));
                }
            }
            let Some(conversation) = self.state.conversations.get(&current_id) else {
                return Err(MemoryStorageError::error(DANGLING_PARENT_MESSAGE));
            };
            let Some(parent) = conversation.parent else { return Ok(None) };
            upper_entry_id = upper_entry_id.min(parent.at);
            current_id = JsKey::new(parent.conversation_id);
        }
    }

    /// `scanEntries` (memory.ts:518-541).
    pub fn scan_entries(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<EntryRecord>, MemoryStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Descending)
            .map_err(MemoryStorageError::Request)?;
        let order = start.order;
        let mut min_entry_id = query.get("minEntryId").and_then(Value::as_f64);
        let mut max_entry_id = query.get("maxEntryId").and_then(Value::as_f64);
        if let Some(after) = start.after {
            if order == ScanOrder::Descending {
                max_entry_id = Some(match max_entry_id {
                    Some(max) => max.min(after - 1.0),
                    None => after - 1.0,
                });
            }
            if order == ScanOrder::Ascending {
                min_entry_id = Some(match min_entry_id {
                    Some(min) => min.max(after + 1.0),
                    None => after + 1.0,
                });
            }
        }
        let conversation_id = query.get("conversationId");
        let mut visible: Vec<EntryRecord> = Vec::new();
        if order == ScanOrder::Descending {
            let conversation = self.resolve_conversation_key(conversation_id)?;
            let mut entries = VisibleEntries::new(
                &self.state,
                conversation,
                min_entry_id.unwrap_or(f64::NEG_INFINITY),
                max_entry_id.unwrap_or(f64::INFINITY),
            );
            for entry in entries.by_ref() {
                match entry {
                    Ok(entry) => {
                        visible.push(entry.clone());
                        if (visible.len() as f64) > limit {
                            break;
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        } else {
            let entries = self.visible_entries_ascending(
                conversation_id,
                min_entry_id.unwrap_or(f64::NEG_INFINITY),
                max_entry_id.unwrap_or(f64::INFINITY),
            )?;
            for entry in entries {
                visible.push(entry.clone());
                if (visible.len() as f64) > limit {
                    break;
                }
            }
        }
        page(&visible, limit, Some(order))
    }

    /// `task` (memory.ts:543-547).
    pub fn task(
        &self,
        id: &Value,
        _context: &Ctx,
    ) -> Result<Option<StoredTask>, MemoryStorageError> {
        self.assert_open()?;
        Ok(JsKey::from_value(id).and_then(|key| self.state.tasks.get(&key).cloned()))
    }

    /// `scanTasks` (memory.ts:549-569).
    pub fn scan_tasks(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<StoredTask>, MemoryStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(MemoryStorageError::Request)?;
        let ids: &[Id] = match query.get("status") {
            None => &self.state.task_ids,
            Some(status) => match status.as_str().and_then(task_status_from_str) {
                Some(status) => self.state.task_ids_by_status[status as usize].as_slice(),
                None => return Err(MemoryStorageError::error(UNKNOWN_STATUS_MESSAGE)),
            },
        };
        let mut values: Vec<StoredTask> = Vec::new();
        for index in scan_indexes(ids, &start) {
            if (values.len() as f64) > limit {
                break;
            }
            let Some(value) = self.state.tasks.get(&JsKey::new(ids[index])) else {
                continue;
            };
            if let Some(expected) = query.get("conversationId") {
                let is_equal = match expected.as_f64() {
                    Some(expected) => value.base.conversation_id == expected,
                    None => false,
                };
                if !is_equal {
                    continue;
                }
            }
            if let Some(expected) = query.get("kind") {
                let is_equal = expected.as_str() == Some(value.base.kind.as_str());
                if !is_equal {
                    continue;
                }
            }
            if let Some(expected) = query.get("abortRequested") {
                let is_equal = expected.as_bool() == Some(value.base.abort_requested);
                if !is_equal {
                    continue;
                }
            }
            if let Some(expected) = query.get("background") {
                let is_equal = expected.as_bool() == Some(value.base.background);
                if !is_equal {
                    continue;
                }
            }
            values.push(value.clone());
        }
        page(&values, limit, Some(start.order))
    }

    /// `submission` (memory.ts:571-575).
    pub fn submission(
        &self,
        id: &Value,
        _context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, MemoryStorageError> {
        self.assert_open()?;
        Ok(JsKey::from_value(id).and_then(|key| self.state.submissions.get(&key).cloned()))
    }

    /// `scanSubmissions` (memory.ts:577-595).
    pub fn scan_submissions(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<SubmissionRecord>, MemoryStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(MemoryStorageError::Request)?;
        let ids: &[Id] = match query.get("status") {
            None => &self.state.submission_ids,
            Some(status) => match status.as_str().and_then(submission_status_from_str) {
                Some(status) => self.state.submission_ids_by_status[status as usize].as_slice(),
                None => return Err(MemoryStorageError::error(UNKNOWN_STATUS_MESSAGE)),
            },
        };
        let mut values: Vec<SubmissionRecord> = Vec::new();
        for index in scan_indexes(ids, &start) {
            if (values.len() as f64) > limit {
                break;
            }
            let Some(value) = self.state.submissions.get(&JsKey::new(ids[index])) else {
                continue;
            };
            if let Some(expected) = query.get("conversationId") {
                let is_equal = match expected.as_f64() {
                    Some(expected) => value.base.conversation_id == expected,
                    None => false,
                };
                if !is_equal {
                    continue;
                }
            }
            values.push(value.clone());
        }
        page(&values, limit, Some(start.order))
    }

    /// `submissionByRequest` (memory.ts:597-606).
    pub fn submission_by_request(
        &self,
        conversation_id: &Value,
        request_id: &Value,
        _context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, MemoryStorageError> {
        self.assert_open()?;
        let id = JsKey::from_value(conversation_id)
            .and_then(|key| self.state.submission_ids_by_request.get(&key))
            .and_then(|requests| match request_id.as_str() {
                Some(request_id) => requests.get(request_id).copied(),
                None => None,
            });
        Ok(id.and_then(|id| self.state.submissions.get(&JsKey::new(id)).cloned()))
    }

    /// `findDocument` (memory.ts:608-623).
    pub fn find_document(
        &self,
        address: &DocumentAddress,
        at: DocumentPoint,
        _context: &Ctx,
    ) -> Result<Option<DocumentRecord>, MemoryStorageError> {
        self.assert_open()?;
        let index = self
            .state
            .document_addresses
            .get(&address_key(&address.kind, &address.scope, address.key.as_deref()));
        if at == DocumentPoint::Current {
            return Ok(index
                .and_then(|index| index.current_id)
                .and_then(|id| self.state.documents.get(&JsKey::new(id)))
                .map(|stored| stored.record.clone()));
        }
        if let Some(index) = index {
            for id in &index.ids {
                let Some(stored) = self.state.documents.get(&JsKey::new(*id)) else { continue };
                if is_alive_at(&stored.record, &at) {
                    return Ok(Some(stored.record.clone()));
                }
            }
        }
        Ok(None)
    }

    pub fn document(
        &self,
        id: &Value,
        at: DocumentPoint,
        _context: &Ctx,
    ) -> Result<Option<StoredDocument>, MemoryStorageError> {
        self.assert_open()?;
        let Some(id) = JsKey::from_value(id).map(|key| key.0) else { return Ok(None) };
        let Some(stored) = self.materialize_document(id, &at)? else { return Ok(None) };
        Ok(Some(StoredDocument {
            record: stored.record,
            version: stored.version,
            value: stored.value,
            deltas_since_base: stored.deltas_since_base,
        }))
    }

    /// `scanDocuments` (memory.ts:638-655).
    pub fn scan_documents(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<DocumentRecord>, MemoryStorageError> {
        self.assert_open()?;
        let default_scope = Value::Null;
        let scope = query.get("scope").unwrap_or(&default_scope);
        let ids: &[Id] = self
            .state
            .document_ids_by_scope
            .get(&scope_key_from_value(scope))
            .map(|ids| ids.as_slice())
            .unwrap_or(&[]);
        let after = cursor_id(cursor)?;
        let start = match after {
            None => 0,
            Some(after) => upper_bound(ids, after),
        };
        let at = query.get("at");
        let mut values: Vec<DocumentRecord> = Vec::new();
        let mut index = start;
        while index < ids.len() && (values.len() as f64) <= limit {
            let Some(stored) = self.state.documents.get(&JsKey::new(ids[index])) else {
                index += 1;
                continue;
            };
            let record = &stored.record;
            index += 1;
            if let Some(expected) = query.get("kind") {
                let is_equal = expected.as_str() == Some(record.kind.as_str());
                if !is_equal {
                    continue;
                }
            }
            if is_alive_at_query(record, at) {
                values.push(record.clone());
            }
        }
        page(&values, limit, None)
    }

    /// `close` (memory.ts:657-659).
    pub fn close(&mut self, _context: &Ctx) {
        self.closed = true;
    }

    /// `materializeDocument` (memory.ts:661-678).
    fn materialize_document(
        &self,
        id: Id,
        at: &DocumentPoint,
    ) -> Result<Option<MaterializedDocument>, MemoryStorageError> {
        let Some(stored) = self.state.documents.get(&JsKey::new(id)) else {
            return Ok(None);
        };
        if !matches!(at, DocumentPoint::Current) && is_current_only(&stored.record) {
            return Err(MemoryStorageError::request(format!(
                "Document {} does not retain historical content",
                js_number_to_string(id)
            )));
        }
        if !is_alive_at(&stored.record, at) {
            return Ok(None);
        }
        let revisions: Vec<&DocumentRevision> = match at {
            DocumentPoint::Current => stored.revisions.iter().collect(),
            DocumentPoint::Seq(seq) => {
                stored.revisions.iter().filter(|revision| revision.seq <= *seq).collect()
            }
        };
        let mut base_index = revisions.len() as isize - 1;
        while base_index >= 0
            && !matches!(revisions[base_index as usize].content, DocumentContent::Base { .. })
        {
            base_index -= 1;
        }
        let Ok(base_index) = usize::try_from(base_index) else {
            return Err(MemoryStorageError::error(format!(
                "Document {} is missing a required base",
                js_number_to_string(id)
            )));
        };
        let (base_version, base_value) = match &revisions[base_index].content {
            DocumentContent::Base { version, value } => (*version, value),
            _ => {
                return Err(MemoryStorageError::error(format!(
                    "Document {} is missing a required base",
                    js_number_to_string(id)
                )))
            }
        };
        let mut value = Value::Object(base_value.clone());
        let mut index = base_index + 1;
        while index < revisions.len() {
            let revision = revisions[index];
            let (delta_version, ops) = match &revision.content {
                DocumentContent::Delta { version, ops } => (*version, ops),
                _ => {
                    return Err(MemoryStorageError::error(format!(
                        "Document {} crosses a stored version boundary without a base",
                        js_number_to_string(id)
                    )))
                }
            };
            if delta_version != base_version {
                return Err(MemoryStorageError::error(format!(
                    "Document {} crosses a stored version boundary without a base",
                    js_number_to_string(id)
                )));
            }
            for op_value in ops {
                let op = assert_valid_op(op_value)
                    .map_err(|failure| MemoryStorageError::Error(failure.message()))?;
                value = apply_immutable(Some(value), std::slice::from_ref(&op))
                    .map_err(|failure| MemoryStorageError::Error(failure.message()))?;
            }
            index += 1;
        }
        let value = match value {
            Value::Object(map) => map,
            _ => {
                return Err(MemoryStorageError::error(format!(
                    "Document {} has a non-object value after replay",
                    js_number_to_string(id)
                )))
            }
        };
        Ok(Some(MaterializedDocument {
            record: stored.record.clone(),
            version: base_version,
            deltas_since_base: (revisions.len() - base_index - 1) as f64,
            value,
        }))
    }

    #[allow(dead_code)]
    fn visible_entries_descending(
        &self,
        conversation_id: JsKey,
        min_entry_id: f64,
        max_entry_id: f64,
    ) -> VisibleEntries<'_> {
        VisibleEntries::new(&self.state, conversation_id, min_entry_id, max_entry_id)
    }

    fn visible_entries_ascending(
        &self,
        conversation_id: Option<&Value>,
        min_entry_id: f64,
        max_entry_id: f64,
    ) -> Result<Vec<&EntryRecord>, MemoryStorageError> {
        let mut current_id = self.resolve_conversation_key(conversation_id)?;
        let mut segments: Vec<(JsKey, f64)> = Vec::new();
        let mut upper_entry_id = max_entry_id;
        loop {
            segments.push((current_id, upper_entry_id));
            let Some(conversation) = self.state.conversations.get(&current_id) else {
                return Err(MemoryStorageError::error(DANGLING_PARENT_MESSAGE));
            };
            let Some(parent) = conversation.parent else { break };
            upper_entry_id = upper_entry_id.min(parent.at);
            if upper_entry_id < min_entry_id {
                break;
            }
            current_id = JsKey::new(parent.conversation_id);
        }
        let mut out = Vec::new();
        for (segment_conversation, segment_upper) in segments.iter().rev() {
            let ids = self
                .state
                .entry_ids
                .get(segment_conversation)
                .map(|ids| ids.as_slice())
                .unwrap_or(&[]);
            for index in lower_bound(ids, min_entry_id)..ids.len() {
                let id = ids[index];
                if id > *segment_upper {
                    break;
                }
                if let Some(entry) = self.state.entries.get(&JsKey::new(id)) {
                    out.push(entry);
                }
            }
        }
        Ok(out)
    }

    /// `checkGlobalIds` (memory.ts:735-755).
    fn check_global_ids(&self, writes: &[StorageWrite]) -> Result<(), MemoryStorageError> {
        let mut claimed: HashMap<JsKey, TableName> = HashMap::new();
        for write in writes {
            let (table, id) = match write {
                StorageWrite::DocumentChange { .. } | StorageWrite::DocumentRetire { .. } => {
                    continue;
                }
                StorageWrite::DocumentCreate { record, .. }
                | StorageWrite::DocumentCopy { record, .. } => (TableName::Document, record.id),
                StorageWrite::Conversation { value } => (TableName::Conversation, value.id),
                StorageWrite::Entry { value } => (TableName::Entry, value.id),
                StorageWrite::Task { value } => (TableName::Task, value.base.id),
                StorageWrite::Submission { value } => (TableName::Submission, value.base.id),
            };
            let key = JsKey::new(id);
            let existing = self.state.record_types.get(&key).copied();
            let earlier = claimed.get(&key).copied();
            match table {
                TableName::Conversation | TableName::Entry | TableName::Document => {
                    if let Some(existing) = existing {
                        return Err(MemoryStorageError::error(format!(
                            "ID {} already belongs to {}",
                            js_number_to_string(id),
                            existing.as_str()
                        )));
                    }
                    if earlier.is_some() {
                        return Err(MemoryStorageError::error(format!(
                            "ID {} is written more than once",
                            js_number_to_string(id)
                        )));
                    }
                }
                TableName::Task | TableName::Submission => {
                    if existing.is_some() && existing != Some(table) {
                        return Err(MemoryStorageError::error(format!(
                            "ID {} already belongs to {}",
                            js_number_to_string(id),
                            existing.map(TableName::as_str).unwrap_or_default()
                        )));
                    }
                    if earlier.is_some() && earlier != Some(table) {
                        return Err(MemoryStorageError::error(format!(
                            "ID {} is written as two record types",
                            js_number_to_string(id)
                        )));
                    }
                }
            }
            claimed.insert(key, table);
        }
        Ok(())
    }

    fn prepare_document_actions(
        &self,
        writes: &[StorageWrite],
    ) -> Result<Vec<(Id, DocumentAction)>, MemoryStorageError> {
        let mut actions: Vec<(Id, DocumentAction)> = Vec::new();
        for write in writes {
            let (id, command) = match write {
                StorageWrite::DocumentCreate { record, content } => {
                    (record.id, DocumentCommand::Create(record, content))
                }
                StorageWrite::DocumentChange { id, content } => {
                    (*id, DocumentCommand::Change(content))
                }
                StorageWrite::DocumentRetire { id } => (*id, DocumentCommand::Retire),
                _ => continue,
            };
            let position = match actions.iter().position(|(existing, _)| *existing == id) {
                Some(position) => position,
                None => {
                    actions.push((
                        id,
                        DocumentAction { create: None, content: None, retire: false },
                    ));
                    actions.len() - 1
                }
            };
            let action = &mut actions[position].1;
            match command {
                DocumentCommand::Create(record, content) => {
                    if action.create.is_some() || action.content.is_some() {
                        return Err(MemoryStorageError::error(format!(
                            "Document {} has more than one content command",
                            js_number_to_string(id)
                        )));
                    }
                    action.create = Some((record.clone(), content.clone()));
                    action.content = Some(content.clone());
                }
                DocumentCommand::Change(content) => {
                    if action.content.is_some() {
                        return Err(MemoryStorageError::error(format!(
                            "Document {} has more than one content command",
                            js_number_to_string(id)
                        )));
                    }
                    action.content = Some(content.clone());
                }
                DocumentCommand::Retire => {
                    if action.retire {
                        return Err(MemoryStorageError::error(format!(
                            "Document {} is retired more than once",
                            js_number_to_string(id)
                        )));
                    }
                    action.retire = true;
                }
            }
        }
        Ok(actions)
    }

    /// `checkDocumentActions` (memory.ts:790-817).
    fn check_document_actions(
        &self,
        actions: &[(Id, DocumentAction)],
    ) -> Result<(), MemoryStorageError> {
        let mut live_counts: Vec<(String, f64)> = Vec::new();
        for (id, action) in actions {
            let existing = self.state.documents.get(&JsKey::new(*id));
            if action.create.is_none() && existing.is_none() {
                return Err(MemoryStorageError::error(format!(
                    "Unknown document: {}",
                    js_number_to_string(*id)
                )));
            }
            if action.create.is_some() && existing.is_some() {
                return Err(MemoryStorageError::error(format!(
                    "Document {} already exists",
                    js_number_to_string(*id)
                )));
            }
            if existing.map(|stored| stored.record.retired_at.is_some()).unwrap_or(false) {
                return Err(MemoryStorageError::error(format!(
                    "Document {} is retired",
                    js_number_to_string(*id)
                )));
            }
            let previous = existing.and_then(|stored| stored.revisions.last());
            if let Some(DocumentContent::Delta { version, .. }) = &action.content {
                let Some(previous) = previous else {
                    return Err(MemoryStorageError::error(format!(
                        "Document {} delta has no base",
                        js_number_to_string(*id)
                    )));
                };
                if previous.version() != *version {
                    return Err(MemoryStorageError::error(format!(
                        "Document {} version transition requires a base",
                        js_number_to_string(*id)
                    )));
                }
            }

            let key = match (&action.create, existing) {
                (Some((create, _)), _) => record_address_key(create),
                (None, Some(stored)) => record_address_key(&stored.record),
                (None, None) => {
                    return Err(MemoryStorageError::error(format!(
                        "Unknown document: {}",
                        js_number_to_string(*id)
                    )))
                }
            };
            let current_id =
                self.state.document_addresses.get(&key).and_then(|index| index.current_id);
            let mut live = match live_counts.iter().find(|(existing, _)| *existing == key) {
                Some((_, live)) => *live,
                None => match current_id {
                    None => 0.0,
                    Some(_) => 1.0,
                },
            };
            if action.retire && current_id == Some(*id) {
                live -= 1.0;
            }
            if action.create.is_some() && !action.retire {
                live += 1.0;
            }
            match live_counts.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, stored)) => *stored = live,
                None => live_counts.push((key, live)),
            }
        }

        for (_, live) in &live_counts {
            if *live > 1.0 {
                return Err(MemoryStorageError::error(
                    "Document address already has a current incarnation",
                ));
            }
        }
        Ok(())
    }

    /// `applyDocumentActions` (memory.ts:819-861).
    fn apply_document_actions(&mut self, actions: &[(Id, DocumentAction)], seq: Seq) {
        for (id, action) in actions {
            if let Some((create, content)) = &action.create {
                let mut record = create.clone();
                record.created_at = seq;
                if action.retire {
                    record.retired_at = Some(seq);
                }
                let stored = StoredDocumentState {
                    record: record.clone(),
                    revisions: vec![DocumentRevision { content: content.clone(), seq }],
                };
                self.state.record_types.insert(JsKey::new(*id), TableName::Document);
                self.state.documents.insert(JsKey::new(*id), stored);

                let key = record_address_key(&record);
                let address = self.state.document_addresses.entry(key).or_default();
                insert_sorted(&mut address.ids, *id);

                let scope_ids =
                    self.state.document_ids_by_scope.entry(scope_key(&record.scope)).or_default();
                insert_sorted(scope_ids, *id);
                self.next_id = self.next_id.max(*id + 1.0);
            } else if let Some(content) = &action.content {
                if let Some(stored) = self.state.documents.get_mut(&JsKey::new(*id)) {
                    let revision = DocumentRevision { content: content.clone(), seq };
                    if matches!(content, DocumentContent::Base { .. })
                        && is_current_only(&stored.record)
                    {
                        stored.revisions = vec![revision];
                    } else {
                        stored.revisions.push(revision);
                    }
                }
            }

            if let Some(stored) = self.state.documents.get_mut(&JsKey::new(*id)) {
                if action.retire && action.create.is_none() {
                    stored.record.retired_at = Some(seq);
                }
                if action.retire && is_current_only(&stored.record) {
                    stored.revisions.clear();
                }
                if action.create.is_some() || action.retire {
                    let key = record_address_key(&stored.record);
                    if let Some(address) = self.state.document_addresses.get_mut(&key) {
                        if action.retire && address.current_id == Some(*id) {
                            address.current_id = None;
                        }
                        if action.create.is_some() && !action.retire {
                            address.current_id = Some(*id);
                        }
                    }
                }
            }
        }
    }
}

enum DocumentCommand<'a> {
    Create(&'a DocumentRecord, &'a DocumentContent),
    Change(&'a DocumentContent),
    Retire,
}

pub fn task_state_status_opt(state: &TaskState) -> Option<TaskStatus> {
    match state {
        TaskState::Pending { .. } => Some(TaskStatus::Pending),
        TaskState::Running { .. } => Some(TaskStatus::Running),
        TaskState::Waiting { .. } => Some(TaskStatus::Waiting),
        TaskState::Sleeping { .. } => Some(TaskStatus::Sleeping),
        TaskState::Completing { .. } => Some(TaskStatus::Completing),
        TaskState::Terminal { .. } => Some(TaskStatus::Terminal),
        TaskState::Raw(value) => value.get("status").and_then(Value::as_str).and_then(task_status_from_str),
    }
}

pub fn task_state_status(state: &TaskState) -> TaskStatus {
    task_state_status_opt(state).unwrap_or(TaskStatus::Pending)
}

fn task_status_from_str(status: &str) -> Option<TaskStatus> {
    match status {
        "pending" => Some(TaskStatus::Pending),
        "running" => Some(TaskStatus::Running),
        "waiting" => Some(TaskStatus::Waiting),
        "sleeping" => Some(TaskStatus::Sleeping),
        "completing" => Some(TaskStatus::Completing),
        "terminal" => Some(TaskStatus::Terminal),
        _ => None,
    }
}

fn submission_status_from_str(status: &str) -> Option<SubmissionStatus> {
    match status {
        "queued" => Some(SubmissionStatus::Queued),
        "placed" => Some(SubmissionStatus::Placed),
        "done" => Some(SubmissionStatus::Done),
        "unanswered" => Some(SubmissionStatus::Unanswered),
        _ => None,
    }
}

fn is_alive_at_query(record: &DocumentRecord, at: Option<&Value>) -> bool {
    match at {
        Some(Value::String(text)) if text == "current" => record.retired_at.is_none(),
        Some(Value::Number(number)) => {
            let seq = number.as_f64().unwrap_or(f64::NAN);
            record.created_at <= seq && record.retired_at.map_or(true, |retired| seq < retired)
        }
        _ => false,
    }
}

struct VisibleEntries<'a> {
    state: &'a State,
    current_id: JsKey,
    min_entry_id: f64,
    upper_entry_id: f64,
    ids: &'a [Id],
    index: isize,
}

impl<'a> VisibleEntries<'a> {
    fn new(
        state: &'a State,
        conversation_id: JsKey,
        min_entry_id: f64,
        max_entry_id: f64,
    ) -> Self {
        let ids = state
            .entry_ids
            .get(&conversation_id)
            .map(|ids| ids.as_slice())
            .unwrap_or(&[]);
        let index = upper_bound(ids, max_entry_id) as isize - 1;
        VisibleEntries {
            state,
            current_id: conversation_id,
            min_entry_id,
            upper_entry_id: max_entry_id,
            ids,
            index,
        }
    }
}

impl<'a> Iterator for VisibleEntries<'a> {
    type Item = Result<&'a EntryRecord, MemoryStorageError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            while self.index >= 0 {
                let id = self.ids[self.index as usize];
                if id < self.min_entry_id {
                    self.index = -1;
                    break;
                }
                self.index -= 1;
                match self.state.entries.get(&JsKey::new(id)) {
                    Some(entry) => return Some(Ok(entry)),
                    None => continue,
                }
            }
            let Some(conversation) = self.state.conversations.get(&self.current_id) else {
                return Some(Err(MemoryStorageError::error(DANGLING_PARENT_MESSAGE)));
            };
            let Some(parent) = conversation.parent else { return None };
            self.upper_entry_id = self.upper_entry_id.min(parent.at);
            if self.upper_entry_id < self.min_entry_id {
                return None;
            }
            self.current_id = JsKey::new(parent.conversation_id);
            self.ids = self
                .state
                .entry_ids
                .get(&self.current_id)
                .map(|ids| ids.as_slice())
                .unwrap_or(&[]);
            self.index = upper_bound(self.ids, self.upper_entry_id) as isize - 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        ConversationParent, EntryRecord, SubmissionBase, SubmissionInput,
        SubmissionPayload, TaskRecordBase,
    };
    use serde_json::json;

    fn ctx() -> Ctx {
        Ctx {
            aborted: false,
            abort_reason: None,
            root_id: "test".to_string(),
            code_version: 0,
            principal: Value::Null,
        }
    }

    fn conversation(id: Id) -> StorageWrite {
        StorageWrite::Conversation {
            value: ConversationRecord { id, parent: None, owner: None },
        }
    }

    fn entry(id: Id, conversation_id: Id) -> StorageWrite {
        StorageWrite::Entry {
            value: EntryRecord {
                id,
                conversation_id,
                kind: "pi.user".to_string(),
                model: None,
                data: None,
                head: None,
                edits: None,
                by_task_id: None,
            },
        }
    }

    fn task(id: Id, status: &str, checkpoint: Value) -> StorageWrite {
        let state: TaskState = serde_json::from_value(json!({"status": status, "checkpoint": checkpoint}))
            .expect("state minimal");
        StorageWrite::Task {
            value: TaskRecord {
                base: TaskRecordBase {
                    trace: None,
                    links: None,
                    id,
                    conversation_id: 1.0,
                    kind: "gen".to_string(),
                    version: 1.0,
                    input: json!({"p": 1}),
                    owner: None,
                    background: false,
                    abort_requested: false,
                    abort_reason: None,
                    abandon_on_restart: None,
                    started_at: None,
                    ended_at: None,
                    restarts: None,
                },
                state,
                memos: None,
            },
        }
    }

    fn commit_ok(storage: &mut MemoryStorage, writes: Vec<StorageWrite>) -> Seq {
        storage
            .commit(&writes, |_| {}, &ctx())
            .expect("commit succeeded")
    }

    fn num(value: f64) -> Value {
        serde_json::Number::from_f64(value).map(Value::Number).expect("finite")
    }

    #[test]
    fn mint_id_start_from_two_and_ascending() {
        let mut storage = MemoryStorage::new();
        assert_eq!(storage.mint_id().expect("mint"), 2.0);
        assert_eq!(storage.mint_id().expect("mint"), 3.0);
    }

    #[test]
    fn commit_and_scan_conversation_ordered() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![conversation(5.0), conversation(2.0)]);
        let page = storage
            .scan_conversations(&json!({}), 10.0, None, &ctx())
            .expect("scan");
        let ids: Vec<Id> = page.items.iter().map(RecordId::record_id).collect();
        assert_eq!(ids, vec![2.0, 5.0]);
        assert!(page.next.is_none());
        // owner filter
        let page = storage
            .scan_conversations(&json!({"ownerTaskId": num(9.0)}), 10.0, None, &ctx())
            .expect("scan owner task");
        assert!(page.items.is_empty());
    }

    #[test]
    fn id_conflict_same_batch_and_cross_commit() {
        let mut storage = MemoryStorage::new();
        // same batch: conversation 5 + entry 5 → "written more than once"
        let error = storage
            .commit(&[conversation(5.0), entry(5.0, 1.0)], |_| {}, &ctx())
            .expect_err("conflict");
        assert_eq!(error.message(), "ID 5 is written more than once");
        commit_ok(&mut storage, vec![conversation(5.0)]);
        let error = storage
            .commit(&[entry(5.0, 1.0)], |_| {}, &ctx())
            .expect_err("cross-batch conflict");
        assert_eq!(error.message(), "ID 5 already belongs to conversation");
        let error = storage
            .commit(
                &[task(7.0, "pending", json!({})), submission_queued(7.0)],
                |_| {},
                &ctx(),
            )
            .expect_err("two-kind conflict");
        assert_eq!(error.message(), "ID 7 is written as two record types");
    }

    fn submission_queued(id: Id) -> StorageWrite {
        StorageWrite::Submission {
            value: SubmissionRecord {
                base: SubmissionBase {
                    trace: None,
                    id,
                    conversation_id: 1.0,
                    request_id: None,
                },
                payload: SubmissionPayload::Input(SubmissionInput::Queued),
            },
        }
    }

    #[test]
    fn sequence_commit_non_decreasing() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![conversation(1.0)]);
        let error = storage
            .prepare_commit(&[conversation(2.0)], Some(1.0))
            .expect_err("non-increasing seq");
        assert_eq!(error.message(), "Commit sequence 1 does not strictly increase");
        let error = storage
            .prepare_commit(&[conversation(2.0)], Some(0.5))
            .expect_err("fractional seq");
        assert_eq!(error.message(), "Commit sequence 0.5 does not strictly increase");
        let mut prepared = storage.prepare_commit(&[conversation(2.0)], None).expect("prepare");
        assert_eq!(prepared.seq, 2.0);
        assert_eq!(storage.apply_prepared(&mut prepared), 2.0);
        assert_eq!(storage.apply_prepared(&mut prepared), 2.0);
        assert_eq!(commit_ok(&mut storage, vec![conversation(3.0)]), 3.0);
    }

    #[test]
    fn fork_visibility_scan_and_marker() {
        let mut storage = MemoryStorage::new();
        commit_ok(
            &mut storage,
            vec![
                conversation(1.0),
                StorageWrite::Entry {
                    value: EntryRecord {
                        id: 2.0,
                        conversation_id: 1.0,
                        kind: "a".to_string(),
                        model: None,
                        data: None,
                        head: Some(2.0),
                        edits: None,
                        by_task_id: None,
                    },
                },
                entry(3.0, 1.0),
                StorageWrite::Conversation {
                    value: ConversationRecord {
                        id: 4.0,
                        parent: Some(ConversationParent { conversation_id: 1.0, at: 3.0 }),
                        owner: None,
                    },
                },
                entry(5.0, 4.0),
            ],
        );
        let page = storage
            .scan_entries(&json!({"conversationId": num(4.0)}), 10.0, None, &ctx())
            .expect("scan fork");
        let ids: Vec<Id> = page.items.iter().map(RecordId::record_id).collect();
        assert_eq!(ids, vec![5.0, 3.0, 2.0]);
        let page = storage
            .scan_entries(
                &json!({"conversationId": num(4.0), "order": "ascending"}),
                10.0,
                None,
                &ctx(),
            )
            .expect("scan fork asc");
        let ids: Vec<Id> = page.items.iter().map(RecordId::record_id).collect();
        assert_eq!(ids, vec![2.0, 3.0, 5.0]);
        let marker = storage
            .find_latest_head_marker(Some(&num(4.0)), None, &ctx())
            .expect("marker")
            .expect("exists");
        assert_eq!((marker.id, marker.head), (2.0, Some(2.0)));
        let marker = storage
            .find_latest_head_marker(Some(&num(4.0)), Some(1.0), &ctx())
            .expect("marker cutoff");
        assert!(marker.is_none());
        let found = storage.entry_scoped(&num(4.0), &num(2.0), &ctx()).expect("entry scoped");
        assert_eq!(found.expect("exists").entry.id, 2.0);
        assert!(storage.entry_scoped(&num(4.0), &num(9.0), &ctx()).expect("entry scoped").is_none());
    }

    #[test]
    fn shallow_parent_throws_error_message() {
        let mut storage = MemoryStorage::new();
        commit_ok(
            &mut storage,
            vec![StorageWrite::Conversation {
                value: ConversationRecord {
                    id: 5.0,
                    parent: Some(ConversationParent { conversation_id: 99.0, at: 2.0 }),
                    owner: None,
                },
            }],
        );
        let error = storage
            .find_latest_head_marker(Some(&num(5.0)), None, &ctx())
            .expect_err("dangling");
        assert_eq!(error.message(), DANGLING_PARENT_MESSAGE);
    }

    #[test]
    fn limit_zero_and_negative_throws_message_page_empty() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![conversation(1.0), conversation(2.0), conversation(3.0)]);
        let error = storage
            .scan_conversations(&json!({}), 0.0, None, &ctx())
            .expect_err("limit 0");
        assert_eq!(error.message(), EMPTY_PAGE_MESSAGE);
        let error = storage
            .scan_conversations(&json!({}), -1.0, None, &ctx())
            .expect_err("limit -1");
        assert_eq!(error.message(), EMPTY_PAGE_MESSAGE);
        // limit 2.5 → 2 item + cursor
        let page = storage
            .scan_conversations(&json!({}), 2.5, None, &ctx())
            .expect("limit 2.5");
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.next.expect("cursor").get("after"), Some(&num(2.0)));
    }

    #[test]
    fn unknown_status_throws_error_message() {
        let storage = MemoryStorage::new();
        let error = storage
            .scan_tasks(&json!({"status": "bogus"}), 10.0, None, &ctx())
            .expect_err("status bogus");
        assert_eq!(error.message(), UNKNOWN_STATUS_MESSAGE);
    }

    #[test]
    fn task_moves_index_status() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![conversation(1.0), task(3.0, "pending", json!({"n": 1}))]);
        commit_ok(&mut storage, vec![task(3.0, "running", json!({"n": 2}))]);
        let page = storage
            .scan_tasks(&json!({"status": "pending"}), 10.0, None, &ctx())
            .expect("scan pending");
        assert!(page.items.is_empty());
        let page = storage
            .scan_tasks(&json!({"status": "running"}), 10.0, None, &ctx())
            .expect("scan running");
        assert_eq!(page.items.len(), 1);
        let task = storage.task(&num(3.0), &ctx()).expect("task").expect("exists");
        assert!(matches!(task.state, TaskState::Running { .. }));
    }

    #[test]
    fn submission_request_dedup_and_clean_clean() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![conversation(1.0), submission_queued(5.0)]);
        commit_ok(
            &mut storage,
            vec![StorageWrite::Submission {
                value: SubmissionRecord {
                    base: SubmissionBase {
                        trace: None,
                        id: 5.0,
                        conversation_id: 1.0,
                        request_id: Some("r1".to_string()),
                    },
                    payload: SubmissionPayload::Input(SubmissionInput::Queued),
                },
            }],
        );
        let found = storage
            .submission_by_request(&num(1.0), &json!("r1"), &ctx())
            .expect("byRequest")
            .expect("exists");
        assert_eq!(found.base.id, 5.0);
        commit_ok(&mut storage, vec![submission_queued(5.0)]);
        assert!(storage
            .submission_by_request(&num(1.0), &json!("r1"), &ctx())
            .expect("byRequest")
            .is_none());
        let with_request = |id: Id, request: &str| StorageWrite::Submission {
            value: SubmissionRecord {
                base: SubmissionBase {
                    trace: None,
                    id,
                    conversation_id: 1.0,
                    request_id: Some(request.to_string()),
                },
                payload: SubmissionPayload::Input(SubmissionInput::Queued),
            },
        };
        commit_ok(&mut storage, vec![with_request(6.0, "r2")]);
        commit_ok(&mut storage, vec![with_request(7.0, "r2")]);
        let found = storage
            .submission_by_request(&num(1.0), &json!("r2"), &ctx())
            .expect("byRequest")
            .expect("exists");
        assert_eq!(found.base.id, 7.0);
    }

    fn document_create(id: Id, kind: &str, scope: DocumentScope, history: Option<DocumentHistory>) -> StorageWrite {
        StorageWrite::DocumentCreate {
            record: DocumentRecord {
                id,
                kind: kind.to_string(),
                key: None,
                created_at: 0.0,
                retired_at: None,
                scope,
                history,
                fork: None,
            },
            content: DocumentContent::Base {
                version: 1.0,
                value: serde_json::from_value(json!({"n": 0})).expect("object"),
            },
        }
    }

    #[test]
    fn document_delta_materialization_and_transition_version() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![document_create(10.0, "notes", DocumentScope::Session, None)]);
        let delta = |n: f64| StorageWrite::DocumentChange {
            id: 10.0,
            content: DocumentContent::Delta {
                version: 1.0,
                ops: vec![json!(["s", ["n"], n])],
            },
        };
        commit_ok(&mut storage, vec![delta(42.0)]);
        let document = storage.document(&num(10.0), DocumentPoint::Current, &ctx()).expect("doc").expect("exists");
        assert_eq!(document.value.get("n").and_then(Value::as_f64), Some(42.0));
        assert_eq!(document.deltas_since_base, 1.0);
        let error = storage
            .commit(
                &[StorageWrite::DocumentChange {
                    id: 10.0,
                    content: DocumentContent::Delta {
                        version: 5.0,
                        ops: vec![],
                    },
                }],
                |_| {},
                &ctx(),
            )
            .expect_err("transition");
        assert_eq!(error.message(), "Document 10 version transition requires a base");
        let error = storage
            .document(&num(10.0), DocumentPoint::Seq(1.0), &ctx())
            .expect_err("historical");
        assert_eq!(error.message(), "Document 10 does not retain historical content");
    }

    #[test]
    fn document_retire_and_recreation_address() {
        let mut storage = MemoryStorage::new();
        commit_ok(&mut storage, vec![document_create(30.0, "notes", DocumentScope::Session, None)]);
        commit_ok(&mut storage, vec![StorageWrite::DocumentRetire { id: 30.0 }]);
        assert!(storage
            .document(&num(30.0), DocumentPoint::Current, &ctx())
            .expect("doc")
            .is_none());
        commit_ok(&mut storage, vec![document_create(31.0, "notes", DocumentScope::Session, None)]);
        let error = storage
            .commit(&[document_create(30.0, "notes", DocumentScope::Session, None)], |_| {}, &ctx())
            .expect_err("id already in use");
        assert_eq!(error.message(), "ID 30 already belongs to document");
        let page = storage
            .scan_documents(&json!({"scope": {"kind": "session"}, "at": num(1.0)}), 10.0, None, &ctx())
            .expect("scan point 1");
        let ids: Vec<Id> = page.items.iter().map(RecordId::record_id).collect();
        assert_eq!(ids, vec![30.0]);
    }

    #[test]
    fn copy_document_rejected_with_message_wrapper() {
        let mut storage = MemoryStorage::new();
        commit_ok(
            &mut storage,
            vec![document_create(
                10.0,
                "notes",
                DocumentScope::Conversation { conversation_id: 1.0 },
                Some(DocumentHistory::Rewindable),
            )],
        );
        // mismatch kind
        let copy = |id: Id, kind: &str, source: Id| StorageWrite::DocumentCopy {
            record: DocumentRecord {
                id,
                kind: kind.to_string(),
                key: None,
                created_at: 0.0,
                retired_at: None,
                scope: DocumentScope::Conversation { conversation_id: 1.0 },
                history: Some(DocumentHistory::Rewindable),
                fork: None,
            },
            source: crate::types::DocumentCopySource { id: source, at: DocumentPoint::Current },
        };
        let error = storage.commit(&[copy(11.0, "OTHER", 10.0)], |_| {}, &ctx()).expect_err("mismatch");
        assert_eq!(error.message(), "Document copy 11 was rejected");
        let error = storage.commit(&[copy(12.0, "notes", 777.0)], |_| {}, &ctx()).expect_err("source missing");
        assert_eq!(error.message(), "Document copy 12 was rejected");
        let error = storage
            .commit(
                &[document_create(
                    13.0,
                    "notes",
                    DocumentScope::Conversation { conversation_id: 1.0 },
                    Some(DocumentHistory::Rewindable),
                ), copy(14.0, "notes", 13.0)],
                |_| {},
                &ctx(),
            )
            .expect_err("source changed");
        assert_eq!(error.message(), "Document copy 14 was rejected");
        let copy_same_scope = |id: Id, scope: DocumentScope| StorageWrite::DocumentCopy {
            record: DocumentRecord {
                id,
                kind: "notes".to_string(),
                key: None,
                created_at: 0.0,
                retired_at: None,
                scope,
                history: Some(DocumentHistory::Rewindable),
                fork: None,
            },
            source: crate::types::DocumentCopySource { id: 10.0, at: DocumentPoint::Current },
        };
        let error = storage
            .commit(
                &[copy_same_scope(16.0, DocumentScope::Conversation { conversation_id: 1.0 })],
                |_| {},
                &ctx(),
            )
            .expect_err("duplicate address");
        assert_eq!(error.message(), "Document address already has a current incarnation");
        let mut prepared = storage
            .prepare_commit(
                &[copy_same_scope(15.0, DocumentScope::Conversation { conversation_id: 4.0 })],
                None,
            )
            .expect("prepare copy");
        assert!(matches!(prepared.writes[0], StorageWrite::DocumentCreate { .. }));
        storage.apply_prepared(&mut prepared);
        let document = storage.document(&num(15.0), DocumentPoint::Current, &ctx()).expect("doc").expect("exists");
        assert_eq!(document.value.get("n"), Some(&json!(0)));
        assert_eq!(document.version, 1.0);
    }

    #[test]
    fn storage_closed_rejects_all() {
        let mut storage = MemoryStorage::new();
        storage.close(&ctx());
        let error = storage.mint_id().expect_err("closed");
        assert_eq!(error.message(), "MemoryStorage is closed");
        let error = storage
            .conversation(&num(1.0), &ctx())
            .expect_err("closed read");
        assert_eq!(error.message(), "MemoryStorage is closed");
    }

    #[test]
    fn helper_slice_js_and_sorted() {
        let values = [1.0, 2.0, 3.0];
        assert_eq!(js_slice_from_zero(&values, 2.5), &[1.0, 2.0]);
        assert_eq!(js_slice_from_zero(&values, -1.0), &[1.0, 2.0]);
        assert_eq!(js_slice_from_zero(&values, -0.5), &[1.0, 2.0, 3.0][..0]);
        assert_eq!(js_slice_from_zero(&values, f64::NAN), &[1.0, 2.0, 3.0][..0]);
        let mut ids: Vec<Id> = Vec::new();
        for id in [5.0, 1.0, 3.0, 2.0] {
            insert_sorted(&mut ids, id);
        }
        assert_eq!(ids, vec![1.0, 2.0, 3.0, 5.0]);
        remove_sorted(&mut ids, 2.0);
        remove_sorted(&mut ids, 99.0);
        assert_eq!(ids, vec![1.0, 3.0, 5.0]);
        assert_eq!(lower_bound(&ids, 3.0), 1);
        assert_eq!(upper_bound(&ids, 3.0), 2);
    }

    #[test]
    fn key_js_same_value_zero() {
        assert_eq!(JsKey::new(0.0), JsKey::new(-0.0));
        let mut set = std::collections::HashSet::new();
        set.insert(JsKey::new(0.0));
        assert!(set.contains(&JsKey::new(-0.0)));
    }
}
