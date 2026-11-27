use std::rc::Rc;

use pi_chord::delta::{Draft, Seg};
use serde_json::{json, Map, Value};

use crate::errors::{error_message, ThrownValue};
use crate::harness::generation::harness_error;
use crate::session::transaction::Transaction;
use crate::session::SessionContext;
use crate::types::{ConversationId, TaskId};

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: message.into() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "TypeError".to_string(), message: message.into() })
}

/// Memo nested calls (tool.ts:92).
const MADE_NESTED_CALLS: &str = "pi.tool.madeNestedCalls";

pub(crate) fn js_strict_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().unwrap_or(f64::NAN) == b.as_f64().unwrap_or(f64::NAN)
        }
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        _ => left == right,
    }
}

fn call_id_matches(content_id: Option<&Value>, call_id: Option<&Value>) -> bool {
    match (content_id, call_id) {
        (None, None) => true,
        (Some(a), Some(b)) => js_strict_equal(a, b),
        _ => false,
    }
}

fn read_call_model(
    handle: &crate::harness::scheduler::RuntimeHandle,
    input: &Map<String, Value>,
    context: &SessionContext,
) -> Result<(Option<Value>, Option<Value>), ThrownValue> {
    let assistant_raw = input.get("assistant").cloned();
    let assistant_id = assistant_raw.as_ref().and_then(Value::as_f64).unwrap_or(f64::NAN);
    let entry = handle.entry(Some(&json!({ "kind": "pi.assistant" })), assistant_id, context)?;
    let call_id = input.get("callId");
    let mut found: Option<(Option<Value>, Option<Value>)> = None;
    if let Some(entry) = &entry {
        let model = entry.get("model").and_then(Value::as_array);
        let message = model.and_then(|list| list.first());
        let role_ok = message.and_then(|message| message.get("role")).map(|role| role == "assistant") == Some(true);
        if role_ok {
            let content = message.and_then(|message| message.get("content")).and_then(Value::as_array);
            if let Some(content) = content {
                for item in content {
                    let is_call = item.get("type").map(|t| t == "toolCall") == Some(true)
                        && call_id_matches(item.get("id").as_deref(), call_id);
                    if is_call {
                        found = Some((item.get("id").cloned(), item.get("name").cloned()));
                        break;
                    }
                }
            }
        }
    }
    let Some(found) = found else {
        let assistant_display = assistant_raw
            .as_ref()
            .map(|value| pi_ai::jssemantics::js_value_to_string(value))
            .unwrap_or_else(|| "undefined".to_string());
        let call_display = call_id
            .map(|value| pi_ai::jssemantics::js_value_to_string(value))
            .unwrap_or_else(|| "undefined".to_string());
        return Err(plain_error(format!("Entry {assistant_display} has no tool call {call_display}")));
    };
    Ok(found)
}

fn resolve_tool(
    handle: &crate::harness::scheduler::RuntimeHandle,
    input: &Map<String, Value>,
    call_name: Option<&Value>,
    context: &SessionContext,
) -> Result<Option<Value>, ThrownValue> {
    let agent = handle.agent(context)?;
    let list_key = if input.get("kind").map(|kind| kind == "model") == Some(true) { "tools" } else { "callable" };
    let Some(list) = agent.get(list_key).and_then(Value::as_array) else { return Ok(None) };
    let Some(call_name) = call_name else { return Ok(None) };
    for tool in list {
        if tool.get("name").map(|name| js_strict_equal(name, call_name)) == Some(true) {
            return Ok(Some(tool.clone()));
        }
    }
    Ok(None)
}

fn prepare_pass() {}

fn validate(tool: &Value) -> Result<(), ThrownValue> {
    match tool.get("schema") {
        None | Some(Value::Null) => Err(type_error(
            "undefined is not an object (evaluating 'schema.properties')",
        )),
        Some(_) => Err(plain_error(
            "tool schema validation requires a runtime validator",
        )),
    }
}

struct NestedCallDocDefinition;

impl crate::documents::AnyDocDefinition for NestedCallDocDefinition {
    fn kind(&self) -> &str {
        "pi.tool.nested-call"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "task"
    }
    fn history(&self) -> Option<crate::types::DocumentHistory> {
        None
    }
    fn fork(&self) -> Option<crate::types::DocumentFork> {
        None
    }
    fn family(&self) -> bool {
        true
    }
    fn initial(&self, _seed: Option<&Value>) -> Result<crate::types::JsonObject, ThrownValue> {
        Ok(Map::new())
    }
    fn checkpoint_when(&self, _value: &crate::types::JsonObject, _ops: &[pi_chord::delta::Op], _info: crate::types::CheckpointInfo) -> bool {
        false
    }
    fn migrate(&self, _value: crate::types::JsonObject, _from_version: f64) -> Result<crate::types::JsonObject, ThrownValue> {
        Err(plain_error("Document pi.tool.nested-call has no migrate"))
    }
}

pub fn nested_call_doc() -> crate::documents::DocToken {
    crate::documents::DocToken { definition: Rc::new(NestedCallDocDefinition) }
}

fn nested_result_value(task_id: TaskId, result: &Value) -> Value {
    let mut nested = Map::new();
    nested.insert("taskId".to_string(), json!(task_id));
    if let Some(structured) = result.get("structuredOutput") {
        nested.insert("structuredOutput".to_string(), structured.clone());
    }
    nested.insert(
        "isError".to_string(),
        json!(result.get("isError").and_then(Value::as_bool).unwrap_or(false)),
    );
    if let Some(details) = result.get("details") {
        nested.insert("details".to_string(), details.clone());
    }
    let diagnostics = result.get("diagnostics").cloned().unwrap_or_else(|| json!([]));
    nested.insert("diagnostics".to_string(), diagnostics);
    if let Some(usage) = result.get("usage") {
        nested.insert("usage".to_string(), usage.clone());
    }
    Value::Object(nested)
}

fn append_tool_result_raw(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    call_id: Option<&Value>,
    call_name: Option<&Value>,
    result: &Value,
    timestamp: f64,
) -> Result<crate::types::EntryRecord, ThrownValue> {
    let diagnostics: Vec<Value> =
        result.get("diagnostics").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut content: Vec<Value> = result.get("output").and_then(Value::as_array).cloned().unwrap_or_default();
    if !diagnostics.is_empty() {
        content.push(json!({"type": "text", "text": crate::harness::generation::render_diagnostics(&diagnostics)}));
    }
    let details = result.get("details").cloned();
    let usage = result.get("usage").cloned();
    if let Some(usage) = &usage {
        let key = call_name
            .map(|name| pi_ai::jssemantics::js_value_to_string(name))
            .unwrap_or_else(|| "undefined".to_string());
        crate::harness::usage::record_usage(tx, conversation_id, "tools", &key, usage)?;
    }
    let mut message = Map::new();
    message.insert("role".to_string(), json!("toolResult"));
    if let Some(id) = call_id {
        message.insert("toolCallId".to_string(), id.clone());
    }
    if let Some(name) = call_name {
        message.insert("toolName".to_string(), name.clone());
    }
    message.insert("content".to_string(), Value::Array(content));
    if let Some(details) = details {
        if !details.is_null() {
            message.insert("details".to_string(), details);
        }
    }
    if let Some(usage) = usage {
        if !usage.is_null() {
            message.insert("usage".to_string(), usage);
        }
    }
    message.insert(
        "isError".to_string(),
        json!(result.get("isError").and_then(Value::as_bool).unwrap_or(false)),
    );
    message.insert("timestamp".to_string(), json!(timestamp));
    let message: pi_ai::types::Message = serde_json::from_value(Value::Object(message))
        .map_err(|_| plain_error("invalid tool result payload"))?;
    tx.append_entry(conversation_id, crate::types::EntryDraft {
        kind: "pi.tool-result".to_string(),
        model: Some(vec![message]),
        data: Some(json!({"diagnostics": diagnostics})),
        edits: None,
        head: None,
    })
}

fn set_slot_entry(live: &Rc<Draft>, task_id: TaskId, entry_id: f64) -> Result<(), ThrownValue> {
    let Some(Value::Array(slots)) = live
        .read_value(&[Seg::Key("tools".to_string())])
        .map_err(|failure| plain_error(failure.message()))?
    else {
        return Ok(());
    };
    let Some(at) = slots.iter().position(|slot| slot.get("taskId").and_then(Value::as_f64) == Some(task_id)) else {
        return Ok(());
    };
    let mut slots = slots;
    let mut slot = slots[at].clone();
    if let Some(object) = slot.as_object_mut() {
        object.insert("entry".to_string(), json!(entry_id));
    }
    slots[at] = slot;
    live.set(&[Seg::Key("tools".to_string())], Value::Array(slots))
        .map_err(|failure| plain_error(failure.message()))?;
    Ok(())
}

fn settle(
    handle: &crate::harness::scheduler::RuntimeHandle,
    input: &Map<String, Value>,
    call_id: Option<&Value>,
    call_name: Option<&Value>,
    result: &Value,
    context: &SessionContext,
) -> Result<(), ThrownValue> {
    if input.get("kind").and_then(Value::as_str) == Some("nested") {
        settle_nested(handle, input, call_id, call_name, result, context)
    } else {
        settle_model(handle, call_id, call_name, result, context)
    }
}

fn settle_nested(
    handle: &crate::harness::scheduler::RuntimeHandle,
    input: &Map<String, Value>,
    call_id: Option<&Value>,
    call_name: Option<&Value>,
    result: &Value,
    context: &SessionContext,
) -> Result<(), ThrownValue> {
    let conversation_id = handle.conversation_id();
    let task_id = handle.task_id();
    let nested_ids: Vec<TaskId> = handle
        .owned_tasks(context)?
        .iter()
        .filter(|record| {
            record.get("kind").and_then(Value::as_str) == Some("pi.tool")
                && record.get("input").and_then(|input| input.get("kind")).and_then(Value::as_str) == Some("nested")
        })
        .filter_map(|record| record.get("id").and_then(Value::as_f64))
        .collect();
    for id in &nested_ids {
        handle.abort_owned(*id, context)?;
    }
    let made_nested = handle.memo(MADE_NESTED_CALLS, None, None)? == Value::Bool(true);
    let parent_raw = input.get("parent").cloned();
    let key_raw = input.get("key").cloned();
    let parent_id = parent_raw.as_ref().and_then(Value::as_f64);
    let key_str = key_raw.as_ref().and_then(Value::as_str).map(str::to_string);
    let nested = nested_result_value(task_id, result);
    let call_id = call_id.cloned();
    let call_name = call_name.cloned();
    let result = result.clone();
    handle.commit(
        &mut move |tx: &mut Transaction, _current: &crate::types::TaskRecord| {
            let live = tx.doc(&crate::harness::live::live_doc(), Some(conversation_id), None, None)?;
            let slot = crate::harness::live::tool_slot(&live, task_id)?;
            let _ = slot;
            if let Some(usage) = nested.get("usage") {
                let key = call_name
                    .as_ref()
                    .map(|name| pi_ai::jssemantics::js_value_to_string(name))
                    .unwrap_or_else(|| "undefined".to_string());
                crate::harness::usage::record_usage(tx, conversation_id, "tools", &key, usage)?;
            }
            let state = tx.doc(
                &nested_call_doc(),
                parent_id,
                key_str.as_deref(),
                Some(&Value::Null),
            )?;
            let state_task_id = state
                .read_value(&[Seg::Key("taskId".to_string())])
                .map_err(|failure| plain_error(failure.message()))?;
            let matches = state_task_id.and_then(|id| id.as_f64()) == Some(task_id);
            if !matches {
                let call_display = call_id
                    .as_ref()
                    .map(|value| pi_ai::jssemantics::js_value_to_string(value))
                    .unwrap_or_else(|| "undefined".to_string());
                return Err(plain_error(format!("Nested call {call_display} is not in its caller's index")));
            }
            let _ = (&call_id, &call_name, &result, made_nested, &parent_raw, &key_raw);
            let settled = json!({ "kind": "nested" });
            Ok(Some(crate::types::TaskState::Terminal {
                outcome: crate::types::TaskOutcome::Completed { result: settled },
            }))
        },
        context,
    )
}

fn settle_model(
    handle: &crate::harness::scheduler::RuntimeHandle,
    call_id: Option<&Value>,
    call_name: Option<&Value>,
    result: &Value,
    context: &SessionContext,
) -> Result<(), ThrownValue> {
    let conversation_id = handle.conversation_id();
    let task_id = handle.task_id();
    let nested_ids: Vec<TaskId> = handle
        .owned_tasks(context)?
        .iter()
        .filter(|record| {
            record.get("kind").and_then(Value::as_str) == Some("pi.tool")
                && record.get("input").and_then(|input| input.get("kind")).and_then(Value::as_str) == Some("nested")
        })
        .filter_map(|record| record.get("id").and_then(Value::as_f64))
        .collect();
    for id in &nested_ids {
        handle.abort_owned(*id, context)?;
    }
    let made_nested = handle.memo(MADE_NESTED_CALLS, None, None)? == Value::Bool(true);
    let call_id = call_id.cloned();
    let call_name = call_name.cloned();
    let result = result.clone();
    handle.commit(
        &mut move |tx: &mut Transaction, _current: &crate::types::TaskRecord| {
            let live = tx.doc(&crate::harness::live::live_doc(), Some(conversation_id), None, None)?;
            let slot = crate::harness::live::tool_slot(&live, task_id)?;
            let now = handle_now(handle)?;
            let entry =
                append_tool_result_raw(tx, conversation_id, call_id.as_ref(), call_name.as_ref(), &result, now)?;
            // slot !== undefined && !("parentTaskId" in slot) → finishSlot +
            // slot.entry = entry.id.
            let is_model_slot = slot.as_ref().map(|slot| slot.get("parentTaskId").is_none()).unwrap_or(false);
            if slot.is_some() && is_model_slot {
                crate::harness::live::finish_slot(&live, task_id)?;
                set_slot_entry(&live, task_id, entry.id)?;
            }
            let _ = made_nested;
            let settled = json!({ "kind": "model", "entryId": entry.id });
            Ok(Some(crate::types::TaskState::Terminal {
                outcome: crate::types::TaskOutcome::Completed { result: settled },
            }))
        },
        context,
    )
}

fn handle_now(handle: &crate::harness::scheduler::RuntimeHandle) -> Result<f64, ThrownValue> {
    handle.now()
}

pub fn call_phase(
    handle: &crate::harness::scheduler::RuntimeHandle,
    input: &Map<String, Value>,
    context: &SessionContext,
) -> Result<(), ThrownValue> {
    let (call_id, call_name) = if input.get("kind").and_then(Value::as_str) == Some("nested") {
        let call = match input.get("call") {
            None => {
                return Err(type_error(
                    "undefined is not an object (evaluating 'input.call.name')",
                ))
            }
            Some(Value::Null) => {
                return Err(type_error(
                    "null is not an object (evaluating 'input.call.name')",
                ))
            }
            Some(call) => call,
        };
        (call.get("id").cloned(), call.get("name").cloned())
    } else {
        read_call_model(handle, input, context)?
    };
    let tool = resolve_tool(handle, input, call_name.as_ref(), context)?;
    let result = match tool {
        None => {
            let name = call_name
                .as_ref()
                .map(|name| pi_ai::jssemantics::js_value_to_string(name))
                .unwrap_or_else(|| "undefined".to_string());
            harness_error("tool_unavailable", &format!("Tool {name} is not available"))
        }
        Some(tool) => {
            prepare_pass();
            match validate(&tool) {
                Ok(()) => unreachable!("schema-less validate always returns Err"),
                Err(error) => harness_error("invalid_arguments", &error_message(&error)),
            }
        }
    };
    settle(handle, input, call_id.as_ref(), call_name.as_ref(), &result, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_strict_equal_number_numeric_int_vs_float() {
        assert!(js_strict_equal(&json!(5), &json!(5.0)));
        assert!(js_strict_equal(&json!(5), &json!(5)));
        assert!(!js_strict_equal(&json!(5), &json!(6)));
        assert!(js_strict_equal(&json!("x"), &json!("x")));
        assert!(!js_strict_equal(&json!("x"), &json!("y")));
        assert!(!js_strict_equal(&json!({}), &json!({})));
    }

    #[test]
    fn call_id_matches_absent_vs_null() {
        assert!(call_id_matches(None, None));
        assert!(!call_id_matches(Some(&Value::Null), None));
        assert!(!call_id_matches(None, Some(&Value::Null)));
        assert!(call_id_matches(Some(&Value::Null), Some(&Value::Null)));
        assert!(call_id_matches(Some(&json!("c1")), Some(&json!("c1"))));
        assert!(!call_id_matches(Some(&json!("c1")), Some(&json!("c2"))));
    }

    #[test]
    fn nested_result_value_omit_undefined() {
        let result = harness_error("invalid_arguments", "boom");
        let nested = nested_result_value(7.0, &result);
        assert_eq!(
            nested,
            json!({"taskId": 7.0, "isError": true, "diagnostics": [
                {"severity": "error", "code": "invalid_arguments", "message": "boom"}
            ]})
        );
        let nested = nested_result_value(8.0, &json!({}));
        assert_eq!(nested.get("isError"), Some(&json!(false)));
    }

    #[test]
    fn validate_schema_undefined_error_message() {
        let error = validate(&json!({"name": "mytool"})).expect_err("schema absent");
        assert_eq!(
            crate::errors::error_message(&error),
            "undefined is not an object (evaluating 'schema.properties')"
        );
        let error = validate(&json!({"name": "mytool", "schema": {"type": "object"}})).expect_err("boundary");
        assert_eq!(
            crate::errors::error_message(&error),
            "tool schema validation requires a runtime validator"
        );
    }

    #[test]
    fn fold_int_wire_semantics() {
        fn fold_json_parse_integers(value: &mut Value) {
            match value {
                Value::Number(number) => {
                    let folded = if let Some(int_value) = number.as_i64() {
                        let as_f64 = int_value as f64;
                        (as_f64 as i64 != int_value).then_some(as_f64)
                    } else if let Some(uint_value) = number.as_u64() {
                        let as_f64 = uint_value as f64;
                        (as_f64 as u64 != uint_value).then_some(as_f64)
                    } else {
                        None
                    };
                    if let Some(as_f64) = folded {
                        if let Some(float_number) = serde_json::Number::from_f64(as_f64) {
                            *number = float_number;
                        }
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        fold_json_parse_integers(item);
                    }
                }
                Value::Object(entries) => {
                    for entry in entries.values_mut() {
                        fold_json_parse_integers(entry);
                    }
                }
                _ => {}
            }
        }
        let mut input: Value = serde_json::from_str(
            r#"{"kind":"model","assistant":7,"callId":9007199254740993}"#,
        )
        .expect("parse");
        fold_json_parse_integers(&mut input);
        assert_eq!(input["callId"].as_f64(), Some(9_007_199_254_740_992.0));
        assert_eq!(
            pi_ai::jssemantics::js_value_to_string(&input["callId"]),
            "9007199254740992"
        );
        let mut input: Value =
            serde_json::from_str(r#"{"callId":9007199254740994}"#).expect("parse");
        fold_json_parse_integers(&mut input);
        assert_eq!(input["callId"].as_i64(), Some(9_007_199_254_740_994));
        assert!(serde_json::from_str::<Value>(r#"{"callId":1e999}"#).is_err());
        assert!(serde_json::from_str::<Value>(r#"{"callId":9007199254740993}"#).is_ok());
    }
}
