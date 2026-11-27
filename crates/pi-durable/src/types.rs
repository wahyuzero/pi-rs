use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use pi_chord::json::JsonValue;
use pi_telemetry::TelemetryCarrier;

pub type JsonObject = serde_json::Map<String, JsonValue>;

pub type Id = f64;
pub type Seq = f64;

/// `ConversationId` (types.ts:28) = `Id<"conversation">`.
pub type ConversationId = f64;
/// `EntryId` (types.ts:29) = `Id<"entry">`.
pub type EntryId = f64;
pub type TaskId = f64;
/// `SubmissionId` (types.ts:31) = `Id<"submission">`.
pub type SubmissionId = f64;
/// `DocumentId` (types.ts:32) = `Id<"document">`.
pub type DocumentId = f64;

pub const ROOT_CONVERSATION_ID: ConversationId = 1.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DocumentScope {
    /// `{ scope: { kind: "session" } }` (:723).
    #[serde(rename = "session")]
    Session,
    /// `{ scope: { kind: "conversation", conversationId } }` (:727).
    #[serde(rename = "conversation")]
    Conversation {
        /// `scope.conversationId` (:727).
        #[serde(rename = "conversationId")]
        conversation_id: ConversationId,
    },
    /// `{ scope: { kind: "task", taskId } }` (:742).
    #[serde(rename = "task")]
    Task {
        /// `scope.taskId` (:742).
        #[serde(rename = "taskId")]
        task_id: TaskId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentHistory {
    /// `"latest"` (:45).
    #[serde(rename = "latest")]
    Latest,
    #[serde(rename = "rewindable")]
    Rewindable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentFork {
    #[serde(rename = "asOf")]
    AsOf,
    /// `"current"` (:46/:53).
    #[serde(rename = "current")]
    Current,
    /// `"initial"` (:46/:53).
    #[serde(rename = "initial")]
    Initial,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointInfo {
    pub deltas_since_base: f64,
}

// ======================================================================
// Report (types.ts:138-193)
// ======================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportTask {
    /// `TaskId` — runtime number (:139).
    pub id: TaskId,
    pub kind: String,
    pub conversation_id: ConversationId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostCallback {
    /// `"now"`.
    #[serde(rename = "now")]
    Now,
    /// `"settings"`.
    #[serde(rename = "settings")]
    Settings,
    /// `"registry"`.
    #[serde(rename = "registry")]
    Registry,
    /// `"env"`.
    #[serde(rename = "env")]
    Env,
    /// `"models"`.
    #[serde(rename = "models")]
    Models,
    /// `"setTimer"`.
    #[serde(rename = "setTimer")]
    SetTimer,
    /// `"onWake"`.
    #[serde(rename = "onWake")]
    OnWake,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReportInfo {
    #[serde(rename = "session_failed")]
    SessionFailed,
    #[serde(rename = "task_faulted")]
    TaskFaulted {
        task: ReportTask,
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
        /// `"threw" | "restart_limit"` (:170).
        reason: TaskFaultReason,
    },
    #[serde(rename = "task_parked")]
    TaskParked {
        task: ReportTask,
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    #[serde(rename = "migration_failed")]
    MigrationFailed {
        task: ReportTask,
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    #[serde(rename = "task_outdated")]
    TaskOutdated {
        task: ReportTask,
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
        /// `"missing_task" | "incompatible_task"` (:178).
        reason: TaskOutdatedReason,
    },
    #[serde(rename = "task_error")]
    TaskError {
        task: ReportTask,
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    /// `extension_error` (:182) — hook/section/wrapper/structured output.
    #[serde(rename = "extension_error")]
    ExtensionError {
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<ReportTask>,
        #[serde(skip_serializing_if = "Option::is_none", rename = "conversationId")]
        conversation_id: Option<ConversationId>,
    },
    #[serde(rename = "host_error")]
    HostError {
        callback: HostCallback,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<ReportTask>,
    },
    /// `listener_error` (:188) — listener commit/close/watch/view/document.
    #[serde(rename = "listener_error")]
    ListenerError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskFaultReason {
    #[serde(rename = "threw")]
    Threw,
    #[serde(rename = "restart_limit")]
    RestartLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskOutdatedReason {
    #[serde(rename = "missing_task")]
    MissingTask,
    #[serde(rename = "incompatible_task")]
    IncompatibleTask,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReportFrom {
    /// `{ type: "extension", extension? }`.
    #[serde(rename = "extension")]
    Extension {
        #[serde(skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    /// `{ type: "host", callback }`.
    #[serde(rename = "host")]
    Host { callback: HostCallback },
}

// ======================================================================
// Task — ownership, options, state, outcome, record (types.ts:368-707)
// ======================================================================

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TaskOwnership {
    /// `{ kind: "conversation" }`.
    #[serde(rename = "conversation")]
    Conversation,
    /// `{ kind: "task", taskId }`.
    #[serde(rename = "task")]
    Task {
        #[serde(rename = "taskId")]
        task_id: TaskId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinPolicy {
    /// `"failFast"`.
    #[serde(rename = "failFast")]
    FailFast,
    /// `"allSettled"`.
    #[serde(rename = "allSettled")]
    AllSettled,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ConversationOwnership {
    /// `{ kind: "ownerless" }`.
    #[serde(rename = "ownerless")]
    Ownerless,
    /// `{ kind: "task", taskId }`.
    #[serde(rename = "task")]
    Task {
        #[serde(rename = "taskId")]
        task_id: TaskId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<TaskTrace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<TelemetryCarrier>>,
    pub ownership: TaskOwnership,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<ConversationId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abandon_on_restart: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskTrace {
    Root,
    Carrier(TelemetryCarrier),
}

impl Serialize for TaskTrace {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            TaskTrace::Root => serializer.serialize_str("root"),
            TaskTrace::Carrier(carrier) => carrier.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TaskTrace {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(text) if text == "root" => Ok(TaskTrace::Root),
            Value::Object(map) => {
                let carrier = TelemetryCarrier::deserialize(Value::Object(map))
                    .map_err(serde::de::Error::custom)?;
                Ok(TaskTrace::Carrier(carrier))
            }
            _ => Err(serde::de::Error::custom(
                "trace must be \"root\" or carrier object",
            )),
        }
    }
}

pub type JsOptional<T> = Option<Option<T>>;

mod js_optional {
    use std::marker::PhantomData;

    use serde::de::{Deserializer, Visitor};
    use serde::Deserialize;

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Option<Option<T>>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("null or value")
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(Some(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Some(None))
            }
            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                T::deserialize(deserializer).map(|value| Some(Some(value)))
            }
        }
        deserializer.deserialize_option(V(PhantomData))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskOutcomeError {
    pub message: String,
    #[serde(default, deserialize_with = "js_optional::deserialize", skip_serializing_if = "Option::is_none")]
    pub detail: JsOptional<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum TaskOutcome {
    /// `completed` (:567).
    #[serde(rename = "completed")]
    Completed {
        result: Value,
    },
    #[serde(rename = "failed")]
    Failed {
        error: TaskOutcomeError,
        #[serde(default, deserialize_with = "js_optional::deserialize", skip_serializing_if = "Option::is_none")]
        result: JsOptional<Value>,
    },
    #[serde(rename = "aborted")]
    Aborted {
        #[serde(default, deserialize_with = "js_optional::deserialize", skip_serializing_if = "Option::is_none")]
        reason: JsOptional<String>,
        #[serde(default, deserialize_with = "js_optional::deserialize", skip_serializing_if = "Option::is_none")]
        result: JsOptional<Value>,
    },
    #[serde(rename = "orphaned")]
    Orphaned {
        reason: String,
    },
    #[serde(rename = "faulted")]
    Faulted { error: TaskOutcomeError },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskState {
    Pending {
        checkpoint: Value,
    },
    Running { checkpoint: Value },
    Waiting {
        checkpoint: Value,
        /// `on: readonly TaskId[]` (:621).
        on: Vec<TaskId>,
        policy: JoinPolicy,
    },
    Sleeping {
        checkpoint: Value,
        until: f64,
    },
    Completing { outcome: TaskOutcome },
    Terminal { outcome: TaskOutcome },
    #[doc(hidden)]
    Raw(Value),
}

impl TaskState {
    pub fn status_str(&self) -> Option<&str> {
        match self {
            TaskState::Pending { .. } => Some("pending"),
            TaskState::Running { .. } => Some("running"),
            TaskState::Waiting { .. } => Some("waiting"),
            TaskState::Sleeping { .. } => Some("sleeping"),
            TaskState::Completing { .. } => Some("completing"),
            TaskState::Terminal { .. } => Some("terminal"),
            TaskState::Raw(value) => value.get("status").and_then(Value::as_str),
        }
    }

    pub fn is_terminal(&self) -> bool {
        self.status_str() == Some("terminal")
    }

    pub fn is_completing(&self) -> bool {
        self.status_str() == Some("completing")
    }

    pub fn is_waiting(&self) -> bool {
        self.status_str() == Some("waiting")
    }

    pub fn is_sleeping(&self) -> bool {
        self.status_str() == Some("sleeping")
    }

    pub fn is_running(&self) -> bool {
        self.status_str() == Some("running")
    }

    pub fn checkpoint_value(&self) -> Option<&Value> {
        match self {
            TaskState::Pending { checkpoint }
            | TaskState::Running { checkpoint }
            | TaskState::Waiting { checkpoint, .. }
            | TaskState::Sleeping { checkpoint, .. } => Some(checkpoint),
            TaskState::Completing { .. } | TaskState::Terminal { .. } => None,
            TaskState::Raw(value) => {
                if matches!(self.status_str(), Some("completing" | "terminal")) {
                    None
                } else {
                    value.get("checkpoint")
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
enum TaskStateWire {
    #[serde(rename = "pending")]
    Pending { checkpoint: Value },
    #[serde(rename = "running")]
    Running { checkpoint: Value },
    #[serde(rename = "waiting")]
    Waiting { checkpoint: Value, on: Vec<TaskId>, policy: JoinPolicy },
    #[serde(rename = "sleeping")]
    Sleeping { checkpoint: Value, until: f64 },
    #[serde(rename = "completing")]
    Completing { outcome: TaskOutcome },
    #[serde(rename = "terminal")]
    Terminal { outcome: TaskOutcome },
}

impl Serialize for TaskState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            TaskState::Pending { checkpoint } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("status", "pending")?;
                map.serialize_entry("checkpoint", checkpoint)?;
                map.end()
            }
            TaskState::Running { checkpoint } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("status", "running")?;
                map.serialize_entry("checkpoint", checkpoint)?;
                map.end()
            }
            TaskState::Waiting { checkpoint, on, policy } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("status", "waiting")?;
                map.serialize_entry("checkpoint", checkpoint)?;
                map.serialize_entry("on", on)?;
                map.serialize_entry("policy", policy)?;
                map.end()
            }
            TaskState::Sleeping { checkpoint, until } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("status", "sleeping")?;
                map.serialize_entry("checkpoint", checkpoint)?;
                map.serialize_entry("until", until)?;
                map.end()
            }
            TaskState::Completing { outcome } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("status", "completing")?;
                map.serialize_entry("outcome", outcome)?;
                map.end()
            }
            TaskState::Terminal { outcome } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("status", "terminal")?;
                map.serialize_entry("outcome", outcome)?;
                map.end()
            }
            TaskState::Raw(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TaskState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = TaskStateWire::deserialize(deserializer)?;
        Ok(match wire {
            TaskStateWire::Pending { checkpoint } => TaskState::Pending { checkpoint },
            TaskStateWire::Running { checkpoint } => TaskState::Running { checkpoint },
            TaskStateWire::Waiting { checkpoint, on, policy } => TaskState::Waiting { checkpoint, on, policy },
            TaskStateWire::Sleeping { checkpoint, until } => TaskState::Sleeping { checkpoint, until },
            TaskStateWire::Completing { outcome } => TaskState::Completing { outcome },
            TaskStateWire::Terminal { outcome } => TaskState::Terminal { outcome },
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    #[serde(rename = "pending")]
    Pending,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "waiting")]
    Waiting,
    #[serde(rename = "sleeping")]
    Sleeping,
    #[serde(rename = "completing")]
    Completing,
    #[serde(rename = "terminal")]
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbortReason {
    #[serde(rename = "restart")]
    Restart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecordBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<TelemetryCarrier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<TelemetryCarrier>>,
    /// `TaskId<R>` — runtime number (:654).
    pub id: TaskId,
    pub conversation_id: ConversationId,
    pub kind: String,
    pub version: f64,
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<TaskId>,
    pub background: bool,
    /// Durable abort flag (:667).
    pub abort_requested: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abort_reason: Option<AbortReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abandon_on_restart: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarts: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    #[serde(flatten)]
    pub base: TaskRecordBase,
    pub state: TaskState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memos: Option<JsonObject>,
}

// ======================================================================
// Conversation & entry (types.ts:400-466)
// ======================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRecord {
    pub id: ConversationId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ConversationParent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<ConversationOwner>,
}

/// `ConversationRecord.parent` (types.ts:403-406).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationParent {
    pub conversation_id: ConversationId,
    pub at: EntryId,
}

/// `ConversationRecord.owner` (types.ts:408-411).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationOwner {
    pub conversation_id: ConversationId,
    pub task_id: TaskId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextEdit {
    pub target: EntryId,
    #[serde(flatten)]
    pub action: ContextEditAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum ContextEditAction {
    #[serde(rename = "omit")]
    Omit,
    #[serde(rename = "replace")]
    Replace {
        messages: Vec<pi_ai::types::Message>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryRecord {
    pub id: EntryId,
    pub conversation_id: ConversationId,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Vec<pi_ai::types::Message>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<EntryId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<ContextEdit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_task_id: Option<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryDraft {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Vec<pi_ai::types::Message>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<ContextEdit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<EntryDraftHead>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EntryDraftHead {
    /// `"self"`.
    Self_,
    Id(EntryId),
}

impl Serialize for EntryDraftHead {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            EntryDraftHead::Self_ => serializer.serialize_str("self"),
            EntryDraftHead::Id(id) => id.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EntryDraftHead {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(text) if text == "self" => Ok(EntryDraftHead::Self_),
            Value::Number(number) => {
                let id = number.as_f64().ok_or_else(|| {
                    serde::de::Error::custom("head must be \"self\" or number")
                })?;
                Ok(EntryDraftHead::Id(id))
            }
            _ => Err(serde::de::Error::custom("head must be \"self\" or number")),
        }
    }
}

// ======================================================================
// Submission (types.ts:469-548)
// ======================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<TelemetryCarrier>,
    pub id: SubmissionId,
    pub conversation_id: ConversationId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionRecord {
    #[serde(flatten)]
    pub base: SubmissionBase,
    #[serde(flatten)]
    pub payload: SubmissionPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SubmissionPayload {
    #[serde(rename = "input")]
    Input(SubmissionInput),
    #[serde(rename = "write")]
    Write(SubmissionWrite),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SubmissionInput {
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "placed")]
    Placed {
        entry: EntryId,
    },
    #[serde(rename = "done")]
    Done {
        entry: EntryId,
        answer: EntryId,
    },
    #[serde(rename = "unanswered")]
    Unanswered {
        #[serde(skip_serializing_if = "Option::is_none")]
        entry: Option<EntryId>,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SubmissionWrite {
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "done")]
    Done {
        entry: EntryId,
    },
    #[serde(rename = "unanswered")]
    Unanswered {
        #[serde(skip_serializing_if = "Option::is_none")]
        entry: Option<EntryId>,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubmissionStatus {
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "placed")]
    Placed,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "unanswered")]
    Unanswered,
}

impl SubmissionRecord {
    pub fn status(&self) -> SubmissionStatus {
        match &self.payload {
            SubmissionPayload::Input(input) => match input {
                SubmissionInput::Queued => SubmissionStatus::Queued,
                SubmissionInput::Placed { .. } => SubmissionStatus::Placed,
                SubmissionInput::Done { .. } => SubmissionStatus::Done,
                SubmissionInput::Unanswered { .. } => SubmissionStatus::Unanswered,
            },
            SubmissionPayload::Write(write) => match write {
                SubmissionWrite::Queued => SubmissionStatus::Queued,
                SubmissionWrite::Done { .. } => SubmissionStatus::Done,
                SubmissionWrite::Unanswered { .. } => SubmissionStatus::Unanswered,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SubmissionSettlement {
    /// `{ status: "done", answer }`.
    #[serde(rename = "done")]
    Done {
        answer: EntryId,
    },
    /// `{ status: "unanswered", reason, detail? }`.
    #[serde(rename = "unanswered")]
    Unanswered {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentRecord {
    pub id: DocumentId,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub created_at: Seq,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<Seq>,
    pub scope: DocumentScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<DocumentHistory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork: Option<DocumentFork>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

pub type Cursor = serde_json::Map<String, JsonValue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanOrder {
    #[serde(rename = "ascending")]
    Ascending,
    #[serde(rename = "descending")]
    Descending,
}

impl ScanOrder {
    pub fn as_str(&self) -> &'static str {
        match self {
            ScanOrder::Ascending => "ascending",
            ScanOrder::Descending => "descending",
        }
    }

    pub(crate) fn from_json(value: &Value) -> Option<ScanOrder> {
        match value.as_str() {
            Some("ascending") => Some(ScanOrder::Ascending),
            Some("descending") => Some(ScanOrder::Descending),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_conversation_id: Option<ConversationId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_task_id: Option<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<ScanOrder>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryQuery {
    pub conversation_id: ConversationId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_entry_id: Option<EntryId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_entry_id: Option<EntryId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<ConversationId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `TaskState["status"]` (:793).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abort_requested: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<ScanOrder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<ConversationId>,
    /// `SubmissionRecord["status"]` (:803).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<SubmissionStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<ScanOrder>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DocumentPoint {
    Current,
    Seq(Seq),
}

impl Serialize for DocumentPoint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            DocumentPoint::Current => serializer.serialize_str("current"),
            DocumentPoint::Seq(seq) => seq.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DocumentPoint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(text) if text == "current" => Ok(DocumentPoint::Current),
            Value::Number(number) => {
                let seq = number
                    .as_f64()
                    .ok_or_else(|| serde::de::Error::custom("at must be \"current\" or number"))?;
                Ok(DocumentPoint::Seq(seq))
            }
            _ => Err(serde::de::Error::custom("at must be \"current\" or number")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentAddress {
    pub kind: String,
    /// `DocumentRecord["scope"]` (:814).
    pub scope: DocumentScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentQuery {
    /// `DocumentRecord["scope"]` (:821).
    pub scope: DocumentScope,
    pub at: DocumentPoint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DocumentContent {
    #[serde(rename = "base")]
    Base {
        version: f64,
        value: JsonObject,
    },
    #[serde(rename = "delta")]
    Delta {
        version: f64,
        /// `readonly Op[]` (:835) — tuple wire.
        ops: Vec<Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentCopySource {
    pub id: DocumentId,
    pub at: DocumentPoint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredDocument {
    pub record: DocumentRecord,
    pub version: f64,
    pub value: JsonObject,
    pub deltas_since_base: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StorageWrite {
    /// `{ type: "conversation", value }` (:856).
    #[serde(rename = "conversation")]
    Conversation { value: ConversationRecord },
    /// `{ type: "entry", value }` (:857).
    #[serde(rename = "entry")]
    Entry { value: EntryRecord },
    /// `{ type: "task", value }` (:858).
    #[serde(rename = "task")]
    Task { value: TaskRecord },
    /// `{ type: "submission", value }` (:859).
    #[serde(rename = "submission")]
    Submission { value: SubmissionRecord },
    /// `{ type: "document.create", record, content }` (:860).
    #[serde(rename = "document.create")]
    DocumentCreate {
        record: DocumentRecord,
        /// `Extract<DocumentContent, { kind: "base" }>` (:863).
        content: DocumentContent,
    },
    /// `{ type: "document.copy", record, source }` (:865).
    #[serde(rename = "document.copy")]
    DocumentCopy {
        record: DocumentRecord,
        source: DocumentCopySource,
    },
    /// `{ type: "document.change", id, content }` (:866).
    #[serde(rename = "document.change")]
    DocumentChange {
        id: DocumentId,
        content: DocumentContent,
    },
    /// `{ type: "document.retire", id }` (:870).
    #[serde(rename = "document.retire")]
    DocumentRetire { id: DocumentId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DocumentCommitChange {
    /// `{ type: "document", ... }` (:875).
    #[serde(rename = "document")]
    Document {
        record: DocumentRecord,
        #[serde(skip_serializing_if = "Option::is_none", rename = "conversationId")]
        conversation_id: Option<ConversationId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<f64>,
        value: Option<JsonObject>,
        ops: Vec<Value>,
    },
    #[serde(rename = "document.copy")]
    DocumentCopy {
        record: DocumentRecord,
        #[serde(rename = "conversationId")]
        conversation_id: ConversationId,
        source: DocumentCopySource,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TableCommitChange {
    #[serde(rename = "conversation")]
    Conversation { value: ConversationRecord },
    #[serde(rename = "entry")]
    Entry { value: EntryRecord },
    #[serde(rename = "task")]
    Task { value: TaskRecord },
    #[serde(rename = "submission")]
    Submission { value: SubmissionRecord },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CommitChange {
    /// `TableCommitChange` (:896).
    Table(TableCommitChange),
    /// `DocumentCommitChange` (:874).
    Document(DocumentCommitChange),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPublication {
    pub seq: Seq,
    pub changes: Vec<CommitChange>,
}

#[derive(Debug, Clone)]
pub enum SessionEnd {
    Closed,
    Failed { error: crate::errors::ThrownValue },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommitPersistence {
    #[serde(rename = "immediate")]
    Immediate,
    #[serde(rename = "deferred")]
    Deferred {
        #[serde(skip_serializing_if = "Option::is_none", rename = "withinMs")]
        within_ms: Option<f64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistence: Option<CommitPersistence>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roundtrip<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let text = serde_json::to_string(value).expect("serialize");
        serde_json::from_str(&text).expect("deserialize")
    }

    #[test]
    fn root_conversation_id_is_one() {
        assert_eq!(ROOT_CONVERSATION_ID, 1.0);
        assert_eq!(ROOT_CONVERSATION_ID as u64, 1);
    }

    #[test]
    fn entry_record_wire_camel_case_and_optional_absent() {
        let record = EntryRecord {
            id: 7.0,
            conversation_id: ROOT_CONVERSATION_ID,
            kind: "pi.user".to_string(),
            model: None,
            data: None,
            head: None,
            edits: None,
            by_task_id: None,
        };
        let text = serde_json::to_string(&record).expect("serialize");
        assert_eq!(
            text,
            r#"{"id":7.0,"conversationId":1.0,"kind":"pi.user"}"#,
            "TS JSON.stringify drops undefined fields"
        );
        assert_eq!(roundtrip(&record), record);
    }

    #[test]
    fn entry_record_with_model_and_data() {
        let message: pi_ai::types::Message = serde_json::from_value(json!({
            "role": "user",
            "content": "hai",
            "timestamp": 123.0
        }))
        .expect("UserMessage minimal");
        let record = EntryRecord {
            id: 2.0,
            conversation_id: 1.0,
            kind: "pi.assistant".to_string(),
            model: Some(vec![message]),
            data: Some(json!({"stopReason": "stop"})),
            head: Some(3.0),
            edits: None,
            by_task_id: Some(9.0),
        };
        let text = serde_json::to_string(&record).expect("serialize");
        assert!(text.contains(r#""model":[{"role":"user","content":"hai","timestamp":123.0}]"#));
        assert!(text.contains(r#""byTaskId":9.0"#));
        assert_eq!(roundtrip(&record), record);
    }

    #[test]
    fn task_state_six_status_wire_flat() {
        let cases: Vec<(TaskState, &str)> = vec![
            (
                TaskState::Pending { checkpoint: json!({"phase": "start"}) },
                r#"{"status":"pending","checkpoint":{"phase":"start"}}"#,
            ),
            (
                TaskState::Running { checkpoint: json!({"phase": "run"}) },
                r#"{"status":"running","checkpoint":{"phase":"run"}}"#,
            ),
            (
                TaskState::Waiting {
                    checkpoint: json!({"phase": "wait"}),
                    on: vec![1.0, 2.0],
                    policy: JoinPolicy::FailFast,
                },
                r#"{"status":"waiting","checkpoint":{"phase":"wait"},"on":[1.0,2.0],"policy":"failFast"}"#,
            ),
            (
                TaskState::Sleeping { checkpoint: json!({"phase": "sleep"}), until: 1000.0 },
                r#"{"status":"sleeping","checkpoint":{"phase":"sleep"},"until":1000.0}"#,
            ),
            (
                TaskState::Completing {
                    outcome: TaskOutcome::Completed { result: json!(42) },
                },
                r#"{"status":"completing","outcome":{"status":"completed","result":42}}"#,
            ),
            (
                TaskState::Terminal {
                    outcome: TaskOutcome::Faulted {
                        error: TaskOutcomeError { message: "boom".into(), detail: None },
                    },
                },
                r#"{"status":"terminal","outcome":{"status":"faulted","error":{"message":"boom"}}}"#,
            ),
        ];
        for (state, wire) in cases {
            assert_eq!(serde_json::to_string(&state).expect("serialize"), wire);
            assert_eq!(roundtrip(&state), state);
        }
    }

    #[test]
    fn task_state_outcome_rejects_key_foreign() {
        for wire in [
            json!({"status": "pending", "checkpoint": {}, "zzz": 1}),
            json!({"status": "running", "checkpoint": {}, "outcome": null}),
            json!({"status": "waiting", "checkpoint": {}, "on": [1.0], "policy": "failFast", "until": 1.0}),
            json!({"status": "terminal", "outcome": {"status": "completed", "result": 1, "extra": 2}}),
            json!({"status": "terminal", "outcome": {"status": "faulted", "error": {"message": "m"}, "result": 1}}),
            json!({"status": "terminal", "outcome": {"status": "failed", "error": {"message": "m", "extra": 1}}}),
            json!({"status": "terminal", "outcome": {"status": "orphaned", "reason": "r", "result": 1}}),
        ] {
            assert!(
                serde_json::from_value::<TaskState>(wire.clone()).is_err(),
                "unknown keys must be rejected: {wire}"
            );
        }
        assert!(serde_json::from_value::<TaskState>(
            json!({"status": "terminal", "outcome": {"status": "failed", "error": {"message": "m", "detail": {"a": 1}}}})
        )
        .is_ok());
    }

    #[test]
    fn task_outcome_five_status() {
        let orphaned = TaskOutcome::Orphaned { reason: "definition missing".into() };
        assert_eq!(
            serde_json::to_string(&orphaned).expect("serialize"),
            r#"{"status":"orphaned","reason":"definition missing"}"#
        );
        assert_eq!(roundtrip(&orphaned), orphaned);
        let aborted = TaskOutcome::Aborted { reason: None, result: Some(Some(json!(1))) };
        assert_eq!(
            serde_json::to_string(&aborted).expect("serialize"),
            r#"{"status":"aborted","result":1}"#
        );
        assert_eq!(roundtrip(&aborted), aborted);
        let explicit_null = TaskOutcome::Aborted { reason: Some(None), result: Some(None) };
        assert_eq!(
            serde_json::to_string(&explicit_null).expect("serialize"),
            r#"{"status":"aborted","reason":null,"result":null}"#
        );
        assert_eq!(roundtrip(&explicit_null), explicit_null);
        let undef = TaskOutcome::Aborted { reason: None, result: None };
        assert_eq!(roundtrip(&undef), undef);
        assert_eq!(
            serde_json::to_string(&undef).expect("serialize"),
            r#"{"status":"aborted"}"#
        );
        let detail_null = TaskOutcomeError { message: "m".into(), detail: Some(None) };
        assert_eq!(
            serde_json::to_string(&detail_null).expect("serialize"),
            r#"{"message":"m","detail":null}"#
        );
        assert_eq!(roundtrip(&detail_null), detail_null);
    }

    #[test]
    fn submission_record_wire_flat_two_layer_tag() {
        let record = SubmissionRecord {
            base: SubmissionBase {
                trace: None,
                id: 11.0,
                conversation_id: 1.0,
                request_id: Some("abc".into()),
            },
            payload: SubmissionPayload::Input(SubmissionInput::Queued),
        };
        assert_eq!(
            serde_json::to_string(&record).expect("serialize"),
            r#"{"id":11.0,"conversationId":1.0,"requestId":"abc","type":"input","status":"queued"}"#,
            "base + type + status flatten into single object",
        );
        assert_eq!(roundtrip(&record), record);
        assert_eq!(record.status(), SubmissionStatus::Queued);
    }

    #[test]
    fn submission_record_all_combinations_roundtrip() {
        let records = vec![
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 1.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Input(SubmissionInput::Placed { entry: 5.0 }),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 2.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Input(SubmissionInput::Done { entry: 5.0, answer: 6.0 }),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 3.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Input(SubmissionInput::Unanswered {
                    entry: Some(5.0),
                    reason: "timeout".into(),
                    detail: None,
                }),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 4.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Input(SubmissionInput::Unanswered {
                    entry: None,
                    reason: "timeout".into(),
                    detail: Some(json!({"at": 1})),
                }),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 5.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Write(SubmissionWrite::Queued),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 6.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Write(SubmissionWrite::Done { entry: 7.0 }),
            },
            SubmissionRecord {
                base: SubmissionBase { trace: None, id: 8.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Write(SubmissionWrite::Unanswered {
                    entry: None,
                    reason: "failed".into(),
                    detail: None,
                }),
            },
        ];
        for record in records {
            assert_eq!(roundtrip(&record), record);
        }
    }

    #[test]
    fn submission_write_unanswered_entry_none_wire_absent() {
        let write = SubmissionWrite::Unanswered {
            entry: None,
            reason: "failed".into(),
            detail: None,
        };
        assert_eq!(
            serde_json::to_string(&write).expect("serialize"),
            r#"{"status":"unanswered","reason":"failed"}"#
        );
        let write_entry = SubmissionWrite::Unanswered {
            entry: Some(9.0),
            reason: "failed".into(),
            detail: None,
        };
        assert_eq!(
            serde_json::to_string(&write_entry).expect("serialize"),
            r#"{"status":"unanswered","entry":9.0,"reason":"failed"}"#
        );
        let write_detail = SubmissionWrite::Unanswered {
            entry: None,
            reason: "failed".into(),
            detail: Some(json!({"at": 1.0})),
        };
        assert_eq!(
            serde_json::to_string(&write_detail).expect("serialize"),
            r#"{"status":"unanswered","reason":"failed","detail":{"at":1.0}}"#
        );
        let input_none = SubmissionInput::Unanswered {
            entry: None,
            reason: "timeout".into(),
            detail: None,
        };
        assert_eq!(
            serde_json::to_string(&input_none).expect("serialize"),
            r#"{"status":"unanswered","reason":"timeout"}"#
        );
    }

    #[test]
    fn document_record_three_scopes_and_history_fork() {
        let session = DocumentRecord {
            id: 1.0,
            kind: "settings".into(),
            key: None,
            created_at: 10.0,
            retired_at: None,
            scope: DocumentScope::Session,
            history: None,
            fork: None,
        };
        assert_eq!(
            serde_json::to_string(&session).expect("serialize"),
            r#"{"id":1.0,"kind":"settings","createdAt":10.0,"scope":{"kind":"session"}}"#
        );
        assert_eq!(roundtrip(&session), session);

        let conversation = DocumentRecord {
            id: 2.0,
            kind: "notes".into(),
            key: Some("abc".into()),
            created_at: 11.0,
            retired_at: Some(12.0),
            scope: DocumentScope::Conversation { conversation_id: 3.0 },
            history: Some(DocumentHistory::Rewindable),
            fork: Some(DocumentFork::AsOf),
        };
        assert_eq!(roundtrip(&conversation), conversation);
        let text = serde_json::to_string(&conversation).expect("serialize");
        assert!(text.contains(r#""scope":{"kind":"conversation","conversationId":3.0}"#));
        assert!(text.contains(r#""history":"rewindable""#));

        let task = DocumentRecord {
            id: 4.0,
            kind: "progress".into(),
            key: None,
            created_at: 13.0,
            retired_at: None,
            scope: DocumentScope::Task { task_id: 9.0 },
            history: None,
            fork: None,
        };
        assert_eq!(roundtrip(&task), task);
    }

    #[test]
    fn storage_write_eight_variants_wire() {
        let writes = vec![
            StorageWrite::Conversation {
                value: ConversationRecord { id: 1.0, parent: None, owner: None },
            },
            StorageWrite::DocumentRetire { id: 3.0 },
        ];
        assert_eq!(
            serde_json::to_string(&writes[0]).expect("serialize"),
            r#"{"type":"conversation","value":{"id":1.0}}"#
        );
        assert_eq!(
            serde_json::to_string(&writes[1]).expect("serialize"),
            r#"{"type":"document.retire","id":3.0}"#
        );
        for write in writes {
            assert_eq!(roundtrip(&write), write);
        }
    }

    #[test]
    fn document_commit_change_value_null_always_present() {
        let retire = DocumentCommitChange::Document {
            record: DocumentRecord {
                id: 1.0,
                kind: "notes".into(),
                key: None,
                created_at: 1.0,
                retired_at: Some(2.0),
                scope: DocumentScope::Session,
                history: None,
                fork: None,
            },
            conversation_id: None,
            version: None,
            value: None,
            ops: Vec::new(),
        };
        let text = serde_json::to_string(&retire).expect("serialize");
        assert!(text.contains(r#""value":null"#), "null value must be present: {text}");
        assert!(!text.contains("conversationId"), "undefined = absent: {text}");
        assert!(!text.contains(r#""version""#), "version undefined = absent: {text}");
        assert_eq!(roundtrip(&retire), retire);
    }

    #[test]
    fn commit_change_untagged_table_and_document() {
        let table = CommitChange::Table(TableCommitChange::Submission {
            value: SubmissionRecord {
                base: SubmissionBase { trace: None, id: 1.0, conversation_id: 1.0, request_id: None },
                payload: SubmissionPayload::Write(SubmissionWrite::Queued),
            },
        });
        assert_eq!(roundtrip(&table), table);
        let document = CommitChange::Document(DocumentCommitChange::DocumentCopy {
            record: DocumentRecord {
                id: 2.0,
                kind: "notes".into(),
                key: None,
                created_at: 1.0,
                retired_at: None,
                scope: DocumentScope::Session,
                history: None,
                fork: None,
            },
            conversation_id: 5.0,
            source: DocumentCopySource { id: 1.0, at: DocumentPoint::Current },
        });
        let text = serde_json::to_string(&document).expect("serialize");
        assert!(text.contains(r#""type":"document.copy""#));
        assert!(text.contains(r#""at":"current""#));
        assert_eq!(roundtrip(&document), document);
    }

    #[test]
    fn document_point_and_entry_head_serde_manual() {
        let current = serde_json::to_string(&DocumentPoint::Current).expect("serialize");
        assert_eq!(current, r#""current""#);
        let seq = serde_json::to_string(&DocumentPoint::Seq(7.0)).expect("serialize");
        assert_eq!(seq, "7.0");
        assert_eq!(roundtrip(&DocumentPoint::Current), DocumentPoint::Current);
        assert_eq!(roundtrip(&DocumentPoint::Seq(7.0)), DocumentPoint::Seq(7.0));

        let head = serde_json::to_string(&EntryDraftHead::Self_).expect("serialize");
        assert_eq!(head, r#""self""#);
        assert_eq!(roundtrip(&EntryDraftHead::Self_), EntryDraftHead::Self_);
        assert_eq!(roundtrip(&EntryDraftHead::Id(4.0)), EntryDraftHead::Id(4.0));
    }

    #[test]
    fn report_info_nine_variants_roundtrip() {
        let reports = vec![
            ReportInfo::SessionFailed,
            ReportInfo::TaskFaulted {
                task: ReportTask { id: 1.0, kind: "gen".into(), conversation_id: 2.0 },
                extension: Some("ext".into()),
                reason: TaskFaultReason::RestartLimit,
            },
            ReportInfo::TaskParked {
                task: ReportTask { id: 1.0, kind: "gen".into(), conversation_id: 2.0 },
                extension: None,
            },
            ReportInfo::MigrationFailed {
                task: ReportTask { id: 1.0, kind: "gen".into(), conversation_id: 2.0 },
                extension: None,
            },
            ReportInfo::TaskOutdated {
                task: ReportTask { id: 1.0, kind: "gen".into(), conversation_id: 2.0 },
                extension: None,
                reason: TaskOutdatedReason::MissingTask,
            },
            ReportInfo::TaskError {
                task: ReportTask { id: 1.0, kind: "gen".into(), conversation_id: 2.0 },
                extension: None,
            },
            ReportInfo::ExtensionError {
                extension: None,
                task: None,
                conversation_id: Some(2.0),
            },
            ReportInfo::HostError { callback: HostCallback::SetTimer, task: None },
            ReportInfo::ListenerError,
        ];
        for report in reports {
            assert_eq!(roundtrip(&report), report);
        }
        let text = serde_json::to_string(&ReportInfo::SessionFailed).expect("serialize");
        assert_eq!(text, r#"{"type":"session_failed"}"#);
    }

    #[test]
    fn task_record_base_flatten_and_memos() {
        let record = TaskRecord {
            base: TaskRecordBase {
                trace: None,
                links: None,
                id: 3.0,
                conversation_id: 1.0,
                kind: "gen".into(),
                version: 2.0,
                input: json!({"prompt": "hello"}),
                owner: None,
                background: false,
                abort_requested: false,
                abort_reason: None,
                abandon_on_restart: None,
                started_at: Some(100.0),
                ended_at: None,
                restarts: None,
            },
            state: TaskState::Pending { checkpoint: json!({"phase": "start"}) },
            memos: Some(JsonObject::from_iter([("k".to_string(), json!(1))])),
        };
        let text = serde_json::to_string(&record).expect("serialize");
        assert!(text.contains(r#""input":{"prompt":"hello"}"#), "base flatten: {text}");
        assert!(text.contains(r#""memos":{"k":1}"#));
        assert!(!text.contains("endedAt"), "undefined = absent: {text}");
        assert_eq!(roundtrip(&record), record);
    }

    #[test]
    fn task_options_trace_root_and_carrier() {
        let options = TaskOptions {
            trace: Some(TaskTrace::Root),
            links: None,
            ownership: TaskOwnership::Conversation,
            conversation_id: None,
            background: None,
            abandon_on_restart: Some(true),
        };
        let text = serde_json::to_string(&options).expect("serialize");
        assert_eq!(
            text,
            r#"{"trace":"root","ownership":{"kind":"conversation"},"abandonOnRestart":true}"#
        );
        assert_eq!(roundtrip(&options), options);
    }

    #[test]
    fn commit_persistence_and_context_edit() {
        let deferred = CommitOptions {
            persistence: Some(CommitPersistence::Deferred { within_ms: Some(1000.0) }),
        };
        assert_eq!(
            serde_json::to_string(&deferred).expect("serialize"),
            r#"{"persistence":{"kind":"deferred","withinMs":1000.0}}"#
        );
        assert_eq!(roundtrip(&deferred), deferred);

        let edit = ContextEdit {
            target: 5.0,
            action: ContextEditAction::Omit,
        };
        assert_eq!(
            serde_json::to_string(&edit).expect("serialize"),
            r#"{"target":5.0,"action":"omit"}"#
        );
        assert_eq!(roundtrip(&edit), edit);
    }

    #[test]
    fn task_state_raw_serialize_and_deser_remains_strict() {
        let raw = TaskState::Raw(json!({"status": "waiting", "checkpoint": {"phase": "w"}, "on": [], "policy": "bogus"}));
        assert_eq!(
            serde_json::to_value(&raw).expect("serialize"),
            json!({"status": "waiting", "checkpoint": {"phase": "w"}, "on": [], "policy": "bogus"})
        );
        assert!(serde_json::from_value::<TaskState>(json!({"status": "bogus"})).is_err());
    }
}
