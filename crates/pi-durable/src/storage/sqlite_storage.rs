use std::collections::HashMap;

use pi_chord::delta::{apply as delta_apply, Op};
use pi_chord::errors::ChordFailure;
use pi_chord::sqlite::database::{SqliteDatabase, SqliteExecutor, SqliteValue};
use pi_chord::types::Ctx;
use serde_json::{json, Map, Value};

use crate::errors::StorageRequestError;
use crate::ids::{id_from_number, seq_from_number};
use crate::storage::scan::{next_cursor, scan_start, ScanOrder};
use crate::storage::sqlite::{apply_sqlite_migrations_for_schema, create_sqlite_migrations, create_sqlite_schema};
use crate::storage::memory::StoredTask;
use crate::types::{
    ConversationId, ConversationRecord, Cursor, DocumentAddress, DocumentContent, DocumentId,
    DocumentPoint, DocumentRecord, EntryId, EntryRecord, Id, JsonObject, Page, ScanOrder as ScanOrderType,
    Seq, StorageWrite, StoredDocument, SubmissionInput, SubmissionPayload, SubmissionRecord,
    SubmissionWrite,
};

#[derive(Debug, Clone, Default)]
pub struct SqliteStorageOptions {
    pub prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SqliteStorageError {
    pub message: String,
    pub request: bool,
}

impl SqliteStorageError {
    fn plain(message: impl Into<String>) -> Self {
        SqliteStorageError { message: message.into(), request: false }
    }
    fn request(message: impl Into<String>) -> Self {
        SqliteStorageError { message: message.into(), request: true }
    }
    fn from_chord(failure: &ChordFailure) -> Self {
        SqliteStorageError { message: failure.to_string(), request: false }
    }
}

impl From<StorageRequestError> for SqliteStorageError {
    fn from(error: StorageRequestError) -> Self {
        SqliteStorageError { message: error.message, request: true }
    }
}

/// `encodeJson` (storage.ts:73).
fn encode_json(value: &Value) -> String {
    pi_ai::jssemantics::js_json_stringify(value)
}

fn encode_indexed_string(value: &str) -> String {
    pi_ai::jssemantics::js_json_stringify(&Value::String(value.to_string()))
}

/// `cursorId` (storage.ts:77-83).
fn cursor_id(cursor: Option<&Cursor>) -> Result<Option<Id>, SqliteStorageError> {
    let Some(cursor) = cursor else { return Ok(None) };
    let Some(after) = cursor.get("after") else { return Ok(None) };
    let id = after.as_f64().ok_or_else(|| {
        SqliteStorageError::request("Invalid storage cursor")
    })?;
    if !(id.is_finite() && id.trunc() == id && id.abs() <= 9.007199254740991e15) {
        return Err(SqliteStorageError::request("Invalid storage cursor"));
    }
    Ok(Some(id_from_number(id)))
}

fn page<T: serde::ser::Serialize + Clone + RecordIdLike>(
    values: Vec<T>,
    limit: f64,
    order: Option<ScanOrderType>,
) -> Result<Page<T>, SqliteStorageError> {
    let items: Vec<T> = values.iter().take(limit.max(0.0) as usize).cloned().collect();
    if values.len() as f64 <= limit {
        return Ok(Page { items, next: None });
    }
    let order = order.unwrap_or(ScanOrderType::Ascending);
    let cursor = next_cursor(values[items.len() - 1].record_id(), order);
    let mut next = Map::new();
    next.insert(
        "after".to_string(),
        serde_json::Number::from_f64(cursor.after).map(Value::Number).unwrap_or(Value::Null),
    );
    next.insert("order".to_string(), Value::String(cursor.order.as_str().to_string()));
    Ok(Page { items, next: Some(next) })
}

pub trait RecordIdLike {
    fn record_id(&self) -> Id;
}

impl RecordIdLike for ConversationRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}
impl RecordIdLike for EntryRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}
impl RecordIdLike for StoredTask {
    fn record_id(&self) -> Id {
        self.base.id
    }
}
impl RecordIdLike for SubmissionRecord {
    fn record_id(&self) -> Id {
        self.base.id
    }
}

fn submission_status_text(value: &SubmissionRecord) -> &'static str {
    match &value.payload {
        SubmissionPayload::Input(input) => match input {
            SubmissionInput::Queued => "queued",
            SubmissionInput::Placed { .. } => "placed",
            SubmissionInput::Done { .. } => "done",
            SubmissionInput::Unanswered { .. } => "unanswered",
        },
        SubmissionPayload::Write(write) => match write {
            SubmissionWrite::Queued => "queued",
            SubmissionWrite::Done { .. } => "done",
            SubmissionWrite::Unanswered { .. } => "unanswered",
        },
    }
}
impl RecordIdLike for DocumentRecord {
    fn record_id(&self) -> Id {
        self.id
    }
}

struct ScanSql {
    clause: &'static str,
    param: f64,
    direction: &'static str,
}

fn scan_sql(start: &crate::storage::scan::ScanStart) -> ScanSql {
    match start.order {
        ScanOrder::Ascending => ScanSql {
            clause: "id > ?",
            param: start.after.unwrap_or(-1.0),
            direction: "ASC",
        },
        ScanOrder::Descending => ScanSql {
            clause: "id < ?",
            param: start.after.unwrap_or(f64::MAX),
            direction: "DESC",
        },
    }
}

/// `scopeColumns` (storage.ts:101-110).
fn scope_columns(scope: &crate::types::DocumentScope) -> (&'static str, f64) {
    match scope {
        crate::types::DocumentScope::Session => ("session", 0.0),
        crate::types::DocumentScope::Conversation { conversation_id } => ("conversation", *conversation_id),
        crate::types::DocumentScope::Task { task_id } => ("task", *task_id),
    }
}

/// `addressParts` (storage.ts:112-120).
struct AddressParts {
    kind: String,
    scope_kind: &'static str,
    owner_id: f64,
    family: f64,
    key_value: String,
}

fn address_parts_of_kind(address_kind: &str, scope: &crate::types::DocumentScope, key: Option<&str>) -> AddressParts {
    let (scope_kind, owner_id) = scope_columns(scope);
    let family = if key.is_none() { 0.0 } else { 1.0 };
    AddressParts {
        kind: encode_indexed_string(address_kind),
        scope_kind,
        owner_id,
        family,
        key_value: encode_indexed_string(key.unwrap_or("")),
    }
}

fn address_parts(address: &DocumentAddress) -> AddressParts {
    address_parts_of_kind(&address.kind, &address.scope, address.key.as_deref())
}

/// `addressKey` (storage.ts:122-125).
fn address_key(record: &DocumentRecord) -> String {
    let parts = address_parts_of_kind(&record.kind, &record.scope, record.key.as_deref());
    encode_json(&json!([
        parts.kind, parts.scope_kind, js_num(parts.owner_id), js_num(parts.family), parts.key_value,
    ]))
}

fn js_num(value: f64) -> Value {
    Value::Number(
        serde_json::from_str::<serde_json::Number>(&pi_ai::jssemantics::js_number_to_string(value))
            .unwrap_or_else(|_| serde_json::Number::from_f64(value).unwrap_or(serde_json::Number::from(0))),
    )
}

/// `isAliveAt` (storage.ts:127-130).
fn is_alive_at(record: &DocumentRecord, at: &DocumentPoint) -> bool {
    match at {
        DocumentPoint::Current => record.retired_at.is_none(),
        DocumentPoint::Seq(seq) => {
            record.created_at <= *seq
                && (record.retired_at.is_none() || *seq < record.retired_at.unwrap_or(f64::INFINITY))
        }
    }
}

/// `isCurrentOnly` (storage.ts:132-133).
fn is_current_only(record: &DocumentRecord) -> bool {
    !matches!(record.scope, crate::types::DocumentScope::Conversation { .. })
        || record.history == Some(crate::types::DocumentHistory::Latest)
}

/// `writeId` (storage.ts:135-149).
fn write_id(write: &StorageWrite) -> Option<Id> {
    match write {
        StorageWrite::Conversation { value } => Some(value.id),
        StorageWrite::Entry { value } => Some(value.id),
        StorageWrite::Task { value } => Some(value.base.id),
        StorageWrite::Submission { value } => Some(value.base.id),
        StorageWrite::DocumentCreate { record, .. } | StorageWrite::DocumentCopy { record, .. } => Some(record.id),
        StorageWrite::DocumentChange { .. } | StorageWrite::DocumentRetire { .. } => None,
    }
}

fn table_name_of(write: &StorageWrite) -> Option<&'static str> {
    match write {
        StorageWrite::Conversation { .. } => Some("conversation"),
        StorageWrite::Entry { .. } => Some("entry"),
        StorageWrite::Task { .. } => Some("task"),
        StorageWrite::Submission { .. } => Some("submission"),
        StorageWrite::DocumentCreate { .. } | StorageWrite::DocumentCopy { .. } => Some("document"),
        _ => None,
    }
}

fn row_text(row: &[SqliteValue], index: usize) -> Option<String> {
    row.get(index).and_then(|value| match value {
        SqliteValue::Text(text) => Some(text.clone()),
        _ => None,
    })
}

fn row_number(row: &[SqliteValue], index: usize) -> Option<f64> {
    row.get(index).and_then(|value| match value {
        SqliteValue::Number(number) => Some(*number),
        SqliteValue::BigInt(number) => Some(*number as f64),
        _ => None,
    })
}

fn row_number_from_text(row: &[SqliteValue], index: usize) -> Option<f64> {
    row.get(index).map(|value| match value {
        SqliteValue::Text(text) => text.parse::<f64>().unwrap_or(f64::NAN),
        SqliteValue::Number(number) => *number,
        SqliteValue::BigInt(number) => *number as f64,
        _ => f64::NAN,
    })
}

// ======================================================================
// SqliteStorage (storage.ts:152-959)
// ======================================================================

pub struct SqliteStorage {
    db: Box<dyn SqliteDatabase>,
    tables: Value,
    next_id: f64,
    closed: bool,
}

impl SqliteStorage {
    pub fn open(
        mut db: Box<dyn SqliteDatabase>,
        options: SqliteStorageOptions,
    ) -> Result<SqliteStorage, SqliteStorageError> {
        let schema = match create_sqlite_schema(options.prefix.as_deref()) {
            Ok(schema) => schema,
            Err(message) => return Err(SqliteStorageError::plain(message)),
        };
        let migrations = create_sqlite_migrations(&schema);
        if let Err(failure) = apply_sqlite_migrations_for_schema(&mut *db, &schema, &migrations) {
            let _ = db.close();
            return Err(SqliteStorageError::from_chord(&failure));
        }
        let metadata = match db.get(
            &format!(
                "SELECT next_id, next_seq FROM {} WHERE singleton = 1",
                schema
                    .get("tables")
                    .and_then(|tables| tables.get("durableMetadata"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
            ),
            &[],
        ) {
            Ok(metadata) => metadata,
            Err(failure) => {
                let _ = db.close();
                return Err(SqliteStorageError::from_chord(&failure));
            }
        };
        let Some(row) = metadata else {
            let _ = db.close();
            return Err(SqliteStorageError::plain("Durable SQLite metadata is missing"));
        };
        let Some(next_id) = row_number_from_text(&row, 0) else {
            let _ = db.close();
            return Err(SqliteStorageError::plain("Durable SQLite metadata is missing"));
        };
        Ok(SqliteStorage {
            tables: schema.get("tables").cloned().unwrap_or(Value::Null),
            db,
            next_id,
            closed: false,
        })
    }

    fn table(&self, key: &str) -> String {
        self.tables.get(key).and_then(Value::as_str).unwrap_or("").to_string()
    }

    fn assert_open(&self) -> Result<(), SqliteStorageError> {
        if self.closed {
            return Err(SqliteStorageError::plain("SqliteStorage is closed"));
        }
        Ok(())
    }

    // ── commit (storage.ts:187-212) ─────────────────────────────────────

    pub fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        _context: &Ctx,
    ) -> Result<Seq, SqliteStorageError> {
        self.assert_open()?;
        let document_actions = self.prepare_document_actions(writes)?;
        let candidate_next_id = self.candidate_next_id(writes);
        let mut committed_seq: Option<Seq> = None;
        {
            let tables = self.tables.clone();
            let db = &mut *self.db;
            let outcome = db.transaction(&mut |executor: &mut dyn SqliteExecutor| {
                let metadata = executor
                    .get(
                        &format!(
                            "SELECT next_id, next_seq FROM {} WHERE singleton = 1",
                            tables.get("durableMetadata").and_then(Value::as_str).unwrap_or("")
                        ),
                        &[],
                    )
                    .map_err(|failure| ChordFailure::Generic(failure.to_string()))?;
                let Some(row) = metadata else {
                    return Err(ChordFailure::Generic("Durable SQLite metadata is missing".to_string()));
                };
                let next_seq = row_number(&row, 1)
                    .ok_or_else(|| ChordFailure::Generic("Durable SQLite metadata is missing".to_string()))?;
                let committed = seq_from_number(next_seq);
                check_global_ids(executor, &tables, writes)?;
                check_document_actions(executor, &tables, &document_actions)?;
                for write in writes {
                    apply_table_write(executor, &tables, write, committed)?;
                }
                apply_document_actions(executor, &tables, &document_actions, committed)?;
                let max_next_id = js_num_max(next_id_of(&row, 0), candidate_next_id);
                executor
                    .run(
                        &format!(
                            "UPDATE {} SET next_id = ?, next_seq = ? WHERE singleton = 1",
                            tables.get("durableMetadata").and_then(Value::as_str).unwrap_or("")
                        ),
                        &[
                            SqliteValue::Text(js_number_to_wire_string(max_next_id)),
                            SqliteValue::Number(committed + 1.0),
                        ],
                    )
                    .map_err(|failure| ChordFailure::Generic(failure.to_string()))?;
                committed_seq = Some(committed);
                Ok(Value::Null)
            });
            if let Err(failure) = outcome {
                return Err(SqliteStorageError::from_chord(&failure));
            }
        }
        let seq = committed_seq.ok_or_else(|| SqliteStorageError::plain("transaction returned no sequence"))?;
        self.next_id = js_max(self.next_id, candidate_next_id);
        adopt(seq);
        Ok(seq)
    }

    // ── mintId (storage.ts:214-218) ─────────────────────────────────────

    pub fn mint_id(&mut self) -> Result<Id, SqliteStorageError> {
        self.assert_open()?;
        if !(self.next_id.is_finite() && self.next_id.trunc() == self.next_id && self.next_id.abs() <= 9.007199254740991e15)
        {
            return Err(SqliteStorageError::plain("ID space is exhausted"));
        }
        let id = self.next_id;
        self.next_id += 1.0;
        Ok(id_from_number(id))
    }

    pub fn conversation(&mut self, id: ConversationId, _context: &Ctx) -> Result<Option<ConversationRecord>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("conversations")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        let record: ConversationRecord =
            serde_json::from_str(&text).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))?;
        Ok(Some(record))
    }

    pub fn conversation_raw(&mut self, id: ConversationId, _context: &Ctx) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("conversations")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    pub fn scan_conversations_raw(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Value, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(owner) = query.get("ownerConversationId").and_then(Value::as_f64) {
            clauses.push("owner_conversation_id = ?".to_string());
            params.push(SqliteValue::Number(owner));
        }
        if let Some(owner) = query.get("ownerTaskId").and_then(Value::as_f64) {
            clauses.push("owner_task_id = ?".to_string());
            params.push(SqliteValue::Number(owner));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("conversations"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_json_records(&rows)?;
        page_json(records, limit, Some(start.order))
    }

    pub fn scan_conversations(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<ConversationRecord>, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(owner) = query.get("ownerConversationId").and_then(Value::as_f64) {
            clauses.push("owner_conversation_id = ?".to_string());
            params.push(SqliteValue::Number(owner));
        }
        if let Some(owner) = query.get("ownerTaskId").and_then(Value::as_f64) {
            clauses.push("owner_task_id = ?".to_string());
            params.push(SqliteValue::Number(owner));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("conversations"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_records::<ConversationRecord>(&rows)?;
        page(records, limit, Some(start.order))
    }

    // ── entry (storage.ts:257-322) ──────────────────────────────────────

    pub fn entry_raw(&mut self, id: EntryId, _context: &Ctx) -> Result<Option<(Value, Seq)>, SqliteStorageError> {
        self.assert_open()?;
        self.read_entry_raw(None, Some(id))
    }

    pub fn entry_scoped_raw(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        _context: &Ctx,
    ) -> Result<Option<(Value, Seq)>, SqliteStorageError> {
        self.assert_open()?;
        self.read_entry_raw(Some(conversation_id), Some(id))
    }

    fn read_entry_raw(
        &mut self,
        conversation_id: Option<ConversationId>,
        id: Option<EntryId>,
    ) -> Result<Option<(Value, Seq)>, SqliteStorageError> {
        let Some(id) = id else {
            return Err(SqliteStorageError::request("Storage.entry() requires an entry ID"));
        };
        let mut conversation: Option<Value> = None;
        if let Some(conversation_id) = conversation_id {
            conversation = self.read_conversation_raw(conversation_id)?;
            if conversation.is_none() {
                return Err(SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                )));
            }
        }
        let row = self
            .db
            .get(
                &format!("SELECT record, commit_seq FROM {} WHERE id = ?", self.table("entries")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let entry = read_json_column(&row, 0)?;
        if let Some(record) = conversation {
            let mut upper_entry_id = f64::INFINITY;
            let mut current = record;
            let entry_conv_id = entry.get("conversationId").and_then(Value::as_f64);
            while current.get("id").and_then(Value::as_f64) != entry_conv_id {
                let Some(parent) = conv_parent(&current) else { return Ok(None) };
                upper_entry_id = upper_entry_id.min(parent.at);
                current = self
                    .read_conversation_raw(parent.conversation_id)?
                    .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
            }
            if entry.get("id").and_then(Value::as_f64).map(|eid| eid > upper_entry_id).unwrap_or(false) {
                return Ok(None);
            }
        }
        let commit_seq = row_number(&row, 1).unwrap_or(f64::NAN);
        Ok(Some((entry, seq_from_number(commit_seq))))
    }

    pub fn find_latest_head_marker_raw(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        _context: &Ctx,
    ) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let mut conversation = self
            .read_conversation_raw(conversation_id)?
            .ok_or_else(|| SqliteStorageError::request(format!("Unknown conversation: {}", pi_ai::jssemantics::js_number_to_string(conversation_id))))?;
        let mut upper = at_or_before_entry_id;
        loop {
            let sql = if upper.is_none() {
                format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND head IS NOT NULL ORDER BY id DESC LIMIT 1",
                    self.table("entries")
                )
            } else {
                format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND head IS NOT NULL AND id <= ? ORDER BY id DESC LIMIT 1",
                    self.table("entries")
                )
            };
            let mut params = vec![conv_id_param(&conversation)];
            if let Some(upper_id) = upper {
                params.push(SqliteValue::Number(upper_id));
            }
            let row = self.db.get(&sql, &params).map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            if let Some(row) = row {
                return read_json_column(&row, 0).map(Some);
            }
            let Some(parent) = conv_parent(&conversation) else { return Ok(None) };
            upper = match upper {
                None => Some(parent.at),
                Some(existing) => Some(existing.min(parent.at)),
            };
            conversation = self
                .read_conversation_raw(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
    }

    pub fn scan_entries_raw(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Value, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Descending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        if start.order == ScanOrder::Ascending {
            return self.read_entries_ascending_raw(query, limit, start.after);
        }
        let conversation_id = query.get("conversationId").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let mut conversation = self
            .read_conversation_raw(conversation_id)?
            .ok_or_else(|| {
                SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                ))
            })?;
        let mut upper: Option<f64> = query.get("maxEntryId").and_then(Value::as_f64);
        if let Some(after) = start.after {
            upper = Some(upper.unwrap_or(f64::MAX).min(after - 1.0));
        }
        let mut values: Vec<Value> = Vec::new();
        loop {
            let mut clauses = vec!["conversation_id = ?".to_string()];
            let mut params: Vec<SqliteValue> = vec![conv_id_param(&conversation)];
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                clauses.push("id >= ?".to_string());
                params.push(SqliteValue::Number(min_entry_id));
            }
            if let Some(upper_id) = upper {
                clauses.push("id <= ?".to_string());
                params.push(SqliteValue::Number(upper_id));
            }
            params.push(SqliteValue::Number(limit + 1.0 - values.len() as f64));
            let rows = self
                .db
                .all(
                    &format!(
                        "SELECT record FROM {} WHERE {} ORDER BY id DESC LIMIT ?",
                        self.table("entries"),
                        clauses.join(" AND ")
                    ),
                    &params,
                )
                .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            values.extend(rows_to_json_records(&rows)?);
            if values.len() as f64 > limit {
                break;
            }
            let Some(parent) = conv_parent(&conversation) else { break };
            upper = Some(upper.unwrap_or(f64::MAX).min(parent.at));
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                if upper.unwrap_or(f64::MAX) < min_entry_id {
                    break;
                }
            }
            conversation = self
                .read_conversation_raw(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
        page_json(values, limit, Some(ScanOrderType::Descending))
    }

    fn read_entries_ascending_raw(
        &mut self,
        query: &Value,
        limit: f64,
        after: Option<f64>,
    ) -> Result<Value, SqliteStorageError> {
        let mut segments: Vec<(SqliteValue, Option<f64>)> = Vec::new();
        let conversation_id = query.get("conversationId").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let mut conversation = self
            .read_conversation_raw(conversation_id)?
            .ok_or_else(|| {
                SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                ))
            })?;
        let mut upper: Option<f64> = query.get("maxEntryId").and_then(Value::as_f64);
        loop {
            segments.push((conv_id_param(&conversation), upper));
            let Some(parent) = conv_parent(&conversation) else { break };
            upper = Some(upper.unwrap_or(f64::MAX).min(parent.at));
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                if upper.unwrap_or(f64::MAX) < min_entry_id {
                    break;
                }
            }
            conversation = self
                .read_conversation_raw(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
        let mut lower: Option<f64> = query.get("minEntryId").and_then(Value::as_f64);
        if let Some(after) = after {
            lower = Some(lower.unwrap_or(after + 1.0).max(after + 1.0));
        }
        let mut values: Vec<Value> = Vec::new();
        for (segment_conversation_id, segment_upper) in segments.iter().rev() {
            let mut clauses = vec!["conversation_id = ?".to_string()];
            let mut params: Vec<SqliteValue> = vec![segment_conversation_id.clone()];
            if let Some(lower_id) = lower {
                clauses.push("id >= ?".to_string());
                params.push(SqliteValue::Number(lower_id));
            }
            if let Some(upper_id) = segment_upper {
                clauses.push("id <= ?".to_string());
                params.push(SqliteValue::Number(*upper_id));
            }
            params.push(SqliteValue::Number(limit + 1.0 - values.len() as f64));
            let rows = self
                .db
                .all(
                    &format!(
                        "SELECT record FROM {} WHERE {} ORDER BY id ASC LIMIT ?",
                        self.table("entries"),
                        clauses.join(" AND ")
                    ),
                    &params,
                )
                .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            values.extend(rows_to_json_records(&rows)?);
            if values.len() as f64 > limit {
                break;
            }
        }
        page_json(values, limit, Some(ScanOrderType::Ascending))
    }

    pub fn task_raw(&mut self, id: f64, _context: &Ctx) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(&format!("SELECT record FROM {} WHERE id = ?", self.table("tasks")), &[SqliteValue::Number(id)])
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    pub fn scan_tasks_raw(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Value, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(conversation_id) = query.get("conversationId").and_then(Value::as_f64) {
            clauses.push("conversation_id = ?".to_string());
            params.push(SqliteValue::Number(conversation_id));
        }
        if let Some(kind) = query.get("kind").and_then(Value::as_str) {
            clauses.push("kind = ?".to_string());
            params.push(SqliteValue::Text(encode_indexed_string(kind)));
        }
        if let Some(status) = query.get("status").and_then(Value::as_str) {
            clauses.push("status = ?".to_string());
            params.push(SqliteValue::Text(status.to_string()));
        }
        if let Some(abort_requested) = query.get("abortRequested").and_then(Value::as_bool) {
            clauses.push("abort_requested = ?".to_string());
            params.push(SqliteValue::Number(if abort_requested { 1.0 } else { 0.0 }));
        }
        if let Some(background) = query.get("background").and_then(Value::as_bool) {
            clauses.push("background = ?".to_string());
            params.push(SqliteValue::Number(if background { 1.0 } else { 0.0 }));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("tasks"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_json_records(&rows)?;
        page_json(records, limit, Some(start.order))
    }

    pub fn submission_raw(&mut self, id: f64, _context: &Ctx) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("submissions")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    pub fn scan_submissions_raw(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Value, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(conversation_id) = query.get("conversationId").and_then(Value::as_f64) {
            clauses.push("conversation_id = ?".to_string());
            params.push(SqliteValue::Number(conversation_id));
        }
        if let Some(status) = query.get("status").and_then(Value::as_str) {
            clauses.push("status = ?".to_string());
            params.push(SqliteValue::Text(status.to_string()));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("submissions"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_json_records(&rows)?;
        page_json(records, limit, Some(start.order))
    }

    pub fn submission_by_request_raw(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        _context: &Ctx,
    ) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND request_id = ?",
                    self.table("submissions")
                ),
                &[SqliteValue::Number(conversation_id), SqliteValue::Text(encode_indexed_string(request_id))],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    pub fn find_document_raw(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        _context: &Ctx,
    ) -> Result<Option<Value>, SqliteStorageError> {
        self.assert_open()?;
        let parts = address_parts(address);
        let sql = match at {
            DocumentPoint::Current => format!(
                "SELECT record FROM {}\n\t\t\t\t\t\tWHERE kind = ? AND scope_kind = ? AND owner_id = ? AND family = ? AND key_value = ?\n\t\t\t\t\t\tAND retired_at IS NULL ORDER BY created_at DESC LIMIT 1",
                self.table("documents")
            ),
            DocumentPoint::Seq(_) => format!(
                "SELECT record FROM {}\n\t\t\t\t\t\tWHERE kind = ? AND scope_kind = ? AND owner_id = ? AND family = ? AND key_value = ?\n\t\t\t\t\t\tAND created_at <= ? AND (retired_at IS NULL OR retired_at > ?)\n\t\t\t\t\t\tORDER BY created_at DESC LIMIT 1",
                self.table("documents")
            ),
        };
        let mut params: Vec<SqliteValue> = vec![
            SqliteValue::Text(parts.kind),
            SqliteValue::Text(parts.scope_kind.to_string()),
            SqliteValue::Number(parts.owner_id),
            SqliteValue::Number(parts.family),
            SqliteValue::Text(parts.key_value),
        ];
        if let DocumentPoint::Seq(seq) = at {
            params.push(SqliteValue::Number(seq));
            params.push(SqliteValue::Number(seq));
        }
        let row = self.db.get(&sql, &params).map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    pub fn scan_documents_raw(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Value, SqliteStorageError> {
        self.assert_open()?;
        let scope_value = query.get("scope").ok_or_else(|| SqliteStorageError::plain("scope missing"))?;
        let scope: crate::types::DocumentScope = serde_json::from_value(scope_value.clone())
            .map_err(|_| SqliteStorageError::plain("scope missing"))?;
        let (scope_kind, owner_id) = scope_columns(&scope);
        let after = cursor_id(cursor)?;
        let mut clauses = vec!["scope_kind = ?".to_string(), "owner_id = ?".to_string(), "id > ?".to_string()];
        let mut params: Vec<SqliteValue> = vec![
            SqliteValue::Text(scope_kind.to_string()),
            SqliteValue::Number(owner_id),
            SqliteValue::Number(after.unwrap_or(-1.0)),
        ];
        if let Some(kind) = query.get("kind").and_then(Value::as_str) {
            clauses.push("kind = ?".to_string());
            params.push(SqliteValue::Text(encode_indexed_string(kind)));
        }
        match query.get("at") {
            Some(Value::String(text)) if text == "current" => {
                clauses.push("retired_at IS NULL".to_string());
            }
            Some(value) if value.is_number() => {
                let at = value.as_f64().unwrap_or(f64::NAN);
                clauses.push("created_at <= ?".to_string());
                clauses.push("(retired_at IS NULL OR retired_at > ?)".to_string());
                params.push(SqliteValue::Number(at));
                params.push(SqliteValue::Number(at));
            }
            _ => {}
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id LIMIT ?",
                    self.table("documents"),
                    clauses.join(" AND ")
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_json_records(&rows)?;
        page_json(records, limit, None)
    }

    pub fn entry(&mut self, id: EntryId, _context: &Ctx) -> Result<Option<(EntryRecord, Seq)>, SqliteStorageError> {
        self.assert_open()?;
        self.read_entry(None, Some(id))
    }

    pub fn entry_scoped(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        _context: &Ctx,
    ) -> Result<Option<(EntryRecord, Seq)>, SqliteStorageError> {
        self.assert_open()?;
        self.read_entry(Some(conversation_id), Some(id))
    }

    fn read_entry(
        &mut self,
        conversation_id: Option<ConversationId>,
        id: Option<EntryId>,
    ) -> Result<Option<(EntryRecord, Seq)>, SqliteStorageError> {
        let Some(id) = id else {
            return Err(SqliteStorageError::request("Storage.entry() requires an entry ID"));
        };
        let mut conversation: Option<ConversationRecord> = None;
        if let Some(conversation_id) = conversation_id {
            conversation = self.read_conversation(conversation_id)?;
            if conversation.is_none() {
                return Err(SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                )));
            }
        }
        let row = self
            .db
            .get(
                &format!("SELECT record, commit_seq FROM {} WHERE id = ?", self.table("entries")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let record_text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        let entry: EntryRecord = serde_json::from_str(&record_text)
            .map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))?;
        if let Some(record) = conversation {
            let mut upper_entry_id = f64::INFINITY;
            let mut current = record;
            while current.id != entry.conversation_id {
                let Some(parent) = current.parent else { return Ok(None) };
                upper_entry_id = upper_entry_id.min(parent.at);
                current = self
                    .read_conversation(parent.conversation_id)?
                    .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
            }
            if entry.id > upper_entry_id {
                return Ok(None);
            }
        }
        let commit_seq = row_number(&row, 1).unwrap_or(f64::NAN);
        Ok(Some((entry, seq_from_number(commit_seq))))
    }

    // ── findLatestHeadMarker (storage.ts:271-277, 324-348) ──────────────

    pub fn find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        _context: &Ctx,
    ) -> Result<Option<EntryRecord>, SqliteStorageError> {
        self.assert_open()?;
        let mut conversation = self
            .read_conversation(conversation_id)?
            .ok_or_else(|| SqliteStorageError::request(format!("Unknown conversation: {}", pi_ai::jssemantics::js_number_to_string(conversation_id))))?;
        let mut upper = at_or_before_entry_id;
        loop {
            let sql = if upper.is_none() {
                format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND head IS NOT NULL ORDER BY id DESC LIMIT 1",
                    self.table("entries")
                )
            } else {
                format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND head IS NOT NULL AND id <= ? ORDER BY id DESC LIMIT 1",
                    self.table("entries")
                )
            };
            let mut params = vec![SqliteValue::Number(conversation.id)];
            if let Some(upper_id) = upper {
                params.push(SqliteValue::Number(upper_id));
            }
            let row = self.db.get(&sql, &params).map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            if let Some(row) = row {
                let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
                return serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"));
            }
            let Some(parent) = conversation.parent else { return Ok(None) };
            upper = match upper {
                None => Some(parent.at),
                Some(existing) => Some(existing.min(parent.at)),
            };
            conversation = self
                .read_conversation(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
    }

    // ── scanEntries (storage.ts:279-427) ────────────────────────────────

    pub fn scan_entries(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<EntryRecord>, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Descending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        if start.order == ScanOrder::Ascending {
            return self.read_entries_ascending(query, limit, start.after);
        }
        let conversation_id = query.get("conversationId").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let mut conversation = self
            .read_conversation(conversation_id)?
            .ok_or_else(|| {
                SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                ))
            })?;
        let mut upper: Option<f64> = query.get("maxEntryId").and_then(Value::as_f64);
        if let Some(after) = start.after {
            upper = Some(upper.unwrap_or(f64::MAX).min(after - 1.0));
        }
        let mut values: Vec<EntryRecord> = Vec::new();
        loop {
            let mut clauses = vec!["conversation_id = ?".to_string()];
            let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(conversation.id)];
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                clauses.push("id >= ?".to_string());
                params.push(SqliteValue::Number(min_entry_id));
            }
            if let Some(upper_id) = upper {
                clauses.push("id <= ?".to_string());
                params.push(SqliteValue::Number(upper_id));
            }
            params.push(SqliteValue::Number(limit + 1.0 - values.len() as f64));
            let rows = self
                .db
                .all(
                    &format!(
                        "SELECT record FROM {} WHERE {} ORDER BY id DESC LIMIT ?",
                        self.table("entries"),
                        clauses.join(" AND ")
                    ),
                    &params,
                )
                .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            values.extend(rows_to_records::<EntryRecord>(&rows)?);
            if values.len() as f64 > limit || conversation.parent.is_none() {
                break;
            }
            let parent = conversation.parent.unwrap();
            upper = Some(upper.unwrap_or(f64::MAX).min(parent.at));
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                if upper.unwrap_or(f64::MAX) < min_entry_id {
                    break;
                }
            }
            conversation = self
                .read_conversation(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
        page(values, limit, Some(ScanOrderType::Descending))
    }

    fn read_entries_ascending(
        &mut self,
        query: &Value,
        limit: f64,
        after: Option<f64>,
    ) -> Result<Page<EntryRecord>, SqliteStorageError> {
        let mut segments: Vec<(ConversationId, Option<f64>)> = Vec::new();
        let conversation_id = query.get("conversationId").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let mut conversation = self
            .read_conversation(conversation_id)?
            .ok_or_else(|| {
                SqliteStorageError::request(format!(
                    "Unknown conversation: {}",
                    pi_ai::jssemantics::js_number_to_string(conversation_id)
                ))
            })?;
        let mut upper: Option<f64> = query.get("maxEntryId").and_then(Value::as_f64);
        loop {
            segments.push((conversation.id, upper));
            let Some(parent) = conversation.parent else { break };
            upper = Some(upper.unwrap_or(f64::MAX).min(parent.at));
            if let Some(min_entry_id) = query.get("minEntryId").and_then(Value::as_f64) {
                if upper.unwrap_or(f64::MAX) < min_entry_id {
                    break;
                }
            }
            conversation = self
                .read_conversation(parent.conversation_id)?
                .ok_or_else(|| SqliteStorageError::plain(DANGLING_PARENT_MESSAGE))?;
        }
        let mut lower: Option<f64> = query.get("minEntryId").and_then(Value::as_f64);
        if let Some(after) = after {
            lower = Some(lower.unwrap_or(after + 1.0).max(after + 1.0));
        }
        let mut values: Vec<EntryRecord> = Vec::new();
        for (segment_conversation_id, segment_upper) in segments.iter().rev() {
            let mut clauses = vec!["conversation_id = ?".to_string()];
            let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(*segment_conversation_id)];
            if let Some(lower_id) = lower {
                clauses.push("id >= ?".to_string());
                params.push(SqliteValue::Number(lower_id));
            }
            if let Some(upper_id) = segment_upper {
                clauses.push("id <= ?".to_string());
                params.push(SqliteValue::Number(*upper_id));
            }
            params.push(SqliteValue::Number(limit + 1.0 - values.len() as f64));
            let rows = self
                .db
                .all(
                    &format!(
                        "SELECT record FROM {} WHERE {} ORDER BY id ASC LIMIT ?",
                        self.table("entries"),
                        clauses.join(" AND ")
                    ),
                    &params,
                )
                .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
            values.extend(rows_to_records::<EntryRecord>(&rows)?);
            if values.len() as f64 > limit {
                break;
            }
        }
        page(values, limit, Some(ScanOrderType::Ascending))
    }

    // ── task / submissions (storage.ts:429-527) ─────────────────────────

    pub fn task(&mut self, id: f64, _context: &Ctx) -> Result<Option<StoredTask>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(&format!("SELECT record FROM {} WHERE id = ?", self.table("tasks")), &[SqliteValue::Number(id)])
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        serde_json::from_str(&text).map(Some).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
    }

    pub fn scan_tasks(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<StoredTask>, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(conversation_id) = query.get("conversationId").and_then(Value::as_f64) {
            clauses.push("conversation_id = ?".to_string());
            params.push(SqliteValue::Number(conversation_id));
        }
        if let Some(kind) = query.get("kind").and_then(Value::as_str) {
            clauses.push("kind = ?".to_string());
            params.push(SqliteValue::Text(encode_indexed_string(kind)));
        }
        if let Some(status) = query.get("status").and_then(Value::as_str) {
            clauses.push("status = ?".to_string());
            params.push(SqliteValue::Text(status.to_string()));
        }
        if let Some(abort_requested) = query.get("abortRequested").and_then(Value::as_bool) {
            clauses.push("abort_requested = ?".to_string());
            params.push(SqliteValue::Number(if abort_requested { 1.0 } else { 0.0 }));
        }
        if let Some(background) = query.get("background").and_then(Value::as_bool) {
            clauses.push("background = ?".to_string());
            params.push(SqliteValue::Number(if background { 1.0 } else { 0.0 }));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("tasks"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_records::<StoredTask>(&rows)?;
        page(records, limit, Some(start.order))
    }

    pub fn submission(&mut self, id: f64, _context: &Ctx) -> Result<Option<SubmissionRecord>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("submissions")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        serde_json::from_str(&text).map(Some).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
    }

    pub fn scan_submissions(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<SubmissionRecord>, SqliteStorageError> {
        self.assert_open()?;
        let start = scan_start(query.get("order"), cursor, ScanOrder::Ascending)
            .map_err(|error| SqliteStorageError::request(error.message))?;
        let scan = scan_sql(&start);
        let mut clauses = vec![scan.clause.to_string()];
        let mut params: Vec<SqliteValue> = vec![SqliteValue::Number(scan.param)];
        if let Some(conversation_id) = query.get("conversationId").and_then(Value::as_f64) {
            clauses.push("conversation_id = ?".to_string());
            params.push(SqliteValue::Number(conversation_id));
        }
        if let Some(status) = query.get("status").and_then(Value::as_str) {
            clauses.push("status = ?".to_string());
            params.push(SqliteValue::Text(status.to_string()));
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id {} LIMIT ?",
                    self.table("submissions"),
                    clauses.join(" AND "),
                    scan.direction
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_records::<SubmissionRecord>(&rows)?;
        page(records, limit, Some(start.order))
    }

    pub fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        _context: &Ctx,
    ) -> Result<Option<SubmissionRecord>, SqliteStorageError> {
        self.assert_open()?;
        let row = self
            .db
            .get(
                &format!(
                    "SELECT record FROM {} WHERE conversation_id = ? AND request_id = ?",
                    self.table("submissions")
                ),
                &[SqliteValue::Number(conversation_id), SqliteValue::Text(encode_indexed_string(request_id))],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        serde_json::from_str(&text).map(Some).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
    }

    pub fn find_document(
        &mut self,
        address: &DocumentAddress,
        at: DocumentPoint,
        _context: &Ctx,
    ) -> Result<Option<DocumentRecord>, SqliteStorageError> {
        self.assert_open()?;
        let parts = address_parts(address);
        let sql = match at {
            DocumentPoint::Current => format!(
                "SELECT record FROM {}\n\t\t\t\t\t\tWHERE kind = ? AND scope_kind = ? AND owner_id = ? AND family = ? AND key_value = ?\n\t\t\t\t\t\tAND retired_at IS NULL ORDER BY created_at DESC LIMIT 1",
                self.table("documents")
            ),
            DocumentPoint::Seq(_) => format!(
                "SELECT record FROM {}\n\t\t\t\t\t\tWHERE kind = ? AND scope_kind = ? AND owner_id = ? AND family = ? AND key_value = ?\n\t\t\t\t\t\tAND created_at <= ? AND (retired_at IS NULL OR retired_at > ?)\n\t\t\t\t\t\tORDER BY created_at DESC LIMIT 1",
                self.table("documents")
            ),
        };
        let mut params: Vec<SqliteValue> = vec![
            SqliteValue::Text(parts.kind),
            SqliteValue::Text(parts.scope_kind.to_string()),
            SqliteValue::Number(parts.owner_id),
            SqliteValue::Number(parts.family),
            SqliteValue::Text(parts.key_value),
        ];
        if let DocumentPoint::Seq(seq) = at {
            params.push(SqliteValue::Number(seq));
            params.push(SqliteValue::Number(seq));
        }
        let row = self.db.get(&sql, &params).map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        serde_json::from_str(&text).map(Some).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
    }

    pub fn document(&mut self, id: DocumentId, at: DocumentPoint, _context: &Ctx) -> Result<Option<StoredDocument>, SqliteStorageError> {
        self.assert_open()?;
        let tables = self.tables.clone();
        let mut result: Result<Option<StoredDocument>, SqliteStorageError> = Ok(None);
        {
            let db = &mut *self.db;
            let outcome = db.transaction(&mut |executor: &mut dyn SqliteExecutor| {
                match materialize_document(executor, &tables, id, &at) {
                    Ok(stored) => {
                        result = Ok(stored);
                        Ok(Value::Null)
                    }
                    Err(error) => Err(ChordFailure::Generic(error.message)),
                }
            });
            if let Err(failure) = outcome {
                return Err(SqliteStorageError::from_chord(&failure));
            }
        }
        result
    }

    pub fn scan_documents(
        &mut self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        _context: &Ctx,
    ) -> Result<Page<DocumentRecord>, SqliteStorageError> {
        self.assert_open()?;
        let scope_value = query.get("scope").ok_or_else(|| SqliteStorageError::plain("scope missing"))?;
        let scope: crate::types::DocumentScope = serde_json::from_value(scope_value.clone())
            .map_err(|_| SqliteStorageError::plain("scope missing"))?;
        let (scope_kind, owner_id) = scope_columns(&scope);
        let after = cursor_id(cursor)?;
        let mut clauses = vec!["scope_kind = ?".to_string(), "owner_id = ?".to_string(), "id > ?".to_string()];
        let mut params: Vec<SqliteValue> = vec![
            SqliteValue::Text(scope_kind.to_string()),
            SqliteValue::Number(owner_id),
            SqliteValue::Number(after.unwrap_or(-1.0)),
        ];
        if let Some(kind) = query.get("kind").and_then(Value::as_str) {
            clauses.push("kind = ?".to_string());
            params.push(SqliteValue::Text(encode_indexed_string(kind)));
        }
        match query.get("at") {
            Some(Value::String(text)) if text == "current" => {
                clauses.push("retired_at IS NULL".to_string());
            }
            Some(value) if value.is_number() => {
                let at = value.as_f64().unwrap_or(f64::NAN);
                clauses.push("created_at <= ?".to_string());
                clauses.push("(retired_at IS NULL OR retired_at > ?)".to_string());
                params.push(SqliteValue::Number(at));
                params.push(SqliteValue::Number(at));
            }
            _ => {}
        }
        params.push(SqliteValue::Number(limit + 1.0));
        let rows = self
            .db
            .all(
                &format!(
                    "SELECT record FROM {} WHERE {} ORDER BY id LIMIT ?",
                    self.table("documents"),
                    clauses.join(" AND ")
                ),
                &params,
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let records = rows_to_records::<DocumentRecord>(&rows)?;
        page(records, limit, None)
    }

    // ── close (storage.ts:588-603) ──────────────────────────────────────

    pub fn close(&mut self, _context: &Ctx) -> Result<(), SqliteStorageError> {
        if !self.closed {
            self.closed = true;
        }
        self.db.close().map_err(|failure| SqliteStorageError::from_chord(&failure))
    }

    fn read_conversation_raw(&mut self, id: ConversationId) -> Result<Option<Value>, SqliteStorageError> {
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("conversations")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        read_json_column(&row, 0).map(Some)
    }

    fn read_conversation(&mut self, id: ConversationId) -> Result<Option<ConversationRecord>, SqliteStorageError> {
        let row = self
            .db
            .get(
                &format!("SELECT record FROM {} WHERE id = ?", self.table("conversations")),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        let Some(row) = row else { return Ok(None) };
        let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        serde_json::from_str(&text).map(Some).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
    }

    // ── candidateNextId (storage.ts:661-668) ────────────────────────────

    fn candidate_next_id(&self, writes: &[StorageWrite]) -> f64 {
        let mut next_id = self.next_id;
        for write in writes {
            if let Some(id) = write_id(write) {
                next_id = js_max(next_id, id + 1.0);
            }
        }
        next_id
    }

    // ── prepareDocumentActions (storage.ts:693-738) ─────────────────────

    fn prepare_document_actions(
        &self,
        writes: &[StorageWrite],
    ) -> Result<Vec<DocumentActionWithId>, SqliteStorageError> {
        let mut actions: Vec<(DocumentId, DocumentAction)> = Vec::new();
        for write in writes {
            let (id, update) = match write {
                StorageWrite::DocumentCreate { record, content } => (
                    record.id,
                    Update::Create { record: Some(record.clone()), content: Some(content.clone()) },
                ),
                StorageWrite::DocumentCopy { record, .. } => {
                    (record.id, Update::Create { record: Some(record.clone()), content: None })
                }
                StorageWrite::DocumentChange { id, content } => {
                    (*id, Update::Change { content: Some(content.clone()) })
                }
                StorageWrite::DocumentRetire { id } => (*id, Update::Retire),
                _ => continue,
            };
            let position = match actions.iter().position(|(existing, _)| *existing == id) {
                Some(position) => position,
                None => {
                    actions.push((id, DocumentAction::default()));
                    actions.len() - 1
                }
            };
            let action = &mut actions[position].1;
            match update {
                Update::Create { record, content } => {
                    if action.create.is_some() || action.content.is_some() || action.copy.is_some() {
                        return Err(SqliteStorageError::plain(format!(
                            "Document {} has more than one content command",
                            pi_ai::jssemantics::js_number_to_string(id)
                        )));
                    }
                    action.create = record;
                    action.content = content;
                    if let StorageWrite::DocumentCopy { source, .. } = write {
                        action.copy = Some(*source);
                    }
                }
                Update::Change { content } => {
                    if action.content.is_some() || action.copy.is_some() {
                        return Err(SqliteStorageError::plain(format!(
                            "Document {} has more than one content command",
                            pi_ai::jssemantics::js_number_to_string(id)
                        )));
                    }
                    action.content = content;
                }
                Update::Retire => {
                    if action.retire {
                        return Err(SqliteStorageError::plain(format!(
                            "Document {} is retired more than once",
                            pi_ai::jssemantics::js_number_to_string(id)
                        )));
                    }
                    action.retire = true;
                }
            }
        }
        Ok(actions.into_iter().map(|(id, action)| DocumentActionWithId { id, action }).collect())
    }
}

const DANGLING_PARENT_MESSAGE: &str =
    "undefined is not an object (evaluating 'conversation.parent.conversationId')";

fn next_id_of(row: &[SqliteValue], index: usize) -> f64 {
    row_number_from_text(row, index).unwrap_or(f64::NAN)
}

fn js_max(a: f64, b: f64) -> f64 {
    if a > b {
        a
    } else {
        b
    }
}

fn js_num_max(a: f64, b: f64) -> f64 {
    js_max(a, b)
}

fn js_number_to_wire_string(value: f64) -> String {
    pi_ai::jssemantics::js_number_to_string(value)
}

fn read_json_column(row: &[SqliteValue], index: usize) -> Result<Value, SqliteStorageError> {
    let text = match row.get(index) {
        Some(SqliteValue::Text(text)) => text.clone(),
        Some(SqliteValue::Number(number)) => pi_ai::jssemantics::js_number_to_string(*number),
        Some(SqliteValue::BigInt(number)) => number.to_string(),
        Some(SqliteValue::Bool(flag)) => return Ok(Value::Bool(*flag)),
        Some(SqliteValue::Null) => return Ok(Value::Null),
        None | Some(SqliteValue::Blob(_)) => return Err(SqliteStorageError::plain("Unexpected token in JSON")),
    };
    serde_json::from_str(&text).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))
}

fn rows_to_json_records(rows: &[Vec<SqliteValue>]) -> Result<Vec<Value>, SqliteStorageError> {
    let mut records = Vec::new();
    for row in rows {
        records.push(read_json_column(row, 0)?);
    }
    Ok(records)
}

fn page_json(
    values: Vec<Value>,
    limit: f64,
    order: Option<ScanOrderType>,
) -> Result<Value, SqliteStorageError> {
    let items: Vec<Value> = values.iter().take(limit.max(0.0) as usize).cloned().collect();
    if values.len() as f64 <= limit {
        return Ok(serde_json::json!({ "items": items }));
    }
    let order = order.unwrap_or(ScanOrderType::Ascending);
    let last_id = items
        .last()
        .and_then(|item| item.get("id"))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    let cursor = next_cursor(id_from_number(last_id), order);
    let mut next = Map::new();
    next.insert(
        "after".to_string(),
        serde_json::Number::from_f64(cursor.after).map(Value::Number).unwrap_or(Value::Null),
    );
    next.insert("order".to_string(), Value::String(cursor.order.as_str().to_string()));
    Ok(serde_json::json!({ "items": items, "next": Value::Object(next) }))
}

fn conv_id_param(conversation: &Value) -> SqliteValue {
    match conversation.get("id").and_then(Value::as_f64) {
        Some(id) => SqliteValue::Number(id),
        None => SqliteValue::Null,
    }
}

fn conv_parent(conversation: &Value) -> Option<crate::types::ConversationParent> {
    let parent = conversation.get("parent")?;
    if parent.is_null() {
        return None;
    }
    serde_json::from_value(parent.clone()).ok()
}

fn rows_to_records<T: serde::de::DeserializeOwned>(rows: &[Vec<SqliteValue>]) -> Result<Vec<T>, SqliteStorageError> {
    let mut records = Vec::new();
    for row in rows {
        let text = row_text(row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
        let record: T = serde_json::from_str(&text)
            .map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))?;
        records.push(record);
    }
    Ok(records)
}

/// `DocumentAction` (storage.ts:53-58).
#[derive(Default, Debug, Clone)]
pub struct DocumentAction {
    create: Option<DocumentRecord>,
    copy: Option<crate::types::DocumentCopySource>,
    content: Option<DocumentContent>,
    retire: bool,
}

enum Update {
    Create { record: Option<DocumentRecord>, content: Option<DocumentContent> },
    Change { content: Option<DocumentContent> },
    Retire,
}

pub struct DocumentActionWithId {
    pub id: DocumentId,
    pub action: DocumentAction,
}

/// `checkGlobalIds` (storage.ts:670-691).
fn check_global_ids(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    writes: &[StorageWrite],
) -> Result<(), ChordFailure> {
    let record_ids = tables.get("recordIds").and_then(Value::as_str).unwrap_or("");
    let mut table_of: HashMap<u64, String> = HashMap::new();
    for write in writes {
        if matches!(write, StorageWrite::DocumentChange { .. } | StorageWrite::DocumentRetire { .. }) {
            continue;
        }
        let Some(table) = table_name_of(write) else { continue };
        let Some(id) = write_id(write) else { continue };
        let existing = executor
            .get(
                &format!("SELECT record_type FROM {} WHERE id = ?", record_ids),
                &[SqliteValue::Number(id)],
            )
            .map_err(|failure| failure)?
            .and_then(|row| row_text(&row, 0));
        let earlier = table_of.get(&id_u64(id)).cloned();
        if table == "conversation" || table == "entry" || table == "document" {
            if existing.is_some() {
                return Err(ChordFailure::Generic(format!(
                    "ID {} already belongs to {}",
                    js_num(id),
                    existing.unwrap_or_default()
                )));
            }
            if earlier.is_some() {
                return Err(ChordFailure::Generic(format!("ID {} is written more than once", js_num(id))));
            }
        } else {
            if existing.is_some() && existing.as_deref() != Some(table) {
                return Err(ChordFailure::Generic(format!(
                    "ID {} already belongs to {}",
                    js_num(id),
                    existing.unwrap_or_default()
                )));
            }
            if earlier.is_some() && earlier.as_deref() != Some(table) {
                return Err(ChordFailure::Generic(format!("ID {} is written as two record types", js_num(id))));
            }
        }
        table_of.insert(id_u64(id), table.to_string());
    }
    Ok(())
}

fn id_u64(id: f64) -> u64 {
    if id.is_finite() && id >= 0.0 && id <= u64::MAX as f64 {
        id as u64
    } else {
        u64::MAX
    }
}

/// `checkDocumentActions` (storage.ts:740-775).
fn check_document_actions(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    actions: &[DocumentActionWithId],
) -> Result<(), ChordFailure> {
    let documents = tables.get("documents").and_then(Value::as_str).unwrap_or("");
    let revisions = tables.get("documentRevisions").and_then(Value::as_str).unwrap_or("");
    let mut live_counts: Vec<(String, f64)> = Vec::new();
    for DocumentActionWithId { id, action } in actions {
        if let Some(source) = &action.copy {
            if actions.iter().any(|other| other.id == source.id) {
                return Err(ChordFailure::Generic(format!(
                    "Document copy {} source is changed in the copy batch",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            }
        }
        let row = executor
            .get(&format!("SELECT record FROM {} WHERE id = ?", documents), &[SqliteValue::Number(*id)])
            .map_err(|failure| failure)?;
        let existing: Option<DocumentRecord> = match row {
            Some(row) => match row_text(&row, 0) {
                Some(text) => serde_json::from_str(&text).ok(),
                None => None,
            },
            None => None,
        };
        if action.create.is_none() && existing.is_none() {
            return Err(ChordFailure::Generic(format!(
                "Unknown document: {}",
                pi_ai::jssemantics::js_number_to_string(*id)
            )));
        }
        if action.create.is_some() && existing.is_some() {
            return Err(ChordFailure::Generic(format!(
                "Document {} already exists",
                pi_ai::jssemantics::js_number_to_string(*id)
            )));
        }
        if existing.as_ref().and_then(|record| record.retired_at).is_some() {
            return Err(ChordFailure::Generic(format!(
                "Document {} is retired",
                pi_ai::jssemantics::js_number_to_string(*id)
            )));
        }
        if let Some(DocumentContent::Delta { version, .. }) = &action.content {
            let previous = executor
                .get(
                    &format!(
                        "SELECT version FROM {} WHERE document_id = ? ORDER BY seq DESC LIMIT 1",
                        revisions
                    ),
                    &[SqliteValue::Number(*id)],
                )
                .map_err(|failure| failure)?;
            let Some(previous_row) = previous else {
                return Err(ChordFailure::Generic(format!(
                    "Document {} delta has no base",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            };
            let previous_version = row_number(&previous_row, 0).unwrap_or(f64::NAN);
            if previous_version != *version {
                return Err(ChordFailure::Generic(format!(
                    "Document {} version transition requires a base",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            }
        }
        let record = match (&action.create, &existing) {
            (Some(create), _) => create.clone(),
            (None, Some(existing)) => existing.clone(),
            (None, None) => unreachable!("validated above"),
        };
        let key = address_key(&record);
        let mut live = match live_counts.iter().find(|(existing, _)| *existing == key) {
            Some((_, value)) => *value,
            None => {
                let current = current_document_id(executor, tables, &record)?;
                if current.is_none() {
                    0.0
                } else {
                    1.0
                }
            }
        };
        if action.retire && existing.is_some() {
            live -= 1.0;
        }
        if action.create.is_some() && !action.retire {
            live += 1.0;
        }
        if let Some(slot) = live_counts.iter_mut().find(|(existing, _)| *existing == key) {
            slot.1 = live;
        } else {
            live_counts.push((key, live));
        }
    }
    for (_, live) in &live_counts {
        if *live > 1.0 {
            return Err(ChordFailure::Generic(
                "Document address already has a current incarnation".to_string(),
            ));
        }
    }
    Ok(())
}

/// `currentDocumentId` (storage.ts:777-795).
fn current_document_id(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    address: &DocumentRecord,
) -> Result<Option<DocumentId>, ChordFailure> {
    let documents = tables.get("documents").and_then(Value::as_str).unwrap_or("");
    let parts = address_parts_of_kind(&address.kind, &address.scope, address.key.as_deref());
    let row = executor
        .get(
            &format!(
                "SELECT id FROM {}\n\t\t\t\tWHERE kind = ? AND scope_kind = ? AND owner_id = ? AND family = ? AND key_value = ? AND retired_at IS NULL\n\t\t\t\tLIMIT 1",
                documents
            ),
            &[
                SqliteValue::Text(parts.kind),
                SqliteValue::Text(parts.scope_kind.to_string()),
                SqliteValue::Number(parts.owner_id),
                SqliteValue::Number(parts.family),
                SqliteValue::Text(parts.key_value),
            ],
        )
        .map_err(|failure| failure)?;
    let Some(row) = row else { return Ok(None) };
    let Some(id) = row_number(&row, 0) else { return Ok(None) };
    Ok(Some(id_from_number(id)))
}

/// `applyTableWrite` (storage.ts:797-856).
fn apply_table_write(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    write: &StorageWrite,
    seq: Seq,
) -> Result<(), ChordFailure> {
    let record_ids = tables.get("recordIds").and_then(Value::as_str).unwrap_or("");
    match write {
        StorageWrite::Conversation { value } => {
            claim_id(executor, record_ids, value.id, "conversation")?;
            executor
                .run(
                    &format!(
                        "INSERT INTO {} (id, owner_conversation_id, owner_task_id, record) VALUES (?, ?, ?, ?)",
                        tables.get("conversations").and_then(Value::as_str).unwrap_or("")
                    ),
                    &[
                        SqliteValue::Number(value.id),
                        owner_param(value.owner.as_ref().map(|owner| owner.conversation_id)),
                        owner_param(value.owner.as_ref().map(|owner| owner.task_id)),
                        SqliteValue::Text(encode_json(&serde_json::to_value(value).unwrap_or(Value::Null))),
                    ],
                )
                .map_err(|failure| failure)?;
        }
        StorageWrite::Entry { value } => {
            claim_id(executor, record_ids, value.id, "entry")?;
            executor
                .run(
                    &format!(
                        "INSERT INTO {} (id, conversation_id, head, commit_seq, record) VALUES (?, ?, ?, ?, ?)",
                        tables.get("entries").and_then(Value::as_str).unwrap_or("")
                    ),
                    &[
                        SqliteValue::Number(value.id),
                        SqliteValue::Number(value.conversation_id),
                        head_param(value.head),
                        SqliteValue::Number(seq),
                        SqliteValue::Text(encode_json(&serde_json::to_value(value).unwrap_or(Value::Null))),
                    ],
                )
                .map_err(|failure| failure)?;
        }
        StorageWrite::Task { value } => {
            claim_id(executor, record_ids, value.base.id, "task")?;
            executor
                .run(
                    &format!(
                        "INSERT INTO {} (id, conversation_id, kind, status, abort_requested, background, record)\n\t\t\t\t\t\tVALUES (?, ?, ?, ?, ?, ?, ?)\n\t\t\t\t\t\tON CONFLICT(id) DO UPDATE SET conversation_id = excluded.conversation_id, kind = excluded.kind,\n\t\t\t\t\t\tstatus = excluded.status, abort_requested = excluded.abort_requested,\n\t\t\t\t\t\tbackground = excluded.background, record = excluded.record",
                        tables.get("tasks").and_then(Value::as_str).unwrap_or("")
                    ),
                    &[
                        SqliteValue::Number(value.base.id),
                        SqliteValue::Number(value.base.conversation_id),
                        SqliteValue::Text(encode_indexed_string(&value.base.kind)),
                        SqliteValue::Text(task_state_status_text(&value.state).to_string()),
                        SqliteValue::Number(if value.base.abort_requested { 1.0 } else { 0.0 }),
                        SqliteValue::Number(if value.base.background { 1.0 } else { 0.0 }),
                        SqliteValue::Text(encode_json(&serde_json::to_value(value).unwrap_or(Value::Null))),
                    ],
                )
                .map_err(|failure| failure)?;
        }
        StorageWrite::Submission { value } => {
            claim_id(executor, record_ids, value.base.id, "submission")?;
            executor
                .run(
                    &format!(
                        "INSERT INTO {} (id, conversation_id, request_id, status, record) VALUES (?, ?, ?, ?, ?)\n\t\t\t\t\t\tON CONFLICT(id) DO UPDATE SET conversation_id = excluded.conversation_id,\n\t\t\t\t\t\trequest_id = excluded.request_id, status = excluded.status, record = excluded.record",
                        tables.get("submissions").and_then(Value::as_str).unwrap_or("")
                    ),
                    &[
                        SqliteValue::Number(value.base.id),
                        SqliteValue::Number(value.base.conversation_id),
                        match &value.base.request_id {
                            Some(request_id) => SqliteValue::Text(encode_indexed_string(request_id)),
                            None => SqliteValue::Null,
                        },
                        SqliteValue::Text(submission_status_text(value).to_string()),
                        SqliteValue::Text(encode_json(&serde_json::to_value(value).unwrap_or(Value::Null))),
                    ],
                )
                .map_err(|failure| failure)?;
        }
        StorageWrite::DocumentCreate { .. }
        | StorageWrite::DocumentCopy { .. }
        | StorageWrite::DocumentChange { .. }
        | StorageWrite::DocumentRetire { .. } => {}
    }
    Ok(())
}

fn owner_param(value: Option<ConversationId>) -> SqliteValue {
    match value {
        Some(id) => SqliteValue::Number(id),
        None => SqliteValue::Null,
    }
}

fn head_param(value: Option<EntryId>) -> SqliteValue {
    match value {
        Some(id) => SqliteValue::Number(id),
        None => SqliteValue::Null,
    }
}

fn task_state_status_text(state: &crate::types::TaskState) -> &str {
    state.status_str().unwrap_or("")
}

/// `claimId` (storage.ts:858-864).
fn claim_id(
    executor: &mut dyn SqliteExecutor,
    record_ids: &str,
    id: Id,
    table: &str,
) -> Result<(), ChordFailure> {
    executor.run(
        &format!("INSERT OR IGNORE INTO {} (id, record_type) VALUES (?, ?)", record_ids),
        &[SqliteValue::Number(id), SqliteValue::Text(table.to_string())],
    )
}

/// `applyDocumentActions` (storage.ts:866-954).
fn apply_document_actions(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    actions: &[DocumentActionWithId],
    seq: Seq,
) -> Result<(), ChordFailure> {
    let record_ids = tables.get("recordIds").and_then(Value::as_str).unwrap_or("");
    let documents = tables.get("documents").and_then(Value::as_str).unwrap_or("");
    let revisions = tables.get("documentRevisions").and_then(Value::as_str).unwrap_or("");
    for DocumentActionWithId { id, action } in actions {
        let mut content = action.content.clone();
        if let Some(source) = &action.copy {
            let outcome = materialize_document(executor, tables, source.id, &source.at);
            let stored = match outcome {
                Ok(stored) => stored,
                Err(_) => {
                    return Err(ChordFailure::Generic(format!(
                        "Document copy {} was rejected",
                        pi_ai::jssemantics::js_number_to_string(*id)
                    )))
                }
            };
            let Some(stored) = stored else {
                return Err(ChordFailure::Generic(format!(
                    "Document copy {} was rejected",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            };
            let Some(create) = &action.create else {
                return Err(ChordFailure::Generic(format!(
                    "Document copy {} was rejected",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            };
            let matches = matches!(stored.record.scope, crate::types::DocumentScope::Conversation { .. })
                && matches!(create.scope, crate::types::DocumentScope::Conversation { .. })
                && stored.record.kind == create.kind
                && stored.record.key == create.key
                && stored.record.history == create.history
                && stored.record.fork == create.fork;
            if !matches {
                return Err(ChordFailure::Generic(format!(
                    "Document copy {} was rejected",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            }
            content = Some(DocumentContent::Base { version: stored.version, value: stored.value });
        }
        let record: DocumentRecord;
        if let Some(create) = &action.create {
            let mut built = create.clone();
            built.created_at = seq;
            if action.retire {
                built.retired_at = Some(seq);
            }
            record = built;
            let parts = address_parts_of_kind(&record.kind, &record.scope, record.key.as_deref());
            claim_id(executor, record_ids, *id, "document")?;
            executor
                .run(
                    &format!(
                        "INSERT INTO {}\n\t\t\t\t\t\t(id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)\n\t\t\t\t\t\tVALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        documents
                    ),
                    &[
                        SqliteValue::Number(*id),
                        SqliteValue::Text(parts.kind),
                        SqliteValue::Number(parts.family),
                        SqliteValue::Text(parts.key_value),
                        SqliteValue::Text(parts.scope_kind.to_string()),
                        SqliteValue::Number(parts.owner_id),
                        SqliteValue::Number(seq),
                        if action.retire { SqliteValue::Number(seq) } else { SqliteValue::Null },
                        SqliteValue::Text(encode_json(&serde_json::to_value(&record).unwrap_or(Value::Null))),
                    ],
                )
                .map_err(|failure| failure)?;
        } else {
            let row = executor
                .get(&format!("SELECT record FROM {} WHERE id = ?", documents), &[SqliteValue::Number(*id)])
                .map_err(|failure| failure)?;
            let Some(row) = row else {
                return Err(ChordFailure::Generic(format!(
                    "Unknown document: {}",
                    pi_ai::jssemantics::js_number_to_string(*id)
                )));
            };
            let text = row_text(&row, 0).unwrap_or_default();
            record = serde_json::from_str(&text).unwrap_or(DocumentRecord {
                id: *id,
                kind: String::new(),
                key: None,
                created_at: 0.0,
                retired_at: None,
                scope: crate::types::DocumentScope::Session,
                history: None,
                fork: None,
            });
        }

        if let Some(content_value) = &content {
            if matches!(content_value, DocumentContent::Base { .. }) && is_current_only(&record) {
                executor
                    .run(
                        &format!("DELETE FROM {} WHERE document_id = ?", revisions),
                        &[SqliteValue::Number(*id)],
                    )
                    .map_err(|failure| failure)?;
            }
            let encoded = match content_value {
                DocumentContent::Base { value, .. } => encode_json(&Value::Object(value.clone())),
                DocumentContent::Delta { ops, .. } => encode_json(&Value::Array(ops.clone())),
            };
            let version = match content_value {
                DocumentContent::Base { version, .. } | DocumentContent::Delta { version, .. } => *version,
            };
            let kind_text = match content_value {
                DocumentContent::Base { .. } => "base",
                DocumentContent::Delta { .. } => "delta",
            };
            executor
                .run(
                    &format!(
                        "INSERT INTO {} (document_id, seq, kind, version, content) VALUES (?, ?, ?, ?, ?)",
                        revisions
                    ),
                    &[
                        SqliteValue::Number(*id),
                        SqliteValue::Number(seq),
                        SqliteValue::Text(kind_text.to_string()),
                        SqliteValue::Number(version),
                        SqliteValue::Text(encoded),
                    ],
                )
                .map_err(|failure| failure)?;
        }

        if action.retire {
            if action.create.is_none() {
                let mut updated = record.clone();
                updated.retired_at = Some(seq);
                executor
                    .run(
                        &format!("UPDATE {} SET retired_at = ?, record = ? WHERE id = ?", documents),
                        &[
                            SqliteValue::Number(seq),
                            SqliteValue::Text(encode_json(&serde_json::to_value(&updated).unwrap_or(Value::Null))),
                            SqliteValue::Number(*id),
                        ],
                    )
                    .map_err(|failure| failure)?;
            }
            if is_current_only(&record) {
                executor
                    .run(
                        &format!("DELETE FROM {} WHERE document_id = ?", revisions),
                        &[SqliteValue::Number(*id)],
                    )
                    .map_err(|failure| failure)?;
            }
        }
    }
    Ok(())
}

fn materialize_document(
    executor: &mut dyn SqliteExecutor,
    tables: &Value,
    id: DocumentId,
    at: &DocumentPoint,
) -> Result<Option<StoredDocument>, SqliteStorageError> {
    let documents = tables.get("documents").and_then(Value::as_str).unwrap_or("");
    let revisions = tables.get("documentRevisions").and_then(Value::as_str).unwrap_or("");
    let row = executor
        .get(&format!("SELECT record FROM {} WHERE id = ?", documents), &[SqliteValue::Number(id)])
        .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
    let Some(row) = row else { return Ok(None) };
    let text = row_text(&row, 0).ok_or_else(|| SqliteStorageError::plain("Unexpected token in JSON"))?;
    let record: DocumentRecord =
        serde_json::from_str(&text).map_err(|_| SqliteStorageError::plain("Unexpected token in JSON"))?;
    if let DocumentPoint::Seq(_) = at {
        if is_current_only(&record) {
            return Err(SqliteStorageError::request(format!(
                "Document {} does not retain historical content",
                pi_ai::jssemantics::js_number_to_string(id)
            )));
        }
    }
    if !is_alive_at(&record, at) {
        return Ok(None);
    }
    let upper = match at {
        DocumentPoint::Current => 9.007199254740991e15,
        DocumentPoint::Seq(seq) => *seq,
    };
    let base = executor
        .get(
            &format!(
                "SELECT seq, kind, version, content FROM {}\n\t\t\t\tWHERE document_id = ? AND kind = 'base' AND seq <= ? ORDER BY seq DESC LIMIT 1",
                revisions
            ),
            &[SqliteValue::Number(id), SqliteValue::Number(upper)],
        )
        .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
    let Some(base_row) = base else {
        return Err(SqliteStorageError::plain(format!(
            "Document {} is missing a required base",
            pi_ai::jssemantics::js_number_to_string(id)
        )));
    };
    let base_seq = row_number(&base_row, 0).unwrap_or(f64::NAN);
    let base_version = row_number(&base_row, 2).unwrap_or(f64::NAN);
    let base_content = row_text(&base_row, 3).unwrap_or_default();
    let mut value: Value = serde_json::from_str(&base_content).unwrap_or(Value::Null);
    let tail = executor
        .all(
            &format!(
                "SELECT seq, kind, version, content FROM {}\n\t\t\t\tWHERE document_id = ? AND seq > ? AND seq <= ? ORDER BY seq",
                revisions
            ),
            &[SqliteValue::Number(id), SqliteValue::Number(base_seq), SqliteValue::Number(upper)],
        )
        .map_err(|failure| SqliteStorageError::from_chord(&failure))?;
    let mut deltas_since_base = 0.0;
    for revision in &tail {
        let kind = row_text(revision, 1).unwrap_or_default();
        let version = row_number(revision, 2).unwrap_or(f64::NAN);
        let content = row_text(revision, 3).unwrap_or_default();
        if kind != "delta" || version != base_version {
            return Err(SqliteStorageError::plain(format!(
                "Document {} crosses a stored version boundary without a base",
                pi_ai::jssemantics::js_number_to_string(id)
            )));
        }
        let ops_value: Value = serde_json::from_str(&content).unwrap_or(Value::Null);
        let mut ops: Vec<Op> = Vec::new();
        if let Some(items) = ops_value.as_array() {
            for item in items {
                match pi_chord::delta::assert_valid_op(item) {
                    Ok(op) => ops.push(op),
                    Err(_) => {}
                }
            }
        }
        value = delta_apply(Some(value), &ops).map_err(|failure| SqliteStorageError::from_chord(&failure))?;
        deltas_since_base += 1.0;
    }
    let value_object: JsonObject = match value {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    Ok(Some(StoredDocument {
        record,
        version: base_version,
        value: value_object,
        deltas_since_base,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_key_stable_and_exact() {
        let record = DocumentRecord {
            id: 5.0,
            kind: "note".to_string(),
            key: Some("k1".to_string()),
            created_at: 1.0,
            retired_at: None,
            scope: crate::types::DocumentScope::Conversation { conversation_id: 2.0 },
            history: Some(crate::types::DocumentHistory::Latest),
            fork: None,
        };
        let key = address_key(&record);
        // encodeIndexedString JSON.stringify(["\"note\"","conversation",2,1,"\"k1\""])
        assert_eq!(key, "[\"\\\"note\\\"\",\"conversation\",2,1,\"\\\"k1\\\"\"]");
    }

    #[test]
    fn encode_indexed_string_json_exact() {
        assert_eq!(encode_indexed_string("gen"), "\"gen\"");
        assert_eq!(encode_indexed_string(""), "\"\"");
    }

    #[test]
    fn scan_sql_direction_and_param() {
        let start = crate::storage::scan::ScanStart { order: crate::storage::scan::ScanOrder::Ascending, after: Some(3.0) };
        let scan = scan_sql(&start);
        assert_eq!(scan.clause, "id > ?");
        assert_eq!(scan.direction, "ASC");
        let start = crate::storage::scan::ScanStart { order: crate::storage::scan::ScanOrder::Descending, after: None };
        let scan = scan_sql(&start);
        assert_eq!(scan.clause, "id < ?");
        assert_eq!(scan.param, f64::MAX);
    }

    #[test]
    fn write_id_all_discriminant() {
        let conv = StorageWrite::Conversation {
            value: crate::types::ConversationRecord { id: 2.0, parent: None, owner: None },
        };
        assert_eq!(write_id(&conv), Some(2.0));
        let retire = StorageWrite::DocumentRetire { id: 9.0 };
        assert_eq!(write_id(&retire), None);
    }

    #[test]
    fn js_max_comparator_exact() {
        assert_eq!(js_max(10.0, 3.0), 10.0);
        assert_eq!(js_max(3.0, 10.0), 10.0);
        assert_eq!(js_max(f64::NAN, 3.0), 3.0, "NaN loses (second arg wins unless first is non-NaN)");
    }

    #[test]
    fn read_json_column_coercion_number_and_unknown_field() {
        let row_num = [SqliteValue::Number(42.0)];
        assert_eq!(read_json_column(&row_num, 0).expect("42"), serde_json::json!(42));
        let row_bool = [SqliteValue::Bool(true)];
        assert_eq!(read_json_column(&row_bool, 0).expect("true"), serde_json::json!(true));
        let row_extra = [SqliteValue::Text(r#"{"id":11,"conversationId":2,"kind":"pi.user","parentId":10}"#.to_string())];
        let parsed = read_json_column(&row_extra, 0).expect("extra");
        assert_eq!(parsed.get("parentId"), Some(&serde_json::json!(10)));
    }
}
