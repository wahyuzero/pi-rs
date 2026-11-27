use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::execution::{CodemodeSandboxBase, LauncherSink, SandboxOptions, VmChannel, VmLauncher};
use crate::runtime::protocol::VmStartData;
use crate::runtime::protocol::{HostToWorkerMessage, VmStartData as StartDataAlias};

pub struct WorkerData {
    pub data: StartDataAlias,
    pub wasm: Rc<dyn crate::wasm::CodemodeWasmModule>,
    pub interrupt: Rc<dyn SharedInterruptFlag>,
}

pub trait SharedInterruptFlag {
    fn store_abort(&self);
}

pub trait WorkerHandle {
    fn on_message(&self, callback: Rc<dyn Fn(serde_json::Value)>);
    fn on_error(&self, callback: Rc<dyn Fn(Option<String>, String)>);
    fn once_exit(&self, callback: Rc<dyn Fn(Option<f64>)>);
    /// `worker.postMessage(message)`.
    fn post_message(&self, message: serde_json::Value);
    /// `worker.unref()`.
    fn unref(&self);
}

pub trait WorkerSpawner {
    fn spawn(&self, worker_data: WorkerData) -> Result<Rc<dyn WorkerHandle>, String>;
    fn terminate(&self, worker: &Rc<dyn WorkerHandle>);
}

pub struct HostLauncherOptions {
    pub wasm: Rc<dyn crate::wasm::CodemodeWasmModule>,
    pub spawner: Rc<dyn WorkerSpawner>,
}

/// `workerLauncher(options)` — launcher worker-thread.
pub fn worker_launcher(options: HostLauncherOptions) -> impl VmLauncher {
    HostLauncher { options }
}

struct HostLauncher {
    options: HostLauncherOptions,
}

impl VmLauncher for HostLauncher {
    fn launch(&self, data: &VmStartData, events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String> {
        let interrupt: Rc<dyn SharedInterruptFlag> = Rc::new(InterruptFlag::default());
        let worker_data = WorkerData {
            data: StartDataAlias {
                code: data.code.clone(),
                tools: data.tools.clone(),
                globals: data.globals.clone(),
                memory_limit_bytes: data.memory_limit_bytes,
                store: data.store.clone(),
                deterministic: data.deterministic,
            },
            wasm: self.options.wasm.clone(),
            interrupt: interrupt.clone(),
        };
        let worker = match self.options.spawner.spawn(worker_data) {
            Ok(w) => w,
            Err(error) => return Err(format!("Failed to start worker: {error}")),
        };
        {
            let sink = events.clone_box();
            worker.on_message(Rc::new(move |message| {
                if is_watch_report(&message) {
                    return;
                }
                sink.message(message);
            }));
        }
        {
            let sink = events.clone_box();
            worker.on_error(Rc::new(move |name, message| {
                sink.failure(crate::types::CodemodeError {
                    kind: "sandbox".into(),
                    name,
                    message: Some(serde_json::Value::String(message)),
                    stack: None,
                });
            }));
        }
        {
            let sink = events.clone_box();
            worker.once_exit(Rc::new(move |code| {
                sink.failure(crate::types::CodemodeError::new(
                    crate::types::ErrorKind::Sandbox,
                    format!(
                        "Worker exited with code {} before the script settled",
                        code.map(|c| crate::jscompat::js_string_of(&serde_json::Value::from(c)))
                            .unwrap_or_else(|| "null".into())
                    ),
                ));
            }));
        }
        let stop = {
            let flag = interrupt;
            let spawner = self.options.spawner.clone();
            let worker = worker.clone();
            move || {
                flag.store_abort();
                spawner.terminate(&worker);
                worker.unref();
            }
        };
        Ok(Rc::new(WorkerChannel { worker, stop: RefCell::new(Some(Box::new(stop))) }))
    }
}

fn is_watch_report(message: &serde_json::Value) -> bool {
    message
        .as_object()
        .map_or(false, |m| m.contains_key("watch:import") || m.contains_key("watch:require"))
}

#[derive(Default)]
struct InterruptFlag(Cell<bool>);

impl SharedInterruptFlag for InterruptFlag {
    fn store_abort(&self) {
        self.0.set(true);
    }
}

/// Channel worker: post = postMessage; stop = flag + terminate + unref.
struct WorkerChannel {
    worker: Rc<dyn WorkerHandle>,
    stop: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl VmChannel for WorkerChannel {
    fn post(&self, message: &HostToWorkerMessage) {
        self.worker.post_message(message.to_value());
    }

    fn stop(&self) -> Result<(), String> {
        if let Some(stop) = self.stop.borrow_mut().take() {
            stop();
        }
        Ok(())
    }
}

pub struct CodemodeSandbox {
    pub base: CodemodeSandboxBase,
}

impl CodemodeSandbox {
    pub fn new(options: SandboxOptions, launcher: HostLauncherOptions) -> Result<CodemodeSandbox, String> {
        Ok(CodemodeSandbox {
            base: CodemodeSandboxBase::new(options, Rc::new(worker_launcher(launcher)))?,
        })
    }
}
