use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::engine::{EngineSession, JsEngine};
use crate::runtime::execution::{CodemodeSandboxBase, LauncherSink, SandboxOptions, VmChannel, VmLauncher};
use crate::runtime::protocol::VmStartData;
use crate::runtime::protocol::{HostToWorkerMessage, WorkerToHostMessage};

pub const DEFAULT_INTERRUPT_BUDGET: f64 = 100_000.0;

pub const INLINE_MAX_STACK_SIZE: f64 = (256 * 1024) as f64;

pub struct InlineCodemodeSandboxOptions {
    pub base: SandboxOptions,
    pub interrupt_budget: Option<f64>,
}

impl Default for InlineCodemodeSandboxOptions {
    fn default() -> Self {
        InlineCodemodeSandboxOptions { base: SandboxOptions::default(), interrupt_budget: None }
    }
}

pub fn inline_launcher(engine: Rc<dyn JsEngine>, interrupt_budget: f64) -> impl VmLauncher {
    InlineLauncher { engine, interrupt_budget }
}

struct InlineLauncher {
    engine: Rc<dyn JsEngine>,
    interrupt_budget: f64,
}

impl VmLauncher for InlineLauncher {
    fn launch(&self, data: &VmStartData, events: &dyn LauncherSink) -> Result<Rc<dyn VmChannel>, String> {
        let stopped = Rc::new(Cell::new(false));
        let settled = Rc::new(Cell::new(false));
        let polls = Rc::new(Cell::new(0.0));
        let exhausted = Rc::new(Cell::new(false));
        let budget = self.interrupt_budget;

        let should_interrupt = {
            let stopped = stopped.clone();
            let settled = settled.clone();
            let polls = polls.clone();
            let exhausted = exhausted.clone();
            Rc::new(move || {
                if stopped.get() || settled.get() || exhausted.get() {
                    return true;
                }
                polls.set(polls.get() + 1.0);
                if polls.get() <= budget {
                    return false;
                }
                exhausted.set(true);
                true
            })
        };

        let post: Rc<dyn Fn(WorkerToHostMessage)> = {
            let stopped = stopped.clone();
            let settled = settled.clone();
            let exhausted = exhausted.clone();
            let sink = events.clone_box();
            Rc::new(move |message: WorkerToHostMessage| {
                let terminal = matches!(
                    &message,
                    WorkerToHostMessage::Done { .. } | WorkerToHostMessage::Crash { .. }
                );
                if terminal && settled.get() {
                    return;
                }
                if terminal {
                    settled.set(true);
                }
                let stopped = stopped.clone();
                let exhausted = exhausted.clone();
                let queued = sink.clone();
                sink.defer(Box::new(move || {
                    if stopped.get() {
                        return;
                    }
                    if exhausted.get() && terminal {
                        queued.failure(crate::types::CodemodeError::new(
                            crate::types::ErrorKind::Timeout,
                            format!("Execution exceeded its interrupt budget of {budget}"),
                        ));
                        return;
                    }
                    queued.message(worker_message_value(&message));
                }));
            })
        };

        let session = self.engine.start(
            data,
            crate::runtime::engine::EngineStartOptions {
                max_stack_size: Some(INLINE_MAX_STACK_SIZE),
                interrupt_budget: Some(self.interrupt_budget),
                should_interrupt,
                post,
            },
        )?;
        Ok(Rc::new(InlineChannel { session: RefCell::new(Some(session)), stopped }))
    }
}

fn worker_message_value(message: &WorkerToHostMessage) -> serde_json::Value {
    crate::runtime::engine::worker_to_host_value(message)
}

struct InlineChannel {
    session: RefCell<Option<Box<dyn EngineSession>>>,
    stopped: Rc<Cell<bool>>,
}

impl VmChannel for InlineChannel {
    fn post(&self, message: &HostToWorkerMessage) {
        if self.stopped.get() {
            return;
        }
        if let Some(session) = self.session.borrow_mut().as_mut() {
            session.deliver(message.clone());
        }
    }

    fn stop(&self) -> Result<(), String> {
        if self.stopped.get() {
            return Ok(());
        }
        self.stopped.set(true);
        if let Some(mut session) = self.session.borrow_mut().take() {
            session.dispose();
        }
        Ok(())
    }
}

pub struct InlineCodemodeSandbox {
    pub base: CodemodeSandboxBase,
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_INTERRUPT_BUDGET, INLINE_MAX_STACK_SIZE};

    #[test]
    fn constants_budget_and_stack() {
        assert_eq!(DEFAULT_INTERRUPT_BUDGET, 100_000.0);
        assert_eq!(INLINE_MAX_STACK_SIZE, (256 * 1024) as f64);
    }
}

impl InlineCodemodeSandbox {
    pub fn new(
        engine: Rc<dyn JsEngine>,
        options: InlineCodemodeSandboxOptions,
    ) -> Result<InlineCodemodeSandbox, String> {
        let budget = options.interrupt_budget.unwrap_or(DEFAULT_INTERRUPT_BUDGET);
        Ok(InlineCodemodeSandbox {
            base: CodemodeSandboxBase::new(options.base, Rc::new(inline_launcher(engine, budget)))?,
        })
    }
}
