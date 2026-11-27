use std::collections::{BTreeSet, HashMap, HashSet};

use pi_chord::types::Ctx;
use serde_json::{json, Map, Value};

use crate::env::{
    CreateDirOptions, FileContent, FileErrorCode, FileSystem, RemoveOptions,
};
use crate::storage::memory::{MemoryStorage, MemoryStorageError, StoredTask};
use crate::types::{
    Cursor, DocumentContent, DocumentPoint, DocumentRecord, EntryRecord, Id, Page, Seq,
    StorageWrite, StoredDocument,
};

/// `FORMAT_VERSION` (storage.ts:29).
const FORMAT_VERSION: f64 = 1.0;
/// `MAIN_FILE` (storage.ts:30).
pub const MAIN_FILE: &str = "main.jsonl";
/// `RECLAIM_SUFFIX` (storage.ts:31).
const RECLAIM_SUFFIX: &str = ".reclaim";

#[derive(Debug, Clone)]
pub struct JsonlError {
    pub message: String,
}

impl JsonlError {
    fn corrupted(message: impl Into<String>) -> Self {
        JsonlError { message: message.into() }
    }
    fn plain(message: impl Into<String>) -> Self {
        JsonlError { message: message.into() }
    }
    fn from_memory(error: MemoryStorageError) -> Self {
        JsonlError { message: error.message() }
    }
    /// `errorFromFile(action, error)` (storage.ts:114-115) — `FileError.message`.
    fn from_file(action: &str, error: &crate::env::FileError) -> Self {
        JsonlError::plain(format!("JSONL {} failed: {}", action, error.message))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct JsonlStorageOptions {
    pub fsync: bool,
}

fn js_num(value: f64) -> Value {
    if value == value.trunc() && value.abs() < 9.007_199_254_740_992e15 {
        Value::Number(serde_json::Number::from(value as i64))
    } else {
        serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
    }
}

fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.trunc() == value && value.abs() <= 9.007199254740991e15
}

fn is_object(value: &Value) -> bool {
    value.is_object()
}

/// `sidecarFileName(kind, id)` (storage.ts:101).
fn sidecar_file_name(kind: &str, id: f64) -> String {
    format!("{}-{}.jsonl", kind, js_num_to_string(id))
}

fn js_num_to_string(value: f64) -> String {
    if value == value.trunc() && value.abs() < 9.007_199_254_740_992e15 {
        format!("{}", value as i64)
    } else {
        let mut text = value.to_string();
        if text.ends_with(".0") {
            text.truncate(text.len() - 2);
        }
        text
    }
}

/// `isSidecarFileName` (storage.ts:103) — `^(?:doc|task)-(?:0|[1-9]\d*)\.jsonl$`.
fn is_sidecar_file_name(name: &str) -> bool {
    let body = match name.strip_suffix(".jsonl") {
        Some(body) => body,
        None => return false,
    };
    let (kind, digits) = match body.split_once('-') {
        Some(parts) => parts,
        None => return false,
    };
    if kind != "doc" && kind != "task" {
        return false;
    }
    valid_digit_run(digits)
}

/// `isReclaimFileName` (storage.ts:105).
fn is_reclaim_file_name(name: &str) -> bool {
    let body = match name.strip_suffix(".jsonl.reclaim") {
        Some(body) => body,
        None => return false,
    };
    let (kind, digits) = match body.split_once('-') {
        Some(parts) => parts,
        None => return false,
    };
    if kind != "doc" && kind != "task" {
        return false;
    }
    valid_digit_run(digits)
}

fn valid_digit_run(digits: &str) -> bool {
    if digits == "0" {
        return true;
    }
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && digits.as_bytes()[0] != b'0'
}

/// `isCurrentOnly(record)` (storage.ts:107-108).
fn is_current_only(record: &DocumentRecord) -> bool {
    !matches!(record.scope, crate::types::DocumentScope::Conversation { .. })
        || record.history == Some(crate::types::DocumentHistory::Latest)
}

fn is_current_only_raw(record: &Value) -> bool {
    let scope_kind = record.get("scope").and_then(|scope| scope.get("kind")).and_then(Value::as_str);
    if scope_kind != Some("conversation") {
        return true;
    }
    record.get("history").and_then(Value::as_str) == Some("latest")
}

fn sidecar_numeric_id(file: &str) -> f64 {
    let start = file.find('-').map(|index| index + 1).unwrap_or(file.len());
    let end = file.len().saturating_sub(".jsonl".len());
    file[start..end].parse::<f64>().unwrap_or(f64::NAN)
}

enum MainOp {
    Main(Value),
    TaskSidecar { id: f64, ordinal: f64 },
    DocumentCreate { record: Value, ordinal: f64 },
    DocumentChange { id: f64, ordinal: f64 },
}

struct ParsedLine<T> {
    value: T,
    start: usize,
}

struct ParsedFile<T> {
    path: String,
    lines: Vec<ParsedLine<T>>,
}

fn parse_json_text(text: &str, description: &str) -> Result<Value, JsonlError> {
    serde_json::from_str::<Value>(text)
        .map_err(|_| JsonlError::corrupted(format!("Malformed complete {}", description)))
}

fn validate_main_operation(value: &Value, description: &str) -> Result<MainOp, JsonlError> {
    let invalid_write = || JsonlError::corrupted(format!("Invalid write in {}", description));
    if !is_object(value) || value.get("type").and_then(Value::as_str).is_none() {
        return Err(invalid_write());
    }
    let write_type = value.get("type").and_then(Value::as_str).unwrap_or("");
    let invalid = |what: &str| {
        JsonlError::corrupted(format!("Invalid {} in {}", what, description))
    };
    match write_type {
        "conversation" | "entry" | "submission" => {
            let inner = value.get("value").unwrap_or(&Value::Null);
            let id = inner.get("id").and_then(Value::as_f64);
            if !is_object(inner) || !id.map(is_safe_integer).unwrap_or(false) {
                return Err(invalid(write_type));
            }
            Ok(MainOp::Main(value.clone()))
        }
        "task" => {
            let inner = value.get("value").unwrap_or(&Value::Null);
            let id = inner.get("id").and_then(Value::as_f64);
            let status = inner
                .get("state")
                .filter(|state| state.is_object())
                .and_then(|state| state.get("status"))
                .and_then(Value::as_str);
            if !is_object(inner)
                || !id.map(is_safe_integer).unwrap_or(false)
                || status != Some("terminal")
            {
                return Err(invalid("terminal task write"));
            }
            Ok(MainOp::Main(value.clone()))
        }
        "document.retire" => {
            let id = value.get("id").and_then(Value::as_f64);
            if !id.map(is_safe_integer).unwrap_or(false) {
                return Err(invalid("document retirement"));
            }
            Ok(MainOp::Main(value.clone()))
        }
        "task.sidecar" => {
            let id = value.get("id").and_then(Value::as_f64);
            let ordinal = value.get("ordinal").and_then(Value::as_f64);
            let ok = id.map(is_safe_integer).unwrap_or(false)
                && ordinal.map(is_safe_integer).unwrap_or(false)
                && ordinal.unwrap_or(-1.0) >= 0.0;
            if !ok {
                return Err(invalid("task sidecar write"));
            }
            Ok(MainOp::TaskSidecar {
                id: id.unwrap_or(0.0),
                ordinal: ordinal.unwrap_or(0.0),
            })
        }
        "document.create" => {
            let record = value.get("record").unwrap_or(&Value::Null);
            let id = record.get("id").and_then(Value::as_f64);
            let ordinal = value.get("ordinal").and_then(Value::as_f64);
            let ok = is_object(record)
                && id.map(is_safe_integer).unwrap_or(false)
                && ordinal.map(is_safe_integer).unwrap_or(false)
                && ordinal.unwrap_or(-1.0) >= 0.0;
            if !ok {
                return Err(invalid("document creation"));
            }
            Ok(MainOp::DocumentCreate {
                record: record.clone(),
                ordinal: ordinal.unwrap_or(0.0),
            })
        }
        "document.change" => {
            let id = value.get("id").and_then(Value::as_f64);
            let ordinal = value.get("ordinal").and_then(Value::as_f64);
            let ok = id.map(is_safe_integer).unwrap_or(false)
                && ordinal.map(is_safe_integer).unwrap_or(false)
                && ordinal.unwrap_or(-1.0) >= 0.0;
            if !ok {
                return Err(invalid("document change"));
            }
            Ok(MainOp::DocumentChange {
                id: id.unwrap_or(0.0),
                ordinal: ordinal.unwrap_or(0.0),
            })
        }
        _ => Err(JsonlError::corrupted(format!("Unknown write type in {}", description))),
    }
}

/// `parseMainMarker` (storage.ts:175-194).
fn parse_main_marker(text: &str, line: usize) -> Result<(f64, Vec<MainOp>), JsonlError> {
    let description = format!("{} line {}", MAIN_FILE, line);
    let value = parse_json_text(text, &description)?;
    let seq = value.get("seq").and_then(Value::as_f64);
    let ok = is_object(&value)
        && value.get("format").and_then(Value::as_f64) == Some(FORMAT_VERSION)
        && value.get("type").and_then(Value::as_str) == Some("commit")
        && seq.map(is_safe_integer).unwrap_or(false)
        && seq.unwrap_or(0.0) >= 1.0
        && value.get("writes").map(Value::is_array).unwrap_or(false);
    if !ok {
        return Err(JsonlError::corrupted(format!("Invalid commit marker in {}", description)));
    }
    let mut writes = Vec::new();
    for write in value.get("writes").unwrap().as_array().unwrap() {
        writes.push(validate_main_operation(write, &description)?);
    }
    Ok((seq.unwrap_or(0.0), writes))
}

/// `validateDocumentContent` (storage.ts:196-203).
fn validate_document_content(value: &Value, description: &str) -> Result<(), JsonlError> {
    let version = value.get("version").and_then(Value::as_f64);
    if !is_object(value) || !version.map(is_safe_integer).unwrap_or(false) || version.unwrap_or(0.0) < 1.0
    {
        return Err(JsonlError::corrupted(format!("Invalid document content in {}", description)));
    }
    let kind = value.get("kind").and_then(Value::as_str);
    if kind == Some("base") && value.get("value").map(is_object).unwrap_or(false) {
        return Ok(());
    }
    if kind == Some("delta") && value.get("ops").map(Value::is_array).unwrap_or(false) {
        return Ok(());
    }
    Err(JsonlError::corrupted(format!("Invalid document content in {}", description)))
}

fn parse_sidecar_record(text: &str, file: &str, line: usize) -> Result<(Value, f64, f64), JsonlError> {
    let description = format!("{} line {}", file, line);
    let value = parse_json_text(text, &description)?;
    let seq = value.get("seq").and_then(Value::as_f64);
    let ordinal = value.get("ordinal").and_then(Value::as_f64);
    let payload = value.get("payload");
    let ok = is_object(&value)
        && value.get("format").and_then(Value::as_f64) == Some(FORMAT_VERSION)
        && value.get("type").and_then(Value::as_str) == Some("record")
        && seq.map(is_safe_integer).unwrap_or(false)
        && seq.unwrap_or(0.0) >= 1.0
        && ordinal.map(is_safe_integer).unwrap_or(false)
        && ordinal.unwrap_or(-1.0) >= 0.0
        && payload.map(is_object).unwrap_or(false)
        && payload
            .and_then(|payload| payload.get("type"))
            .map(Value::is_string)
            .unwrap_or(false);
    if !ok {
        return Err(JsonlError::corrupted(format!("Invalid sidecar record in {}", description)));
    }
    let payload = payload.unwrap();
    let payload_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
    if payload_type == "task" {
        let inner = payload.get("value").unwrap_or(&Value::Null);
        let id = inner.get("id").and_then(Value::as_f64);
        let status = inner
            .get("state")
            .filter(|state| state.is_object())
            .and_then(|state| state.get("status"))
            .and_then(Value::as_str);
        let invalid_live = !is_object(inner)
            || !id.map(is_safe_integer).unwrap_or(false)
            || !inner.get("state").map(is_object).unwrap_or(false)
            || status == Some("terminal");
        if invalid_live {
            return Err(JsonlError::corrupted(format!("Invalid live task record in {}", description)));
        }
    } else if payload_type == "document" {
        let id = payload.get("id").and_then(Value::as_f64);
        if !id.map(is_safe_integer).unwrap_or(false) {
            return Err(JsonlError::corrupted(format!("Invalid document record in {}", description)));
        }
        validate_document_content(payload.get("content").unwrap_or(&Value::Null), &description)?;
    } else {
        return Err(JsonlError::corrupted(format!("Unknown sidecar record type in {}", description)));
    }
    Ok((value, seq.unwrap_or(0.0), ordinal.unwrap_or(0.0)))
}

// ======================================================================
// JsonlStorage (storage.ts:242-848)
// ======================================================================

pub struct JsonlStorage {
    fs: Box<dyn FileSystem>,
    directory: String,
    main_path: String,
    fsync: bool,
    memory: MemoryStorage,
    current_only_documents: Vec<f64>,
    live_task_sidecars: Vec<f64>,
    closed: bool,
    poison_error: Option<String>,
}

impl JsonlStorage {
    pub fn open(
        directory: &str,
        mut fs: Box<dyn FileSystem>,
        context: &Ctx,
        options: JsonlStorageOptions,
    ) -> Result<JsonlStorage, JsonlError> {
        let absolute = fs
            .absolute_path(directory, context)
            .map_err(|error| JsonlError::from_file("path resolution", &error))?;
        fs.create_dir(&absolute, Some(CreateDirOptions { recursive: Some(true) }), context)
            .map_err(|error| JsonlError::from_file("directory creation", &error))?;
        let main_path = fs
            .join_path(&[absolute.clone(), MAIN_FILE.to_string()], context)
            .map_err(|error| JsonlError::from_file("path join", &error))?;
        let mut storage = JsonlStorage {
            fs,
            directory: absolute,
            main_path,
            fsync: options.fsync,
            memory: MemoryStorage::new(),
            current_only_documents: Vec::new(),
            live_task_sidecars: Vec::new(),
            closed: false,
            poison_error: None,
        };
        storage.recover(context)?;
        Ok(storage)
    }

    // ── assertUsable / poison / store (storage.ts:834-847) ──────────────

    fn assert_usable(&self) -> Result<(), JsonlError> {
        if self.closed {
            return Err(JsonlError::plain("JsonlStorage is closed"));
        }
        if let Some(message) = &self.poison_error {
            return Err(JsonlError::plain(message.clone()));
        }
        Ok(())
    }

    fn poison(&mut self, _cause: JsonlError) -> JsonlError {
        if self.poison_error.is_none() {
            self.poison_error = Some("JSONL storage is poisoned and must be reopened".to_string());
        }
        JsonlError::plain("JSONL storage is poisoned and must be reopened")
    }

    // ── commit (storage.ts:278-309) ─────────────────────────────────────

    pub fn commit(
        &mut self,
        writes: &[StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        context: &Ctx,
    ) -> Result<Seq, JsonlError> {
        self.assert_usable()?;
        let mut prepared = self.memory.prepare_commit(writes, None).map_err(JsonlError::from_memory)?;
        let resolved = prepared.writes.clone();
        let (marker, sidecars) = self.encode_commit(prepared.seq, &resolved);
        let reclamations = self.plan_reclamations(&resolved, &sidecars);

        let mut sidecar_paths = Vec::new();
        for (file, _) in &sidecars {
            let path = self.resolve_file(file, context)?;
            sidecar_paths.push(path);
        }
        for ((file, content), path) in sidecars.iter().zip(sidecar_paths.iter()) {
            if let Err(error) = self.fs.append_file(path, FileContent::Text(content), context) {
                let poisoned = self.poison(JsonlError::from_file(&format!("append to {}", file), &error));
                return Err(poisoned);
            }
        }
        if self.fsync {
            for ((file, _), path) in sidecars.iter().zip(sidecar_paths.iter()) {
                if let Err(error) = self.fs.flush_file(path, context) {
                    let poisoned = self.poison(JsonlError::from_file(&format!("flush of {}", file), &error));
                    return Err(poisoned);
                }
            }
        }
        if let Err(error) = self.fs.append_file(&self.main_path, FileContent::Text(&marker), context) {
            let poisoned = self.poison(JsonlError::from_file(&format!("append to {}", MAIN_FILE), &error));
            return Err(poisoned);
        }
        let seq = self.memory.apply_prepared(&mut prepared);
        self.adopt_sidecar_state(&resolved);
        adopt(seq);
        self.reclaim_sidecars(&reclamations, context);
        Ok(seq)
    }

    pub fn mint_id(&mut self, _context: &Ctx) -> Result<Id, JsonlError> {
        self.assert_usable()?;
        self.memory.mint_id().map_err(JsonlError::from_memory)
    }

    pub fn conversation(&self, id: &Value, context: &Ctx) -> Result<Option<crate::types::ConversationRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.conversation(id, context).map_err(JsonlError::from_memory)
    }

    pub fn scan_conversations(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::ConversationRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.scan_conversations(query, limit, cursor, context).map_err(JsonlError::from_memory)
    }

    pub fn entry(&self, id: &Value, context: &Ctx) -> Result<Option<crate::storage::memory::EntryWithCommitSeq>, JsonlError> {
        self.assert_usable()?;
        self.memory.entry(id, context).map_err(JsonlError::from_memory)
    }

    pub fn entry_scoped(
        &self,
        conversation_id: &Value,
        id: &Value,
        context: &Ctx,
    ) -> Result<Option<crate::storage::memory::EntryWithCommitSeq>, JsonlError> {
        self.assert_usable()?;
        self.memory.entry_scoped(conversation_id, id, context).map_err(JsonlError::from_memory)
    }

    pub fn find_latest_head_marker(
        &self,
        conversation_id: Option<&Value>,
        at_or_before_entry_id: Option<Id>,
        context: &Ctx,
    ) -> Result<Option<EntryRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory
            .find_latest_head_marker(conversation_id, at_or_before_entry_id, context)
            .map_err(JsonlError::from_memory)
    }

    pub fn scan_entries(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<EntryRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.scan_entries(query, limit, cursor, context).map_err(JsonlError::from_memory)
    }

    pub fn task(&self, id: &Value, context: &Ctx) -> Result<Option<StoredTask>, JsonlError> {
        self.assert_usable()?;
        self.memory.task(id, context).map_err(JsonlError::from_memory)
    }

    pub fn scan_tasks(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<StoredTask>, JsonlError> {
        self.assert_usable()?;
        self.memory.scan_tasks(query, limit, cursor, context).map_err(JsonlError::from_memory)
    }

    pub fn submission(&self, id: &Value, context: &Ctx) -> Result<Option<crate::types::SubmissionRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.submission(id, context).map_err(JsonlError::from_memory)
    }

    pub fn scan_submissions(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::SubmissionRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.scan_submissions(query, limit, cursor, context).map_err(JsonlError::from_memory)
    }

    pub fn submission_by_request(
        &self,
        conversation_id: &Value,
        request_id: &Value,
        context: &Ctx,
    ) -> Result<Option<crate::types::SubmissionRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory
            .submission_by_request(conversation_id, request_id, context)
            .map_err(JsonlError::from_memory)
    }

    pub fn find_document(
        &self,
        address: &crate::types::DocumentAddress,
        at: DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<DocumentRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.find_document(address, at, context).map_err(JsonlError::from_memory)
    }

    pub fn document(&self, id: &Value, at: DocumentPoint, context: &Ctx) -> Result<Option<StoredDocument>, JsonlError> {
        self.assert_usable()?;
        self.memory.document(id, at, context).map_err(JsonlError::from_memory)
    }

    pub fn scan_documents(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&Cursor>,
        context: &Ctx,
    ) -> Result<Page<DocumentRecord>, JsonlError> {
        self.assert_usable()?;
        self.memory.scan_documents(query, limit, cursor, context).map_err(JsonlError::from_memory)
    }

    /// `close` (storage.ts:380-384).
    pub fn close(&mut self, context: &Ctx) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.memory.close(context);
    }

    // ── encodeCommit (storage.ts:386-451) ───────────────────────────────

    fn sidecar_record(seq: Seq, ordinal: f64, payload: Value) -> Value {
        json!({
            "format": js_num(FORMAT_VERSION),
            "type": "record",
            "seq": js_num(seq),
            "ordinal": js_num(ordinal),
            "payload": payload,
        })
    }

    fn main_marker(seq: Seq, writes: Vec<Value>) -> Value {
        json!({
            "format": js_num(FORMAT_VERSION),
            "type": "commit",
            "seq": js_num(seq),
            "writes": writes,
        })
    }

    fn encode_commit(&self, seq: Seq, writes: &[StorageWrite]) -> (String, Vec<(String, String)>) {
        let mut main_writes: Vec<Value> = Vec::new();
        let mut file_order: Vec<String> = Vec::new();
        let mut records: HashMap<String, Vec<Value>> = HashMap::new();
        let mut next_ordinal = 0.0;
        let mut add_sidecar = |file: String, payload: Value, file_order: &mut Vec<String>, records: &mut HashMap<String, Vec<Value>>| -> f64 {
            let ordinal = next_ordinal;
            next_ordinal += 1.0;
            if !records.contains_key(&file) {
                file_order.push(file.clone());
                records.insert(file.clone(), Vec::new());
            }
            records
                .get_mut(&file)
                .unwrap()
                .push(Self::sidecar_record(seq, ordinal, payload));
            ordinal
        };

        for write in writes {
            match write {
                StorageWrite::Conversation { .. }
                | StorageWrite::Entry { .. }
                | StorageWrite::Submission { .. }
                | StorageWrite::DocumentRetire { .. } => {
                    main_writes.push(serde_json::to_value(write).unwrap_or(Value::Null));
                }
                StorageWrite::Task { value } => {
                    if task_is_terminal(value) {
                        main_writes.push(serde_json::to_value(write).unwrap_or(Value::Null));
                    } else {
                        let file = sidecar_file_name("task", value.base.id);
                        let payload = json!({
                            "type": "task",
                            "value": serde_json::to_value(value).unwrap_or(Value::Null),
                        });
                        let ordinal = add_sidecar(file, payload, &mut file_order, &mut records);
                        main_writes.push(json!({
                            "type": "task.sidecar",
                            "id": js_num(value.base.id),
                            "ordinal": js_num(ordinal),
                        }));
                    }
                }
                StorageWrite::DocumentCreate { record, content } => {
                    let file = sidecar_file_name("doc", record.id);
                    let payload = json!({
                        "type": "document",
                        "id": js_num(record.id),
                        "content": serde_json::to_value(content).unwrap_or(Value::Null),
                    });
                    let ordinal = add_sidecar(file, payload, &mut file_order, &mut records);
                    main_writes.push(json!({
                        "type": "document.create",
                        "record": serde_json::to_value(record).unwrap_or(Value::Null),
                        "ordinal": js_num(ordinal),
                    }));
                }
                StorageWrite::DocumentChange { id, content } => {
                    let file = sidecar_file_name("doc", *id);
                    let payload = json!({
                        "type": "document",
                        "id": js_num(*id),
                        "content": serde_json::to_value(content).unwrap_or(Value::Null),
                    });
                    let ordinal = add_sidecar(file, payload, &mut file_order, &mut records);
                    main_writes.push(json!({
                        "type": "document.change",
                        "id": js_num(*id),
                        "ordinal": js_num(ordinal),
                    }));
                }
                StorageWrite::DocumentCopy { .. } => {
                    main_writes.push(serde_json::to_value(write).unwrap_or(Value::Null));
                }
            }
        }

        let mut sidecars = Vec::new();
        for file in &file_order {
            let lines: Vec<String> = records
                .get(file)
                .unwrap()
                .iter()
                .map(|record| format!("{}\n", serde_json::to_string(record).unwrap_or_default()))
                .collect();
            sidecars.push((file.clone(), lines.concat()));
        }
        let marker = format!("{}\n", serde_json::to_string(&Self::main_marker(seq, main_writes)).unwrap_or_default());
        (marker, sidecars)
    }

    // ── planReclamations (storage.ts:453-496) ───────────────────────────

    fn plan_reclamations(
        &self,
        writes: &[StorageWrite],
        encoded: &[(String, String)],
    ) -> Vec<(String, String)> {
        let mut created_current_only: Vec<f64> = Vec::new();
        let mut retired_documents: Vec<f64> = Vec::new();
        let mut base_documents: Vec<f64> = Vec::new();
        let mut final_tasks: Vec<(f64, &crate::types::TaskRecord)> = Vec::new();
        for write in writes {
            match write {
                StorageWrite::DocumentCreate { record, .. } => {
                    if is_current_only(record) && !created_current_only.contains(&record.id) {
                        created_current_only.push(record.id);
                    }
                }
                StorageWrite::DocumentChange { id, content } => {
                    if matches!(content, DocumentContent::Base { .. }) && !base_documents.contains(id) {
                        base_documents.push(*id);
                    }
                }
                StorageWrite::DocumentRetire { id } => {
                    if !retired_documents.contains(id) {
                        retired_documents.push(*id);
                    }
                }
                StorageWrite::Task { value } => {
                    if let Some(slot) = final_tasks.iter_mut().find(|(id, _)| *id == value.base.id) {
                        slot.1 = value;
                    } else {
                        final_tasks.push((value.base.id, value));
                    }
                }
                _ => {}
            }
        }

        let mut replacements: Vec<(String, String)> = Vec::new();
        let pushed = |replacements: &mut Vec<(String, String)>, file: String, content: String| {
            if let Some(slot) = replacements.iter_mut().find(|(existing, _)| *existing == file) {
                slot.1 = content;
            } else {
                replacements.push((file, content));
            }
        };
        let is_current_only_document = |id: f64| {
            self.current_only_documents.contains(&id) || created_current_only.contains(&id)
        };
        for id in &retired_documents {
            if is_current_only_document(*id) {
                pushed(&mut replacements, sidecar_file_name("doc", *id), String::new());
            }
        }
        for id in &base_documents {
            if !is_current_only_document(*id) || retired_documents.contains(id) {
                continue;
            }
            let file = sidecar_file_name("doc", *id);
            if let Some((_, content)) = encoded.iter().find(|(name, _)| *name == file) {
                pushed(&mut replacements, file, content.clone());
            }
        }
        for (id, task) in final_tasks.iter() {
            let terminal = task_is_terminal(*task);
            let has_sidecar = encoded.iter().any(|(name, _)| *name == sidecar_file_name("task", *id));
            if terminal && (self.live_task_sidecars.contains(id) || has_sidecar) {
                pushed(&mut replacements, sidecar_file_name("task", *id), String::new());
            }
        }
        replacements
    }

    // ── adoptSidecarState (storage.ts:498-507) ──────────────────────────

    fn adopt_sidecar_state(&mut self, writes: &[StorageWrite]) {
        for write in writes {
            match write {
                StorageWrite::DocumentCreate { record, .. } => {
                    if is_current_only(record) && !self.current_only_documents.contains(&record.id) {
                        self.current_only_documents.push(record.id);
                    }
                }
                StorageWrite::Task { value } => {
                    if task_is_terminal(value) {
                        self.live_task_sidecars.retain(|existing| *existing != value.base.id);
                    } else if !self.live_task_sidecars.contains(&value.base.id) {
                        self.live_task_sidecars.push(value.base.id);
                    }
                }
                _ => {}
            }
        }
    }

    // ── reclaimSidecars / replaceSidecar (storage.ts:509-535) ───────────

    fn reclaim_sidecars(&mut self, replacements: &[(String, String)], context: &Ctx) {
        if replacements.is_empty() {
            return;
        }
        if self.fsync {
            if self.fs.flush_file(&self.main_path, context).is_err() {
                return;
            }
        }
        for (file, content) in replacements {
            self.replace_sidecar(file, content, context);
        }
    }

    fn replace_sidecar(&mut self, file: &str, content: &str, context: &Ctx) {
        let Ok(path) = self.fs.join_path(&[self.directory.clone(), file.to_string()], context) else {
            return;
        };
        if content.is_empty() {
            let _ = self.fs.remove(&path, Some(RemoveOptions { force: Some(true), ..Default::default() }), context);
            return;
        }
        let temporary_path = match self
            .fs
            .join_path(&[self.directory.clone(), format!("{}{}", file, RECLAIM_SUFFIX)], context)
        {
            Ok(path) => path,
            Err(_) => return,
        };
        if self.fs.write_file(&temporary_path, FileContent::Text(content), context).is_err() {
            return;
        }
        if self.fsync && self.fs.flush_file(&temporary_path, context).is_err() {
            return;
        }
        let _ = self.fs.rename_file(&temporary_path, &path, context);
    }

    // ── recover (storage.ts:537-767) ────────────────────────────────────

    fn recover(&mut self, context: &Ctx) -> Result<(), JsonlError> {
        // main markers — readLines + parseMainMarker.
        let main: ParsedFile<(f64, Vec<MainOp>)> = Self::read_lines(
            &mut *self.fs,
            &self.main_path.clone(),
            MAIN_FILE,
            context,
            |text, line| parse_main_marker(text, line),
        )?;
        let mut previous_seq = 0.0;
        for line in &main.lines {
            if line.value.0 <= previous_seq {
                return Err(JsonlError::corrupted(format!(
                    "Commit sequence does not strictly increase in {}",
                    MAIN_FILE
                )));
            }
            previous_seq = line.value.0;
        }

        let listed = self
            .fs
            .list_dir(&self.directory, context)
            .map_err(|error| JsonlError::from_file("directory listing", &error))?;
        let mut reclaim_paths: Vec<(String, String)> = Vec::new();
        for info in &listed {
            if info.kind == crate::env::FileKind::File && is_reclaim_file_name(&info.name) {
                reclaim_paths.push((info.name.clone(), info.path.clone()));
            }
        }
        for (_, path) in &reclaim_paths {
            let _ = self
                .fs
                .remove(path, Some(RemoveOptions { force: Some(true), ..Default::default() }), context);
        }
        let mut sidecar_files: Vec<String> = listed
            .iter()
            .filter(|info| info.kind == crate::env::FileKind::File && is_sidecar_file_name(&info.name))
            .map(|info| info.name.clone())
            .collect();
        sidecar_files.sort();

        let mut parsed_files: Vec<(String, ParsedFile<(Value, f64, f64)>)> = Vec::new();
        let mut record_by_key: HashMap<(String, u64, u64), Value> = HashMap::new();
        for file in &sidecar_files {
            let path = self
                .fs
                .join_path(&[self.directory.clone(), file.clone()], context)
                .map_err(|error| JsonlError::from_file("path join", &error))?;
            let file_clone = file.clone();
            let parsed = Self::read_lines(
                &mut *self.fs,
                &path,
                &file_clone,
                context,
                |text, line| parse_sidecar_record(text, &file_clone, line),
            )?;
            let mut previous: Option<(f64, f64)> = None;
            for line in &parsed.lines {
                let (seq, ordinal) = (line.value.1, line.value.2);
                if let Some((previous_seq, previous_ordinal)) = previous {
                    if seq < previous_seq || (seq == previous_seq && ordinal <= previous_ordinal) {
                        return Err(JsonlError::corrupted(format!(
                            "Sidecar records are out of order in {}",
                            file
                        )));
                    }
                }
                previous = Some((seq, ordinal));
                record_by_key.insert((file.clone(), seq as u64, ordinal as u64), line.value.0.clone());
            }
            parsed_files.push((file.clone(), parsed));
        }

        let mut current_only_documents: Vec<f64> = Vec::new();
        let mut retired_documents: Vec<f64> = Vec::new();
        let mut final_task_is_live: Vec<(f64, bool)> = Vec::new();
        for line in &main.lines {
            for operation in &line.value.1 {
                match operation {
                    MainOp::DocumentCreate { record, .. } => {
                        if is_current_only_raw(record) {
                            let id = record.get("id").and_then(Value::as_f64).unwrap_or(0.0);
                            if !current_only_documents.contains(&id) {
                                current_only_documents.push(id);
                            }
                        }
                    }
                    MainOp::Main(value) => {
                        let write_type = value.get("type").and_then(Value::as_str).unwrap_or("");
                        if write_type == "document.retire" {
                            let id = value.get("id").and_then(Value::as_f64).unwrap_or(0.0);
                            if !retired_documents.contains(&id) {
                                retired_documents.push(id);
                            }
                        } else if write_type == "task" {
                            let id = value
                                .get("value")
                                .and_then(|value| value.get("id"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0);
                            set_task_live(&mut final_task_is_live, id, false);
                        }
                    }
                    MainOp::TaskSidecar { id, .. } => {
                        set_task_live(&mut final_task_is_live, *id, true);
                    }
                    MainOp::DocumentChange { .. } => {}
                }
            }
        }
        let retired_current_only: Vec<f64> = retired_documents
            .iter()
            .copied()
            .filter(|id| current_only_documents.contains(id))
            .collect();

        let mut latest_base_rank: HashMap<u64, (f64, f64)> = HashMap::new();
        for line in &main.lines {
            let (marker_seq, operations) = &line.value;
            for operation in operations {
                let (id, ordinal) = match operation {
                    MainOp::DocumentCreate { record, ordinal } => {
                        (record.get("id").and_then(Value::as_f64).unwrap_or(0.0), *ordinal)
                    }
                    MainOp::DocumentChange { id, ordinal } => (*id, *ordinal),
                    _ => continue,
                };
                if !current_only_documents.contains(&id) {
                    continue;
                }
                let key = (sidecar_file_name("doc", id), marker_seq, ordinal);
                let Some(record) = record_by_key.get(&(key.0.clone(), *marker_seq as u64, ordinal as u64)) else {
                    continue;
                };
                let payload = record.get("payload").unwrap_or(&Value::Null);
                let is_base = payload.get("type").and_then(Value::as_str) == Some("document")
                    && payload.get("id").and_then(Value::as_f64) == Some(id)
                    && payload
                        .get("content")
                        .and_then(|content| content.get("kind"))
                        .and_then(Value::as_str)
                        == Some("base");
                if !is_base {
                    continue;
                }
                let rank = (*marker_seq, ordinal);
                let replace = match latest_base_rank.get(&id_u64(id)) {
                    None => true,
                    Some(previous) => {
                        rank.0 > previous.0 || (rank.0 == previous.0 && rank.1 > previous.1)
                    }
                };
                if replace {
                    latest_base_rank.insert(id_u64(id), rank);
                }
            }
        }
        let is_before_latest_base = |id: f64, seq: f64, ordinal: f64| -> bool {
            match latest_base_rank.get(&id_u64(id)) {
                Some((base_seq, base_ordinal)) => seq < *base_seq || (seq == *base_seq && ordinal < *base_ordinal),
                None => false,
            }
        };
        let terminal_tasks: BTreeSet<u64> = final_task_is_live
            .iter()
            .filter(|(_, live)| !live)
            .map(|(id, _)| id_u64(*id))
            .collect();

        let mut confirmed: HashSet<(String, u64, u64)> = HashSet::new();
        for line in &main.lines {
            let (marker_seq, operations) = (&line.value.0, &line.value.1);
            let mut writes: Vec<StorageWrite> = Vec::new();
            for operation in operations {
                match operation {
                    MainOp::Main(value) => {
                        match serde_json::from_value::<StorageWrite>(value.clone()) {
                            Ok(write) => writes.push(write),
                            Err(_) => writes.push(StorageWrite::DocumentRetire { id: f64::NAN }),
                        }
                    }
                    MainOp::TaskSidecar { id, ordinal } => {
                        let optional = terminal_tasks.contains(&id_u64(*id));
                        let record = self.confirm_record(
                            *marker_seq,
                            *ordinal,
                            &sidecar_file_name("task", *id),
                            &record_by_key,
                            &mut confirmed,
                            optional,
                        )?;
                        if let Some(record) = record {
                            let payload = record.get("payload").unwrap_or(&Value::Null);
                            let inner = payload.get("value").unwrap_or(&Value::Null);
                            let ok = payload.get("type").and_then(Value::as_str) == Some("task")
                                && inner.get("id").and_then(Value::as_f64) == Some(*id);
                            if !ok {
                                return Err(JsonlError::corrupted(format!(
                                    "Confirmed task sidecar data does not match commit {}",
                                    js_num_to_string(*marker_seq)
                                )));
                            }
                            if !optional {
                                match serde_json::from_value::<StorageWrite>(json!({
                                    "type": "task",
                                    "value": inner,
                                })) {
                                    Ok(write) => writes.push(write),
                                    Err(_) => writes.push(StorageWrite::DocumentRetire { id: f64::NAN }),
                                }
                            }
                        }
                    }
                    MainOp::DocumentCreate { record, ordinal } => {
                        let id = record.get("id").and_then(Value::as_f64).unwrap_or(0.0);
                        let reclaimed = retired_current_only.contains(&id)
                            || is_before_latest_base(id, *marker_seq, *ordinal);
                        let confirmed_record = self.confirm_record(
                            *marker_seq,
                            *ordinal,
                            &sidecar_file_name("doc", id),
                            &record_by_key,
                            &mut confirmed,
                            reclaimed,
                        )?;
                        let mut content: Option<DocumentContent> = None;
                        if let Some(record) = confirmed_record {
                            let payload = record.get("payload").unwrap_or(&Value::Null);
                            let ok = payload.get("type").and_then(Value::as_str) == Some("document")
                                && payload.get("id").and_then(Value::as_f64) == Some(id);
                            if !ok {
                                return Err(JsonlError::corrupted(format!(
                                    "Confirmed document sidecar data does not match commit {}",
                                    js_num_to_string(*marker_seq)
                                )));
                            }
                            match serde_json::from_value::<DocumentContent>(
                                payload.get("content").unwrap_or(&Value::Null).clone(),
                            ) {
                                Ok(parsed) => content = Some(parsed),
                                Err(_) => content = None,
                            }
                        }
                        if reclaimed || content.is_none() {
                            writes.push(StorageWrite::DocumentCreate {
                                record: serde_json::from_value::<DocumentRecord>(record.clone())
                                    .map_err(|_| {
                                        JsonlError::corrupted(format!(
                                            "Invalid committed state at sequence {}",
                                            js_num_to_string(*marker_seq)
                                        ))
                                    })?,
                                content: DocumentContent::Base { version: 1.0, value: Map::new() },
                            });
                        } else {
                            writes.push(StorageWrite::DocumentCreate {
                                record: serde_json::from_value::<DocumentRecord>(record.clone())
                                    .map_err(|_| {
                                        JsonlError::corrupted(format!(
                                            "Invalid committed state at sequence {}",
                                            js_num_to_string(*marker_seq)
                                        ))
                                    })?,
                                content: content.unwrap_or(DocumentContent::Base {
                                    version: 1.0,
                                    value: Map::new(),
                                }),
                            });
                        }
                    }
                    MainOp::DocumentChange { id, ordinal } => {
                        let reclaimed = retired_current_only.contains(id)
                            || is_before_latest_base(*id, *marker_seq, *ordinal);
                        let confirmed_record = self.confirm_record(
                            *marker_seq,
                            *ordinal,
                            &sidecar_file_name("doc", *id),
                            &record_by_key,
                            &mut confirmed,
                            reclaimed,
                        )?;
                        let mut content: Option<DocumentContent> = None;
                        if let Some(record) = confirmed_record {
                            let payload = record.get("payload").unwrap_or(&Value::Null);
                            let ok = payload.get("type").and_then(Value::as_str) == Some("document")
                                && payload.get("id").and_then(Value::as_f64) == Some(*id);
                            if !ok {
                                return Err(JsonlError::corrupted(format!(
                                    "Confirmed document sidecar data does not match commit {}",
                                    js_num_to_string(*marker_seq)
                                )));
                            }
                            match serde_json::from_value::<DocumentContent>(
                                payload.get("content").unwrap_or(&Value::Null).clone(),
                            ) {
                                Ok(parsed) => content = Some(parsed),
                                Err(_) => content = None,
                            }
                        }
                        if !reclaimed {
                            if let Some(content) = content {
                                writes.push(StorageWrite::DocumentChange { id: *id, content });
                            }
                        }
                    }
                }
            }
            let replay_error = |seq: f64| {
                JsonlError::corrupted(format!(
                    "Invalid committed state at sequence {}",
                    js_num_to_string(seq)
                ))
            };
            let mut prepared = self
                .memory
                .prepare_commit(&writes, Some(*marker_seq))
                .map_err(|_| replay_error(*marker_seq))?;
            self.memory.apply_prepared(&mut prepared);
        }

        let mut reclamations: Vec<(String, String)> = Vec::new();
        for (file, parsed) in &parsed_files {
            let mut unconfirmed_at: Option<usize> = None;
            for line in &parsed.lines {
                let key = (file.clone(), line.value.1 as u64, line.value.2 as u64);
                if confirmed.contains(&key) {
                    if unconfirmed_at.is_some() {
                        return Err(JsonlError::corrupted(format!(
                            "Confirmed record follows an unconfirmed tail in {}",
                            file
                        )));
                    }
                } else if unconfirmed_at.is_none() {
                    unconfirmed_at = Some(line.start);
                }
            }
            if let Some(offset) = unconfirmed_at {
                if let Err(error) = self.fs.truncate_file(&parsed.path, offset as f64, context) {
                    return Err(JsonlError::from_file(&format!("tail truncation of {}", file), &error));
                }
            }

            let numeric_id = sidecar_numeric_id(file);
            let confirmed_lines: Vec<&ParsedLine<(Value, f64, f64)>> = parsed
                .lines
                .iter()
                .filter(|line| confirmed.contains(&(file.clone(), line.value.1 as u64, line.value.2 as u64)))
                .collect();
            let mut retained: Option<Vec<&ParsedLine<(Value, f64, f64)>>> = None;
            if file.starts_with("task-") && terminal_tasks.contains(&id_u64(numeric_id)) {
                retained = Some(Vec::new());
            } else if file.starts_with("doc-") {
                if retired_current_only.contains(&numeric_id) {
                    retained = Some(Vec::new());
                } else if latest_base_rank.contains_key(&id_u64(numeric_id)) {
                    retained = Some(
                        confirmed_lines
                            .iter()
                            .copied()
                            .filter(|line| {
                                !is_before_latest_base(numeric_id, line.value.1, line.value.2)
                            })
                            .collect(),
                    );
                }
            }
            if let Some(retained_lines) = retained {
                if retained_lines.len() < confirmed_lines.len() || retained_lines.is_empty() {
                    let lines: Vec<String> = retained_lines
                        .iter()
                        .map(|line| format!("{}\n", serde_json::to_string(&line.value.0).unwrap_or_default()))
                        .collect();
                    reclamations.push((file.clone(), lines.concat()));
                }
            }
        }
        self.reclaim_sidecars(&reclamations, context);

        for id in &current_only_documents {
            if !self.current_only_documents.contains(id) {
                self.current_only_documents.push(*id);
            }
        }
        for (id, live) in &final_task_is_live {
            if *live && !self.live_task_sidecars.contains(id) {
                self.live_task_sidecars.push(*id);
            }
        }
        Ok(())
    }

    /// `confirmRecord` (storage.ts:769-786).
    fn confirm_record(
        &self,
        marker_seq: Seq,
        ordinal: f64,
        file: &str,
        record_by_key: &HashMap<(String, u64, u64), Value>,
        confirmed: &mut HashSet<(String, u64, u64)>,
        optional: bool,
    ) -> Result<Option<Value>, JsonlError> {
        let key = (file.to_string(), marker_seq as u64, ordinal as u64);
        if confirmed.contains(&key) {
            return Err(JsonlError::corrupted("Sidecar record is confirmed more than once"));
        }
        let Some(line) = record_by_key.get(&key) else {
            if optional {
                return Ok(None);
            }
            return Err(JsonlError::corrupted(format!(
                "Missing confirmed sidecar record {} at sequence {}",
                file,
                js_num_to_string(marker_seq)
            )));
        };
        confirmed.insert(key);
        Ok(Some(line.clone()))
    }

    // ── readLines (storage.ts:788-826) ──────────────────────────────────

    fn read_lines<T>(
        fs: &mut dyn FileSystem,
        path: &str,
        name: &str,
        context: &Ctx,
        parse: impl Fn(&str, usize) -> Result<T, JsonlError>,
    ) -> Result<ParsedFile<T>, JsonlError> {
        let bytes = match fs.read_binary_file(path, context) {
            Ok(bytes) => bytes,
            Err(error) => {
                if error.code == FileErrorCode::NotFound {
                    return Ok(ParsedFile { path: path.to_string(), lines: Vec::new() });
                }
                return Err(JsonlError::from_file(&format!("read of {}", name), &error));
            }
        };
        let mut complete_size = bytes.len();
        if complete_size > 0 && bytes[complete_size - 1] != 0x0a {
            complete_size = bytes.iter().rposition(|byte| *byte == 0x0a).map(|index| index + 1).unwrap_or(0);
            if let Err(error) = fs.truncate_file(path, complete_size as f64, context) {
                return Err(JsonlError::from_file(&format!("torn-line truncation of {}", name), &error));
            }
        }
        let mut lines: Vec<ParsedLine<T>> = Vec::new();
        let mut start = 0usize;
        let mut line_number = 1usize;
        for end in 0..complete_size {
            if bytes[end] != 0x0a {
                continue;
            }
            let text = std::str::from_utf8(&bytes[start..end])
                .map_err(|_| {
                    JsonlError::corrupted(format!("Invalid UTF-8 in complete {} line {}", name, line_number))
                })?
                .to_string();
            lines.push(ParsedLine { value: parse(&text, line_number)?, start });
            start = end + 1;
            line_number += 1;
        }
        Ok(ParsedFile { path: path.to_string(), lines })
    }

    // ── resolveFile (storage.ts:828-832) ────────────────────────────────

    fn resolve_file(&mut self, file: &str, context: &Ctx) -> Result<String, JsonlError> {
        self.fs
            .join_path(&[self.directory.clone(), file.to_string()], context)
            .map_err(|error| JsonlError::from_file("path join", &error))
    }
}

fn id_u64(id: f64) -> u64 {
    if id.is_finite() && id >= 0.0 {
        id as u64
    } else {
        u64::MAX
    }
}

fn set_task_live(list: &mut Vec<(f64, bool)>, id: f64, live: bool) {
    if let Some(slot) = list.iter_mut().find(|(existing, _)| *existing == id) {
        slot.1 = live;
    } else {
        list.push((id, live));
    }
}

fn task_is_terminal(record: &crate::types::TaskRecord) -> bool {
    crate::storage::memory::task_state_status(&record.state) == crate::types::TaskStatus::Terminal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{
        BinaryReader, CreateDirOptions, DirReader, FileContent, FileError, FileKind, FileInfo,
        FileSystem, OpenBinaryOptions, ReadTextLinesOptions, RemoveOptions, TempFileOptions,
        TextLineReader, WatchTarget,
    };
    use serde_json::json;

    struct MemFs {
        files: std::collections::BTreeMap<String, Vec<u8>>,
    }

    impl MemFs {
        fn new() -> MemFs {
            MemFs { files: std::collections::BTreeMap::new() }
        }
    }

    fn unsupported(method: &str) -> FileError {
        FileError::new(FileErrorCode::NotSupported, format!("scripted fs: {} not supported", method), None)
    }

    impl FileSystem for MemFs {
        fn id(&self) -> &str {
            "mem"
        }
        fn cwd(&self) -> &str {
            "/"
        }
        fn set_cwd(&mut self, _cwd: String) {}
        fn absolute_path(&mut self, path: &str, _context: &Ctx) -> Result<String, FileError> {
            Ok(if path.starts_with('/') { path.to_string() } else { format!("/{}", path) })
        }
        fn join_path(&mut self, parts: &[String], _context: &Ctx) -> Result<String, FileError> {
            let joined = parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join("/");
            Ok(if joined.starts_with('/') { joined } else { format!("/{}", joined) })
        }
        fn read_text_file(&mut self, _path: &str, _context: &Ctx) -> Result<String, FileError> {
            Err(unsupported("readTextFile"))
        }
        fn open_text_line_reader(&mut self, _p: &str, _c: &Ctx) -> Result<Box<dyn TextLineReader + '_>, FileError> {
            Err(unsupported("openTextLineReader"))
        }
        fn read_text_lines(&mut self, _p: &str, _o: Option<ReadTextLinesOptions>, _c: &Ctx) -> Result<Vec<String>, FileError> {
            Err(unsupported("readTextLines"))
        }
        fn read_binary_file(&mut self, path: &str, _context: &Ctx) -> Result<Vec<u8>, FileError> {
            self.files.get(path).cloned().ok_or_else(|| {
                FileError::new(FileErrorCode::NotFound, format!("not found: {}", path), Some(path.to_string()))
            })
        }
        fn open_binary_reader(&mut self, _p: &str, _o: Option<OpenBinaryOptions>, _c: &Ctx) -> Result<Box<dyn BinaryReader + '_>, FileError> {
            Err(unsupported("openBinaryReader"))
        }
        fn write_file(&mut self, path: &str, content: FileContent<'_>, _context: &Ctx) -> Result<(), FileError> {
            let bytes = match content {
                FileContent::Text(text) => text.as_bytes().to_vec(),
                FileContent::Bytes(bytes) => bytes.to_vec(),
                FileContent::Raw(_) => return Err(unsupported("raw")),
            };
            self.files.insert(path.to_string(), bytes);
            Ok(())
        }
        fn append_file(&mut self, path: &str, content: FileContent<'_>, _context: &Ctx) -> Result<(), FileError> {
            let bytes = match content {
                FileContent::Text(text) => text.as_bytes().to_vec(),
                FileContent::Bytes(bytes) => bytes.to_vec(),
                FileContent::Raw(_) => return Err(unsupported("raw")),
            };
            self.files.entry(path.to_string()).or_default().extend_from_slice(&bytes);
            Ok(())
        }
        fn truncate_file(&mut self, path: &str, size: f64, _context: &Ctx) -> Result<(), FileError> {
            let entry = self.files.entry(path.to_string()).or_default();
            entry.truncate(size as usize);
            Ok(())
        }
        fn flush_file(&mut self, _path: &str, _context: &Ctx) -> Result<(), FileError> {
            Ok(())
        }
        fn rename_file(&mut self, source: &str, destination: &str, _context: &Ctx) -> Result<(), FileError> {
            let moved = self.files.remove(source);
            match moved {
                Some(bytes) => {
                    self.files.insert(destination.to_string(), bytes);
                    Ok(())
                }
                None => Err(FileError::new(FileErrorCode::NotFound, format!("not found: {}", source), Some(source.to_string()))),
            }
        }
        fn file_info(&mut self, _path: &str, _context: &Ctx) -> Result<FileInfo, FileError> {
            Err(unsupported("fileInfo"))
        }
        fn list_dir(&mut self, path: &str, _context: &Ctx) -> Result<Vec<FileInfo>, FileError> {
            let mut entries: Vec<FileInfo> = self
                .files
                .iter()
                .filter(|(entry_path, _)| {
                    entry_path.rfind('/').map(|index| &entry_path[..index]).unwrap_or("") == path
                })
                .map(|(entry_path, bytes)| FileInfo {
                    name: entry_path.rsplit('/').next().unwrap_or(entry_path).to_string(),
                    path: entry_path.clone(),
                    kind: FileKind::File,
                    size: bytes.len() as f64,
                    mtime_ms: 0.0,
                })
                .collect();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(entries)
        }
        fn open_dir_reader(&mut self, _path: &str, _context: &Ctx) -> Result<Box<dyn DirReader + '_>, FileError> {
            Err(unsupported("openDirReader"))
        }
        fn watch(&mut self, _targets: &[WatchTarget], _context: &Ctx) -> Result<Box<dyn crate::env::FileWatcher + '_>, FileError> {
            Err(unsupported("watch"))
        }
        fn canonical_path(&mut self, _path: &str, _context: &Ctx) -> Result<String, FileError> {
            Err(unsupported("canonicalPath"))
        }
        fn exists(&mut self, _path: &str, _context: &Ctx) -> Result<bool, FileError> {
            Err(unsupported("exists"))
        }
        fn create_dir(&mut self, _path: &str, _options: Option<CreateDirOptions>, _context: &Ctx) -> Result<(), FileError> {
            Ok(())
        }
        fn remove(&mut self, path: &str, options: Option<RemoveOptions>, _context: &Ctx) -> Result<(), FileError> {
            let removed = self.files.remove(path);
            match removed {
                Some(_) => Ok(()),
                None if options.and_then(|o| o.force).unwrap_or(false) => Ok(()),
                None => Err(FileError::new(FileErrorCode::NotFound, format!("not found: {}", path), Some(path.to_string()))),
            }
        }
        fn create_temp_dir(&mut self, _prefix: Option<&str>, _context: &Ctx) -> Result<String, FileError> {
            Err(unsupported("createTempDir"))
        }
        fn create_temp_file(&mut self, _options: Option<TempFileOptions>, _context: &Ctx) -> Result<String, FileError> {
            Err(unsupported("createTempFile"))
        }
        fn cleanup(&mut self, _context: &Ctx) -> Result<(), FileError> {
            Err(unsupported("cleanup"))
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            aborted: false,
            abort_reason: None,
            root_id: "test".to_string(),
            code_version: 0,
            principal: Value::Null,
        }
    }

    #[test]
    fn commit_writes_marker_and_conversation_readable() {
        let fs = MemFs::new();
        let context = ctx();
        let mut storage = JsonlStorage::open("/store", Box::new(fs), &context, JsonlStorageOptions { fsync: false })
            .expect("clean open");
        let writes = vec![StorageWrite::Conversation {
            value: crate::types::ConversationRecord { id: 2.0, parent: None, owner: None },
        }];
        let mut adopted = Vec::new();
        let seq = storage
            .commit(&writes, &mut |seq| adopted.push(seq), &context)
            .expect("commit succeeded");
        assert_eq!(seq, 1.0);
        assert_eq!(adopted, vec![1.0]);
        let record = storage.conversation(&json!(2.0), &context).expect("read").expect("exists");
        assert_eq!(record.id, 2.0);
    }

    #[test]
    fn torn_line_main_truncated_on_newline_last() {
        let mut fs = MemFs::new();
        fs.files.insert(
            "/store/main.jsonl".to_string(),
            b"LINE1\nTORN".to_vec(),
        );
        let context = ctx();
        let torn = match JsonlStorage::open("/store", Box::new(fs), &context, JsonlStorageOptions { fsync: false }) {
            Err(error) => error,
            Ok(_) => panic!("LINE1 is not a valid marker and must be rejected"),
        };
        assert!(torn.message.contains("main.jsonl"));
    }

    #[test]
    fn seq_non_increasing_rejected_message_exact() {
        let mut fs = MemFs::new();
        fs.files.insert(
            "/store/main.jsonl".to_string(),
            b"{\"format\":1,\"type\":\"commit\",\"seq\":2,\"writes\":[]}\n{\"format\":1,\"type\":\"commit\",\"seq\":2,\"writes\":[]}\n".to_vec(),
        );
        let context = ctx();
        let error = match JsonlStorage::open("/store", Box::new(fs), &context, JsonlStorageOptions { fsync: false }) {
            Err(error) => error,
            Ok(_) => panic!("equal seq must be rejected"),
        };
        assert_eq!(error.message, "Commit sequence does not strictly increase in main.jsonl");
    }

    #[test]
    fn poison_shows_message_poison_not_cause() {
        let fs = MemFs::new();
        let context = ctx();
        let mut storage = JsonlStorage::open("/store", Box::new(fs), &context, JsonlStorageOptions { fsync: false })
            .expect("clean open");
        storage.poison(JsonlError::plain("stored cause"));
        let error = storage.assert_usable().expect_err("poisoned");
        assert_eq!(error.message, "JSONL storage is poisoned and must be reopened");
    }

    #[test]
    fn sidecar_file_name_and_regex_name() {
        assert_eq!(sidecar_file_name("task", 7.0), "task-7.jsonl");
        assert_eq!(sidecar_file_name("doc", 12.0), "doc-12.jsonl");
        assert!(is_sidecar_file_name("doc-0.jsonl"));
        assert!(is_sidecar_file_name("task-10.jsonl"));
        assert!(!is_sidecar_file_name("doc-07.jsonl"));
        assert!(!is_sidecar_file_name("main.jsonl"));
        assert!(is_reclaim_file_name("doc-3.jsonl.reclaim"));
        assert!(!is_reclaim_file_name("doc-3.jsonl"));
    }
}
