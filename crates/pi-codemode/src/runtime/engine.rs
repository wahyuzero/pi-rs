use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::execution::VmChannel;
use crate::runtime::protocol::VmStartData;
use crate::runtime::protocol::{HostToWorkerMessage, WorkerToHostMessage};
use crate::runtime::vm::{QuickJsVm, VmCreateOptions, VmRunData, VmSession, StartVmOptions};

pub struct EngineStartOptions {
    pub max_stack_size: Option<f64>,
    pub interrupt_budget: Option<f64>,
    pub should_interrupt: Rc<dyn Fn() -> bool>,
    pub post: Rc<dyn Fn(WorkerToHostMessage)>,
}

pub trait EngineSession {
    fn deliver(&mut self, message: HostToWorkerMessage);
    fn dispose(&mut self);
}

pub trait JsEngine {
    fn start(&self, data: &VmStartData, options: EngineStartOptions) -> Result<Box<dyn EngineSession>, String>;
}

pub struct SessionChannel {
    session: RefCell<Option<Box<dyn EngineSession>>>,
}

impl SessionChannel {
    pub fn new(session: Box<dyn EngineSession>) -> SessionChannel {
        SessionChannel { session: RefCell::new(Some(session)) }
    }
}

impl VmChannel for SessionChannel {
    fn post(&self, message: &HostToWorkerMessage) {
        if let Some(session) = self.session.borrow_mut().as_mut() {
            session.deliver(message.clone());
        }
    }

    fn stop(&self) -> Result<(), String> {
        if let Some(mut session) = self.session.borrow_mut().take() {
            session.dispose();
        }
        Ok(())
    }
}

pub struct WasmEngine<V: QuickJsVm + 'static> {
    pub wasm: Rc<dyn crate::wasm::CodemodeWasmModule>,
    pub create_vm: Rc<dyn Fn(VmCreateOptions) -> Result<V, String>>,
}

impl<V: QuickJsVm + 'static> JsEngine for WasmEngine<V> {
    fn start(&self, data: &VmStartData, options: EngineStartOptions) -> Result<Box<dyn EngineSession>, String> {
        let create_vm = self.create_vm.clone();
        let session: VmSession = crate::runtime::vm::start_vm(StartVmOptions {
            data: VmRunData { data: data.clone(), wasm: self.wasm.clone() },
            max_stack_size: options.max_stack_size,
            interrupt_budget: options.interrupt_budget,
            post: options.post,
            should_interrupt: options.should_interrupt,
            create_vm: Box::new(move |create_options| (create_vm)(create_options)),
        })?;
        Ok(Box::new(OwnedSession { session: RefCell::new(Some(session)) }))
    }
}

struct OwnedSession {
    session: RefCell<Option<VmSession>>,
}

impl EngineSession for OwnedSession {
    fn deliver(&mut self, message: HostToWorkerMessage) {
        if let Some(session) = self.session.borrow_mut().as_mut() {
            session.deliver(message);
        }
    }

    fn dispose(&mut self) {
        if let Some(mut session) = self.session.borrow_mut().take() {
            session.dispose();
        }
    }
}

pub fn worker_to_host_value(message: &WorkerToHostMessage) -> serde_json::Value {
    use serde_json::{Map, Value};
    let mut m = Map::new();
    match message {
        WorkerToHostMessage::Call { id, target, name, args } => {
            m.insert("type".into(), Value::String("call".into()));
            m.insert("id".into(), id.clone());
            m.insert("target".into(), target.clone());
            m.insert("name".into(), name.clone());
            if let Some(args) = args {
                m.insert("args".into(), args.clone());
            }
        }
        WorkerToHostMessage::Output { item } => {
            m.insert("type".into(), Value::String("output".into()));
            if let Some(item) = item {
                m.insert("item".into(), item.clone());
            }
        }
        WorkerToHostMessage::Done { ok, value, writes, error, during } => {
            m.insert("type".into(), Value::String("done".into()));
            m.insert("ok".into(), Value::Bool(*ok));
            if let Some(v) = value {
                m.insert("value".into(), v.clone());
            }
            if let Some(w) = writes {
                m.insert("writes".into(), w.clone());
            }
            if let Some(e) = error {
                m.insert("error".into(), e.clone());
            }
            if let Some(d) = during {
                m.insert("during".into(), d.clone());
            }
        }
        WorkerToHostMessage::Crash { message } => {
            m.insert("type".into(), Value::String("crash".into()));
            if let Some(m2) = message {
                m.insert("message".into(), m2.clone());
            }
        }
        WorkerToHostMessage::Started { fingerprint } => {
            m.insert("type".into(), Value::String("started".into()));
            m.insert("fingerprint".into(), fingerprint.clone());
        }
        WorkerToHostMessage::Idle { seq, issued } => {
            m.insert("type".into(), Value::String("idle".into()));
            m.insert("seq".into(), seq.clone());
            m.insert("issued".into(), issued.clone());
        }
    }
    Value::Object(m)
}
