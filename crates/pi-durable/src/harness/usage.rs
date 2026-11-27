use std::rc::Rc;

use pi_ai::jssemantics::{utf16_to_string, utf16_units};
use pi_ai::openai_completions::{js_add, JsNum};
use pi_chord::delta::{Draft, Seg};
use pi_chord::json::{copy_json, CopyJsonOptions};
use serde_json::{Map, Value};

use crate::documents::{AnyDocDefinition, DocToken};
use crate::errors::{JsError, ThrownValue};
use crate::session::transaction::Transaction;
use crate::types::{CheckpointInfo, Id};

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: failure.message() })
}

fn type_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message: message.into() })
}

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message: message.into() })
}

fn seg(key: &str) -> Seg {
    Seg::Key(key.to_string())
}

pub struct UsageDocDefinition;

impl AnyDocDefinition for UsageDocDefinition {
    fn kind(&self) -> &str {
        "pi.usage"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "conversation"
    }
    fn history(&self) -> Option<crate::types::DocumentHistory> {
        Some(crate::types::DocumentHistory::Latest)
    }
    fn fork(&self) -> Option<crate::types::DocumentFork> {
        Some(crate::types::DocumentFork::Initial)
    }
    fn initial(&self, _seed: Option<&Value>) -> Result<Map<String, Value>, ThrownValue> {
        let models = Map::new();
        let tools = Map::new();
        let mut state = Map::new();
        state.insert("models".to_string(), Value::Object(models));
        state.insert("tools".to_string(), Value::Object(tools));
        Ok(state)
    }
    fn migrate(&self, _value: Map<String, Value>, _from_version: f64) -> Result<Map<String, Value>, ThrownValue> {
        Err(plain_error("Document pi.usage has no migrate"))
    }
    fn checkpoint_when(&self, _value: &Map<String, Value>, _ops: &[pi_chord::delta::Op], _info: CheckpointInfo) -> bool {
        true
    }
}

pub fn usage_doc() -> DocToken {
    DocToken { definition: Rc::new(UsageDocDefinition) }
}

const TOP_FIELDS: [&str; 5] = ["input", "output", "cacheRead", "cacheWrite", "totalTokens"];
const COST_FIELDS: [&str; 5] = ["input", "output", "cacheRead", "cacheWrite", "total"];

fn js_plus(current: Option<&Value>, delta: Option<&Value>) -> Value {
    let string_primitive = |value: Option<&Value>| {
        matches!(
            value,
            Some(Value::String(_)) | Some(Value::Array(_)) | Some(Value::Object(_))
        )
    };
    let to_num = |value: Option<&Value>| -> JsNum {
        match value {
            None => JsNum::Num(f64::NAN),
            // ToNumber(null) = 0.
            Some(Value::Null) => JsNum::Num(0.0),
            Some(other) => JsNum::from_value(other),
        }
    };
    let to_str = |value: Option<&Value>| -> String {
        match value {
            // ToString(undefined) = "undefined"; ToString(null) = "null".
            None => "undefined".to_string(),
            Some(Value::Null) => "null".to_string(),
            Some(other) => JsNum::from_value(other).to_display_string(),
        }
    };
    if string_primitive(current) || string_primitive(delta) {
        return Value::String(format!("{}{}", to_str(current), to_str(delta)));
    }
    JsNum::to_value(&js_add(&to_num(current), &to_num(delta)))
}

fn js_object_entries(value: Option<&Value>) -> Result<Vec<(String, Value)>, ThrownValue> {
    let Some(value) = value else {
        return Err(type_error(
            "Object.entries requires that input parameter not be null or undefined",
        ));
    };
    let entries = match value {
        Value::Null => {
            return Err(type_error(
                "Object.entries requires that input parameter not be null or undefined",
            ))
        }
        Value::String(text) => utf16_units(text)
            .into_iter()
            .enumerate()
            .map(|(index, unit)| {
                (
                    index.to_string(),
                    Value::String(utf16_to_string(&[unit])),
                )
            })
            .collect::<Vec<(String, Value)>>(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Value::Number(_) | Value::Bool(_) => Vec::new(),
        Value::Object(map) => map.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
    };
    Ok(entries)
}

pub fn add_usage(total: &mut Value, usage: &Value) -> Result<(), ThrownValue> {
    for field in TOP_FIELDS {
        let delta = read_prop(usage, field, "usage")?;
        let current = read_prop(total, field, "total")?;
        let sum = js_plus(current, delta);
        set_plain(total, field, sum)?;
    }
    for field in ["cacheWrite1h", "reasoning"] {
        let Some(delta) = usage.get(field) else { continue };
        let zero = Value::from(0);
        let current = match read_prop(total, field, "total")? {
            None | Some(Value::Null) => &zero,
            Some(value) => value,
        };
        let sum = js_plus(Some(current), Some(delta));
        set_plain(total, field, sum)?;
    }
    for field in COST_FIELDS {
        let cost_value = read_prop(total, "cost", "total")?;
        let usage_cost = read_prop(usage, "cost", "usage")?;
        let usage_delta = match usage_cost {
            None | Some(Value::Null) => {
                return Err(type_error(&format!(
                    "{} is not an object (evaluating 'usage.cost.{field}')",
                    usage_cost.map_or("undefined", |_| "null")
                )))
            }
            Some(cost) => cost.get(field),
        };
        let current = match cost_value {
            None | Some(Value::Null) => {
                return Err(type_error(&format!(
                    "{} is not an object (evaluating 'total.cost.{field}')",
                    cost_value.map_or("undefined", |_| "null")
                )))
            }
            Some(cost) => cost.get(field),
        };
        let sum = js_plus(current, usage_delta);
        set_cost_plain(total, field, sum)?;
    }
    Ok(())
}

fn read_prop<'a>(owner: &'a Value, field: &str, owner_expr: &str) -> Result<Option<&'a Value>, ThrownValue> {
    match owner {
        Value::Null => Err(type_error(&format!(
            "null is not an object (evaluating '{owner_expr}.{field}')"
        ))),
        Value::Object(map) => Ok(map.get(field)),
        _ => Ok(None),
    }
}

fn set_plain(total: &mut Value, field: &str, value: Value) -> Result<(), ThrownValue> {
    let Some(map) = total.as_object_mut() else {
        return Err(type_error("Attempted to assign to readonly property."));
    };
    map.insert(field.to_string(), value);
    Ok(())
}

fn set_cost_plain(total: &mut Value, field: &str, value: Value) -> Result<(), ThrownValue> {
    let Some(cost) = total.get_mut("cost") else {
        return Err(type_error("Attempted to assign to readonly property."));
    };
    let Some(cost_map) = cost.as_object_mut() else {
        return Err(type_error("Attempted to assign to readonly property."));
    };
    cost_map.insert(field.to_string(), value);
    Ok(())
}

pub fn record_usage(
    tx: &mut Transaction,
    conversation_id: Id,
    bucket: &str,
    key: &str,
    usage: &Value,
) -> Result<(), ThrownValue> {
    let doc = tx.doc(&usage_doc(), Some(conversation_id), None, None)?;
    // Own keys only: a tool may be called `toString` (usage.ts:33).
    let totals_path = [seg(bucket)];
    let totals = doc.read_value(&totals_path).map_err(thrown)?;
    let exists = match totals {
        Some(Value::Object(map)) => map.contains_key(key),
        Some(Value::Null) | None => {
            return Err(type_error("undefined is not an object (evaluating 'Object.hasOwn(totals, key)')"));
        }
        Some(_) => false,
    };
    let key_path = [seg(bucket), seg(key)];
    if !exists {
        // Providers may leave optional counters `undefined`; drafts take
        // strict JSON (usage.ts:35-37).
        let copied = copy_json(usage, Some(CopyJsonOptions { omit_undefined_properties: true }));
        doc.set(&key_path, copied).map_err(thrown)?;
    } else {
        add_usage_draft(&doc, &key_path, usage)?;
    }
    Ok(())
}

fn add_usage_draft(draft: &Draft, base: &[Seg], usage: &Value) -> Result<(), ThrownValue> {
    for field in TOP_FIELDS {
        let mut path = base.to_vec();
        path.push(seg(field));
        let current = draft.read_value(&path).map_err(thrown)?;
        let sum = js_plus(current.as_ref(), usage.get(field));
        draft.set(&path, sum).map_err(thrown)?;
    }
    for field in ["cacheWrite1h", "reasoning"] {
        let Some(delta) = usage.get(field) else { continue };
        let mut path = base.to_vec();
        path.push(seg(field));
        let current = draft.read_value(&path).map_err(thrown)?;
        let zero = Value::from(0);
        let effective = match current.as_ref() {
            None | Some(Value::Null) => &zero,
            Some(value) => value,
        };
        draft.set(&path, js_plus(Some(effective), Some(delta))).map_err(thrown)?;
    }
    for field in COST_FIELDS {
        let mut path = base.to_vec();
        path.push(seg("cost"));
        path.push(seg(field));
        let current = draft.read_value(&path).map_err(thrown)?;
        let delta = usage.get("cost").and_then(|cost| cost.get(field));
        draft.set(&path, js_plus(current.as_ref(), delta)).map_err(thrown)?;
    }
    Ok(())
}

pub fn add_usage_state(sum: &mut Value, state: &Value) -> Result<(), ThrownValue> {
    for bucket in ["models", "tools"] {
        let entries = js_object_entries(state.get(bucket))?;
        for (key, usage) in entries {
            let Some(sum_map) = sum.as_object_mut() else {
                return Err(type_error("undefined is not an object (evaluating 'Object.hasOwn(sum[bucket], key)')"));
            };
            let bucket_map = sum_map
                .get_mut(bucket)
                .and_then(Value::as_object_mut)
                .ok_or_else(|| type_error("undefined is not an object (evaluating 'Object.hasOwn(sum[bucket], key)')"))?;
            if bucket_map.contains_key(&key) {
                let mut total = bucket_map.get(&key).cloned().unwrap_or(Value::Null);
                add_usage(&mut total, &usage)?;
                bucket_map.insert(key, total);
            } else {
                bucket_map.insert(key, usage);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_message;
    use serde_json::json;

    fn usage(input: f64, extra: Value) -> Value {
        let mut value = json!({
            "input": input,
            "output": input * 2.0,
            "cacheRead": 0.0,
            "cacheWrite": 0.0,
            "totalTokens": input * 3.0,
            "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0},
        });
        if let Some(map) = value.as_object_mut() {
            if let Some(extra_map) = extra.as_object() {
                for (key, value) in extra_map {
                    map.insert(key.clone(), value.clone());
                }
            }
        }
        value
    }

    #[test]
    fn checkpoint_when_always_true() {
        let info = CheckpointInfo { deltas_since_base: 0.0 };
        let empty = Map::new();
        assert!(UsageDocDefinition.checkpoint_when(&empty, &[], info));
    }

    #[test]
    fn initial_two_bucket_empty() {
        let initial = UsageDocDefinition.initial(None).unwrap();
        assert_eq!(initial.get("models"), Some(&json!({})));
        assert_eq!(initial.get("tools"), Some(&json!({})));
    }

    #[test]
    fn add_usage_field_requires_and_optional() {
        let mut total = usage(1.0, json!({"totalFromProvider": true}));
        add_usage(&mut total, &usage(2.0, json!({"cacheWrite1h": 5.0, "reasoning": 3.0}))).unwrap();
        assert_eq!(total.get("input"), Some(&json!(3.0)));
        assert_eq!(total.get("output"), Some(&json!(6.0)));
        assert_eq!(total.get("totalTokens"), Some(&json!(9.0)));
        assert_eq!(total.get("cacheWrite1h"), Some(&json!(5.0)));
        assert_eq!(total.get("reasoning"), Some(&json!(3.0)));
        assert_eq!(total.get("totalFromProvider"), Some(&json!(true)));
        assert_eq!(total.get("cost").and_then(|cost| cost.get("total")), Some(&json!(0.0)));
    }

    #[test]
    fn add_usage_optional_null_explicit_counted_zero() {
        let mut total = usage(1.0, json!({"cacheWrite1h": 7.0}));
        add_usage(&mut total, &usage(1.0, json!({"cacheWrite1h": Value::Null}))).unwrap();
        assert_eq!(total.get("cacheWrite1h"), Some(&json!(7.0)));
        // Total null → ?? 0 → 0 + delta.
        let mut total2 = usage(1.0, json!({"cacheWrite1h": Value::Null}));
        add_usage(&mut total2, &usage(1.0, json!({"cacheWrite1h": 4.0}))).unwrap();
        assert_eq!(total2.get("cacheWrite1h"), Some(&json!(4.0)));
    }

    #[test]
    fn add_usage_state_merge_two_bucket_and_accumulation() {
        let mut sum = json!({"models": {}, "tools": {}});
        let state = json!({
            "models": {"a/model": usage(1.0, json!({}))},
            "tools": {"bash": usage(2.0, json!({}))},
        });
        add_usage_state(&mut sum, &state).unwrap();
        add_usage_state(&mut sum, &state).unwrap();
        assert_eq!(sum["models"]["a/model"]["input"], json!(2.0));
        assert_eq!(sum["tools"]["bash"]["input"], json!(4.0));
    }

    #[test]
    fn add_usage_state_proto_and_tostring_data_plain() {
        let mut sum = json!({"models": {}, "tools": {}});
        let state = json!({
            "models": {"__proto__": usage(1.0, json!({})), "toString": usage(2.0, json!({}))},
            "tools": {},
        });
        add_usage_state(&mut sum, &state).unwrap();
        assert_eq!(sum["models"]["__proto__"]["input"], json!(1.0));
        assert_eq!(sum["models"]["toString"]["input"], json!(2.0));
    }

    #[test]
    fn record_usage_via_tx_and_has_own_key() {
        let storage = Box::new(crate::storage::memory::MemoryStorage::new());
        let session = crate::session::SessionImpl::create(
            storage,
            crate::session::SessionOptions {
                now: Some(Rc::new(|| 1000.0)),
                document_retention_ms: None,
                set_timer: Some(crate::session::HostTimer::Native),
                persist_within_ms: None,
            },
        );
        let context = crate::session::SessionContext::background();
        let conversation = session
            .commit(
                |tx: &mut Transaction| Ok(json!(tx.create_root_conversation().map_err(|error| plain_error(error_message(&error)))?.id)),
                &context,
                None,
            )
            .unwrap();
        let conversation_id = conversation.as_f64().unwrap();
        session
            .commit(
                |tx: &mut Transaction| {
                    record_usage(tx, conversation_id, "models", "toString", &usage(1.0, json!({})))?;
                    record_usage(tx, conversation_id, "models", "toString", &usage(2.0, json!({})))?;
                    Ok(json!(null))
                },
                &context,
                None,
            )
            .unwrap();
        let state = session
            .snapshot(&usage_doc(), Some(conversation_id), None, &context)
            .unwrap()
            .unwrap();
        assert_eq!(state["models"]["toString"]["input"], json!(3.0));
    }

    #[test]
    fn record_usage_bucket_unknown_type_error() {
        let storage = Box::new(crate::storage::memory::MemoryStorage::new());
        let session = crate::session::SessionImpl::create(
            storage,
            crate::session::SessionOptions {
                now: Some(Rc::new(|| 1000.0)),
                document_retention_ms: None,
                set_timer: Some(crate::session::HostTimer::Native),
                persist_within_ms: None,
            },
        );
        let context = crate::session::SessionContext::background();
        let conversation = session
            .commit(
                |tx: &mut Transaction| Ok(json!(tx.create_root_conversation().map_err(|error| plain_error(error_message(&error)))?.id)),
                &context,
                None,
            )
            .unwrap();
        let conversation_id = conversation.as_f64().unwrap();
        let error = session
            .commit(
                |tx: &mut Transaction| {
                    record_usage(tx, conversation_id, "nope", "k", &usage(1.0, json!({})))?;
                    Ok(json!(null))
                },
                &context,
                None,
            )
            .unwrap_err();
        assert_eq!(
            error_message(&error),
            "undefined is not an object (evaluating 'Object.hasOwn(totals, key)')"
        );
    }
}
