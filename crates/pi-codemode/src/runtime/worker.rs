use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::engine::{EngineStartOptions, JsEngine};
use crate::runtime::host::WorkerData;
use crate::runtime::protocol::{HostToWorkerMessage, WorkerToHostMessage};

pub trait WorkerTransport {
    fn take_worker_data(&self) -> Option<WorkerData>;
    fn post_to_host(&self, message: WorkerToHostMessage);
    fn on_host_message(&self, callback: Rc<dyn Fn(HostToWorkerMessage)>);
    fn should_interrupt(&self) -> bool;
    fn notify_exit(&self);
}

pub fn worker_entry(transport: Rc<dyn WorkerTransport>, engine: Rc<dyn JsEngine>) {
    let Some(worker_data) = transport.take_worker_data() else {
        transport.notify_exit();
        return;
    };
    let poll = transport.clone_should_interrupt();
    let post: Rc<dyn Fn(WorkerToHostMessage)> = {
        let transport = transport.clone();
        Rc::new(move |message| transport.post_to_host(message))
    };
    let session = match engine.start(
        &worker_data.data,
        EngineStartOptions {
            max_stack_size: None,
            interrupt_budget: None,
            should_interrupt: poll,
            post,
        },
    ) {
        Ok(session) => RefCell::new(Some(session)),
        Err(_) => {
            transport.notify_exit();
            return;
        }
    };
    let session = Rc::new(session);
    transport.on_host_message(Rc::new(move |message: HostToWorkerMessage| {
        if let Some(session) = session.borrow_mut().as_mut() {
            session.deliver(message);
        }
    }));
}

trait CloneShouldInterrupt {
    fn clone_should_interrupt(&self) -> Rc<dyn Fn() -> bool>;
}

impl<T: WorkerTransport + 'static> CloneShouldInterrupt for Rc<T> {
    fn clone_should_interrupt(&self) -> Rc<dyn Fn() -> bool> {
        let transport = self.clone();
        Rc::new(move || transport.should_interrupt())
    }
}

impl CloneShouldInterrupt for Rc<dyn WorkerTransport> {
    fn clone_should_interrupt(&self) -> Rc<dyn Fn() -> bool> {
        let transport = self.clone();
        Rc::new(move || transport.should_interrupt())
    }
}
