use std::rc::Rc;

use pi_chord::delta::Seg;
use serde_json::{json, Map, Value};

use crate::documents::{AnyDocDefinition, DocToken};
use crate::errors::ThrownValue;
use crate::harness::registry::{Extension, RegistrySection, RegistrySnapshot, RegistryTool, ToolWrap, WrapEntry};
use crate::session::transaction::Transaction;
use crate::types::{CheckpointInfo, ConversationId, DocumentFork, DocumentHistory};

pub type ResolveReport<'a> = &'a dyn Fn(&ThrownValue, Option<&str>);

fn plain_error(message: impl Into<String>) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: message.into() })
}

fn thrown(failure: pi_chord::errors::ChordFailure) -> ThrownValue {
    ThrownValue::Error(crate::errors::JsError { name: "Error".to_string(), message: failure.message() })
}

pub struct AgentDocDefinition;

impl AnyDocDefinition for AgentDocDefinition {
    fn kind(&self) -> &str {
        "pi.agent"
    }
    fn version(&self) -> f64 {
        1.0
    }
    fn scope(&self) -> &str {
        "conversation"
    }
    fn history(&self) -> Option<DocumentHistory> {
        Some(DocumentHistory::Rewindable)
    }
    fn fork(&self) -> Option<DocumentFork> {
        Some(DocumentFork::AsOf)
    }
    /// `initial: () => ({})` (agent.ts:48).
    fn initial(&self, _seed: Option<&Value>) -> Result<Map<String, Value>, ThrownValue> {
        Ok(Map::new())
    }
    fn migrate(&self, _value: Map<String, Value>, _from_version: f64) -> Result<Map<String, Value>, ThrownValue> {
        Err(plain_error("Document pi.agent has no migrate"))
    }
    /// `checkpointWhen: () => true` (agent.ts:51).
    fn checkpoint_when(&self, _value: &Map<String, Value>, _ops: &[pi_chord::delta::Op], _info: CheckpointInfo) -> bool {
        true
    }
}

pub fn agent_doc() -> DocToken {
    DocToken { definition: Rc::new(AgentDocDefinition) }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionExtensionInfo {
    pub name: String,
    pub section_keys: Vec<String>,
    pub wrapped_section_keys: Vec<String>,
}

pub fn section_extension(extensions: &[SectionExtensionInfo], key: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for extension in extensions {
        let provides = extension.section_keys.iter().any(|candidate| candidate == key);
        let wraps = extension.wrapped_section_keys.iter().any(|candidate| candidate == key);
        if provides || wraps {
            found = Some(extension.name.clone());
        }
    }
    found
}

pub fn add_tools(
    tx: &mut Transaction,
    conversation_id: ConversationId,
    added: &[String],
) -> Result<(), ThrownValue> {
    let state = tx.doc(&agent_doc(), Some(conversation_id), None, None)?;
    let tools = state.read_value(&[Seg::Key("tools".to_string())]).map_err(thrown)?;
    match tools {
        Some(Value::Array(names)) => {
            let missing: Vec<Value> = added
                .iter()
                .filter(|name| !names.contains(&json!(name)))
                .map(|name| json!(name))
                .collect();
            if !missing.is_empty() {
                state
                    .array_push(&[Seg::Key("tools".to_string())], missing)
                    .map_err(thrown)?;
            }
        }
        Some(value) if value.get("remove").and_then(Value::as_array).map_or(false, |remove| {
            remove.iter().any(|name| added.contains(&name.as_str().map(str::to_string).unwrap_or_default()))
        }) => {
            let kept: Vec<Value> = value
                .get("remove")
                .and_then(Value::as_array)
                .map(|remove| {
                    remove
                        .iter()
                        .filter(|name| !added.contains(&name.as_str().map(str::to_string).unwrap_or_default()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            state
                .set(&[Seg::Key("tools".to_string())], json!({ "remove": kept }))
                .map_err(thrown)?;
        }
        _ => {}
    }
    let model_tools = state.read_value(&[Seg::Key("modelTools".to_string())]).map_err(thrown)?;
    match model_tools {
        Some(Value::Array(names)) => {
            let missing: Vec<Value> = added
                .iter()
                .filter(|name| !names.contains(&json!(name)))
                .map(|name| json!(name))
                .collect();
            if !missing.is_empty() {
                state
                    .array_push(&[Seg::Key("modelTools".to_string())], missing)
                    .map_err(thrown)?;
            }
            return Ok(());
        }
        _ => {}
    }
    let (remove, add): (Vec<Value>, Vec<Value>) = match &model_tools {
        Some(Value::Object(map)) => {
            let remove = map
                .get("remove")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|name| !added.contains(&name.as_str().map(str::to_string).unwrap_or_default()))
                .collect();
            let mut add = map.get("add").and_then(Value::as_array).cloned().unwrap_or_default();
            for name in added {
                if !add.contains(&json!(name)) {
                    add.push(json!(name));
                }
            }
            (remove, add)
        }
        _ => {
            let mut add: Vec<Value> = Vec::new();
            for name in added {
                if !add.contains(&json!(name)) {
                    add.push(json!(name));
                }
            }
            (Vec::new(), add)
        }
    };
    let mut next = Map::new();
    if !remove.is_empty() {
        next.insert("remove".to_string(), Value::Array(remove));
    }
    next.insert("add".to_string(), Value::Array(add));
    state.set(&[Seg::Key("modelTools".to_string())], Value::Object(next)).map_err(thrown)
}

pub fn default_retry_policy() -> Value {
    json!({
        "enabled": true,
        "maxRetries": 3,
        "baseDelayMs": 2000,
        "maxAgentDelayMs": 60000,
    })
}

/// `DEFAULT_COMPACTION_POLICY` (agent.ts:25-31).
pub fn default_compaction_policy() -> Value {
    json!({
        "enabled": true,
        "reserveTokens": 16384,
        "keepRecentTokens": 20000,
        "backgroundTokens": 32768,
    })
}

/// `DEFAULT_PROGRESS_POLICY` (agent.ts:33-37).
pub fn default_progress_policy() -> Value {
    json!({
        "partialIntervalMs": 100,
        "outputIntervalMs": 100,
        "persistWithinMs": 1000,
    })
}

const DEFAULT_CONTEXT_RETENTION_MS: f64 = 600_000.0;

pub const DEFAULT_RESTART_LIMIT: f64 = 5.0;

pub const INSTRUCTIONS_KEY: &str = "instructions";

fn restart_limit(limit: Option<&Value>) -> f64 {
    match limit {
        Some(value @ Value::Number(_)) if value.as_f64().is_some_and(|n| n >= 1.0) => {
            value.as_f64().expect("checked Number above").floor()
        }
        _ => DEFAULT_RESTART_LIMIT,
    }
}

fn js_ms_at_least_zero(value: Option<&Value>) -> Option<&Value> {
    match value {
        Some(value @ Value::Number(_)) if value.as_f64().is_some_and(|n| n >= 0.0) => Some(value),
        _ => None,
    }
}

fn js_nullish_or(value: Option<&Value>, default: Value) -> Value {
    match value {
        None | Some(Value::Null) => default,
        Some(value) => value.clone(),
    }
}

pub fn resolve_settings(settings: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(extensions) = settings.and_then(|s| s.get("extensions")) {
        out.insert("extensions".to_string(), extensions.clone());
    }
    out.insert(
        "stream".to_string(),
        Value::Object(super::harness::js_spread_object(settings.and_then(|s| s.get("stream")))),
    );
    out.insert(
        "retry".to_string(),
        Value::Object(spread_over_defaults(&default_retry_policy(), settings.and_then(|s| s.get("retry")))),
    );
    out.insert(
        "compaction".to_string(),
        Value::Object(spread_over_defaults(
            &default_compaction_policy(),
            settings.and_then(|s| s.get("compaction")),
        )),
    );
    // Field by field, so an explicitly undefined interval keeps its default.
    let progress = settings.and_then(|s| s.get("progress"));
    let mut progress_out = Map::new();
    progress_out.insert(
        "partialIntervalMs".to_string(),
        js_nullish_or(progress.and_then(|p| p.get("partialIntervalMs")), json!(100)),
    );
    progress_out.insert(
        "outputIntervalMs".to_string(),
        js_nullish_or(progress.and_then(|p| p.get("outputIntervalMs")), json!(100)),
    );
    progress_out.insert(
        "persistWithinMs".to_string(),
        js_ms_at_least_zero(progress.and_then(|p| p.get("persistWithinMs"))).cloned().unwrap_or(json!(1000)),
    );
    out.insert("progress".to_string(), Value::Object(progress_out));
    out.insert(
        "toolExecution".to_string(),
        js_nullish_or(settings.and_then(|s| s.get("toolExecution")), json!("parallel")),
    );
    out.insert(
        "steeringMode".to_string(),
        js_nullish_or(settings.and_then(|s| s.get("steeringMode")), json!("one-at-a-time")),
    );
    out.insert(
        "followUpMode".to_string(),
        js_nullish_or(settings.and_then(|s| s.get("followUpMode")), json!("one-at-a-time")),
    );
    out.insert(
        "contextRetentionMs".to_string(),
        js_nullish_or(settings.and_then(|s| s.get("contextRetentionMs")), json!(DEFAULT_CONTEXT_RETENTION_MS)),
    );
    out.insert(
        "documentRetentionMs".to_string(),
        js_ms_at_least_zero(settings.and_then(|s| s.get("documentRetentionMs")))
            .cloned()
            .unwrap_or_else(|| json!(crate::session::default_document_retention())),
    );
    out.insert(
        "afterFailedRun".to_string(),
        js_nullish_or(settings.and_then(|s| s.get("afterFailedRun")), json!("keep")),
    );
    out.insert(
        "restartLimit".to_string(),
        json!(restart_limit(settings.and_then(|s| s.get("restartLimit")))),
    );
    Value::Object(out)
}

fn spread_over_defaults(defaults: &Value, value: Option<&Value>) -> Map<String, Value> {
    let mut out = super::harness::js_spread_object(Some(defaults));
    for (key, value) in super::harness::js_spread_object(value) {
        out.insert(key, value);
    }
    out
}

fn js_for_of_wire(value: &Value, loop_var: &str) -> Result<Vec<Value>, ThrownValue> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(text) => Ok(text.chars().map(|c| json!(c.to_string())).collect()),
        Value::Object(_) => Err(plain_error("{} is not iterable")),
        Value::Bool(b) => Err(plain_error(format!("{} is not iterable", if *b { "true" } else { "false" }))),
        Value::Number(_) => Err(plain_error("number is not iterable")),
        Value::Null => Err(plain_error(format!("null is not an object (evaluating '{} of null')", loop_var))),
    }
}

fn js_spread_into_vec(value: &Value) -> Result<Vec<Value>, ThrownValue> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(text) => Ok(text.chars().map(|c| json!(c.to_string())).collect()),
        Value::Null => Err(plain_error("Spread syntax requires ...iterable not be null or undefined")),
        Value::Object(_) | Value::Number(_) | Value::Bool(_) => {
            Err(plain_error("Spread syntax requires ...iterable[Symbol.iterator] to be a function"))
        }
    }
}

fn js_set_from_wire(value: Option<&Value>) -> Result<Vec<Value>, ThrownValue> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut seen: Vec<Value> = Vec::new();
            for item in items {
                if !seen.iter().any(|existing| existing == item) {
                    seen.push(item.clone());
                }
            }
            Ok(seen)
        }
        Some(Value::String(text)) => Ok(text.chars().map(|c| json!(c.to_string())).collect()),
        Some(Value::Number(_)) | Some(Value::Bool(_)) | Some(Value::Object(_)) => {
            Err(plain_error("Type error"))
        }
    }
}

fn js_message_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => (if *b { "!0" } else { "!1" }).to_string(),
        Value::Number(number) => pi_ai::jssemantics::js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => json!(text).to_string(),
        Value::Array(_) | Value::Object(_) => format!("{}", json!(value)),
    }
}

fn js_has_property(value: &Value, key: &str, expr: &str) -> Result<bool, ThrownValue> {
    match value {
        Value::Object(map) => Ok(map.contains_key(key)),
        Value::Array(_) => Ok(key == "length"
            || key
                .parse::<usize>()
                .ok()
                .filter(|index| pi_ai::jssemantics::js_number_to_string(*index as f64) == key)
                .map(|index| index < value.as_array().map(Vec::len).unwrap_or(0))
                .unwrap_or(false)),
        _ => Err(plain_error(format!(
            "{} is not an Object. (evaluating '\"{}\" in {}')",
            expr, key, expr
        ))),
    }
}

fn map_set_by_name<V>(items: &mut Vec<(String, V)>, key: &str, value: V) {
    if let Some(slot) = items.iter_mut().find(|(existing, _)| existing == key) {
        slot.1 = value;
    } else {
        items.push((key.to_string(), value));
    }
}

fn js_some_wire(
    receiver: &Value,
    self_source: &str,
    pred_source: &str,
    pred: impl Fn(&Value) -> Result<bool, ThrownValue>,
) -> Result<bool, ThrownValue> {
    match receiver {
        Value::Array(items) => {
            for item in items {
                if pred(item)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Null => Ok(false),
        _ => Err(plain_error(format!(
            "{}?.some is not a function. (In '{}?.some({})', '{}?.some' is undefined)",
            self_source, self_source, pred_source, self_source
        ))),
    }
}

pub fn agent_hooks(agent: &Value, task_name: &Value) -> Result<Vec<Value>, ThrownValue> {
    if agent.is_null() {
        return Err(plain_error("null is not an object (evaluating 'agent.extensions')"));
    }
    let extensions = match agent.get("extensions") {
        None => {
            return Err(plain_error(
                "undefined is not an object (evaluating 'agent.extensions')",
            ))
        }
        Some(Value::Null) => {
            return Err(plain_error("null is not an object (evaluating 'agent.extensions')"))
        }
        Some(value) => js_for_of_wire(value, "extension")?,
    };
    let mut handlers: Vec<Value> = Vec::new();
    for extension in &extensions {
        let hooks = match extension.get("hooks") {
            None | Some(Value::Null) => Vec::new(),
            Some(hooks) => js_for_of_wire(hooks, "hook")?,
        };
        for hook in &hooks {
            if hook.get("task").map(|task| task == task_name).unwrap_or(false) {
                let mut item = Map::new();
                if let Some(name) = extension.get("name") {
                    item.insert("extension".to_string(), name.clone());
                }
                if let Some(handlers_of) = hook.get("handlers") {
                    item.insert("handlers".to_string(), handlers_of.clone());
                }
                handlers.push(Value::Object(item));
            }
        }
    }
    Ok(handlers)
}

pub fn tool_extension(agent: &Value, name: &Value) -> Result<Option<Value>, ThrownValue> {
    if agent.is_null() {
        return Err(plain_error("null is not an object (evaluating 'agent.extensions')"));
    }
    let extensions = match agent.get("extensions") {
        None => {
            return Err(plain_error(
                "undefined is not an object (evaluating 'agent.extensions')",
            ))
        }
        Some(Value::Null) => {
            return Err(plain_error("null is not an object (evaluating 'agent.extensions')"))
        }
        Some(value) => js_for_of_wire(value, "extension")?,
    };
    let mut found: Option<Value> = None;
    for extension in &extensions {
        let provides = match extension.get("tools") {
            None => false,
            Some(tools) => js_some_wire(tools, "extension.tools", "(tool) => tool.name === name", |tool| {
                Ok(tool.get("name").map(|tool_name| tool_name == name).unwrap_or(false))
            })?,
        };
        let wraps_match = match extension.get("wraps") {
            None => false,
            Some(wraps) => js_some_wire(wraps, "extension.wraps", "(wrap) => (\"tool\" in wrap) && wrap.tool === name", |wrap| {
                Ok(js_has_property(wrap, "tool", "wrap")?
                    && wrap.get("tool").map(|tool| tool == name).unwrap_or(false))
            })?,
        };
        if provides || wraps_match {
            found = extension.get("name").cloned();
        }
    }
    Ok(found)
}

fn registry_tool_wire(tool: &RegistryTool) -> Value {
    let mut map = Map::new();
    map.insert("name".to_string(), json!(tool.name));
    if let Some(callers) = &tool.callers {
        map.insert("callers".to_string(), json!(callers));
    }
    if let Some(deferred) = tool.deferred {
        map.insert("deferred".to_string(), json!(deferred));
    }
    Value::Object(map)
}

fn callable_by(caller: &str, tools: &[Value]) -> Result<Vec<Value>, ThrownValue> {
    let mut selected = Vec::new();
    for tool in tools {
        match tool.get("callers") {
            None => selected.push(tool.clone()),
            Some(Value::Array(callers)) => {
                if callers.iter().any(|candidate| candidate == &json!(caller)) {
                    selected.push(tool.clone());
                }
            }
            Some(Value::Null) => {
                return Err(plain_error("null is not an object (evaluating 'tool.callers.includes')"))
            }
            Some(other) => {
                return Err(plain_error(format!(
                    "{}.includes is not a function. (In 'tool.callers.includes(\"{}\")', 'tool.callers.includes' is undefined)",
                    js_message_value(other),
                    caller
                )))
            }
        }
    }
    Ok(selected)
}

pub fn resolve_agent(
    state: Option<&Value>,
    snapshot: &RegistrySnapshot,
    settings: &Value,
    report: ResolveReport<'_>,
) -> Result<Value, ThrownValue> {
    if !settings.is_object() {
        return Err(plain_error(format!(
            "{} is not an object (evaluating 'settings.extensions')",
            pi_ai::jssemantics::js_value_to_string(settings)
        )));
    }
    let extensions = select_extensions(state.and_then(|state| state.get("extensions")), snapshot, settings)?;

    let mut composed: Vec<(String, Value)> = Vec::new();
    for extension in &extensions {
        for tool in &extension.tools {
            map_set_by_name(&mut composed, &tool.name, registry_tool_wire(tool));
        }
    }
    let mut sections: Vec<(String, RegistrySection)> = Vec::new();
    for extension in &extensions {
        for section in &extension.sections {
            map_set_by_name(&mut sections, &section.key, section.clone());
        }
    }
    for extension in &extensions {
        for wrap in &extension.wraps {
            let extension_name = extension.name.as_str();
            match wrap {
                WrapEntry::Tool(ToolWrap { tool, wrap }) => {
                    apply_wrap_tool(&mut composed, tool, wrap, extension_name, report)?;
                }
                WrapEntry::Section(wrap) => {
                    apply_wrap_section(&mut sections, &wrap.section, &wrap.wrap, extension_name, report)?;
                }
            }
        }
    }

    let enabled = filter_tools(
        composed.into_iter().map(|(_, tool)| tool).collect(),
        state.and_then(|state| state.get("tools")),
    )?;
    let model_callable = callable_by("model", &enabled)?;
    let (tools, _) = offered_tools(model_callable.clone(), state.and_then(|state| state.get("modelTools")))?;
    let offered_names: Vec<Value> = tools
        .iter()
        .map(|tool| tool.get("name").cloned().expect("tool entry always has a name"))
        .collect();
    let deferred: Vec<Value> = model_callable
        .into_iter()
        .filter(|tool| {
            tool.get("deferred").map(|d| d == &json!(true)).unwrap_or(false)
                && !offered_names.iter().any(|name| tool.get("name") == Some(name))
        })
        .collect();
    let callable = callable_by("tools", &enabled)?;

    let instructions = state.and_then(|state| state.get("instructions"));
    let mut agent_sections: Vec<Value> = sections.into_iter().map(|(key, _)| json!({ "key": key })).collect();
    if let Some(instructions) = instructions {
        agent_sections.push(json!({ "key": INSTRUCTIONS_KEY }));
        let _ = instructions;
    }

    let mut agent = Map::new();
    if let Some(model) = state.and_then(|state| state.get("model")) {
        agent.insert("model".to_string(), model.clone());
    }
    agent.insert(
        "thinkingLevel".to_string(),
        js_nullish_or(state.and_then(|state| state.get("thinkingLevel")), json!("off")),
    );
    agent.insert(
        "extensions".to_string(),
        Value::Array(extensions.iter().map(|extension| extension.wire.clone()).collect()),
    );
    agent.insert("tools".to_string(), Value::Array(tools));
    agent.insert("callable".to_string(), Value::Array(callable));
    agent.insert("deferred".to_string(), Value::Array(deferred));
    agent.insert("sections".to_string(), Value::Array(agent_sections));
    if let Some(instructions) = instructions {
        agent.insert("instructions".to_string(), instructions.clone());
    }
    if let Some(cwd) = state.and_then(|state| state.get("cwd")) {
        agent.insert("cwd".to_string(), cwd.clone());
    }
    Ok(Value::Object(agent))
}

fn offered_tools(tools: Vec<Value>, filter: Option<&Value>) -> Result<(Vec<Value>, ()), ThrownValue> {
    if let Some(filter @ Value::Array(_)) = filter {
        return Ok((filter_tools(tools, Some(filter))?, ()));
    }
    let removed = js_set_from_wire(filter.and_then(|filter| filter.get("remove")))?;
    let kept: Vec<Value> = tools
        .iter()
        .filter(|tool| {
            tool.get("deferred").map(|d| d == &json!(true)).unwrap_or(false) == false
                && !removed.iter().any(|name| tool.get("name") == Some(name))
        })
        .cloned()
        .collect();
    // Loaded deferred tools follow in load order, so loading one appends to
    // the declared tools.
    let add = filter.and_then(|filter| filter.get("add"));
    let add_names = match add {
        None | Some(Value::Null) => Vec::new(),
        Some(add) => js_set_from_wire(Some(add))?,
    };
    let mut result = kept;
    for name in add_names {
        let tool = tools.iter().find(|tool| tool.get("name") == Some(&name));
        if let Some(tool) = tool {
            if tool.get("deferred").map(|d| d == &json!(true)).unwrap_or(false)
                && !removed.iter().any(|removed_name| removed_name == &name)
            {
                result.push(tool.clone());
            }
        }
    }
    Ok((result, ()))
}

fn filter_tools(tools: Vec<Value>, filter: Option<&Value>) -> Result<Vec<Value>, ThrownValue> {
    let Some(filter) = filter else { return Ok(tools) };
    if filter.is_null() {
        return Err(plain_error("null is not an object (evaluating 'filter.remove')"));
    }
    if let Value::Array(_) = filter {
        let mut by_name: Vec<(String, Value)> = Vec::new();
        for tool in &tools {
            let name = match tool.get("name") {
                Some(Value::String(name)) => name.clone(),
                _ => continue,
            };
            map_set_by_name(&mut by_name, &name, tool.clone());
        }
        let selected = js_set_from_wire(Some(filter))?;
        let mut result = Vec::new();
        for name in selected {
            if let Some((_, tool)) = name.as_str().and_then(|name| by_name.iter().find(|(existing, _)| existing == name)) {
                result.push(tool.clone());
            }
        }
        return Ok(result);
    }
    let removed = js_set_from_wire(filter.get("remove"))?;
    Ok(tools
        .into_iter()
        .filter(|tool| !removed.iter().any(|name| tool.get("name") == Some(name)))
        .collect())
}

fn select_extensions(
    stored: Option<&Value>,
    snapshot: &RegistrySnapshot,
    settings: &Value,
) -> Result<Vec<Rc<Extension>>, ThrownValue> {
    let selected: Vec<Value> = if let Some(Value::Array(stored)) = stored {
        stored.clone()
    } else {
        let base: Vec<Value> = match settings.get("extensions") {
            None | Some(Value::Null) => snapshot
                .installed()
                .iter()
                .map(|extension| json!(extension.name))
                .collect(),
            Some(Value::Array(extensions)) => extensions
                .iter()
                .map(|extension| extension.get("name").cloned().unwrap_or(Value::Null))
                .collect(),
            Some(_) => return Err(plain_error(
                "settings.extensions?.map is not a function. (In 'settings.extensions?.map((extension) => extension.name)', 'settings.extensions?.map' is undefined)",
            )),
        };
        let removed = js_set_from_wire(stored.and_then(|edit| edit.get("remove")))?;
        let add = match stored.and_then(|edit| edit.get("add")) {
            None | Some(Value::Null) => Vec::new(),
            Some(add) => js_spread_into_vec(add)?,
        };
        let mut selected: Vec<Value> = base;
        selected.extend(add);
        selected
            .into_iter()
            .filter(|name| !removed.iter().any(|removed_name| removed_name == name))
            .collect()
    };
    let mut deduped: Vec<Value> = Vec::new();
    for name in selected {
        if !deduped.iter().any(|existing| existing == &name) {
            deduped.push(name);
        }
    }
    let mut extensions: Vec<Rc<Extension>> = Vec::new();
    for name in deduped {
        if let Value::String(name) = &name {
            if let Some(extension) = snapshot.extension(name) {
                extensions.push(extension);
            }
        }
    }
    Ok(extensions)
}

fn apply_wrap_tool(
    items: &mut Vec<(String, Value)>,
    target: &str,
    wrap: &crate::harness::registry::ToolWrapFn,
    extension: &str,
    report: ResolveReport<'_>,
) -> Result<(), ThrownValue> {
    let Some((_, item)) = items.iter().find(|(name, _)| name == target) else {
        return Ok(());
    };
    let item = item.clone();
    match wrap(&item) {
        Ok(wrapped) => {
            let name_of = wrapped.get("name").cloned();
            if name_of.as_ref() != Some(&json!(target)) {
                let printed = match &name_of {
                    Some(value) => pi_ai::jssemantics::js_value_to_string(value),
                    None => "undefined".to_string(),
                };
                let error = plain_error(format!("Wrapper renamed {} to {}", target, printed));
                items.retain(|(name, _)| name != target);
                report(&error, Some(extension));
                return Ok(());
            }
            map_set_by_name(items, target, wrapped);
            Ok(())
        }
        Err(error) => {
            items.retain(|(name, _)| name != target);
            report(&error, Some(extension));
            Ok(())
        }
    }
}

fn apply_wrap_section(
    items: &mut Vec<(String, RegistrySection)>,
    target: &str,
    wrap: &crate::harness::registry::SectionWrapFn,
    extension: &str,
    report: ResolveReport<'_>,
) -> Result<(), ThrownValue> {
    let Some((_, item)) = items.iter().find(|(key, _)| key == target) else {
        return Ok(());
    };
    let item = item.clone();
    match wrap(&item) {
        Ok(wrapped) => {
            if wrapped.key != target {
                let error = plain_error(format!("Wrapper renamed {} to {}", target, wrapped.key));
                items.retain(|(key, _)| key != target);
                report(&error, Some(extension));
                return Ok(());
            }
            map_set_by_name(items, target, wrapped);
            Ok(())
        }
        Err(error) => {
            items.retain(|(key, _)| key != target);
            report(&error, Some(extension));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_doc_metadata_exact() {
        let definition = AgentDocDefinition;
        assert_eq!(definition.kind(), "pi.agent");
        assert_eq!(definition.version(), 1.0);
        assert_eq!(definition.scope(), "conversation");
        assert_eq!(definition.history(), Some(DocumentHistory::Rewindable));
        assert_eq!(definition.fork(), Some(DocumentFork::AsOf));
        assert!(definition.initial(None).unwrap().is_empty());
        let info = CheckpointInfo { deltas_since_base: 9.0 };
        assert!(definition.checkpoint_when(&Map::new(), &[], info));
    }

    #[test]
    fn resolve_settings_defaults_and_floor() {
        let resolved = resolve_settings(None);
        assert_eq!(resolved["restartLimit"].as_f64(), Some(5.0));
        assert_eq!(resolved["toolExecution"], json!("parallel"));
        assert_eq!(resolved["progress"]["persistWithinMs"], json!(1000));
        assert_eq!(resolved["documentRetentionMs"], json!(crate::session::default_document_retention()));
        assert_eq!(resolved["retry"], default_retry_policy());
        // restartLimit 7.7 → floor 7; 0 → default; string → default.
        let resolved = resolve_settings(Some(&json!({"restartLimit": 7.7, "documentRetentionMs": "500", "contextRetentionMs": null})));
        assert_eq!(resolved["restartLimit"].as_f64(), Some(7.0));
        assert_eq!(resolved["documentRetentionMs"], json!(crate::session::default_document_retention()));
        assert_eq!(resolved["contextRetentionMs"].as_f64(), Some(600_000.0));
    }

    #[test]
    fn agent_hooks_and_tool_extension_value() {
        let agent = json!({"extensions": [
            {"name": "e1", "hooks": [{"task": "pi.generation", "handlers": {"a": 1}}, {"task": "other"}]},
            {"name": "e2", "hooks": [{"task": "pi.generation"}]},
        ]});
        let handlers = agent_hooks(&agent, &json!("pi.generation")).expect("hooks");
        assert_eq!(handlers.len(), 2);
        assert_eq!(handlers[0]["extension"], json!("e1"));
        assert_eq!(handlers[1]["extension"], json!("e2"));

        let agent = json!({"extensions": [
            {"name": "a", "tools": [{"name": "t"}]},
            {"name": "b", "wraps": [{"tool": "t"}]},
            {"name": "c", "tools": [{"name": "t"}]},
        ]});
        assert_eq!(tool_extension(&agent, &json!("t")).expect("found"), Some(json!("c")));
        assert_eq!(tool_extension(&agent, &json!("zz")).expect("missing"), None);
    }
}
