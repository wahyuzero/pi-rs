use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pi_chord::delta::Seg;
use serde_json::{json, Map, Value};

use crate::errors::{JsError, ThrownValue};
use crate::entries::reset_entry;
use crate::harness::agent::agent_doc;
use crate::harness::compaction::{create_compaction, CompactionInput};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message: message.into() })
}
use crate::harness::inbox::inbox_doc;
use crate::harness::live::live_doc;
use crate::harness::provider::provider_doc;
use crate::harness::registry::{builtin_tasks, RegistrySnapshot};
use crate::harness::submissions::{AbortResult, NoopSubmissionSpan, SubmissionDraft, Submissions};
use crate::harness::task_graph::{TaskGraphBlocking, TaskGraphView, TaskGraphWatch};
use crate::harness::usage::{add_usage_state, usage_doc};
use crate::harness::util::scan_all;
use crate::harness::view::ConversationViews;
use crate::session::transaction::Transaction;
use crate::session::{SessionContext, SessionImpl, Storage, StorageCallError};
use pi_chord::types::Ctx;
use crate::types::{
    ConversationId, ConversationOwnership, ConversationRecord, EntryDraft, EntryDraftHead, EntryId,
    EntryQuery, Id, Page, Seq, SubmissionQuery, SubmissionStatus, TaskId,
};

const SCAN_PAGE_SIZE: f64 = 256.0;

pub trait HarnessScheduler {
    fn open(&self, context: &SessionContext) -> Result<(), ThrownValue>;
    /// `tasks.resume()`.
    fn resume(&self);
    /// `tasks.wake()` — `Wake` wire `{active, at?}`.
    fn wake(&self) -> Result<Value, ThrownValue>;
    /// `tasks.abort(id, context)` — `"marked" | "terminal"`.
    fn abort(&self, id: TaskId, context: &SessionContext) -> Result<String, ThrownValue>;
    /// `tasks.abortConversation(id, background, context)`.
    fn abort_conversation(
        &self,
        id: ConversationId,
        background: bool,
        context: &SessionContext,
    ) -> Result<(), ThrownValue>;
    /// `tasks.retry(id, context)`.
    fn retry(&self, id: TaskId, context: &SessionContext) -> Result<(), ThrownValue>;
    /// `tasks.waitForTask(id, context)` — `SettledTask` wire.
    fn wait_for_task(&self, id: TaskId, context: &SessionContext) -> Result<Value, ThrownValue>;
    /// `tasks.waitForIdle(id | undefined, context)`.
    fn wait_for_idle(&self, id: Option<ConversationId>, context: &SessionContext) -> Result<(), ThrownValue>;
    /// `tasks.inspect(registry)` — `(scheduling, tasks)` wire.
    fn inspect(
        &self,
        registry: &Rc<RegistrySnapshot>,
        context: &SessionContext,
    ) -> Result<(Value, Value), ThrownValue>;
    fn join(&self) -> Result<(), ThrownValue>;
    fn blocked_reason(&self, record: &Value) -> Option<Value>;
    fn subscribe_blocked(&self, listener: Rc<dyn Fn()>) -> usize;
    fn unsubscribe_blocked(&self, token: usize);
    /// `tasks.indexSizes` (Symbol `SCHEDULER_INDEX_SIZES` — internal test).
    fn index_sizes(&self) -> Value;
    fn attach_session(&self, _session: &SessionImpl) {}
}

pub trait HarnessAgentRuntime {
    /// `resolveAgent(state, registry, settings, report)` — wire `Agent`.
    fn resolve_agent(
        &self,
        state: Option<&Value>,
        registry: &Rc<RegistrySnapshot>,
        settings: &Value,
        report: &dyn Fn(&ThrownValue, Option<&str>),
        context: &SessionContext,
    ) -> Result<Value, ThrownValue>;
}

pub struct RealAgentRuntime;

impl HarnessAgentRuntime for RealAgentRuntime {
    fn resolve_agent(
        &self,
        state: Option<&Value>,
        registry: &Rc<RegistrySnapshot>,
        settings: &Value,
        report: &dyn Fn(&ThrownValue, Option<&str>),
        _context: &SessionContext,
    ) -> Result<Value, ThrownValue> {
        crate::harness::agent::resolve_agent(state, registry, settings, report)
    }
}

pub type ReadContextFn =
    Rc<dyn Fn(ConversationId, Option<EntryId>, &SessionContext) -> Result<Value, ThrownValue>>;

pub trait ReportMetrics {
    /// `counter.add(1, { type })`.
    fn counter_add(&self, name: &str, attributes: &Value);
}

pub struct NoopReportMetrics;

impl ReportMetrics for NoopReportMetrics {
    fn counter_add(&self, _name: &str, _attributes: &Value) {}
}

pub type SharedStorage = Rc<RefCell<dyn Storage>>;

pub struct SharedStorageHandle(pub SharedStorage);

impl Storage for SharedStorageHandle {
    fn commit(
        &mut self,
        writes: &[crate::types::StorageWrite],
        adopt: &mut dyn FnMut(Seq),
        context: &Ctx,
    ) -> Result<Seq, StorageCallError> {
        self.0.borrow_mut().commit(writes, adopt, context)
    }

    fn mint_id(&mut self, context: &Ctx) -> Result<Id, StorageCallError> {
        self.0.borrow_mut().mint_id(context)
    }

    fn conversation(
        &mut self,
        id: ConversationId,
        context: &Ctx,
    ) -> Result<Option<ConversationRecord>, StorageCallError> {
        self.0.borrow_mut().conversation(id, context)
    }

    fn scan_conversations(
        &mut self,
        query: &crate::types::ConversationQuery,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &Ctx,
    ) -> Result<Page<ConversationRecord>, StorageCallError> {
        self.0.borrow_mut().scan_conversations(query, limit, cursor, context)
    }

    fn entry(
        &mut self,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<crate::storage::memory::EntryWithCommitSeq>, StorageCallError> {
        self.0.borrow_mut().entry(id, context)
    }

    fn entry_scoped(
        &mut self,
        conversation_id: ConversationId,
        id: EntryId,
        context: &Ctx,
    ) -> Result<Option<crate::storage::memory::EntryWithCommitSeq>, StorageCallError> {
        self.0.borrow_mut().entry_scoped(conversation_id, id, context)
    }

    fn find_latest_head_marker(
        &mut self,
        conversation_id: ConversationId,
        at_or_before_entry_id: Option<EntryId>,
        context: &Ctx,
    ) -> Result<Option<crate::types::EntryRecord>, StorageCallError> {
        self.0.borrow_mut().find_latest_head_marker(conversation_id, at_or_before_entry_id, context)
    }

    fn scan_entries(
        &mut self,
        query: &EntryQuery,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::EntryRecord>, StorageCallError> {
        self.0.borrow_mut().scan_entries(query, limit, cursor, context)
    }

    fn task(
        &mut self,
        id: TaskId,
        context: &Ctx,
    ) -> Result<Option<crate::types::TaskRecord>, StorageCallError> {
        self.0.borrow_mut().task(id, context)
    }

    fn scan_tasks(
        &mut self,
        query: &crate::types::TaskQuery,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::TaskRecord>, StorageCallError> {
        self.0.borrow_mut().scan_tasks(query, limit, cursor, context)
    }

    fn submission(
        &mut self,
        id: crate::types::SubmissionId,
        context: &Ctx,
    ) -> Result<Option<crate::types::SubmissionRecord>, StorageCallError> {
        self.0.borrow_mut().submission(id, context)
    }

    fn scan_submissions(
        &mut self,
        query: &SubmissionQuery,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::SubmissionRecord>, StorageCallError> {
        self.0.borrow_mut().scan_submissions(query, limit, cursor, context)
    }

    fn submission_by_request(
        &mut self,
        conversation_id: ConversationId,
        request_id: &str,
        context: &Ctx,
    ) -> Result<Option<crate::types::SubmissionRecord>, StorageCallError> {
        self.0.borrow_mut().submission_by_request(conversation_id, request_id, context)
    }

    fn find_document(
        &mut self,
        address: &crate::types::DocumentAddress,
        at: crate::types::DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<crate::types::DocumentRecord>, StorageCallError> {
        self.0.borrow_mut().find_document(address, at, context)
    }

    fn document(
        &mut self,
        id: crate::types::DocumentId,
        at: crate::types::DocumentPoint,
        context: &Ctx,
    ) -> Result<Option<crate::types::StoredDocument>, StorageCallError> {
        self.0.borrow_mut().document(id, at, context)
    }

    fn scan_documents(
        &mut self,
        query: &crate::types::DocumentQuery,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &Ctx,
    ) -> Result<Page<crate::types::DocumentRecord>, StorageCallError> {
        self.0.borrow_mut().scan_documents(query, limit, cursor, context)
    }

    fn close(&mut self, context: &Ctx) -> Result<(), StorageCallError> {
        self.0.borrow_mut().close(context)
    }
}

fn host_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

pub fn safe_now(
    now: Option<Rc<dyn Fn() -> Result<f64, ThrownValue>>>,
    report: Rc<dyn Fn(&ThrownValue, &Value) -> Result<(), ThrownValue>>,
) -> Rc<dyn Fn() -> f64> {
    let Some(now) = now else {
        return Rc::new(host_now);
    };
    let reported = Rc::new(Cell::new(false));
    Rc::new(move || match now() {
        Ok(value) => value,
        Err(error) => {
            if !reported.get() {
                reported.set(true);
                let _ = report(&error, &json!({ "type": "host_error", "callback": "now" }));
            }
            host_now()
        }
    })
}

pub fn safe_report(
    on_report: Option<Rc<dyn Fn(&ThrownValue, &Value)>>,
    metrics: Rc<dyn ReportMetrics>,
) -> Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>) -> Result<(), ThrownValue>> {
    Rc::new(move |error: &ThrownValue, info: &Value, context: Option<&SessionContext>| {
        if let Some(on_report) = &on_report {
            on_report(error, info);
        }
        metrics.counter_add(
            "pi.durable.reports",
            &json!({ "type": info.get("type").cloned().unwrap_or(Value::Null) }),
        );
        if let Some(context) = context {
            context.telemetry.add_event("pi.durable.report", &report_attributes(info)?);
        }
        Ok(())
    })
}

fn report_attributes(info: &Value) -> Result<Value, ThrownValue> {
    let mut attributes = Map::new();
    attr_set(&mut attributes, "type", info.get("type"));
    match info.get("type").and_then(Value::as_str) {
        Some("task_faulted") | Some("task_outdated") => {
            attr_set(&mut attributes, "reason", info.get("reason"));
            attr_set(&mut attributes, "extension", info.get("extension"));
            let task = info.get("task");
            match task {
                None | Some(Value::Null) => {
                    return Err(type_error(&format!(
                        "{} is not an object (evaluating 'info.task.id')",
                        task.map_or("undefined", |_| "null")
                    )))
                }
                Some(task) => attr_set(&mut attributes, "task.id", task.get("id")),
            }
        }
        Some("task_parked") | Some("migration_failed") | Some("task_error") | Some("extension_error") => {
            attr_set(&mut attributes, "extension", info.get("extension"));
            attr_set(&mut attributes, "task.id", info.get("task").and_then(|task| task.get("id")));
        }
        Some("host_error") => {
            attr_set(&mut attributes, "task.id", info.get("task").and_then(|task| task.get("id")));
        }
        _ => {}
    }
    Ok(Value::Object(attributes))
}

fn attr_set(attributes: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        attributes.insert(key.to_string(), value.clone());
    }
}

// ─────────────────────────────────────────────────────────────────────────
// createAgent / configure (agent.ts subset for harness staging)
// ─────────────────────────────────────────────────────────────────────────

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

pub fn create_agent(tx: &mut Transaction, conversation: &ConversationRecord) -> Result<(), ThrownValue> {
    if conversation.parent.is_some() {
        return Ok(());
    }
    let agent = tx.doc(&agent_doc(), Some(conversation.id), None, None)?;
    let Some(owner) = &conversation.owner else {
        return Ok(());
    };
    let owner_state = tx.doc(&agent_doc(), Some(owner.conversation_id), None, None)?;
    let copied = owner_state.read_value(&[]).map_err(thrown)?.unwrap_or(Value::Null);
    if let Some(map) = copied.as_object() {
        for (key, value) in map {
            agent.set(&[seg(key)], value.clone()).map_err(thrown)?;
        }
    }
    Ok(())
}

pub fn configure(tx: &mut Transaction, conversation_id: ConversationId, change: &Value) -> Result<(), ThrownValue> {
    let state = tx.doc(&agent_doc(), Some(conversation_id), None, None)?;
    apply_change(&state, change)
}

fn apply_change(state: &pi_chord::delta::Draft, change: &Value) -> Result<(), ThrownValue> {
    let set = |state: &pi_chord::delta::Draft, key: &str, value: Option<&Value>| -> Result<(), ThrownValue> {
        match value {
            None => Ok(()),
            Some(Value::Null) => state.delete(&[seg(key)]).map_err(thrown),
            Some(value) => state.set(&[seg(key)], value.clone()).map_err(thrown),
        }
    };
    let model = match change.get("model") {
        None | Some(Value::Null) => change.get("model").cloned(),
        Some(value) => Some(Value::Object(js_spread_object(Some(value)))),
    };
    set(state, "model", model.as_ref())?;
    set(state, "thinkingLevel", change.get("thinkingLevel"))?;
    let extensions = match change.get("extensions") {
        None | Some(Value::Null) => change.get("extensions").cloned(),
        Some(value) => Some(normalize_names(value)?),
    };
    set(state, "extensions", extensions.as_ref())?;
    let tools = match change.get("tools") {
        None | Some(Value::Null) => change.get("tools").cloned(),
        Some(value) => Some(normalize_tools(value)?),
    };
    set(state, "tools", tools.as_ref())?;
    let model_tools = match change.get("modelTools") {
        None | Some(Value::Null) => change.get("modelTools").cloned(),
        Some(value) => Some(normalize_model_tools(value)?),
    };
    set(state, "modelTools", model_tools.as_ref())?;
    set(state, "instructions", change.get("instructions"))?;
    set(state, "cwd", change.get("cwd"))?;
    Ok(())
}

fn is_list(value: &Value) -> bool {
    value.is_array()
}

fn names(items: Option<&Value>) -> Result<Value, ThrownValue> {
    match items {
        None => Err(type_error("undefined is not an object (evaluating 'items.map')")),
        Some(Value::Null) => Err(type_error("null is not an object (evaluating 'items.map')")),
        Some(Value::Array(items)) => Ok(Value::Array(
            items.iter().map(|item| item.get("name").cloned().unwrap_or(Value::Null)).collect(),
        )),
        Some(_) => Err(type_error(
            "items.map is not a function. (In 'items.map((item) => item.name)', 'items.map' is undefined)",
        )),
    }
}

fn normalize_names(value: &Value) -> Result<Value, ThrownValue> {
    if is_list(value) {
        names(Some(value))
    } else {
        let mut out = Map::new();
        if let Some(add) = value.get("add") {
            out.insert("add".to_string(), names(Some(add))?);
        }
        if let Some(remove) = value.get("remove") {
            out.insert("remove".to_string(), names(Some(remove))?);
        }
        Ok(Value::Object(out))
    }
}

fn normalize_tools(value: &Value) -> Result<Value, ThrownValue> {
    if is_list(value) {
        names(Some(value))
    } else {
        Ok(json!({ "remove": names(value.get("remove"))? }))
    }
}

fn normalize_model_tools(value: &Value) -> Result<Value, ThrownValue> {
    if is_list(value) {
        names(Some(value))
    } else {
        let mut out = Map::new();
        if let Some(remove) = value.get("remove") {
            out.insert("remove".to_string(), names(Some(remove))?);
        }
        if let Some(add) = value.get("add") {
            out.insert("add".to_string(), names(Some(add))?);
        }
        Ok(Value::Object(out))
    }
}

pub(crate) fn js_spread_object(value: Option<&Value>) -> Map<String, Value> {
    let Some(value) = value else {
        return Map::new();
    };
    match value {
        Value::Null => Map::new(),
        Value::String(text) => {
            let mut out = Map::new();
            for (index, unit) in pi_ai::jssemantics::utf16_units(text).into_iter().enumerate() {
                out.insert(
                    index.to_string(),
                    Value::String(pi_ai::jssemantics::utf16_to_string(&[unit])),
                );
            }
            out
        }
        Value::Array(items) => {
            let mut out = Map::new();
            for (index, item) in items.iter().enumerate() {
                out.insert(index.to_string(), item.clone());
            }
            out
        }
        Value::Number(_) | Value::Bool(_) => Map::new(),
        Value::Object(map) => map.clone(),
    }
}

/// `CreateTarget` (harness.ts:79-87).
#[derive(Debug, Clone)]
pub enum CreateTarget {
    /// `{ kind: "root" }`.
    Root,
    /// `{ kind: "independent", ownership }`.
    Independent { ownership: ConversationOwnership },
    /// `{ kind: "fork", parentId, at, ownership }`.
    Fork { parent_id: ConversationId, at: EntryId, ownership: ConversationOwnership },
}

#[derive(Clone, Default)]
pub struct CreateOptions {
    /// `agent?: AgentChange` (wire).
    pub agent: Option<Value>,
    /// `init?: ConversationInit` — callback host (boundary).
    pub init: Option<Rc<dyn Fn(&mut Transaction, ConversationId) -> Result<(), ThrownValue>>>,
}

pub struct HarnessOptions {
    /// `options.registry` — reader snapshot.
    pub registry: Rc<dyn Fn() -> Rc<RegistrySnapshot>>,
    pub settings: Rc<dyn Fn() -> Option<Value>>,
    pub now: Option<Rc<dyn Fn() -> Result<f64, ThrownValue>>>,
    /// `options.setTimer`.
    pub set_timer: Option<crate::session::HostTimer>,
    /// `options.readOnly === true`.
    pub read_only: bool,
    pub on_report: Option<Rc<dyn Fn(&ThrownValue, &Value)>>,
    /// `options.telemetry?.metrics` — boundary counter (NOOP default).
    pub metrics: Rc<dyn ReportMetrics>,
    pub env: Option<Rc<dyn Fn(&Value, &SessionContext) -> Result<Option<Value>, ThrownValue>>>,
    /// `options.conversationCreated` — hook host (boundary).
    pub conversation_created:
        Option<Rc<dyn Fn(&mut Transaction, &ConversationRecord) -> Result<(), ThrownValue>>>,
    pub identity: Option<Value>,
    pub uuid_v7: Option<crate::harness::provider::UuidV7>,
    pub scheduler: Rc<dyn HarnessScheduler>,
    pub agent_runtime: Rc<dyn HarnessAgentRuntime>,
    pub read_context: ReadContextFn,
}

// ─────────────────────────────────────────────────────────────────────────
// Harness (HarnessImpl extends SessionImpl)
// ─────────────────────────────────────────────────────────────────────────

pub type CreateFn =
    Rc<dyn Fn(CreateTarget, &CreateOptions, &SessionContext) -> Result<Conversation, ThrownValue>>;

pub struct ConversationHost {
    pub session: SessionImpl,
    pub report: Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>) -> Result<(), ThrownValue>>,
    pub host_settings: Rc<dyn Fn() -> Option<Value>>,
    pub registry: Rc<dyn Fn() -> Rc<RegistrySnapshot>>,
    pub storage: SharedStorage,
    /// `tasks` — boundary scheduler.
    pub tasks: Rc<dyn HarnessScheduler>,
    pub submissions: Rc<RefCell<Submissions>>,
    pub views: Rc<ConversationViews>,
    pub now: Rc<dyn Fn() -> f64>,
    pub agent_runtime: Rc<dyn HarnessAgentRuntime>,
    pub read_context: ReadContextFn,
    pub create: RefCell<CreateFn>,
}

pub struct Harness {
    session: SessionImpl,
    report: Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>) -> Result<(), ThrownValue>>,
    host_settings: Rc<dyn Fn() -> Option<Value>>,
    env: Option<Rc<dyn Fn(&Value, &SessionContext) -> Result<Option<Value>, ThrownValue>>>,
    /// `#taskGraph` (harness.ts:211).
    task_graph: Rc<TaskGraphView>,
    host: Rc<ConversationHost>,
}

impl Harness {
    pub fn session(&self) -> &SessionImpl {
        &self.session
    }

    /// `Harness.open(storage, options, context)` (harness.ts:539-564).
    pub fn open(
        storage: SharedStorage,
        options: HarnessOptions,
        context: &SessionContext,
    ) -> Result<Rc<Harness>, ThrownValue> {
        // context.abortSignal?.throwIfAborted().
        let abort_state = context.context.abort_state();
        if abort_state.aborted {
            return Err(crate::session::cancellation_error(&abort_state));
        }
        // Registry lacks built-in tasks (harness.ts:547-552).
        let snapshot = (options.registry)();
        let builtins = builtin_tasks();
        let missing: Vec<String> = builtins
            .iter()
            .filter(|task| snapshot.task(&task.definition.name).is_none())
            .map(|task| task.definition.name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(plain_error(format!(
                "Registry lacks built-in tasks {}; create it with createRegistry()",
                missing.join(", ")
            )));
        }
        let harness = Harness::new(storage, options, context)?;
        if let Err(error) = harness.open_tasks(context) {
            let _ = harness.session.close(&SessionContext::background());
            return Err(error);
        }
        Ok(harness)
    }

    fn new(
        storage: SharedStorage,
        options: HarnessOptions,
        _context: &SessionContext,
    ) -> Result<Rc<Harness>, ThrownValue> {
        let report = safe_report(options.on_report.clone(), options.metrics.clone());
        let now = safe_now(options.now.clone(), {
            let report = Rc::clone(&report);
            Rc::new(move |error, info| report(error, info, None))
        });
        let host_settings = Rc::clone(&options.settings);
        let document_retention = {
            let host_settings = Rc::clone(&host_settings);
            Rc::new(move || -> Option<f64> {
                host_settings().and_then(|settings| settings.get("documentRetentionMs").and_then(Value::as_f64))
            }) as Rc<dyn Fn() -> Option<f64>>
        };
        let persist_within = {
            let host_settings = Rc::clone(&host_settings);
            Rc::new(move || -> Option<f64> {
                let settings = host_settings()?;
                settings.get("progress")?.get("persistWithinMs")?.as_f64()
            }) as Rc<dyn Fn() -> Option<f64>>
        };
        let session = SessionImpl::new(
            Box::new(SharedStorageHandle(Rc::clone(&storage))),
            now.clone(),
            Some(document_retention),
            options.set_timer.clone(),
            options.read_only,
            Some(persist_within),
        );
        options.scheduler.attach_session(&session);
        {
            let conversation_created = options.conversation_created.clone();
            let provider_token = Rc::new(match &options.uuid_v7 {
                Some(uuid_v7) => crate::documents::DocToken {
                    definition: Rc::new(crate::harness::provider::ProviderDocDefinition::new(Rc::clone(uuid_v7))),
                },
                None => provider_doc(),
            });
            session.set_conversation_created(Some(Rc::new(
                move |tx: &mut Transaction, record: &ConversationRecord| {
                    tx.doc(&live_doc(), Some(record.id), None, None)?;
                    tx.doc(&inbox_doc(), Some(record.id), None, None)?;
                    tx.doc(&usage_doc(), Some(record.id), None, None)?;
                    tx.doc(&provider_token, Some(record.id), None, None)?;
                    create_agent(tx, record)?;
                    if let Some(hook) = &conversation_created {
                        hook(tx, record)?;
                    }
                    Ok(())
                },
            )));
        }
        // beforeClose = tasks.join() (harness.ts:398-400).
        {
            let scheduler = Rc::clone(&options.scheduler);
            session.set_before_close(Some(Rc::new(move || scheduler.join())));
        }
        // Submissions — queue modes = subset resolveSettings (steeringMode/
        // followUpMode ?? "one-at-a-time"); resume = tasks.resume().
        let queue_modes: Rc<dyn Fn() -> crate::harness::inbox::QueueModes> = {
            let host_settings = Rc::clone(&host_settings);
            Rc::new(move || crate::harness::inbox::QueueModes {
                steering_mode: queue_mode_of(host_settings().as_ref().and_then(|s| s.get("steeringMode"))),
                follow_up_mode: queue_mode_of(host_settings().as_ref().and_then(|s| s.get("followUpMode"))),
            })
        };
        let resume: Rc<dyn Fn()> = {
            let scheduler = Rc::clone(&options.scheduler);
            Rc::new(move || scheduler.resume())
        };
        let submissions = Submissions::new(
            session.clone(),
            Box::new(SharedStorageHandle(Rc::clone(&storage))),
            now.clone(),
            queue_modes,
            resume,
        )?;
        let blocking = Rc::new(TaskGraphBlocking {
            blocked: {
                let scheduler = Rc::clone(&options.scheduler);
                Rc::new(move |record: &crate::harness::task_graph::BlockedSubject| {
                    scheduler
                        .blocked_reason(&record.to_wire())
                        .and_then(|value| value.as_str().map(str::to_string))
                        .and_then(|reason| crate::harness::task_graph::BlockedReason::from_wire(&reason))
                })
            },
            subscribe_blocked: {
                let scheduler = Rc::clone(&options.scheduler);
                Rc::new(move |listener: Rc<dyn Fn()>| {
                    let token = scheduler.subscribe_blocked(Rc::clone(&listener));
                    let scheduler = Rc::clone(&scheduler);
                    Rc::new(move || {
                        let _ = scheduler.unsubscribe_blocked(token);
                    }) as Rc<dyn Fn()>
                })
            },
        });
        let task_graph = TaskGraphView::new(&session, Rc::clone(&storage), blocking);
        let views = ConversationViews::new(&session, Rc::clone(&storage));
        let host = Rc::new(ConversationHost {
            session: session.clone(),
            report: Rc::clone(&report),
            host_settings: Rc::clone(&options.settings),
            registry: Rc::clone(&options.registry),
            storage: Rc::clone(&storage),
            tasks: Rc::clone(&options.scheduler),
            submissions: Rc::new(RefCell::new(submissions)),
            views,
            now: now.clone(),
            agent_runtime: Rc::clone(&options.agent_runtime),
            read_context: Rc::clone(&options.read_context),
            create: RefCell::new(
                Rc::new(
                    |_target: CreateTarget,
                     _options: &CreateOptions,
                     _context: &SessionContext|
                     -> Result<Conversation, ThrownValue> { Err(plain_error("Harness is closed")) },
                ) as CreateFn,
            ),
        });
        let harness = Rc::new(Harness {
            session,
            report,
            host_settings,
            env: options.env.clone(),
            task_graph,
            host,
        });
        let weak = Rc::downgrade(&harness);
        *harness.host.create.borrow_mut() = Rc::new(
            move |target: CreateTarget, create_options: &CreateOptions, context: &SessionContext| {
                let Some(harness) = weak.upgrade() else {
                    return Err(plain_error("Harness is closed"));
                };
                harness.create_inner(target, create_options, context)
            },
        );
        Ok(harness)
    }

    /// `resolveAgent` (harness.ts:272-282) — snapshot `pi.agent` + resolve
    /// (agent runtime = boundary) + report `extension_error`.
    pub fn resolve_agent(
        &self,
        id: ConversationId,
        snapshot: Option<Rc<RegistrySnapshot>>,
        context: &SessionContext,
    ) -> Result<Value, ThrownValue> {
        let registry = snapshot.unwrap_or_else(|| (self.host.registry)());
        let state = self.session.snapshot(&agent_doc(), Some(id), None, context)?;
        let settings = resolve_settings_wire((self.host_settings)().as_ref());
        let report = agent_report_closure(Rc::clone(&self.report), id, context.clone());
        self.host.agent_runtime.resolve_agent(state.as_ref(), &registry, &settings, report.as_ref(), context)
    }

    pub fn build_env(&self, id: ConversationId, context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
        let Some(build) = &self.env else {
            return Ok(None);
        };
        let cwd = self
            .session
            .snapshot(&agent_doc(), Some(id), None, context)?
            .and_then(|state| state.get("cwd").cloned());
        let mut target = Map::new();
        target.insert("conversationId".to_string(), json!(id));
        if let Some(cwd) = cwd {
            target.insert("cwd".to_string(), cwd);
        }
        build(&Value::Object(target), context)
    }

    /// `openTasks` (harness.ts:293-295).
    pub fn open_tasks(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        self.host.tasks.open(context)
    }

    pub fn submissions_for_wiring(&self) -> Rc<RefCell<Submissions>> {
        Rc::clone(&self.host.submissions)
    }

    /// `resume` (harness.ts:297-300).
    pub fn resume(&self) -> Result<(), ThrownValue> {
        self.assert_usable()?;
        self.host.tasks.resume();
        Ok(())
    }

    /// `wake` (harness.ts:302-305) — `Wake` wire.
    pub fn wake(&self) -> Result<Value, ThrownValue> {
        self.assert_usable()?;
        self.host.tasks.wake()
    }

    /// `getTask` (harness.ts:307-311).
    pub fn get_task(&self, id: TaskId, context: &SessionContext) -> Result<Option<Value>, ThrownValue> {
        self.session.read_on_line(|| {
            let ctx = context.storage_ctx();
            let mut guard = self.host.storage.borrow_mut();
            let record = guard.task(id, &ctx).map_err(storage_error)?;
            Ok(record.map(|record| serde_json::to_value(record).unwrap_or(Value::Null)))
        })
    }

    /// `SCHEDULER_INDEX_SIZES` (harness.ts:314-316) — internal test.
    pub fn scheduler_index_sizes(&self) -> Value {
        self.host.tasks.index_sizes()
    }

    pub fn inspect(&self, context: &SessionContext) -> Result<Value, ThrownValue> {
        self.session.read_on_line(|| {
            let registry = (self.host.registry)();
            let (scheduling, tasks) = self.host.tasks.inspect(&registry, context)?;
            let ctx = context.storage_ctx();
            let mut guard = self.host.storage.borrow_mut();
            let mut submissions: Vec<crate::types::SubmissionRecord> = Vec::new();
            for status in [SubmissionStatus::Queued, SubmissionStatus::Placed] {
                let query = SubmissionQuery { status: Some(status), ..Default::default() };
                let mut cursor: Option<crate::types::Cursor> = None;
                loop {
                    let page = guard
                        .scan_submissions(&query, SCAN_PAGE_SIZE, cursor.as_ref(), &ctx)
                        .map_err(storage_error)?;
                    submissions.extend(page.items);
                    match page.next {
                        Some(next) => cursor = Some(next),
                        None => break,
                    }
                }
            }
            submissions.sort_by(|a, b| a.base.id.partial_cmp(&b.base.id).unwrap_or(std::cmp::Ordering::Equal));
            let submissions: Vec<Value> = submissions
                .iter()
                .map(|record| serde_json::to_value(record).unwrap_or(Value::Null))
                .collect();
            Ok(json!({ "scheduling": scheduling, "tasks": tasks, "submissions": submissions }))
        })
    }

    pub fn submission(
        &self,
        id: crate::types::SubmissionId,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.host
            .submissions
            .borrow_mut()
            .get(id, context)
            .map(|found| found.map(|found| json!({ "id": found })))
    }

    /// `abortSubmission` (harness.ts:332-338).
    pub fn abort_submission(
        &self,
        id: crate::types::SubmissionId,
        context: &SessionContext,
        conversation_id: Option<ConversationId>,
    ) -> Result<&'static str, ThrownValue> {
        self.host
            .submissions
            .borrow_mut()
            .abort(id, context, conversation_id)
            .map(|result| match result {
                AbortResult::Aborted => "aborted",
                AbortResult::AlreadyPlaced => "already_placed",
                AbortResult::Settled => "settled",
                AbortResult::NotFound => "not_found",
            })
    }

    /// `abortTask` (harness.ts:340-342).
    pub fn abort_task(&self, id: TaskId, context: &SessionContext) -> Result<String, ThrownValue> {
        self.host.tasks.abort(id, context)
    }

    /// `retryTask` (harness.ts:344-347).
    pub fn retry_task(&self, id: TaskId, context: &SessionContext) -> Result<(), ThrownValue> {
        self.assert_usable()?;
        self.host.tasks.retry(id, context)
    }

    /// `waitForTask` (harness.ts:349-352).
    pub fn wait_for_task(&self, id: TaskId, context: &SessionContext) -> Result<Value, ThrownValue> {
        self.host.tasks.resume();
        self.host.tasks.wait_for_task(id, context)
    }

    /// `waitForIdle` (harness.ts:354-357).
    pub fn wait_for_idle(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        self.host.tasks.resume();
        self.host.tasks.wait_for_idle(None, context)
    }

    pub fn usage(&self, context: &SessionContext) -> Result<Value, ThrownValue> {
        let conversations = self.session.read_on_line(|| {
            let ctx = context.storage_ctx();
            let mut guard = self.host.storage.borrow_mut();
            let records = scan_all(|cursor| {
                guard.scan_conversations(&crate::types::ConversationQuery::default(), SCAN_PAGE_SIZE, cursor, &ctx)
            })
            .map_err(storage_error)?;
            Ok(records.iter().map(|record| record.id).collect::<Vec<_>>())
        })?;
        let usage_doc_token = usage_doc();
        let mut total = usage_initial()?;
        for id in conversations {
            let state = self.session.snapshot(&usage_doc_token, Some(id), None, context)?;
            if let Some(state) = state {
                add_usage_state(&mut total, &state)?;
            }
        }
        Ok(total)
    }

    /// `watchTaskGraph` (harness.ts:372-374).
    pub fn watch_task_graph(&self, context: &SessionContext) -> Result<TaskGraphWatch, ThrownValue> {
        self.task_graph.watch(context)
    }

    /// `root` (harness.ts:376-381).
    pub fn root(&self, context: &SessionContext, options: &CreateOptions) -> Result<Conversation, ThrownValue> {
        self.create_inner(CreateTarget::Root, options, context)
    }

    /// `conversation` (harness.ts:383-387).
    pub fn conversation(
        &self,
        id: ConversationId,
        context: &SessionContext,
    ) -> Result<Option<Conversation>, ThrownValue> {
        self.assert_usable()?;
        let record = self.session.read_on_line(|| {
            let ctx = context.storage_ctx();
            let mut guard = self.host.storage.borrow_mut();
            guard.conversation(id, &ctx).map_err(storage_error)
        })?;
        Ok(record.map(|record| Conversation::new(record.id, Rc::clone(&self.host))))
    }

    /// `createConversation` (harness.ts:389-391).
    pub fn create_conversation(
        &self,
        ownership: ConversationOwnership,
        options: &CreateOptions,
        context: &SessionContext,
    ) -> Result<Conversation, ThrownValue> {
        self.create_inner(CreateTarget::Independent { ownership }, options, context)
    }

    pub fn report(&self, error: &ThrownValue, info: &Value, context: Option<&SessionContext>) -> Result<(), ThrownValue> {
        (self.report)(error, info, context)
    }

    pub fn close(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        self.session.close(context)
    }

    /// `closed` (session).
    pub fn closed(&self) -> Option<crate::types::SessionEnd> {
        self.session.closed()
    }

    pub fn snapshot(
        &self,
        token: &crate::documents::DocToken,
        owner: Option<Id>,
        key: Option<&str>,
        context: &SessionContext,
    ) -> Result<Option<Value>, ThrownValue> {
        self.session.snapshot(token, owner, key, context)
    }

    fn assert_usable(&self) -> Result<(), ThrownValue> {
        self.session.assert_usable_impl()
    }

    fn create_inner(
        &self,
        target: CreateTarget,
        options: &CreateOptions,
        context: &SessionContext,
    ) -> Result<Conversation, ThrownValue> {
        self.assert_usable()?;
        let id = self.commit_with(
            |tx: &mut Transaction| {
                if matches!(target, CreateTarget::Root)
                    && tx.conversation(crate::types::ROOT_CONVERSATION_ID)?.is_some()
                {
                    return Ok(crate::types::ROOT_CONVERSATION_ID);
                }
                let record = match &target {
                    CreateTarget::Root => tx.create_root_conversation()?,
                    CreateTarget::Fork { parent_id, at, ownership } => {
                        tx.fork_conversation(*parent_id, *at, ownership.clone())?
                    }
                    CreateTarget::Independent { ownership } => tx.create_conversation(ownership.clone())?,
                };
                if let Some(agent) = &options.agent {
                    configure(tx, record.id, agent)?;
                }
                if let Some(init) = &options.init {
                    init(tx, record.id)?;
                }
                Ok(record.id)
            },
            context,
        )?;
        Ok(Conversation::new(id, Rc::clone(&self.host)))
    }

    /// `commitWith(change, context, options?)` Session — scope default.
    pub fn commit_with<T>(
        &self,
        change: impl FnOnce(&mut Transaction) -> Result<T, ThrownValue>,
        context: &SessionContext,
    ) -> Result<T, ThrownValue> {
        self.session.commit_with(change, context, Default::default(), None)
    }
}

fn queue_mode_of(value: Option<&Value>) -> crate::harness::inbox::QueueMode {
    match value.and_then(Value::as_str) {
        Some("all") => crate::harness::inbox::QueueMode::All,
        _ => crate::harness::inbox::QueueMode::OneAtATime,
    }
}

fn extension_error_wire(conversation_id: ConversationId, extension: Option<&str>) -> Value {
    let mut info = Map::new();
    info.insert("type".to_string(), json!("extension_error"));
    info.insert("conversationId".to_string(), json!(conversation_id));
    if let Some(extension) = extension {
        info.insert("extension".to_string(), json!(extension));
    }
    Value::Object(info)
}

pub fn agent_report_closure(
    report: Rc<dyn Fn(&ThrownValue, &Value, Option<&SessionContext>) -> Result<(), ThrownValue>>,
    conversation_id: ConversationId,
    context: SessionContext,
) -> Rc<dyn Fn(&ThrownValue, Option<&str>)> {
    Rc::new(move |error: &ThrownValue, extension: Option<&str>| {
        let _ = report(error, &extension_error_wire(conversation_id, extension), Some(&context));
    })
}

fn resolve_settings_wire(settings: Option<&Value>) -> Value {
    crate::harness::agent::resolve_settings(settings)
}

/// Initial `UsageDoc` — `UsageDoc.definition.initial()` (harness.ts:364).
fn usage_initial() -> Result<Value, ThrownValue> {
    let initial = usage_doc().definition.initial(None)?;
    Ok(Value::Object(initial))
}

fn storage_error(error: StorageCallError) -> ThrownValue {
    plain_error(error.message())
}

// ─────────────────────────────────────────────────────────────────────────
// Conversation (ConversationImpl)
// ─────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct Conversation {
    pub id: ConversationId,
    host: Rc<ConversationHost>,
}

impl Conversation {
    pub fn new(id: ConversationId, host: Rc<ConversationHost>) -> Conversation {
        Conversation { id, host }
    }

    pub fn agent(&self, context: &SessionContext) -> Result<Value, ThrownValue> {
        let registry = (self.host.registry)();
        let state = self.host.session.snapshot(&agent_doc(), Some(self.id), None, context)?;
        let settings = resolve_settings_wire((self.host.host_settings)().as_ref());
        let report = agent_report_closure(Rc::clone(&self.host.report), self.id, context.clone());
        self.host.agent_runtime.resolve_agent(state.as_ref(), &registry, &settings, report.as_ref(), context)
    }

    pub fn configure(&self, change: &Value, context: &SessionContext) -> Result<(), ThrownValue> {
        let id = self.id;
        self.host
            .session
            .commit_with(|tx: &mut Transaction| configure(tx, id, change), context, Default::default(), None)?;
        Ok(())
    }

    pub fn submit(&self, draft: SubmissionDraft, context: &SessionContext) -> Result<Value, ThrownValue> {
        let admission = self.host.submissions.borrow_mut().submit_with_admission(self.id, draft, context, &NoopSubmissionSpan)?;
        Ok(json!({ "id": admission.id, "status": admission.status }))
    }

    /// `compact` (harness.ts:127-131) — resume + input
    /// `{reason:"manual", ...(instructions === undefined ? {} : {instructions})}`.
    pub fn compact(&self, instructions: Option<&str>, context: &SessionContext) -> Result<TaskId, ThrownValue> {
        self.host.tasks.resume();
        let mut input = CompactionInput { reason: "manual".to_string(), instructions: None };
        if let Some(instructions) = instructions {
            input.instructions = Some(instructions.to_string());
        }
        let id = self.id;
        self.host
            .session
            .commit_with(
                |tx: &mut Transaction| create_compaction(tx, id, &input, None),
                context,
                Default::default(),
                None,
            )
    }

    pub fn reset(&self, handoff: Option<&str>, context: &SessionContext) -> Result<(), ThrownValue> {
        let model = match handoff {
            None => None,
            Some(handoff) => Some(vec![pi_ai::types::Message::User(pi_ai::types::UserMessage {
                content: pi_ai::types::UserContent::Str(handoff.to_string()),
                timestamp: (self.host.now)(),
            })]),
        };
        let draft = SubmissionDraft::Write {
            request_id: None,
            entry: EntryDraft {
                kind: reset_entry().kind().to_string(),
                model,
                data: None,
                edits: None,
                head: Some(EntryDraftHead::Self_),
            },
        };
        self.host.submissions.borrow_mut().submit(self.id, draft, context, &NoopSubmissionSpan)?;
        Ok(())
    }

    /// `commit` (harness.ts:142-144) — scope `{conversationId: this.id}`.
    pub fn commit<T>(
        &self,
        change: impl FnOnce(&mut Transaction) -> Result<T, ThrownValue>,
        context: &SessionContext,
        options: Option<crate::types::CommitOptions>,
    ) -> Result<T, ThrownValue> {
        self.host.session.commit_with(
            change,
            context,
            crate::session::TransactionScope { conversation_id: Some(self.id), task_id: None },
            options,
        )
    }

    /// `context` (harness.ts:146-148) — readContext boundary.
    pub fn context(&self, context: &SessionContext, at: Option<EntryId>) -> Result<Value, ThrownValue> {
        (self.host.read_context)(self.id, at, context)
    }

    pub fn entries(
        &self,
        query: &Value,
        limit: f64,
        cursor: Option<&crate::types::Cursor>,
        context: &SessionContext,
    ) -> Result<Value, ThrownValue> {
        let mut bounded = Map::new();
        bounded.insert("conversationId".to_string(), json!(self.id));
        for key in ["minEntryId", "maxEntryId", "order"] {
            if let Some(value) = query.get(key) {
                if !value.is_null() {
                    bounded.insert(key.to_string(), value.clone());
                }
            }
        }
        let bounded: EntryQuery =
            serde_json::from_value(Value::Object(bounded)).map_err(|_| type_error("invalid entry query"))?;
        self.host.session.read_on_line(|| {
            let ctx = context.storage_ctx();
            let mut guard = self.host.storage.borrow_mut();
            let page: Page<crate::types::EntryRecord> =
                guard.scan_entries(&bounded, limit, cursor, &ctx).map_err(storage_error)?;
            Ok(serde_json::to_value(page).unwrap_or(Value::Null))
        })
    }

    /// `fork` (harness.ts:165-167).
    pub fn fork(
        &self,
        at: EntryId,
        ownership: ConversationOwnership,
        options: &CreateOptions,
        context: &SessionContext,
    ) -> Result<Conversation, ThrownValue> {
        (self.host.create.borrow())(CreateTarget::Fork { parent_id: self.id, at, ownership }, options, context)
    }

    /// `abort` (harness.ts:169-172).
    pub fn abort(&self, context: &SessionContext, background: Option<bool>) -> Result<(), ThrownValue> {
        self.host.tasks.resume();
        self.host.tasks.abort_conversation(self.id, background == Some(true), context)
    }

    /// `waitForIdle` (harness.ts:174-177).
    pub fn wait_for_idle(&self, context: &SessionContext) -> Result<(), ThrownValue> {
        self.host.tasks.resume();
        self.host.tasks.wait_for_idle(Some(self.id), context)
    }

    /// `watch` (harness.ts:179-181).
    pub fn watch(&self, context: &SessionContext) -> Result<crate::harness::view::ConversationWatch, ThrownValue> {
        self.host.views.watch(self.id, context)
    }
}

// ─────────────────────────────────────────────────────────────────────────
// boundConversation (harness.ts:503-534)
// ─────────────────────────────────────────────────────────────────────────

pub struct Binding {
    pub check: Rc<dyn Fn() -> Result<(), ThrownValue>>,
    /// `withAbortSignal(binding.signal, context)` — handle cancel chord.
    pub signal: Option<pi_chord::context::CancelHandle>,
}

pub fn bind_context(binding: &Binding, context: &SessionContext) -> Result<SessionContext, ThrownValue> {
    (binding.check)()?;
    Ok(match &binding.signal {
        Some(signal) => SessionContext {
            context: pi_chord::context::with_abort_signal(signal.state(), context.context.clone()),
            telemetry: context.telemetry.clone(),
        },
        None => SessionContext { context: context.context.clone(), telemetry: context.telemetry.clone() },
    })
}

pub fn bound_conversation(
    id: ConversationId,
    binding: Rc<Binding>,
    submissions: Rc<RefCell<Submissions>>,
    tasks: Rc<dyn HarnessScheduler>,
    session: SessionImpl,
) -> BoundConversation {
    let bound = {
        let binding = Rc::clone(&binding);
        Rc::new(move |context: &SessionContext| -> Result<SessionContext, ThrownValue> {
            bind_context(&binding, context)
        })
    };
    BoundConversation {
        id,
        submit: {
            let binding = Rc::clone(&binding);
            let submissions = Rc::clone(&submissions);
            let bound = Rc::clone(&bound);
            Rc::new(move |draft: SubmissionDraft, context: &SessionContext| {
                (binding.check)()?;
                let bound_context = bound(context)?;
                let submission_id = submissions
                    .borrow_mut()
                    .submit(id, draft, &bound_context, &NoopSubmissionSpan)?;
                Ok(BoundSubmission {
                    id: submission_id,
                    status: {
                        let submissions = Rc::clone(&submissions);
                        let bound = Rc::clone(&bound);
                        Rc::new(move |context: &SessionContext| {
                            let bound_context = bound(context)?;
                            submissions.borrow_mut().status(submission_id, &bound_context).map(|record| {
                                serde_json::to_value(record).unwrap_or(Value::Null)
                            })
                        })
                    },
                    wait: {
                        let submissions = Rc::clone(&submissions);
                        let bound = Rc::clone(&bound);
                        Rc::new(move |context: &SessionContext| {
                            let bound_context = bound(context)?;
                            submissions.borrow_mut().wait(submission_id, &bound_context).map(|outcome| {
                                match outcome {
                                    crate::harness::submissions::WaitOutcome::Settled(record) => {
                                        serde_json::to_value(record).unwrap_or(Value::Null)
                                    }
                                    crate::harness::submissions::WaitOutcome::Pending(_) => Value::Null,
                                }
                            })
                        })
                    },
                    abort: {
                        let submissions = Rc::clone(&submissions);
                        let bound = Rc::clone(&bound);
                        Rc::new(move |context: &SessionContext| {
                            let bound_context = bound(context)?;
                            submissions
                                .borrow_mut()
                                .abort(submission_id, &bound_context, None)
                                .map(|result| json!(match result {
                                    AbortResult::Aborted => "aborted",
                                    AbortResult::AlreadyPlaced => "already_placed",
                                    AbortResult::Settled => "settled",
                                    AbortResult::NotFound => "not_found",
                                }))
                        })
                    },
                })
            })
        },
        abort: {
            let bound = Rc::clone(&bound);
            let tasks = Rc::clone(&tasks);
            Rc::new(move |context: &SessionContext, background: Option<bool>| {
                let bound_context = bound(context)?;
                tasks.abort_conversation(id, background == Some(true), &bound_context)
            })
        },
        wait_for_idle: {
            let bound = Rc::clone(&bound);
            Rc::new(move |context: &SessionContext| {
                let bound_context = bound(context)?;
                tasks.wait_for_idle(Some(id), &bound_context)
            })
        },
        _session: session,
    }
}

pub struct BoundConversation {
    pub id: ConversationId,
    pub submit: Rc<dyn Fn(SubmissionDraft, &SessionContext) -> Result<BoundSubmission, ThrownValue>>,
    pub abort: Rc<dyn Fn(&SessionContext, Option<bool>) -> Result<(), ThrownValue>>,
    pub wait_for_idle: Rc<dyn Fn(&SessionContext) -> Result<(), ThrownValue>>,
    _session: SessionImpl,
}

pub struct BoundSubmission {
    pub id: crate::types::SubmissionId,
    pub status: Rc<dyn Fn(&SessionContext) -> Result<Value, ThrownValue>>,
    pub wait: Rc<dyn Fn(&SessionContext) -> Result<Value, ThrownValue>>,
    pub abort: Rc<dyn Fn(&SessionContext) -> Result<Value, ThrownValue>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_message;
    use crate::harness::registry::Registry;
    use crate::storage::memory::MemoryStorage;

    struct FakeScheduler {
        log: Rc<RefCell<Vec<String>>>,
    }

    impl HarnessScheduler for FakeScheduler {
        fn open(&self, _context: &SessionContext) -> Result<(), ThrownValue> {
            self.log.borrow_mut().push("open".to_string());
            Ok(())
        }
        fn resume(&self) {
            self.log.borrow_mut().push("resume".to_string());
        }
        fn wake(&self) -> Result<Value, ThrownValue> {
            self.log.borrow_mut().push("wake".to_string());
            Ok(json!({ "active": true }))
        }
        fn abort(&self, _id: TaskId, _context: &SessionContext) -> Result<String, ThrownValue> {
            self.log.borrow_mut().push("abort".to_string());
            Ok("marked".to_string())
        }
        fn abort_conversation(
            &self,
            _id: ConversationId,
            background: bool,
            _context: &SessionContext,
        ) -> Result<(), ThrownValue> {
            self.log.borrow_mut().push(format!("abortConversation:{background}"));
            Ok(())
        }
        fn retry(&self, _id: TaskId, _context: &SessionContext) -> Result<(), ThrownValue> {
            self.log.borrow_mut().push("retry".to_string());
            Ok(())
        }
        fn wait_for_task(&self, _id: TaskId, _context: &SessionContext) -> Result<Value, ThrownValue> {
            self.log.borrow_mut().push("waitForTask".to_string());
            Ok(json!({}))
        }
        fn wait_for_idle(
            &self,
            _id: Option<ConversationId>,
            _context: &SessionContext,
        ) -> Result<(), ThrownValue> {
            self.log.borrow_mut().push("waitForIdle".to_string());
            Ok(())
        }
        fn inspect(
            &self,
            _registry: &Rc<RegistrySnapshot>,
            _context: &SessionContext,
        ) -> Result<(Value, Value), ThrownValue> {
            self.log.borrow_mut().push("inspect".to_string());
            Ok((json!({}), json!({})))
        }
        fn join(&self) -> Result<(), ThrownValue> {
            self.log.borrow_mut().push("join".to_string());
            Ok(())
        }
        fn blocked_reason(&self, _record: &Value) -> Option<Value> {
            None
        }
        fn subscribe_blocked(&self, _listener: Rc<dyn Fn()>) -> usize {
            0
        }
        fn unsubscribe_blocked(&self, _token: usize) {}
        fn index_sizes(&self) -> Value {
            json!({})
        }
    }

    struct NoopAgentRuntime;

    impl HarnessAgentRuntime for NoopAgentRuntime {
        fn resolve_agent(
            &self,
            _state: Option<&Value>,
            _registry: &Rc<RegistrySnapshot>,
            _settings: &Value,
            _report: &dyn Fn(&ThrownValue, Option<&str>),
            _context: &SessionContext,
        ) -> Result<Value, ThrownValue> {
            Ok(json!({}))
        }
    }

    struct CountingMetrics(Rc<RefCell<Vec<(String, Value)>>>);

    impl ReportMetrics for CountingMetrics {
        fn counter_add(&self, name: &str, attributes: &Value) {
            self.0.borrow_mut().push((name.to_string(), attributes.clone()));
        }
    }

    fn harness_options(scheduler: Rc<dyn HarnessScheduler>) -> HarnessOptions {
        let registry = Registry::new();
        HarnessOptions {
            registry: Rc::new(move || registry.snapshot()) as Rc<dyn Fn() -> Rc<RegistrySnapshot>>,
            settings: Rc::new(|| None),
            now: Some(Rc::new(|| Ok(1000.0)) as Rc<dyn Fn() -> Result<f64, ThrownValue>>),
            set_timer: None,
            read_only: false,
            on_report: None,
            metrics: Rc::new(NoopReportMetrics),
            env: None,
            conversation_created: None,
            identity: None,
            scheduler,
            agent_runtime: Rc::new(NoopAgentRuntime),
            read_context: Rc::new(|_id, _at, _context| Err(plain_error("boundary"))),
            uuid_v7: None,
        }
    }

    fn open_harness() -> (Rc<Harness>, Rc<RefCell<MemoryStorage>>, Rc<RefCell<Vec<String>>>) {
        let memory = Rc::new(RefCell::new(MemoryStorage::new()));
        let shared: SharedStorage = Rc::clone(&memory) as SharedStorage;
        let log = Rc::new(RefCell::new(Vec::new()));
        let harness = Harness::open(
            shared,
            harness_options(Rc::new(FakeScheduler { log: Rc::clone(&log) })),
            &SessionContext::background(),
        )
        .expect("open");
        (harness, memory, log)
    }

    #[test]
    fn open_builds_harness_and_open_tasks() {
        let (harness, _memory, log) = open_harness();
        assert_eq!(*log.borrow(), vec!["open".to_string()]);
        assert!(harness.closed().is_none());
    }

    #[test]
    fn open_registry_without_builtin_throws_message_exact() {
        let memory = Rc::new(RefCell::new(MemoryStorage::new()));
        let shared: SharedStorage = memory;
        let mut options = harness_options(Rc::new(FakeScheduler { log: Rc::new(RefCell::new(Vec::new())) }));
        let empty = Rc::new(RegistrySnapshot::without_builtins());
        options.registry = Rc::new(move || Rc::clone(&empty));
        let error = match Harness::open(shared, options, &SessionContext::background()) {
            Ok(_) => panic!("must throw"),
            Err(error) => error,
        };
        assert_eq!(
            error_message(&error),
            "Registry lacks built-in tasks pi.generation, pi.tool, pi.compaction; create it with createRegistry()"
        );
    }

    #[test]
    fn create_root_stages_document_default_and_idempotent() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let conversation = harness.root(&context, &CreateOptions::default()).expect("root");
        assert_eq!(conversation.id, crate::types::ROOT_CONVERSATION_ID);
        let again = harness.root(&context, &CreateOptions::default()).expect("root again");
        assert_eq!(again.id, conversation.id);
        for token in [live_doc(), inbox_doc(), usage_doc(), provider_doc(), agent_doc()] {
            let value = harness
                .session
                .snapshot(&token, Some(conversation.id), None, &context)
                .expect("snapshot");
            assert!(value.is_some(), "{} staged", token.definition.kind());
        }
        // pi.usage initial = {models:{}, tools:{}}.
        let usage = harness
            .session
            .snapshot(&usage_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        assert_eq!(usage.get("models"), Some(&json!({})));
        assert_eq!(usage.get("tools"), Some(&json!({})));
    }

    #[test]
    fn create_fork_does_not_write_pi_agent() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let parent = harness.root(&context, &CreateOptions::default()).expect("root");
        let at = parent
            .commit(
                |tx: &mut Transaction| {
                    Ok(tx
                        .append_entry(
                            parent.id,
                            EntryDraft {
                                kind: "pi.user".to_string(),
                                model: None,
                                data: Some(json!({ "content": "hello" })),
                                edits: None,
                                head: None,
                            },
                        )?
                        .id)
                },
                &context,
                None,
            )
            .expect("append");
        let fork = parent
            .fork(at, ConversationOwnership::Ownerless, &CreateOptions::default(), &context)
            .expect("fork");
        assert!(fork.id != parent.id);
        parent.configure(&json!({ "instructions": "after-fork" }), &context).expect("configure");
        let agent_fork = harness
            .session
            .snapshot(&agent_doc(), Some(fork.id), None, &context)
            .expect("snapshot")
            .expect("pi.agent fork equals asOf copy");
        assert_eq!(agent_fork.get("instructions"), None, "asOf copy at fork point");
        let usage = harness
            .session
            .snapshot(&usage_doc(), Some(fork.id), None, &context)
            .expect("snapshot");
        assert!(usage.is_some(), "pi.usage fork equals fresh initial");
    }

    #[test]
    fn configure_3_value_absent_null_value() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let conversation = harness.root(&context, &CreateOptions::default()).expect("root");
        conversation
            .configure(&json!({ "instructions": "one", "cwd": "/x", "thinkingLevel": "high" }), &context)
            .expect("configure");
        let agent = harness
            .session
            .snapshot(&agent_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        assert_eq!(agent.get("instructions"), Some(&json!("one")));
        assert_eq!(agent.get("cwd"), Some(&json!("/x")));
        assert_eq!(agent.get("thinkingLevel"), Some(&json!("high")));
        conversation.configure(&json!({}), &context).expect("empty configure");
        conversation.configure(&json!({ "cwd": null }), &context).expect("configure null");
        let agent = harness
            .session
            .snapshot(&agent_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        assert_eq!(agent.get("cwd"), None);
        assert_eq!(agent.get("instructions"), Some(&json!("one")));
    }

    #[test]
    fn configure_normalizes_names_extensions_and_tools() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let conversation = harness.root(&context, &CreateOptions::default()).expect("root");
        conversation
            .configure(
                &json!({
                    "extensions": [{ "name": "a" }, { "name": "b" }],
                    "tools": [{ "name": "t1" }, { "name": "t2" }],
                    "modelTools": { "remove": [{ "name": "r1" }] },
                }),
                &context,
            )
            .expect("configure");
        let agent = harness
            .session
            .snapshot(&agent_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        assert_eq!(agent.get("extensions"), Some(&json!(["a", "b"])));
        assert_eq!(agent.get("tools"), Some(&json!(["t1", "t2"])));
        assert_eq!(agent.get("modelTools"), Some(&json!({ "remove": ["r1"] })));
    }

    #[test]
    fn create_with_agent_change_applies_configure() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let options = CreateOptions { agent: Some(json!({ "instructions": "from-create" })), init: None };
        let conversation = harness
            .create_conversation(ConversationOwnership::Ownerless, &options, &context)
            .expect("create");
        let agent = harness
            .session
            .snapshot(&agent_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        assert_eq!(agent.get("instructions"), Some(&json!("from-create")));
    }

    #[test]
    fn reset_writes_entry_pi_reset_head_self_with_model() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let conversation = harness.root(&context, &CreateOptions::default()).expect("root");
        conversation.reset(Some("hand off to model"), &context).expect("reset");
        let page = conversation.entries(&json!({}), 10.0, None, &context).expect("entries");
        let items = page.get("items").and_then(Value::as_array).expect("items");
        let reset = items
            .iter()
            .find(|entry| entry.get("kind").and_then(Value::as_str) == Some("pi.reset"))
            .expect("reset entry");
        let entry_id = reset.get("id").cloned().expect("entry id");
        assert_eq!(reset.get("head"), Some(&entry_id));
        let model = reset.get("model").and_then(Value::as_array).expect("model");
        assert_eq!(model.len(), 1);
        assert_eq!(model[0].get("role"), Some(&json!("user")));
        assert_eq!(model[0].get("content"), Some(&json!("hand off to model")));
        assert_eq!(model[0].get("timestamp"), Some(&json!(1000.0)));
        conversation.reset(None, &context).expect("empty reset");
        let page = conversation.entries(&json!({}), 10.0, None, &context).expect("entries");
        let items = page.get("items").and_then(Value::as_array).expect("items");
        let resets: Vec<&Value> = items
            .iter()
            .filter(|entry| entry.get("kind").and_then(Value::as_str) == Some("pi.reset"))
            .collect();
        assert_eq!(resets.len(), 2);
        assert!(resets[0].get("model").is_none(), "reset without handoff omits model key");
    }

    #[test]
    fn compact_manual_creates_task_and_status_live() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let conversation = harness.root(&context, &CreateOptions::default()).expect("root");
        let task_id = conversation.compact(Some("summarize"), &context).expect("compact");
        assert!(task_id.is_finite());
        let live = harness
            .session
            .snapshot(&live_doc(), Some(conversation.id), None, &context)
            .expect("snapshot")
            .expect("exists");
        let compactions = live.get("compactions").and_then(Value::as_array).expect("compactions");
        assert_eq!(compactions.len(), 1);
        assert_eq!(compactions[0].get("reason"), Some(&json!("manual")));
        assert_eq!(compactions[0].get("blocking"), Some(&json!(false)));
        assert_eq!(compactions[0].get("taskId"), Some(&json!(task_id)));
    }

    #[test]
    fn usage_sums_document_pi_usage() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        let a = harness.root(&context, &CreateOptions::default()).expect("root a");
        let b = harness
            .create_conversation(ConversationOwnership::Ownerless, &CreateOptions::default(), &context)
            .expect("root b");
        for conversation in [&a, &b] {
            conversation
                .commit(
                    |tx: &mut Transaction| {
                        let doc = tx.doc(&usage_doc(), Some(conversation.id), None, None)?;
                        doc.set(&[seg("models")], json!({ "m/x": { "input": 3, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 3, "cost": { "input": 3, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 3 } } })).map_err(thrown)?;
                        Ok(())
                    },
                    &context,
                    None,
                )
                .expect("write usage");
        }
        b.commit(
            |tx: &mut Transaction| {
                let doc = tx.doc(&usage_doc(), Some(b.id), None, None)?;
                doc.set(&[seg("models")], json!({ "m/x": { "input": 5, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 5, "cost": { "input": 5, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 5 } } })).map_err(thrown)?;
                Ok(())
            },
            &context,
            None,
        )
        .expect("write usage b");
        let total = harness.usage(&context).expect("usage");
        assert_eq!(total.pointer("/models/m~1x/input"), Some(&json!(8.0)), "total = {total}");
    }

    #[test]
    fn conversation_unknown_and_usable() {
        let (harness, _memory, _log) = open_harness();
        let context = SessionContext::background();
        assert!(harness.conversation(99.0, &context).expect("conversation").is_none());
        harness.root(&context, &CreateOptions::default()).expect("root");
        let found = harness.conversation(crate::types::ROOT_CONVERSATION_ID, &context).expect("conversation");
        assert!(found.is_some());
    }

    #[test]
    fn close_calls_join_then_usable_fail() {
        let (harness, _memory, log) = open_harness();
        let context = SessionContext::background();
        harness.close(&context).expect("close");
        assert!(matches!(harness.closed(), Some(crate::types::SessionEnd::Closed)));
        assert_eq!(*log.borrow(), vec!["open".to_string(), "join".to_string()]);
        assert!(harness.conversation(1.0, &context).is_err());
    }

    #[test]
    fn safe_now_fallback_and_report_once() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let clock_throws: Rc<dyn Fn() -> Result<f64, ThrownValue>> =
            Rc::new(|| Err(plain_error("broken clock")));
        let report_log: Rc<dyn for<'a, 'b> Fn(&'a ThrownValue, &'b Value) -> Result<(), ThrownValue>> = {
            let reports = Rc::clone(&reports);
            Rc::new(move |error, info| {
                reports.borrow_mut().push((error_message(error), info.clone()));
                Ok(())
            })
        };
        let now = safe_now(Some(clock_throws), report_log);
        let first = now();
        let second = now();
        assert!(first > 0.0 && second > 0.0, "fallback Date.now");
        let reports = reports.borrow();
        assert_eq!(reports.len(), 1, "only first throw reported");
        assert_eq!(reports[0].0, "broken clock");
        assert_eq!(
            reports[0].1,
            json!({ "type": "host_error", "callback": "now" }),
            "info = wire literal safeNow"
        );
    }

    #[test]
    fn safe_report_attributes_per_type_and_without_context() {
        let metrics = Rc::new(CountingMetrics(Rc::new(RefCell::new(Vec::new()))));
        let on_report_calls = Rc::new(RefCell::new(0.0));
        let report = safe_report(
            Some({
                let calls = Rc::clone(&on_report_calls);
                Rc::new(move |_error, _info: &Value| {
                    *calls.borrow_mut() += 1.0;
                })
            }),
            Rc::clone(&metrics) as Rc<dyn ReportMetrics>,
        );
        let events: Rc<RefCell<Vec<(String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
        struct LocalRecorder(Rc<RefCell<Vec<(String, Value)>>>);
        impl crate::session::CommitTelemetry for LocalRecorder {
            fn add_event(&self, name: &str, attributes: &Value) {
                self.0.borrow_mut().push((name.to_string(), attributes.clone()));
            }
        }
        let recorder: Rc<dyn crate::session::CommitTelemetry> =
            Rc::new(LocalRecorder(Rc::clone(&events)));
        let context = SessionContext { context: pi_chord::context::background_context(), telemetry: recorder };
        let info = json!({
            "type": "task_faulted",
            "task": { "id": 7.0, "kind": "gen", "conversationId": 2.0 },
            "extension": "ext",
            "reason": "threw",
        });
        report(&plain_error("boom"), &info, Some(&context)).expect("report");
        assert_eq!(*on_report_calls.borrow(), 1.0);
        {
            let metric_log = metrics.0.borrow();
            assert_eq!(metric_log.len(), 1);
            assert_eq!(metric_log[0].0, "pi.durable.reports");
            assert_eq!(metric_log[0].1, json!({ "type": "task_faulted" }));
        }
        {
            let events = events.borrow();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].0, "pi.durable.report");
            assert_eq!(
                events[0].1,
                json!({ "type": "task_faulted", "reason": "threw", "extension": "ext", "task.id": 7.0 })
            );
        }
        report(&plain_error("x"), &json!({ "type": "listener_error" }), None).expect("report");
        let metric_log = metrics.0.borrow();
        assert_eq!(metric_log.len(), 2);
        assert_eq!(metric_log[1].1, json!({ "type": "listener_error" }));
    }

    #[test]
    fn safe_report_extension_error_and_host_error_attributes() {
        let metrics = Rc::new(CountingMetrics(Rc::new(RefCell::new(Vec::new()))));
        let report = safe_report(None, Rc::clone(&metrics) as Rc<dyn ReportMetrics>);
        let info = json!({ "type": "extension_error", "extension": "e", "conversationId": 2.0 });
        report(&plain_error("x"), &info, None).expect("report");
        let info = json!({ "type": "host_error", "callback": "setTimer" });
        report(&plain_error("x"), &info, None).expect("report");
        let metrics = metrics.0.borrow();
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics[0].1, json!({ "type": "extension_error" }));
        assert_eq!(metrics[1].1, json!({ "type": "host_error" }));
    }

    #[test]
    fn safe_report_info_foreign_passthrough_default_attributes_type() {
        let reports: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        let metrics = Rc::new(NoopReportMetrics);
        let report = safe_report(
            Some({
                let reports = Rc::clone(&reports);
                Rc::new(move |_error, info: &Value| reports.borrow_mut().push(info.clone()))
            }),
            Rc::clone(&metrics) as Rc<dyn ReportMetrics>,
        );
        let events: Rc<RefCell<Vec<(String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
        struct LocalRecorder(Rc<RefCell<Vec<(String, Value)>>>);
        impl crate::session::CommitTelemetry for LocalRecorder {
            fn add_event(&self, name: &str, attributes: &Value) {
                self.0.borrow_mut().push((name.to_string(), attributes.clone()));
            }
        }
        let context = SessionContext {
            context: pi_chord::context::background_context(),
            telemetry: Rc::new(LocalRecorder(Rc::clone(&events))) as Rc<dyn crate::session::CommitTelemetry>,
        };
        report(&plain_error("boom"), &json!({ "type": "totally_unknown" }), Some(&context)).expect("pA1");
        assert_eq!(
            events.borrow()[0].1,
            json!({ "type": "totally_unknown" }),
            "default switch = type attribute only"
        );
        assert_eq!(reports.borrow()[0], json!({ "type": "totally_unknown" }), "raw passthrough");
        report(&plain_error("boom"), &json!({ "type": "task_parked" }), Some(&context)).expect("pA2");
        assert_eq!(events.borrow()[1].1, json!({ "type": "task_parked" }));
        report(&plain_error("boom"), &json!({ "type": "host_error", "callback": 5 }), Some(&context))
            .expect("pA3");
        assert_eq!(events.borrow()[2].1, json!({ "type": "host_error" }));
        let error = report(&plain_error("boom"), &json!({ "type": "task_faulted", "reason": "threw" }), Some(&context))
            .expect_err("task without task throws");
        assert_eq!(error_message(&error), "undefined is not an object (evaluating 'info.task.id')");
    }

    #[test]
    fn names_error_for_undefined_null_and_non_function() {
        let error = names(None).expect_err("undefined");
        assert_eq!(error_message(&error), "undefined is not an object (evaluating 'items.map')");
        let error = names(Some(&Value::Null)).expect_err("null");
        assert_eq!(error_message(&error), "null is not an object (evaluating 'items.map')");
        let error = names(Some(&json!(5))).expect_err("number: .map = undefined");
        assert_eq!(
            error_message(&error),
            "items.map is not a function. (In 'items.map((item) => item.name)', 'items.map' is undefined)"
        );
        assert_eq!(names(Some(&json!([{ "name": "a" }, {}]))).expect("array"), json!(["a", Value::Null]));
    }

    #[test]
    fn normalize_tools_number_throws_undefined_items_map() {
        let error = normalize_tools(&json!(5)).expect_err("wrongly typed tools");
        assert_eq!(error_message(&error), "undefined is not an object (evaluating 'items.map')");
        assert_eq!(normalize_names(&json!(5)).expect("wrongly typed extensions = {}"), json!({}));
        let error = normalize_names(&json!({ "add": Value::Null })).expect_err("add null");
        assert_eq!(error_message(&error), "null is not an object (evaluating 'items.map')");
        assert_eq!(normalize_model_tools(&json!(5)).expect("modelTools 5 = {}"), json!({}));
    }

    #[test]
    fn resolve_settings_wire_spread_always_object() {
        let wire = resolve_settings_wire(Some(&json!({
            "extensions": [1],
            "stream": "ab",
            "retry": 5,
            "compaction": true,
        })));
        assert_eq!(wire["stream"], json!({ "0": "a", "1": "b" }), "spread string produces indexed entries");
        assert_eq!(wire["retry"], crate::harness::agent::default_retry_policy(), "spread number produces empty object; defaults preserved");
        assert_eq!(wire["compaction"], crate::harness::agent::default_compaction_policy(), "spread bool produces empty object; defaults preserved");
        assert_eq!(wire["extensions"], json!([1]), "raw extensions preserved regardless of shape");
        let wire = resolve_settings_wire(Some(&json!({ "retry": { "maxRetries": 9 } })));
        let mut expected = crate::harness::agent::default_retry_policy();
        expected["maxRetries"] = json!(9);
        assert_eq!(wire["retry"], expected);
        let wire = resolve_settings_wire(None);
        assert_eq!(wire["stream"], json!({}));
        assert_eq!(wire["retry"], crate::harness::agent::default_retry_policy());
        assert_eq!(wire["compaction"], crate::harness::agent::default_compaction_policy());
    }

    #[test]
    fn js_spread_object_semantics_js() {
        assert_eq!(js_spread_object(None), Map::new());
        assert_eq!(js_spread_object(Some(&Value::Null)), Map::new());
        assert_eq!(js_spread_object(Some(&json!(5))), Map::new());
        assert_eq!(js_spread_object(Some(&json!(true))), Map::new());
        assert_eq!(js_spread_object(Some(&json!("ab"))), json!({ "0": "a", "1": "b" }).as_object().unwrap().clone());
        assert_eq!(
            js_spread_object(Some(&json!([1, 2]))),
            json!({ "0": 1, "1": 2 }).as_object().unwrap().clone()
        );
        assert_eq!(
            js_spread_object(Some(&json!({ "a": 1 }))),
            json!({ "a": 1 }).as_object().unwrap().clone()
        );
    }
}
