use std::rc::Rc;

use pi_chord::delta::{Draft, Seg};
use serde_json::{json, Value};

use crate::documents::{AnyDocDefinition, DocToken};
use crate::errors::ThrownValue;
use crate::session::transaction::Transaction;
use crate::types::{
    CheckpointInfo, CommitOptions, CommitPersistence, DocumentFork, DocumentHistory, SubmissionSettlement, TaskId,
};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: message.into() })
}

type LiveDraft = Rc<Draft>;

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: failure.message() })
}

pub struct LiveDocDefinition;

impl AnyDocDefinition for LiveDocDefinition {
    fn kind(&self) -> &str {
        "pi.live"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "conversation"
    }
    fn history(&self) -> Option<DocumentHistory> {
        Some(DocumentHistory::Latest)
    }
    fn fork(&self) -> Option<DocumentFork> {
        Some(DocumentFork::Initial)
    }
    fn initial(&self, _seed: Option<&Value>) -> Result<serde_json::Map<String, Value>, ThrownValue> {
        Ok(serde_json::Map::new())
    }
    fn migrate(&self, _value: serde_json::Map<String, Value>, _from_version: f64) -> Result<serde_json::Map<String, Value>, ThrownValue> {
        Err(plain_error("Document pi.live has no migrate"))
    }
    fn checkpoint_when(&self, value: &serde_json::Map<String, Value>, _ops: &[pi_chord::delta::Op], _info: CheckpointInfo) -> bool {
        let no_generation = value.get("generation").is_none();
        let no_running_tools = value
            .get("tools")
            .and_then(Value::as_array)
            .map(|slots| !slots.iter().any(|slot| slot.get("status").and_then(Value::as_str) == Some("running")))
            .unwrap_or(true);
        let no_running_nested = value
            .get("nestedTools")
            .and_then(Value::as_array)
            .map(|slots| !slots.iter().any(|slot| slot.get("status").and_then(Value::as_str) == Some("running")))
            .unwrap_or(true);
        no_generation && no_running_tools && no_running_nested
    }
}

pub fn live_doc() -> DocToken {
    DocToken { definition: Rc::new(LiveDocDefinition) }
}

pub fn progress_commit() -> CommitOptions {
    CommitOptions { persistence: Some(CommitPersistence::Deferred { within_ms: None }) }
}

/// Path helper.
fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

fn read_value(live: &LiveDraft, path: &[Seg]) -> Result<Option<Value>, ThrownValue> {
    live.read_value(path).map_err(thrown)
}

fn set_value(live: &LiveDraft, path: &[Seg], value: Value) -> Result<(), ThrownValue> {
    live.set(path, value).map_err(thrown)
}

fn delete_value(live: &LiveDraft, path: &[Seg]) -> Result<(), ThrownValue> {
    live.delete(path).map_err(thrown)
}

pub fn end_run(
    tx: &mut Transaction,
    live: &LiveDraft,
    task_id: TaskId,
    settlement: SubmissionSettlement,
) -> Result<(), ThrownValue> {
    let run = read_value(live, &[seg("run")])?;
    if let Some(run) = run {
        let matches = run.get("taskId").and_then(Value::as_f64) == Some(task_id);
        if matches {
            if let Some(Value::Array(inputs)) = run.get("inputs") {
                for input in inputs {
                    if let Some(id) = input.as_f64() {
                        tx.settle_submission(id, settlement.clone())?;
                    }
                }
            }
            delete_value(live, &[seg("run")])?;
        }
    }
    delete_value(live, &[seg("generation")])?;
    delete_value(live, &[seg("tools")])?;
    delete_value(live, &[seg("nestedTools")])?;
    Ok(())
}

pub fn add_compaction_status(live: &LiveDraft, status: Value) -> Result<(), ThrownValue> {
    match read_value(live, &[seg("compactions")])? {
        Some(Value::Array(mut statuses)) => {
            statuses.push(status);
            set_value(live, &[seg("compactions")], Value::Array(statuses))
        }
        _ => set_value(live, &[seg("compactions")], json!([status])),
    }
}

pub fn compaction_status(live: &LiveDraft, task_id: TaskId) -> Result<Option<Value>, ThrownValue> {
    let statuses = read_value(live, &[seg("compactions")])?;
    Ok(statuses.and_then(|statuses| {
        statuses
            .as_array()
            .and_then(|slots| slots.iter().find(|status| status.get("taskId").and_then(Value::as_f64) == Some(task_id)))
            .cloned()
    }))
}

pub fn remove_compaction_status(live: &LiveDraft, task_id: TaskId) -> Result<(), ThrownValue> {
    let Some(Value::Array(statuses)) = read_value(live, &[seg("compactions")])? else {
        return Ok(());
    };
    let index = statuses.iter().position(|status| status.get("taskId").and_then(Value::as_f64) == Some(task_id));
    if let Some(index) = index {
        let mut statuses = statuses;
        statuses.remove(index);
        if statuses.is_empty() {
            delete_value(live, &[seg("compactions")])?;
        } else {
            set_value(live, &[seg("compactions")], Value::Array(statuses))?;
        }
    }
    Ok(())
}

pub fn fail_compaction_status(live: &LiveDraft, task_id: TaskId, error: &str) -> Result<(), ThrownValue> {
    if let Some(status) = compaction_status(live, task_id)? {
        let failure = json!({
            "taskId": status.get("taskId").cloned().unwrap_or(Value::Null),
            "reason": status.get("reason").cloned().unwrap_or(Value::Null),
            "error": error,
        });
        set_value(live, &[seg("compactionFailure")], failure)?;
    }
    remove_compaction_status(live, task_id)
}

pub fn tool_slot(live: &LiveDraft, task_id: TaskId) -> Result<Option<Value>, ThrownValue> {
    if let Some(Value::Array(slots)) = read_value(live, &[seg("tools")])? {
        if let Some(slot) = slots.into_iter().find(|slot| slot.get("taskId").and_then(Value::as_f64) == Some(task_id)) {
            return Ok(Some(slot));
        }
    }
    let Some(Value::Array(nested)) = read_value(live, &[seg("nestedTools")])? else {
        return Ok(None);
    };
    let mut low: i64 = 0;
    let mut high: i64 = nested.len() as i64 - 1;
    while low <= high {
        let middle = ((low + high) / 2) as usize;
        let candidate = &nested[middle];
        let candidate_id = candidate.get("taskId").and_then(Value::as_f64);
        if candidate_id == Some(task_id) {
            return Ok(Some(candidate.clone()));
        }
        match candidate_id {
            Some(id) if id < task_id => low = middle as i64 + 1,
            _ => high = middle as i64 - 1,
        }
    }
    Ok(None)
}

pub fn finish_slot(live: &LiveDraft, task_id: TaskId) -> Result<bool, ThrownValue> {
    for key in ["tools", "nestedTools"] {
        let Some(Value::Array(slots)) = read_value(live, &[seg(key)])? else {
            continue;
        };
        let mut slots = slots;
        if let Some(at) = slots
            .iter()
            .position(|candidate| candidate.get("taskId").and_then(Value::as_f64) == Some(task_id))
        {
            let mut slot = slots[at].clone();
            slot["status"] = json!("done");
            clear_progress(&mut slot);
            slots[at] = slot;
            set_value(live, &[seg(key)], Value::Array(slots))?;
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn clear_progress(slot: &mut Value) {
    if let Some(object) = slot.as_object_mut() {
        for key in ["output", "droppedBytes", "droppedLines", "details", "diagnostics"] {
            object.remove(key);
        }
    }
}

pub fn remove_nested_slots(live: &LiveDraft, task_id: TaskId) -> Result<(), ThrownValue> {
    let Some(Value::Array(nested)) = read_value(live, &[seg("nestedTools")])? else {
        return Ok(());
    };
    let mut removed: Vec<TaskId> = vec![task_id];
    for slot in &nested {
        let parent = slot.get("parentTaskId").and_then(Value::as_f64);
        if parent.map(|parent| removed.contains(&parent)).unwrap_or(false) {
            if let Some(id) = slot.get("taskId").and_then(Value::as_f64) {
                removed.push(id);
            }
        }
    }
    let mut nested = nested;
    for index in (0..nested.len()).rev() {
        let parent = nested[index].get("parentTaskId").and_then(Value::as_f64);
        if parent.map(|parent| removed.contains(&parent)).unwrap_or(false) {
            nested.remove(index);
        }
    }
    if nested.is_empty() {
        delete_value(live, &[seg("nestedTools")])?;
    } else {
        set_value(live, &[seg("nestedTools")], Value::Array(nested))?;
    }
    Ok(())
}

pub(crate) const TOOL_TASK_KIND: &str = "pi.tool";
pub(crate) const COMPACTION_TASK_KIND: &str = "pi.compaction";
pub(crate) const GENERATION_TASK_KIND: &str = "pi.generation";
/// `RUN_TASK_KINDS` (live.ts:146).
const RUN_TASK_KINDS: [&str; 1] = [GENERATION_TASK_KIND];

pub fn settle_scheduler_outcome(
    tx: &mut Transaction,
    record: &crate::types::TaskRecord,
    outcome: &crate::types::TaskOutcome,
) -> Result<(), ThrownValue> {
    if record.base.kind == TOOL_TASK_KIND {
        let live = tx.doc(&live_doc(), Some(record.base.conversation_id), None, None)?;
        if tool_slot(&live, record.base.id)?.is_some() {
            finish_slot(&live, record.base.id)?;
        }
        remove_nested_slots(&live, record.base.id)?;
        return Ok(());
    }
    if record.base.kind == COMPACTION_TASK_KIND {
        let error = match outcome {
            crate::types::TaskOutcome::Faulted { error } => error.message.clone(),
            crate::types::TaskOutcome::Orphaned { reason } => reason.clone(),
            _ => String::new(),
        };
        let live = tx.doc(&live_doc(), Some(record.base.conversation_id), None, None)?;
        return fail_compaction_status(&live, record.base.id, &error);
    }
    if !RUN_TASK_KINDS.contains(&record.base.kind.as_str()) {
        return Ok(());
    }
    let live = tx.doc(&live_doc(), Some(record.base.conversation_id), None, None)?;
    let run = read_value(&live, &[seg("run")])?;
    let matches = run
        .as_ref()
        .and_then(|run| run.get("taskId").and_then(Value::as_f64))
        == Some(record.base.id);
    if !matches {
        return Ok(());
    }
    crate::harness::generation::convert_partial(tx, &live, record.base.conversation_id)?;
    let settlement = match outcome {
        crate::types::TaskOutcome::Faulted { error } => SubmissionSettlement::Unanswered {
            reason: "faulted".to_string(),
            detail: Some(Value::String(error.message.clone())),
        },
        crate::types::TaskOutcome::Orphaned { reason } => SubmissionSettlement::Unanswered {
            reason: reason.clone(),
            detail: None,
        },
        _ => SubmissionSettlement::Unanswered { reason: String::new(), detail: None },
    };
    end_run(tx, &live, record.base.id, settlement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tracker_of(seed: Value) -> pi_chord::delta::Tracker {
        pi_chord::delta::track(seed).expect("track")
    }

    #[test]
    fn checkpoint_when_matrix() {
        let definition = LiveDocDefinition;
        let info = CheckpointInfo { deltas_since_base: 0.0 };
        let empty = serde_json::Map::new();
        assert!(definition.checkpoint_when(&empty, &[], info));
        let with_generation: serde_json::Map<String, Value> =
            serde_json::from_value(json!({"generation": {"attempt": 1}})).unwrap();
        assert!(!definition.checkpoint_when(&with_generation, &[], info));
        let running_tool: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "tools": [{"callId": "c", "name": "n", "status": "running", "taskId": 3.0}]
        })).unwrap();
        assert!(!definition.checkpoint_when(&running_tool, &[], info));
        let done_tool: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "tools": [{"callId": "c", "name": "n", "status": "done", "taskId": 3.0}]
        })).unwrap();
        assert!(definition.checkpoint_when(&done_tool, &[], info));
        let running_nested: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "nestedTools": [{"callId": "c/1", "name": "n", "status": "running", "taskId": 4.0,
                "parentCallId": "c", "parentTaskId": 3.0, "arguments": {}}]
        })).unwrap();
        assert!(!definition.checkpoint_when(&running_nested, &[], info));
    }

    #[test]
    fn tool_slot_binary_search_nested() {
        let tracker = tracker_of(json!({
            "tools": [{"callId": "c", "name": "n", "status": "running", "taskId": 5.0}],
            "nestedTools": [
                {"callId": "c/1", "name": "a", "status": "done", "taskId": 9.0, "parentCallId": "c", "parentTaskId": 5.0, "arguments": {}},
                {"callId": "c/2", "name": "b", "status": "running", "taskId": 12.0, "parentCallId": "c", "parentTaskId": 5.0, "arguments": {}}
            ]
        }));
        let change = tracker.begin_change();
        let live = Rc::new(change.draft().unwrap());
        let slot = tool_slot(&live, 12.0).unwrap().expect("nested found");
        assert_eq!(slot.get("callId").and_then(Value::as_str), Some("c/2"));
        assert!(tool_slot(&live, 99.0).unwrap().is_none());
        let model_slot = tool_slot(&live, 5.0).unwrap().expect("model found");
        assert_eq!(model_slot.get("status").and_then(Value::as_str), Some("running"));
    }

    #[test]
    fn remove_nested_slots_transitive_and_list_empty_missing() {
        let tracker = tracker_of(json!({
            "nestedTools": [
                {"callId": "c/1", "name": "a", "status": "done", "taskId": 9.0, "parentCallId": "c", "parentTaskId": 5.0, "arguments": {}},
                {"callId": "c/2", "name": "b", "status": "done", "taskId": 10.0, "parentCallId": "c", "parentTaskId": 9.0, "arguments": {}},
                {"callId": "c/3", "name": "c", "status": "done", "taskId": 11.0, "parentCallId": "c", "parentTaskId": 10.0, "arguments": {}},
                {"callId": "d/1", "name": "d", "status": "done", "taskId": 20.0, "parentCallId": "d", "parentTaskId": 7.0, "arguments": {}}
            ]
        }));
        let change = tracker.begin_change();
        let live = Rc::new(change.draft().unwrap());
        remove_nested_slots(&live, 5.0).unwrap();
        let prepared = change.prepare().unwrap();
        tracker.adopt(prepared).unwrap();
        let value = tracker.value();
        let nested = value.get("nestedTools").and_then(Value::as_array).unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].get("taskId").and_then(Value::as_f64), Some(20.0));
    }

    #[test]
    fn finish_slot_clears_progress_stores_entry() {
        let tracker = tracker_of(json!({
            "tools": [{"callId": "c", "name": "n", "status": "running", "taskId": 5.0,
                "output": "out", "droppedBytes": 10.0, "droppedLines": 2.0,
                "details": {"x": 1.0}, "diagnostics": [], "entry": 77.0}]
        }));
        let change = tracker.begin_change();
        let live = Rc::new(change.draft().unwrap());
        assert!(finish_slot(&live, 5.0).unwrap());
        let prepared = change.prepare().unwrap();
        tracker.adopt(prepared).unwrap();
        let slot = tracker.value().get("tools").and_then(Value::as_array).unwrap()[0].clone();
        assert_eq!(slot.get("status").and_then(Value::as_str), Some("done"));
        assert!(slot.get("output").is_none());
        assert!(slot.get("details").is_none());
        assert_eq!(slot.get("entry").and_then(Value::as_f64), Some(77.0));
    }

    #[test]
    fn fail_compaction_status_records_failure() {
        let tracker = tracker_of(json!({
            "compactions": [{"taskId": 31.0, "reason": "threshold", "blocking": false, "attempt": 2.0}]
        }));
        let change = tracker.begin_change();
        let live = Rc::new(change.draft().unwrap());
        fail_compaction_status(&live, 31.0, "model down").unwrap();
        let prepared = change.prepare().unwrap();
        tracker.adopt(prepared).unwrap();
        let value = tracker.value();
        assert!(value.get("compactions").is_none());
        let failure = value.get("compactionFailure").unwrap();
        assert_eq!(failure.get("taskId").and_then(Value::as_f64), Some(31.0));
        assert_eq!(failure.get("error").and_then(Value::as_str), Some("model down"));
    }
}
