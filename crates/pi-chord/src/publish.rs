use std::cell::RefCell;
use std::rc::Rc;

type Task = Rc<dyn Fn()>;

#[derive(Default)]
pub struct PublicationQueue {
    queue: RefCell<Vec<Task>>,
    held: RefCell<u32>,
    draining: RefCell<bool>,
}

impl PublicationQueue {
    pub fn new() -> Rc<PublicationQueue> {
        Rc::new(PublicationQueue::default())
    }

    pub fn enqueue(&self, task: Task) {
        self.queue.borrow_mut().push(task);
        self.drain();
    }

    pub fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        *self.held.borrow_mut() += 1;
        let result = f();
        *self.held.borrow_mut() -= 1;
        self.drain();
        result
    }

    /// `drain()` (publish.ts:31).
    fn drain(&self) {
        if *self.draining.borrow() || *self.held.borrow() > 0 {
            return;
        }
        *self.draining.borrow_mut() = true;
        loop {
            let task = self.queue.borrow_mut().first().cloned();
            let Some(task) = task else { break };
            self.queue.borrow_mut().remove(0);
            task();
        }
        *self.draining.borrow_mut() = false;
    }
}
