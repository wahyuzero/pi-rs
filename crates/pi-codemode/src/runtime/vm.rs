use crate::jscompat::{js_json_stringify, js_string_of, js_truthy};
use crate::runtime::prelude_source::PRELUDE_SOURCE;
use crate::runtime::protocol::{HostToWorkerMessage, VmStartData, WorkerToHostMessage};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub const DETERMINISTIC_VERSION: u32 = 1;

pub const JOBS_PER_POLL: u32 = 50;

/// `MAX_STACK_SIZE` quickjs-wasi (512 KiB) — default `startVm`.
pub const MAX_STACK_SIZE: f64 = (512 * 1024) as f64;

pub fn fnv1a(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

thread_local! {
    static PRELUDE_HASH_CELL: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn prelude_hash() -> String {
    PRELUDE_HASH_CELL.with(|cell| {
        let mut slot = cell.borrow_mut();
        slot.get_or_insert_with(|| fnv1a(PRELUDE_SOURCE)).clone()
    })
}

pub fn prng(seed: f64) -> impl FnMut() -> f64 {
    let mut state = seed as u32;
    move || {
        state = state.wrapping_add(0x6d2b_79f5);
        let mut value = (state ^ (state >> 15)).wrapping_mul(1 | state);
        value = value.wrapping_add((value ^ (value >> 7)).wrapping_mul(61 | value)) ^ value;
        (value ^ (value >> 14)) as f64
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VirtualClock {
    pub creating: bool,
    pub started_at: f64,
    pub now: f64,
    pub seed: u32,
}

pub fn crash_message(message: &str) -> WorkerToHostMessage {
    WorkerToHostMessage::Crash { message: Some(Value::String(message.to_string())) }
}

pub fn describe_exception(name: &str, message: &str, stack: Option<&str>) -> String {
    let head = if message.is_empty() { name.to_string() } else { format!("{name}: {message}") };
    let stack = stack.map(str::trim_end).filter(|s| !s.is_empty());
    let payload = serde_json::json!({
        "name": name,
        "message": message,
        "stack": stack.map(|s| format!("{head}\n{s}")).unwrap_or(head),
    });
    js_json_stringify(&payload)
}

pub type EngineVersions = HashMap<String, String>;

pub fn fingerprint(
    versions: &EngineVersions,
    max_stack_size: f64,
    memory_limit_bytes: Option<f64>,
    interrupt_budget: Option<f64>,
) -> String {
    let get = |k: &str| versions.get(k).cloned().unwrap_or_default();
    let budget = interrupt_budget
        .map(|b| js_string_of(&Value::from(b)))
        .unwrap_or_else(|| "none".to_string());
    let heap = memory_limit_bytes
        .map(|m| js_string_of(&Value::from(m)))
        .unwrap_or_else(|| "none".to_string());
    format!(
        "quickjs-wasi {}, quickjs {}, prelude {}, deterministic {}, stack {}, heap {}, budget {}",
        get("quickjs-wasi"),
        get("quickjs"),
        prelude_hash(),
        DETERMINISTIC_VERSION,
        js_string_of(&Value::from(max_stack_size)),
        heap,
        budget,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsHandle(pub u64);

#[derive(Debug, Clone)]
pub enum JsArg {
    Undefined,
    Value(Value),
}

impl JsArg {
    pub fn is_undefined(&self) -> bool {
        matches!(self, JsArg::Undefined)
    }

    pub fn to_string_js(&self) -> String {
        match self {
            JsArg::Undefined => "undefined".to_string(),
            JsArg::Value(v) => js_string_of(v),
        }
    }

    /// `.toBoolean()` / truthiness.
    pub fn to_boolean(&self) -> bool {
        match self {
            JsArg::Undefined => false,
            JsArg::Value(v) => js_truthy(v),
        }
    }
}

#[derive(Debug, Clone)]
pub struct JsException {
    pub name: String,
    pub message: String,
    pub stack: Option<String>,
}

pub struct VmCreateOptions {
    pub wasm: Rc<dyn crate::wasm::CodemodeWasmModule>,
    pub memory_limit: Option<f64>,
    pub max_stack_size: f64,
    pub interrupt_handler: Rc<dyn Fn() -> bool>,
    pub deterministic_realm: bool,
}

pub trait QuickJsVm {
    fn create(options: VmCreateOptions) -> Result<Self, String>
    where
        Self: Sized;
    fn new_bridge(&mut self, bridge: Rc<dyn Fn(&str, JsArg, JsArg, JsArg)>) -> Result<JsHandle, String>;
    fn install_prelude(
        &mut self,
        bridge: JsHandle,
        tools_json: &str,
        globals_json: &str,
        store_json: &str,
    ) -> Result<JsHandle, JsException>;
    fn get_prop(&self, api: JsHandle, name: &str) -> Result<JsHandle, String>;
    /// `vm.callFunction(settle, api, id, ok, payload?, properties?)`.
    fn call_settle(
        &mut self,
        settle: JsHandle,
        api: JsHandle,
        id: f64,
        ok: bool,
        payload: Option<&str>,
        properties: Option<&str>,
    ) -> Result<(), String>;
    /// `vm.evalCode("(async (tools, console) => {...})", "codemode.js")`.
    fn eval_script(&mut self, code: &str) -> Result<JsHandle, JsException>;
    /// `vm.callFunction(run, api, fn)`.
    fn call_run(&mut self, run: JsHandle, api: JsHandle, function: JsHandle) -> Result<(), String>;
    /// `vm.callFunction(stalled, api)`.
    fn call_stalled(&mut self, stalled: JsHandle, api: JsHandle) -> Result<(), String>;
    /// `exports.qjs_is_job_pending()`.
    fn job_pending(&self) -> bool;
    fn execute_pending_job(&mut self) -> i32;
    /// `vm.versions`.
    fn versions(&self) -> EngineVersions;
    /// `vm.dispose()`.
    fn dispose(&mut self);
}

impl QuickJsVm for Box<dyn QuickJsVm> {
    fn create(_options: VmCreateOptions) -> Result<Self, String> {
        Err("create not available on trait object".to_string())
    }

    fn new_bridge(&mut self, bridge: Rc<dyn Fn(&str, JsArg, JsArg, JsArg)>) -> Result<JsHandle, String> {
        (**self).new_bridge(bridge)
    }

    fn install_prelude(
        &mut self,
        bridge: JsHandle,
        tools_json: &str,
        globals_json: &str,
        store_json: &str,
    ) -> Result<JsHandle, JsException> {
        (**self).install_prelude(bridge, tools_json, globals_json, store_json)
    }

    fn get_prop(&self, api: JsHandle, name: &str) -> Result<JsHandle, String> {
        (**self).get_prop(api, name)
    }

    fn call_settle(
        &mut self,
        settle: JsHandle,
        api: JsHandle,
        id: f64,
        ok: bool,
        payload: Option<&str>,
        properties: Option<&str>,
    ) -> Result<(), String> {
        (**self).call_settle(settle, api, id, ok, payload, properties)
    }

    fn eval_script(&mut self, code: &str) -> Result<JsHandle, JsException> {
        (**self).eval_script(code)
    }

    fn call_run(&mut self, run: JsHandle, api: JsHandle, function: JsHandle) -> Result<(), String> {
        (**self).call_run(run, api, function)
    }

    fn call_stalled(&mut self, stalled: JsHandle, api: JsHandle) -> Result<(), String> {
        (**self).call_stalled(stalled, api)
    }

    fn job_pending(&self) -> bool {
        (**self).job_pending()
    }

    fn execute_pending_job(&mut self) -> i32 {
        (**self).execute_pending_job()
    }

    fn versions(&self) -> EngineVersions {
        (**self).versions()
    }

    fn dispose(&mut self) {
        (**self).dispose()
    }
}

pub struct VmSession {
    deliver_fn: Box<dyn FnMut(HostToWorkerMessage)>,
    dispose_fn: Box<dyn FnMut()>,
}

impl VmSession {
    pub fn deliver(&mut self, message: HostToWorkerMessage) {
        (self.deliver_fn)(message);
    }

    pub fn dispose(&mut self) {
        (self.dispose_fn)();
    }
}

pub struct VmRunData {
    pub data: VmStartData,
    pub wasm: Rc<dyn crate::wasm::CodemodeWasmModule>,
}

struct ReportState {
    issued: f64,
    current: f64,
}

struct SeqState {
    clock: Option<VirtualClock>,
    next_seq: f64,
    early: Vec<(f64, HostToWorkerMessage)>,
    disposed: bool,
}

pub struct StartVmOptions<V: QuickJsVm + 'static> {
    pub data: VmRunData,
    pub max_stack_size: Option<f64>,
    pub interrupt_budget: Option<f64>,
    pub post: Rc<dyn Fn(WorkerToHostMessage)>,
    pub should_interrupt: Rc<dyn Fn() -> bool>,
    pub create_vm: Box<dyn Fn(VmCreateOptions) -> Result<V, String>>,
}

pub fn start_vm<V: QuickJsVm + 'static>(options: StartVmOptions<V>) -> Result<VmSession, String> {
    let max_stack_size = options.max_stack_size.unwrap_or(MAX_STACK_SIZE);
    let mut clock: Option<VirtualClock> = options.data.data.deterministic.map(|d| VirtualClock {
        creating: true,
        started_at: d.started_at,
        now: d.started_at,
        seed: d.seed as u32,
    });
    let deterministic = clock.is_some();
    let interrupt_handler = options.should_interrupt.clone();
    let vm = (options.create_vm)(VmCreateOptions {
        wasm: options.data.wasm.clone(),
        memory_limit: options.data.data.memory_limit_bytes,
        max_stack_size,
        interrupt_handler,
        deterministic_realm: deterministic,
    })?;
    if let Some(clock) = clock.as_mut() {
        clock.creating = false;
    }

    let vm_shared: Rc<RefCell<Option<V>>> = Rc::new(RefCell::new(Some(vm)));
    let report = Rc::new(RefCell::new(ReportState { issued: 0.0, current: 0.0 }));
    let seq_state = Rc::new(RefCell::new(SeqState {
        clock,
        next_seq: 1.0,
        early: Vec::new(),
        disposed: false,
    }));

    let bridge_report = report.clone();
    let bridge_seq = seq_state.clone();
    let post_bridge = options.post.clone();
    let bridge: Rc<dyn Fn(&str, JsArg, JsArg, JsArg)> = Rc::new(move |kind, a, b, c| {
        let mut rp = bridge_report.borrow_mut();
        match kind {
            "call" | "global" => {
                rp.issued += 1.0;
                post_bridge(WorkerToHostMessage::Call {
                    id: match &a {
                        JsArg::Value(v) => v.clone(),
                        JsArg::Undefined => Value::Null,
                    },
                    target: Value::String(if kind == "call" { "tool" } else { "global" }.into()),
                    name: Value::String(b.to_string_js()),
                    args: match &c {
                        JsArg::Undefined => None,
                        JsArg::Value(v) => Some(Value::String(js_string_of(v))),
                    },
                });
            }
            "output" => {
                let kind_a = a.to_string_js();
                post_bridge(WorkerToHostMessage::Output {
                    item: Some(if kind_a == "image" {
                        crate::types::OutputItem::image(b.to_string_js(), c.to_string_js()).to_value()
                    } else if kind_a == "console" {
                        crate::types::OutputItem::console(b.to_string_js()).to_value()
                    } else {
                        crate::types::OutputItem::text(b.to_string_js()).to_value()
                    }),
                });
            }
            "done" => {
                let during = bridge_seq
                    .borrow()
                    .clock
                    .is_some()
                    .then(|| serde_json::json!({"seq": rp.current, "issued": rp.issued}));
                if a.to_boolean() {
                    post_bridge(WorkerToHostMessage::Done {
                        ok: true,
                        value: if b.is_undefined() { None } else { Some(Value::String(b.to_string_js())) },
                        writes: Some(Value::String(c.to_string_js())),
                        error: None,
                        during,
                    });
                } else {
                    post_bridge(WorkerToHostMessage::Done {
                        ok: false,
                        value: None,
                        writes: None,
                        error: Some(Value::String(b.to_string_js())),
                        during,
                    });
                }
            }
            _ => {}
        }
    });

    let setup = (|| -> Result<(JsHandle, JsHandle, JsHandle, JsHandle), String> {
        let bridge_handle = {
            let mut vm_ref = vm_shared.borrow_mut();
            vm_ref.as_mut().expect("VM alive during setup").new_bridge(bridge)?
        };
        let (api, settle, run, stalled) = {
            let mut vm_ref = vm_shared.borrow_mut();
            let vm_ref = vm_ref.as_mut().expect("VM alive during setup");
            let api = vm_ref
                .install_prelude(
                    bridge_handle,
                    &js_json_stringify(&serde_json::to_value(&options.data.data.tools).expect("tools")),
                    &js_json_stringify(&serde_json::to_value(&options.data.data.globals).expect("globals")),
                    &js_json_stringify(&to_store_json(&options.data.data.store)),
                )
                .map_err(|e| format!("{}: {}", e.name, e.message))?;
            let settle = vm_ref.get_prop(api, "settle")?;
            let run = vm_ref.get_prop(api, "run")?;
            let stalled = vm_ref.get_prop(api, "stalled")?;
            (api, settle, run, stalled)
        };

        if seq_state.borrow().clock.is_some() {
            let versions = {
                let mut vm_ref = vm_shared.borrow_mut();
                vm_ref.as_mut().expect("VM alive").versions()
            };
            (options.post)(WorkerToHostMessage::Started {
                fingerprint: Value::String(fingerprint(
                    &versions,
                    max_stack_size,
                    options.data.data.memory_limit_bytes,
                    options.interrupt_budget,
                )),
            });
        }

        let code = format!("(async (tools, console) => {{{}\n}})", options.data.data.code);
        let function = {
            let mut vm_ref = vm_shared.borrow_mut();
            match vm_ref.as_mut().expect("VM alive").eval_script(&code) {
                Ok(f) => f,
                Err(error) => {
                    (options.post)(WorkerToHostMessage::Done {
                        ok: false,
                        value: None,
                        writes: None,
                        error: Some(Value::String(describe_exception(
                            &error.name,
                            &error.message,
                            error.stack.as_deref(),
                        ))),
                        during: None,
                    });
                    return Ok((api, settle, run, stalled));
                }
            }
        };
        {
            let mut vm_ref = vm_shared.borrow_mut();
            let vm_ref = vm_ref.as_mut().expect("VM alive");
            vm_ref.call_run(run, api, function)?;
            drain(vm_ref, stalled, api, &options.should_interrupt)?;
        }
        if seq_state.borrow().clock.is_some() {
            let issued = report.borrow().issued;
            (options.post)(WorkerToHostMessage::Idle {
                seq: Value::from(0),
                issued: Value::from(issued),
            });
        }
        Ok((api, settle, run, stalled))
    })();

    let (api, settle, _run, stalled) = match setup {
        Ok(x) => x,
        Err(message) => {
            (options.post)(crash_message(&message));
            if let Some(mut vm) = vm_shared.borrow_mut().take() {
                vm.dispose();
            }
            return Ok(VmSession {
                deliver_fn: Box::new(|_| {}),
                dispose_fn: Box::new(|| {}),
            });
        }
    };
    let _ = (api, settle, stalled);

    let post = options.post.clone();
    let should_interrupt = options.should_interrupt.clone();
    let deliver_seq = seq_state.clone();
    let dispose_vm = vm_shared.clone();
    let deliver_fn = Box::new(move |message: HostToWorkerMessage| {
        if deliver_seq.borrow().disposed {
            return;
        }
        let applied = (|| -> Result<(), String> {
            if deliver_seq.borrow().clock.is_none() {
                let mut vm_ref = vm_shared.borrow_mut();
                let vm_ref = vm_ref.as_mut().expect("VM alive during deliver");
                apply(vm_ref, settle, api, &message)?;
                drain(vm_ref, stalled, api, &should_interrupt)?;
                return Ok(());
            }
            let seq = match &message.seq {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            {
                let mut st = deliver_seq.borrow_mut();
                let valid = seq.is_finite()
                    && seq.fract() == 0.0
                    && seq >= st.next_seq
                    && !st.early.iter().any(|(s, _)| *s == seq);
                if !valid {
                    return Err(format!(
                        "Result {} has sequence number {}, expected {} or later, once",
                        js_string_of(&message.id),
                        js_string_of(message.seq.as_ref().unwrap_or(&Value::Null)),
                        js_string_of(&Value::from(st.next_seq))
                    ));
                }
                st.early.push((seq, message));
            }
            loop {
                let next = {
                    let mut st = deliver_seq.borrow_mut();
                    let Some(idx) = st.early.iter().position(|(s, _)| *s == st.next_seq) else { break };
                    let (_, next) = st.early.remove(idx);
                    let now = match &next.now {
                        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
                        _ => None,
                    };
                    if let (Some(clock), Some(now)) = (st.clock.as_mut(), now) {
                        clock.now = clock.now.max(now);
                    }
                    next
                };
                report.borrow_mut().current = deliver_seq.borrow().next_seq;
                {
                    let mut vm_ref = vm_shared.borrow_mut();
                    let vm_ref = vm_ref.as_mut().expect("VM alive during deliver");
                    apply(vm_ref, settle, api, &next)?;
                    drain(vm_ref, stalled, api, &should_interrupt)?;
                }
                let issued = report.borrow().issued;
                post(WorkerToHostMessage::Idle {
                    seq: Value::from(deliver_seq.borrow().next_seq),
                    issued: Value::from(issued),
                });
                deliver_seq.borrow_mut().next_seq += 1.0;
            }
            Ok(())
        })();
        if let Err(message) = applied {
            post(crash_message(&message));
        }
    });
    let dispose_seq = seq_state.clone();
    Ok(VmSession {
        deliver_fn,
        dispose_fn: Box::new(move || {
            dispose_seq.borrow_mut().disposed = true;
            if let Some(mut vm) = dispose_vm.borrow_mut().take() {
                vm.dispose();
            }
        }),
    })
}

fn apply<V: QuickJsVm>(
    vm: &mut V,
    settle: JsHandle,
    api: JsHandle,
    message: &HostToWorkerMessage,
) -> Result<(), String> {
    let id = message.id.as_f64().unwrap_or(f64::NAN);
    let payload_owned;
    let payload = match &message.payload {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(other) => {
            payload_owned = js_string_of(other);
            Some(payload_owned.as_str())
        }
        None => None,
    };
    let properties = match &message.properties {
        Some(s) => Some(s.as_str()),
        None => None,
    };
    vm.call_settle(settle, api, id, message.ok, payload, properties)
}

fn to_store_json(store: &serde_json::Map<String, Value>) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in store {
        m.insert(k.clone(), v.clone());
    }
    Value::Object(m)
}

fn drain<V: QuickJsVm>(
    vm: &mut V,
    stalled: JsHandle,
    api: JsHandle,
    should_interrupt: &Rc<dyn Fn() -> bool>,
) -> Result<(), String> {
    let mut jobs: u32 = 0;
    while vm.job_pending() {
        if vm.execute_pending_job() < 0 {
            return Err("Promise job failed".to_string());
        }
        jobs += 1;
        if jobs % JOBS_PER_POLL == 0 && should_interrupt() {
            return Err("Execution interrupted".to_string());
        }
    }
    vm.call_stalled(stalled, api)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_and_prelude_hash() {
        assert_eq!(fnv1a(""), "811c9dc5");
        let mut h: u32 = 0x811c9dc5 ^ 0x61; // "a"
        h = h.wrapping_mul(0x01000193);
        assert_eq!(fnv1a("a"), format!("{h:08x}"));
        assert_eq!(prelude_hash(), fnv1a(PRELUDE_SOURCE));
    }

    #[test]
    fn mulberry32_deterministic() {
        let mut a = prng(42.0);
        let mut b = prng(42.0);
        for _ in 0..8 {
            assert_eq!(a(), b());
        }
        let mut c = prng(43.0);
        assert_ne!(a(), c());
        for _ in 0..64 {
            let v = c();
            assert!((0.0..4_294_967_296.0).contains(&v));
        }
    }

    #[test]
    fn describe_exception_and_fingerprint() {
        assert_eq!(
            describe_exception("SyntaxError", "oops", Some("  at f \n")),
            r#"{"name":"SyntaxError","message":"oops","stack":"SyntaxError: oops\n  at f"}"#
        );
        assert_eq!(
            describe_exception("Error", "", None),
            r#"{"name":"Error","message":"","stack":"Error"}"#
        );
        let mut versions = EngineVersions::new();
        versions.insert("quickjs-wasi".into(), "0.3.0".into());
        versions.insert("quickjs".into(), "2025-04-26".into());
        let fp = fingerprint(&versions, 262_144.0, None, Some(100_000.0));
        assert!(fp.starts_with("quickjs-wasi 0.3.0, quickjs 2025-04-26, prelude "));
        assert!(fp.contains(", deterministic 1, stack 262144, heap none, budget 100000"));
        assert!(fingerprint(&versions, 262_144.0, Some(1024.0), None).contains("heap 1024, budget none"));
    }
}
