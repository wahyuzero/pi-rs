#[cfg(test)]
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(test)]
use std::collections::VecDeque;
#[cfg(test)]
use std::rc::Rc;

use serde::Serialize;
#[cfg(test)]
use serde_json::Value;

#[cfg(test)]
use pi_agent_core::types::{AbortSignal, AgentToolResult, TextOrImage, ToolExecutionMode};
use pi_agent_core::types::ToolCall;
use pi_ai::jssemantics::{js_json_stringify, utf16_slice, utf16_to_string, utf16_units};
use pi_ai::types::{
    NestedToolCallRecord, NestedToolCallStatus, NestedToolCalls, Usage,
};

use crate::usage_totals::combine_usage;

/// `NESTED_CALL_LIMITS` (nested-tool-calls.ts:23-28).
pub const NESTED_CALL_LIMITS: NestedCallLimits = NestedCallLimits {
    max_calls: 256.0,
    max_argument_bytes_per_call: 8.0 * 1024.0,
    max_argument_bytes_total: 32.0 * 1024.0,
    max_error_chars: 500.0,
};

#[derive(Debug, Clone, Serialize)]
pub struct NestedCallLimits {
    #[serde(rename = "maxCalls")]
    pub max_calls: f64,
    #[serde(rename = "maxArgumentBytesPerCall")]
    pub max_argument_bytes_per_call: f64,
    #[serde(rename = "maxArgumentBytesTotal")]
    pub max_argument_bytes_total: f64,
    #[serde(rename = "maxErrorChars")]
    pub max_error_chars: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NestedCallSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<NestedToolCalls>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Debug, Default)]
pub struct NestedCallRecorder {
    calls: Vec<NestedToolCallRecord>,
    error_units: Vec<Option<Vec<u16>>>,
    started_at: HashMap<usize, f64>,
    complete: bool,
    argument_bytes: f64,
    /// Summed usage of every nested result, including calls dropped from the record.
    usage: Option<Usage>,
}

fn js_round(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() || x == x.trunc() || x.abs() >= 9_007_199_254_740_992.0 {
        return x;
    }
    (x + 0.5).floor()
}

impl NestedCallRecorder {
    pub fn new() -> NestedCallRecorder {
        NestedCallRecorder {
            calls: Vec::new(),
            error_units: Vec::new(),
            started_at: HashMap::new(),
            complete: true,
            argument_bytes: 0.0,
            usage: None,
        }
    }

    pub fn start(&mut self, tool_call: &ToolCall, perf_now: f64) -> Option<usize> {
        if (self.calls.len() as f64) >= NESTED_CALL_LIMITS.max_calls {
            self.complete = false;
            return None;
        }
        let mut record = NestedToolCallRecord {
            id: tool_call.id.clone(),
            name: match &tool_call.name {
                Some(v) => pi_ai::jssemantics::js_value_to_string(v),
                None => "undefined".to_string(),
            },
            arguments: None,
            arguments_bytes: None,
            status: NestedToolCallStatus::Unfinished,
            duration_ms: None,
            error: None,
        };
        let empty_object = serde_json::Value::Object(Default::default());
        let args_json = js_json_stringify(match &tool_call.arguments {
            serde_json::Value::Null => &empty_object,
            other => other,
        });
        let bytes = args_json.len() as f64;
        if bytes > NESTED_CALL_LIMITS.max_argument_bytes_per_call
            || self.argument_bytes + bytes > NESTED_CALL_LIMITS.max_argument_bytes_total
        {
            record.arguments_bytes = Some(bytes);
            self.complete = false;
        } else {
            record.arguments = serde_json::from_str::<serde_json::Value>(&args_json).ok();
            self.argument_bytes += bytes;
        }
        self.calls.push(record);
        self.error_units.push(None);
        let identity = self.calls.len() - 1;
        self.started_at.insert(identity, perf_now);
        Some(identity)
    }

    pub fn finish(&mut self, record: Option<usize>, is_error: bool, error_text: &str, perf_now: f64) {
        let Some(identity) = record else { return };
        let Some(rec) = self.calls.get_mut(identity) else { return };
        rec.status = if is_error {
            NestedToolCallStatus::Error
        } else {
            NestedToolCallStatus::Ok
        };
        let started = self.started_at.get(&identity).copied().unwrap_or(perf_now);
        rec.duration_ms = Some(js_round(perf_now - started));
        self.started_at.remove(&identity);
        if is_error && !error_text.is_empty() {
            let units = utf16_units(error_text);
            let sliced = utf16_slice(&units, 0, NESTED_CALL_LIMITS.max_error_chars as usize);
            rec.error = Some(utf16_to_string(&sliced));
            self.error_units[identity] = Some(sliced.to_vec());
        }
    }

    pub fn error_units(&self) -> &[Option<Vec<u16>>] {
        &self.error_units
    }

    /// `addUsage` (nested-tool-calls.ts:92-94).
    pub fn add_usage(&mut self, usage: &Usage) {
        self.usage = Some(match &self.usage {
            Some(existing) => combine_usage(existing, usage),
            None => usage.clone(),
        });
    }

    /// `get totalUsage` (nested-tool-calls.ts:96-98).
    pub fn total_usage(&self) -> Option<&Usage> {
        self.usage.as_ref()
    }

    pub fn snapshot(&self) -> Option<NestedToolCalls> {
        if self.calls.is_empty() && self.complete {
            return None;
        }
        let calls = self.calls.clone();
        let complete = self.complete
            && calls
                .iter()
                .all(|call| call.status != NestedToolCallStatus::Unfinished);
        Some(NestedToolCalls { calls, complete })
    }
}

#[cfg(test)]
#[allow(dead_code)]
mod runner_harness {
    use super::*;

    pub const MAX_RUNNER_SPAWNS: u32 = 8192;
    pub const MAX_RUNNER_TICKS: u64 = 200_000;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum NestedToolExecutionEvent {
    #[serde(rename = "tool_execution_start")]
    Start {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        args: Value,
        #[serde(rename = "parentToolCallId")]
        parent_tool_call_id: String,
    },
    #[serde(rename = "tool_execution_update")]
    Update {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        args: Value,
        #[serde(rename = "partialResult")]
        partial_result: Value,
        #[serde(rename = "parentToolCallId")]
        parent_tool_call_id: String,
    },
    #[serde(rename = "tool_execution_end")]
    End {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        result: Value,
        #[serde(rename = "isError")]
        is_error: bool,
        #[serde(rename = "durationMs", skip_serializing_if = "Option::is_none")]
        duration_ms: Option<f64>,
        #[serde(rename = "parentToolCallId")]
        parent_tool_call_id: String,
    },
}

pub fn tool_result_wire(usage: Option<&Value>, content: &[Value]) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("content".to_string(), Value::Array(content.to_vec()));
    if let Some(u) = usage {
        map.insert("usage".to_string(), u.clone());
    }
    Value::Object(map)
}

pub fn text_of(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            TextOrImage::Text(t) => Some(t.text.as_str()),
            TextOrImage::Image(_) => None,
        })
        .collect::<Vec<&str>>()
        .join("\n")
}

#[derive(Debug, Clone)]
pub struct NestedSpawnSpec {
    pub caller_id: String,
    pub name: String,
    pub args: Value,
    pub on_update: bool,
}

#[derive(Debug, Clone)]
pub struct ScriptedOutcome {
    pub is_error: bool,
    pub content: Vec<Value>,
    pub blocks: Vec<TextOrImage>,
    pub usage: Option<Value>,
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct RunToolCallPlan {
    pub pending: bool,
    pub outcome: Option<ScriptedOutcome>,
    pub updates: Vec<Value>,
    pub nested: Vec<NestedSpawnSpec>,
}

pub trait NestedToolCallHost {
    fn tool_execution_mode(&mut self, name: &str) -> Option<ToolExecutionMode>;
    /// `isSequential()`.
    fn is_sequential(&mut self) -> bool;
    fn run_tool_call(
        &mut self,
        tool_call: &ToolCall,
        parent_tool_call_id: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<RunToolCallPlan, String>;
    fn emit(&mut self, event: &NestedToolExecutionEvent);
}

struct CallScopeData {
    recorder: Rc<RefCell<NestedCallRecorder>>,
    next_id: u64,
    holds_queue: bool,
}

type SharedScope = Rc<RefCell<CallScopeData>>;

struct QueueSlot {
    released: bool,
    waiter: Option<u64>,
}

struct Task {
    tool_call: ToolCall,
    caller_id: String,
    name: String,
    on_update: bool,
    scope: SharedScope,
    #[allow(dead_code)]
    nested_scope: Option<SharedScope>,
    record: Option<usize>,
    exclusive: bool,
    slot: Option<usize>,
    outcome: Option<TaskOutcome>,
}

#[derive(Debug, Clone)]
struct TaskOutcome {
    is_error: bool,
    duration_ms: Option<f64>,
    error_text: String,
    usage_parsed: Option<Usage>,
    result_wire: Value,
}

enum Tick {
    AfterStart(u64),
    Acquired(u64),
    AfterRun(u64),
}

pub struct NestedToolCallRunner<H: NestedToolCallHost> {
    host: H,
    /// Scopes by the id of the calling tool call (Map TS).
    scopes: HashMap<String, SharedScope>,
    /// Serializes nested calls that must not run concurrently (queueTail).
    queue_tail: Option<usize>,
    slots: Vec<QueueSlot>,
    tasks: HashMap<u64, Task>,
    next_task_id: u64,
    microtasks: VecDeque<Tick>,
    pending: HashMap<String, u64>,
    clock: Box<dyn FnMut() -> f64>,
    spawn_count: u32,
    tick_count: u64,
    update_log: Vec<Value>,
}

impl<H: NestedToolCallHost> NestedToolCallRunner<H> {
    pub fn new(host: H, clock: Box<dyn FnMut() -> f64>) -> NestedToolCallRunner<H> {
        NestedToolCallRunner {
            host,
            scopes: HashMap::new(),
            queue_tail: None,
            slots: Vec::new(),
            tasks: HashMap::new(),
            next_task_id: 0,
            microtasks: VecDeque::new(),
            pending: HashMap::new(),
            clock,
            spawn_count: 0,
            tick_count: 0,
            update_log: Vec::new(),
        }
    }

    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    pub fn update_log(&self) -> &[Value] {
        &self.update_log
    }

    pub fn spawn(&mut self, spec: &NestedSpawnSpec) -> Result<u64, String> {
        self.spawn_count += 1;
        if self.spawn_count > MAX_RUNNER_SPAWNS {
            return Err("nested_runner spawn overflow".to_string());
        }
        let scope = match self.scopes.get(&spec.caller_id) {
            Some(s) => s.clone(),
            None => {
                let s = Rc::new(RefCell::new(CallScopeData {
                    recorder: Rc::new(RefCell::new(NestedCallRecorder::new())),
                    next_id: 1,
                    holds_queue: false,
                }));
                self.scopes.insert(spec.caller_id.clone(), s.clone());
                s
            }
        };
        // id = `${callerId}/${scope.nextId++}` (post-increment).
        let id = {
            let mut d = scope.borrow_mut();
            let id = format!("{}/{}", spec.caller_id, d.next_id);
            d.next_id += 1;
            id
        };
        let arguments = match &spec.args {
            Value::Null => serde_json::json!({}),
            other => other.clone(),
        };
        let tool_call = ToolCall {
            id: id.clone(),
            name: Some(Value::String(spec.name.clone())),
            arguments,
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        };
        let perf = (self.clock)();
        let record = scope
            .borrow_mut()
            .recorder
            .borrow_mut()
            .start(&tool_call, perf);
        self.host.emit(&NestedToolExecutionEvent::Start {
            tool_call_id: id,
            tool_name: spec.name.clone(),
            args: tool_call.arguments.clone(),
            parent_tool_call_id: spec.caller_id.clone(),
        });
        let task_id = self.next_task_id;
        self.next_task_id += 1;
        self.tasks.insert(
            task_id,
            Task {
                tool_call,
                caller_id: spec.caller_id.clone(),
                name: spec.name.clone(),
                on_update: spec.on_update,
                scope,
                nested_scope: None,
                record,
                exclusive: false,
                slot: None,
                outcome: None,
            },
        );
        self.microtasks.push_back(Tick::AfterStart(task_id));
        Ok(task_id)
    }

    pub fn resolve(&mut self, tool_call_id: &str, outcome: ScriptedOutcome) -> Result<(), String> {
        let Some(task_id) = self.pending.remove(tool_call_id) else {
            return Err("invalid input for nested_runner".to_string());
        };
        let outcome_value = self.make_outcome(&outcome)?;
        self.store_outcome(task_id, outcome_value);
        self.microtasks.push_back(Tick::AfterRun(task_id));
        Ok(())
    }

    pub fn drain(&mut self) -> Result<(), String> {
        while let Some(tick) = self.microtasks.pop_front() {
            self.tick_count += 1;
            if self.tick_count > MAX_RUNNER_TICKS {
                return Err("nested_runner pump overflow".to_string());
            }
            match tick {
                Tick::AfterStart(task_id) => self.tick_after_start(task_id)?,
                Tick::Acquired(task_id) => self.tick_acquired(task_id)?,
                Tick::AfterRun(task_id) => self.tick_after_run(task_id),
            }
        }
        Ok(())
    }

    pub fn take_record(&mut self, tool_call_id: &str) -> Option<NestedCallSummary> {
        self.take_record_with_units(tool_call_id).map(|(summary, _)| summary)
    }

    pub fn take_record_with_units(
        &mut self,
        tool_call_id: &str,
    ) -> Option<(NestedCallSummary, Vec<Option<Vec<u16>>>)> {
        let scope = self.scopes.remove(tool_call_id)?;
        let data = scope.borrow();
        let calls = data.recorder.borrow().snapshot();
        let usage = data.recorder.borrow().total_usage().cloned();
        let units = data.recorder.borrow().error_units().to_vec();
        Some((NestedCallSummary { calls, usage }, units))
    }

    /// `clear()` (nested-tool-calls.ts:260-262).
    pub fn clear(&mut self) {
        self.scopes.clear();
    }

    // ── tick internals ─────────────────────────────────────────────────────

    fn tick_after_start(&mut self, task_id: u64) -> Result<(), String> {
        let (name, holds_queue) = {
            let task = self.tasks.get(&task_id).ok_or_else(task_gone)?;
            let holds = task.scope.borrow().holds_queue;
            (task.name.clone(), holds)
        };
        let exclusive = !holds_queue
            && (self.host.is_sequential()
                || self.host.tool_execution_mode(&name) == Some(ToolExecutionMode::Sequential));
        let task = self.tasks.get_mut(&task_id).ok_or_else(task_gone)?;
        task.exclusive = exclusive;
        if exclusive {
            let previous = self.queue_tail;
            let slot_id = self.slots.len();
            self.slots.push(QueueSlot {
                released: false,
                waiter: None,
            });
            self.queue_tail = Some(slot_id);
            task.slot = Some(slot_id);
            match previous {
                None => self.microtasks.push_back(Tick::Acquired(task_id)),
                Some(p) if self.slots[p].released => {
                    self.microtasks.push_back(Tick::Acquired(task_id))
                }
                Some(p) => self.slots[p].waiter = Some(task_id),
            }
        } else {
            self.tick_acquired(task_id)?;
        }
        Ok(())
    }

    fn tick_acquired(&mut self, task_id: u64) -> Result<(), String> {
        let (tool_call, caller_id, exclusive, scope) = {
            let task = self.tasks.get(&task_id).ok_or_else(task_gone)?;
            (
                task.tool_call.clone(),
                task.caller_id.clone(),
                task.exclusive,
                task.scope.clone(),
            )
        };
        // `this.scopes.set(toolCall.id, { recorder: scope.recorder, nextId: 1,
        // holdsQueue: scope.holdsQueue || exclusive })` — recorder SHARED.
        let nested_scope = {
            let data = scope.borrow();
            let recorder = data.recorder.clone();
            let holds = data.holds_queue || exclusive;
            Rc::new(RefCell::new(CallScopeData {
                recorder,
                next_id: 1,
                holds_queue: holds,
            }))
        };
        self.scopes
            .insert(tool_call.id.clone(), nested_scope.clone());
        if let Some(task) = self.tasks.get_mut(&task_id) {
            task.nested_scope = Some(nested_scope);
        }

        let plan = self.host.run_tool_call(&tool_call, &caller_id, None)?;
        for update in plan.updates {
            let on_update = {
                let task = self.tasks.get(&task_id).ok_or_else(task_gone)?;
                task.on_update
            };
            if on_update {
                self.update_log.push(update.clone());
            }
            let tool_name = task_name_of(&self.tasks, task_id)?;
            let event = NestedToolExecutionEvent::Update {
                tool_call_id: tool_call.id.clone(),
                tool_name,
                args: tool_call.arguments.clone(),
                partial_result: update,
                parent_tool_call_id: caller_id.clone(),
            };
            self.host.emit(&event);
        }
        for nested in plan.nested {
            self.spawn(&nested)?;
        }
        if plan.pending {
            self.pending.insert(tool_call.id.clone(), task_id);
        } else {
            let outcome = self.make_outcome(&plan.outcome.ok_or_else(task_gone)?)?;
            self.store_outcome(task_id, outcome);
            self.microtasks.push_back(Tick::AfterRun(task_id));
        }
        Ok(())
    }

    /// Lanjutan `await runToolCall` — `finally` + finish + emit(end)
    /// (nested-tool-calls.ts:232-249).
    fn tick_after_run(&mut self, task_id: u64) {
        let (tool_call_id, caller_id, name, slot, scope, record, outcome) = {
            let Some(task) = self.tasks.get(&task_id) else { return };
            (
                task.tool_call.id.clone(),
                task.caller_id.clone(),
                task.name.clone(),
                task.slot,
                task.scope.clone(),
                task.record,
                task.outcome.clone(),
            )
        };
        // `finally { this.scopes.delete(toolCall.id); release?.(); }`
        self.scopes.remove(&tool_call_id);
        if let Some(slot) = slot {
            self.release_slot(slot);
        }
        let Some(outcome) = outcome else { return };
        let perf = (self.clock)();
        {
            let data = scope.borrow_mut();
            data.recorder
                .borrow_mut()
                .finish(record, outcome.is_error, &outcome.error_text, perf);
            if let Some(usage) = &outcome.usage_parsed {
                data.recorder.borrow_mut().add_usage(usage);
            }
        }
        self.host.emit(&NestedToolExecutionEvent::End {
            tool_call_id,
            tool_name: name,
            result: outcome.result_wire,
            is_error: outcome.is_error,
            duration_ms: outcome.duration_ms,
            parent_tool_call_id: caller_id,
        });
        self.tasks.remove(&task_id);
    }

    fn release_slot(&mut self, slot_id: usize) {
        let Some(slot) = self.slots.get_mut(slot_id) else { return };
        slot.released = true;
        if let Some(waiter) = slot.waiter.take() {
            self.microtasks.push_back(Tick::Acquired(waiter));
        }
    }

    fn store_outcome(&mut self, task_id: u64, outcome: TaskOutcome) {
        if let Some(task) = self.tasks.get_mut(&task_id) {
            task.outcome = Some(outcome);
        }
    }

    fn make_outcome(&self, spec: &ScriptedOutcome) -> Result<TaskOutcome, String> {
        let usage_parsed = match &spec.usage {
            Some(u) => Some(
                serde_json::from_value::<Usage>(u.clone())
                    .map_err(|_| "invalid input for nested_runner".to_string())?,
            ),
            None => None,
        };
        let result = AgentToolResult {
            content: spec.blocks.clone(),
            details: Value::Null,
            structured_content: None,
            usage: usage_parsed.clone(),
            is_error: None,
            terminate: None,
        };
        let error_text = text_of(&result);
        Ok(TaskOutcome {
            is_error: spec.is_error,
            duration_ms: spec.duration_ms,
            error_text,
            usage_parsed,
            result_wire: tool_result_wire(spec.usage.as_ref(), &spec.content),
        })
    }
}

fn task_gone() -> String {
    "nested_runner pump overflow".to_string()
}

fn task_name_of(tasks: &HashMap<u64, Task>, task_id: u64) -> Result<String, String> {
    tasks
        .get(&task_id)
        .map(|t| t.name.clone())
        .ok_or_else(task_gone)
}

    pub fn parse_content_blocks(blocks: &[Value]) -> Result<Vec<TextOrImage>, String> {
        blocks
            .iter()
            .map(|b| {
                serde_json::from_value::<TextOrImage>(b.clone())
                    .map_err(|_| "invalid input for nested_runner".to_string())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::runner_harness::*;
    use serde_json::{json, Value};

    fn tool_call(id: &str, args: Value) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: Some(Value::String("read".to_string())),
            arguments: args,
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        }
    }

    #[test]
    fn recorder_basic() {
        let mut rec = NestedCallRecorder::new();
        assert!(rec.snapshot().is_none());
        let r1 = rec.start(&tool_call("t1", json!({"path": "/a"})), 100.0);
        rec.finish(r1, false, "", 150.4);
        let snap = rec.snapshot().expect("snapshot");
        assert!(snap.complete);
        assert_eq!(snap.calls.len(), 1);
        assert_eq!(snap.calls[0].status, NestedToolCallStatus::Ok);
        assert_eq!(snap.calls[0].duration_ms, Some(50.0)); // round(50.4)
    }

    #[derive(Default)]
    struct TestHost {
        sequential: bool,
        tools: Vec<(String, Option<ToolExecutionMode>)>,
        /// runToolCall per toolCall.id → (updates, nested, outcome).
        runs: HashMap<String, (Vec<Value>, Vec<NestedSpawnSpec>, ScriptedOutcome)>,
        events: Vec<NestedToolExecutionEvent>,
    }

    impl NestedToolCallHost for TestHost {
        fn tool_execution_mode(&mut self, name: &str) -> Option<ToolExecutionMode> {
            self.tools
                .iter()
                .find(|(n, _)| n == name)
                .and_then(|(_, m)| *m)
        }
        fn is_sequential(&mut self) -> bool {
            self.sequential
        }
        fn run_tool_call(
            &mut self,
            tool_call: &ToolCall,
            _parent: &str,
            _signal: Option<&AbortSignal>,
        ) -> Result<RunToolCallPlan, String> {
            let default = (
                Vec::new(),
                Vec::new(),
                ScriptedOutcome {
                    is_error: false,
                    content: vec![],
                    blocks: vec![],
                    usage: None,
                    duration_ms: None,
                },
            );
            let (updates, nested, outcome) = self
                .runs
                .get(&tool_call.id)
                .cloned()
                .unwrap_or(default);
            Ok(RunToolCallPlan {
                pending: false,
                outcome: Some(outcome),
                updates,
                nested,
            })
        }
        fn emit(&mut self, event: &NestedToolExecutionEvent) {
            self.events.push(event.clone());
        }
    }

    fn outcome_text(text: &str) -> ScriptedOutcome {
        let block = json!({"type": "text", "text": text});
        ScriptedOutcome {
            is_error: false,
            content: vec![block.clone()],
            blocks: parse_content_blocks(std::slice::from_ref(&block)).unwrap(),
            usage: None,
            duration_ms: None,
        }
    }

    fn event_label(e: &NestedToolExecutionEvent) -> String {
        match e {
            NestedToolExecutionEvent::Start {
                tool_call_id,
                tool_name,
                ..
            } => format!("start {tool_call_id}:{tool_name}"),
            NestedToolExecutionEvent::Update { tool_call_id, .. } => {
                format!("update {tool_call_id}")
            }
            NestedToolExecutionEvent::End {
                tool_call_id,
                is_error,
                ..
            } => format!("end {tool_call_id} err={is_error}"),
        }
    }

    fn counting_clock() -> Box<dyn FnMut() -> f64> {
        let mut n: u64 = 0;
        Box::new(move || {
            let v = 1000.0 + 10.0 * n as f64;
            n += 1;
            v
        })
    }

    fn spec(caller_id: &str, name: &str) -> NestedSpawnSpec {
        NestedSpawnSpec {
            caller_id: caller_id.to_string(),
            name: name.to_string(),
            args: Value::Null,
            on_update: false,
        }
    }

    #[test]
    fn nested_sequential_queue_two_spawns() {
        let mut host = TestHost {
            sequential: true,
            ..Default::default()
        };
        host.runs
            .insert("c1/1".to_string(), (vec![], vec![], outcome_text("a")));
        host.runs
            .insert("c1/2".to_string(), (vec![], vec![], outcome_text("b")));
        let mut runner = NestedToolCallRunner::new(host, counting_clock());
        runner.spawn(&spec("c1", "read")).unwrap();
        runner.spawn(&spec("c1", "bash")).unwrap();
        runner.drain().unwrap();
        let labels: Vec<String> = runner.host().events.iter().map(event_label).collect();
        assert_eq!(
            labels,
            vec![
                "start c1/1:read".to_string(),
                "start c1/2:bash".to_string(),
                "end c1/1 err=false".to_string(),
                "end c1/2 err=false".to_string(),
            ]
        );
        let summary = runner.take_record("c1").expect("record c1");
        let snap = summary.calls.expect("calls");
        assert!(snap.complete);
        assert_eq!(snap.calls.len(), 2);
        assert_eq!(snap.calls[0].duration_ms, Some(20.0)); // 1020-1000
        assert_eq!(snap.calls[1].duration_ms, Some(20.0)); // 1030-1010
    }

    #[test]
    fn nested_fifo_two_calls_with_microtasks() {
        let mut host = TestHost {
            sequential: false,
            ..Default::default()
        };
        host.runs.insert(
            "c1/1".to_string(),
            (
                vec![],
                vec![spec("c1/1", "read"), spec("c1/1", "bash")],
                outcome_text("parent"),
            ),
        );
        let mut runner = NestedToolCallRunner::new(host, counting_clock());
        runner.spawn(&spec("c1", "parent")).unwrap();
        runner.drain().unwrap();
        let labels: Vec<String> = runner.host().events.iter().map(event_label).collect();
        assert_eq!(
            labels,
            vec![
                "start c1/1:parent".to_string(),
                "start c1/1/1:read".to_string(),
                "start c1/1/2:bash".to_string(),
                "end c1/1 err=false".to_string(),
                "end c1/1/1 err=false".to_string(),
                "end c1/1/2 err=false".to_string(),
            ]
        );
    }

    #[test]
    fn nested_holds_queue_without_deadlock() {
        let mut host = TestHost {
            sequential: true,
            ..Default::default()
        };
        host.runs.insert(
            "c1/1".to_string(),
            (
                vec![],
                vec![spec("c1/1", "bash")],
                outcome_text("a"),
            ),
        );
        host.runs
            .insert("c1/1/1".to_string(), (vec![], vec![], outcome_text("b")));
        let mut runner = NestedToolCallRunner::new(host, counting_clock());
        runner.spawn(&spec("c1", "read")).unwrap();
        runner.drain().unwrap();
        let labels: Vec<String> = runner.host().events.iter().map(event_label).collect();
        assert_eq!(
            labels,
            vec![
                "start c1/1:read".to_string(),
                "start c1/1/1:bash".to_string(),
                "end c1/1 err=false".to_string(),
                "end c1/1/1 err=false".to_string(),
            ]
        );
        assert!(runner.take_record("c1/1").is_none());
        let summary = runner.take_record("c1").expect("record c1");
        assert_eq!(summary.calls.expect("calls").calls.len(), 2);
    }

    #[test]
    fn nested_updates_and_usage() {
        let usage = json!({
            "input": 1.0, "output": 2.0, "cacheRead": 0.0, "cacheWrite": 0.0,
            "totalTokens": 3.0,
            "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0,
                     "cacheWrite": 0.0, "total": 0.0}
        });
        let mut host = TestHost::default();
        host.runs.insert(
            "c1/1".to_string(),
            (
                vec![json!({"type": "text", "text": "partial"})],
                vec![],
                ScriptedOutcome {
                    is_error: false,
                    content: vec![json!({"type": "text", "text": "final"})],
                    blocks: parse_content_blocks(&[json!({"type": "text", "text": "final"})])
                        .unwrap(),
                    usage: Some(usage.clone()),
                    duration_ms: Some(7.0),
                },
            ),
        );
        let mut runner = NestedToolCallRunner::new(host, counting_clock());
        runner
            .spawn(&NestedSpawnSpec {
                caller_id: "c1".into(),
                name: "read".into(),
                args: json!({"path": "/a"}),
                on_update: true,
            })
            .unwrap();
        runner.drain().unwrap();
        assert_eq!(runner.update_log().len(), 1);
        let summary = runner.take_record("c1").expect("record");
        assert_eq!(summary.usage.expect("usage").total_tokens, 3.0);
        let snap = summary.calls.expect("calls");
        assert_eq!(snap.calls[0].duration_ms, Some(10.0));
        assert_eq!(snap.calls[0].status, NestedToolCallStatus::Ok);
        let NestedToolExecutionEvent::End {
            duration_ms, result, ..
        } = runner.host().events.last().expect("event end")
        else {
            panic!("last event must be end");
        };
        assert_eq!(*duration_ms, Some(7.0));
        assert_eq!(
            result.get("usage").and_then(|u| u.get("totalTokens")),
            Some(&json!(3.0))
        );
    }
}
#[cfg(test)]
mod wf_error_units_tests {
    use super::*;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: Some(Value::String("read".to_string())),
            arguments: serde_json::json!({}),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        }
    }

    #[test]
    fn recorder_error_units_slice_straddle() {
        let mut rec = NestedCallRecorder::new();
        let id = rec.start(&call("t1"), 1.0);
        let text = format!("{}\u{1F600}", "x".repeat(499));
        rec.finish(id, true, &text, 3.0);
        let units = rec.error_units()[0].as_ref().expect("units stored");
        assert_eq!(units.len(), 500);
        assert_eq!(units[499], 0xD83D);
        assert!(units.iter().any(|u| (0xD800..=0xDFFF).contains(u)));
        assert!(rec.calls[0].error.as_ref().unwrap().ends_with('\u{FFFD}'));

        let mut rec2 = NestedCallRecorder::new();
        let id2 = rec2.start(&call("t2"), 1.0);
        rec2.finish(id2, true, &format!("{}\u{1F600}", "x".repeat(498)), 3.0);
        let units2 = rec2.error_units()[0].as_ref().unwrap();
        assert_eq!(units2.len(), 500);
        assert_eq!(*units2.last().unwrap(), 0xDE00);
    }

    #[test]
    fn expand_utf16_spans_wellformed() {
        use crate::js_wire::{
            encode_utf16_units, expand_utf16_spans, json_string_wellformed, utf16_span_tag,
            UTF16_SPAN_END, UTF16_SPAN_START,
        };
        let span = encode_utf16_units(&[0xD83D]);
        let line = format!(r#"{{"a":"{span}"}}"#);
        assert_eq!(expand_utf16_spans(&line), r#"{"a":"\ud83d"}"#);
        let span2 = encode_utf16_units(&[0xD83D, 0xDE00, 0x0078]);
        let line2 = format!(r#"{{"a":"{span2}"}}"#);
        assert_eq!(expand_utf16_spans(&line2), r#"{"a":"😀x"}"#);
        let bad = format!(r#"{{"a":"{UTF16_SPAN_START}U16:zzzz{UTF16_SPAN_END}"}}"#);
        assert_eq!(expand_utf16_spans(&bad), bad);
        let spoof = format!(r#"{{"a":"{UTF16_SPAN_START}U16:0041{UTF16_SPAN_END}"}}"#);
        assert_eq!(expand_utf16_spans(&spoof), spoof);
        let wrong_tag = utf16_span_tag().wrapping_add(1);
        let spoof_tag =
            format!(r#"{{"a":"{UTF16_SPAN_START}U16:{wrong_tag:016x}d83d{UTF16_SPAN_END}"}}"#);
        assert_eq!(expand_utf16_spans(&spoof_tag), spoof_tag);
        assert_eq!(expand_utf16_spans("{\"a\":1}"), "{\"a\":1}");
        assert_eq!(
            json_string_wellformed(&[0xD83D, 0x0302, 0xDE00, 0x78]),
            "\"\\ud83d\u{0302}\\ude00x\""
        );
        assert_eq!(json_string_wellformed(&[0xDE00]), "\"\\ude00\"");
        assert_eq!(json_string_wellformed(&[0x0A]), "\"\\n\"");
    }
}
