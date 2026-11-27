use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::Value;

use crate::context::{background_context, without_abort_signal, AbortState, Context};
use crate::delta::pending::{PendingOps, PendingTake};
use crate::delta::Op;
use crate::errors::ChordFailure;

#[derive(Clone, Debug, PartialEq)]
pub enum WatchEnd {
    Stopped,
    Cancelled,
    Retired,
    Ended,
    ListenerError { error: String },
    Failed { error: String },
}

impl WatchEnd {
    pub fn to_json(&self) -> Value {
        match self {
            WatchEnd::Stopped => serde_json::json!({ "reason": "stopped" }),
            WatchEnd::Cancelled => serde_json::json!({ "reason": "cancelled" }),
            WatchEnd::Retired => serde_json::json!({ "reason": "retired" }),
            WatchEnd::Ended => serde_json::json!({ "reason": "ended" }),
            WatchEnd::ListenerError { error } => {
                serde_json::json!({ "reason": "listener_error", "error": error })
            }
            WatchEnd::Failed { error } => serde_json::json!({ "reason": "failed", "error": error }),
        }
    }
}

pub type WatchListener = Rc<RefCell<dyn FnMut(&Value, &[Op], &Context) -> Result<(), String>>>;
/// `NativeWatchListener` — `(value, context) => Promise`.
pub type NativeWatchListener = Rc<RefCell<dyn FnMut(&Value, &Context) -> Result<(), String>>>;

pub type Detach = Box<dyn Fn()>;
pub type Report = Box<dyn Fn(&str)>;

struct Lifecycle {
    detach: Option<Detach>,
    report: Option<Report>,
    value: Value,
    started: bool,
    scheduled: bool,
    running: bool,
    end: Option<WatchEnd>,
    cancellation_installed: bool,
}

impl Lifecycle {
    fn open(&self) -> bool {
        self.end.is_none()
    }

    fn terminate(&mut self, end: WatchEnd) -> (Option<Detach>, bool) {
        if self.end.is_some() {
            return (None, false);
        }
        self.end = Some(end);
        self.scheduled = false;
        let detach = self.detach.take();
        (detach, true)
    }
}

struct WatchInner {
    lifecycle: RefCell<Lifecycle>,
    listener: RefCell<Option<WatchListener>>,
    ops: RefCell<PendingOps>,
    newest: RefCell<Option<(Value, Context)>>,
    retiring: Cell<bool>,
}

pub struct Watch {
    inner: Rc<WatchInner>,
}

impl Watch {
    /// `new Watch(value, detach, report)`.
    pub fn new(value: Value, detach: Option<Detach>, report: Option<Report>) -> Watch {
        Watch {
            inner: Rc::new(WatchInner {
                lifecycle: RefCell::new(Lifecycle {
                    detach,
                    report,
                    value,
                    started: false,
                    scheduled: false,
                    running: false,
                    end: None,
                    cancellation_installed: false,
                }),
                listener: RefCell::new(None),
                ops: RefCell::new(PendingOps::new()),
                newest: RefCell::new(None),
                retiring: Cell::new(false),
            }),
        }
    }

    pub fn value(&self) -> Value {
        self.inner.lifecycle.borrow().value.clone()
    }

    pub fn closed(&self) -> Option<WatchEnd> {
        self.inner.lifecycle.borrow().end.clone()
    }

    pub fn start(&self, listener: WatchListener) -> Result<(), ChordFailure> {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.started {
            return Err(ChordFailure::Generic("Watch is already started".to_string()));
        }
        if lifecycle.end.is_some() {
            return Err(ChordFailure::Generic("Watch is stopped".to_string()));
        }
        lifecycle.started = true;
        *self.inner.listener.borrow_mut() = Some(listener);
        drop(lifecycle);
        self.schedule();
        Ok(())
    }

    pub fn stop(&self) -> WatchEnd {
        self.terminate(WatchEnd::Stopped);
        self.closed().expect("terminate sets end")
    }

    pub fn observe_cancellation(&self, signal: &AbortState) -> Result<(), ChordFailure> {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.cancellation_installed {
            return Err(ChordFailure::Generic(
                "Watch cancellation is already installed".to_string(),
            ));
        }
        lifecycle.cancellation_installed = true;
        if lifecycle.end.is_some() {
            return Ok(());
        }
        if signal.aborted {
            drop(lifecycle);
            self.cancel();
        }
        Ok(())
    }

    pub fn cancel(&self) {
        self.terminate(WatchEnd::Cancelled);
    }

    pub fn end(&self, failure: Option<String>) {
        match failure {
            None => self.terminate(WatchEnd::Ended),
            Some(error) => self.terminate(WatchEnd::Failed { error }),
        }
    }

    pub fn advance(&self, value: Value, ops: &[Op], context: Context) {
        let lifecycle = self.inner.lifecycle.borrow();
        if !lifecycle.open() || self.inner.retiring.get() {
            return;
        }
        self.inner.ops.borrow_mut().push(ops);
        *self.inner.newest.borrow_mut() = Some((value, context));
        drop(lifecycle);
        self.pending();
    }

    pub fn retire(&self, context: Context) {
        let lifecycle = self.inner.lifecycle.borrow();
        if !lifecycle.open() || self.inner.retiring.get() {
            return;
        }
        self.inner.retiring.set(true);
        self.inner.ops.borrow_mut().push(&[Op::Replace(Value::Null)]);
        *self.inner.newest.borrow_mut() = Some((Value::Null, context));
        drop(lifecycle);
        self.pending();
    }

    fn pending(&self) {
        if self.inner.lifecycle.borrow().started {
            self.schedule();
        }
    }

    fn schedule(&self) {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.scheduled || lifecycle.running || lifecycle.end.is_some() {
            return;
        }
        lifecycle.scheduled = true;
    }

    pub fn pump(&self) {
        {
            let lifecycle = self.inner.lifecycle.borrow();
            if !lifecycle.scheduled {
                return;
            }
        }
        self.inner.lifecycle.borrow_mut().scheduled = false;
        self.drain();
    }

    fn drain(&self) {
        {
            let lifecycle = self.inner.lifecycle.borrow();
            if lifecycle.running || lifecycle.end.is_some() || !lifecycle.started {
                return;
            }
        }
        self.inner.lifecycle.borrow_mut().running = true;
        loop {
            if self.inner.lifecycle.borrow().end.is_some() {
                break;
            }
            let listener = self.inner.listener.borrow().clone();
            let Some(listener) = listener else { break };
            let Some(delivery) = self.next() else { break };
            self.inner.lifecycle.borrow_mut().value = delivery.0.clone();
            let outcome = {
                let delivery_context = without_abort_signal(delivery.2.clone());
                let mut listener = listener.borrow_mut();
                listener(&delivery.0, &delivery.1, &delivery_context)
            };
            match outcome {
                Err(error) => {
                    if self.inner.lifecycle.borrow().end.is_none() {
                        if let Some(report) = &self.inner.lifecycle.borrow().report {
                            report(&error);
                        }
                        self.terminate(WatchEnd::ListenerError { error });
                    }
                    break;
                }
                Ok(()) => {}
            }
            if self.inner.retiring.get() {
                self.terminate(WatchEnd::Retired);
                break;
            }
        }
        self.inner.lifecycle.borrow_mut().running = false;
    }

    fn next(&self) -> Option<(Value, Vec<Op>, Context)> {
        let (value, context) = self.inner.newest.borrow_mut().take()?;
        let batch = self.inner.ops.borrow_mut().take();
        let ops = match batch {
            PendingTake::Ops { ops } => ops,
            PendingTake::Replace => vec![Op::Replace(value.clone())],
        };
        Some((value, ops, context))
    }

    fn release(&self) {
        self.inner.ops.borrow_mut().take();
        *self.inner.newest.borrow_mut() = None;
    }

    fn terminate(&self, end: WatchEnd) {
        let (detach, terminated) = {
            let mut lifecycle = self.inner.lifecycle.borrow_mut();
            lifecycle.terminate(end)
        };
        if !terminated {
            return;
        }
        self.release();
        *self.inner.listener.borrow_mut() = None;
        if let Some(detach) = detach {
            detach();
        }
    }
}

pub const MAX_PENDING_NATIVE_VALUES: usize = 100;

struct NativeWatchInner {
    lifecycle: RefCell<Lifecycle>,
    listener: RefCell<Option<NativeWatchListener>>,
    pending: RefCell<Vec<(Value, Context)>>,
    replace: RefCell<Option<Box<dyn Fn() -> Value>>>,
}

pub struct NativeWatch {
    inner: Rc<NativeWatchInner>,
}

impl NativeWatch {
    /// `new NativeWatch(value, detach, report, replace?)`.
    pub fn new(
        value: Value,
        detach: Option<Detach>,
        report: Option<Report>,
        replace: Option<Box<dyn Fn() -> Value>>,
    ) -> NativeWatch {
        NativeWatch {
            inner: Rc::new(NativeWatchInner {
                lifecycle: RefCell::new(Lifecycle {
                    detach,
                    report,
                    value,
                    started: false,
                    scheduled: false,
                    running: false,
                    end: None,
                    cancellation_installed: false,
                }),
                listener: RefCell::new(None),
                pending: RefCell::new(Vec::new()),
                replace: RefCell::new(replace),
            }),
        }
    }

    pub fn value(&self) -> Value {
        self.inner.lifecycle.borrow().value.clone()
    }

    pub fn closed(&self) -> Option<WatchEnd> {
        self.inner.lifecycle.borrow().end.clone()
    }

    pub fn start(&self, listener: NativeWatchListener) -> Result<(), ChordFailure> {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.started {
            return Err(ChordFailure::Generic("Watch is already started".to_string()));
        }
        if lifecycle.end.is_some() {
            return Err(ChordFailure::Generic("Watch is stopped".to_string()));
        }
        lifecycle.started = true;
        *self.inner.listener.borrow_mut() = Some(listener);
        drop(lifecycle);
        self.schedule();
        Ok(())
    }

    pub fn stop(&self) -> WatchEnd {
        self.terminate(WatchEnd::Stopped);
        self.closed().expect("terminate sets end")
    }

    pub fn observe_cancellation(&self, signal: &AbortState) -> Result<(), ChordFailure> {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.cancellation_installed {
            return Err(ChordFailure::Generic(
                "Watch cancellation is already installed".to_string(),
            ));
        }
        lifecycle.cancellation_installed = true;
        if lifecycle.end.is_some() {
            return Ok(());
        }
        if signal.aborted {
            drop(lifecycle);
            self.cancel();
        }
        Ok(())
    }

    pub fn cancel(&self) {
        self.terminate(WatchEnd::Cancelled);
    }

    pub fn end(&self, failure: Option<String>) {
        match failure {
            None => self.terminate(WatchEnd::Ended),
            Some(error) => self.terminate(WatchEnd::Failed { error }),
        }
    }

    pub fn advance(&self, value: Value, context: Context) {
        let open = self.inner.lifecycle.borrow().open();
        if !open {
            return;
        }
        {
            let mut pending = self.inner.pending.borrow_mut();
            if pending.len() < MAX_PENDING_NATIVE_VALUES {
                pending.push((value, context));
            } else {
                pending.clear();
                let replacement = match &*self.inner.replace.borrow() {
                    Some(replace) => replace(),
                    None => value,
                };
                pending.push((replacement, context));
            }
        }
        self.pending();
    }

    fn pending(&self) {
        if self.inner.lifecycle.borrow().started {
            self.schedule();
        }
    }

    fn schedule(&self) {
        let mut lifecycle = self.inner.lifecycle.borrow_mut();
        if lifecycle.scheduled || lifecycle.running || lifecycle.end.is_some() {
            return;
        }
        lifecycle.scheduled = true;
    }

    pub fn pump(&self) {
        {
            let lifecycle = self.inner.lifecycle.borrow();
            if !lifecycle.scheduled {
                return;
            }
        }
        self.inner.lifecycle.borrow_mut().scheduled = false;
        self.drain();
    }

    fn drain(&self) {
        {
            let lifecycle = self.inner.lifecycle.borrow();
            if lifecycle.running || lifecycle.end.is_some() || !lifecycle.started {
                return;
            }
        }
        self.inner.lifecycle.borrow_mut().running = true;
        loop {
            if self.inner.lifecycle.borrow().end.is_some() {
                break;
            }
            let listener = self.inner.listener.borrow().clone();
            let Some(listener) = listener else { break };
            let Some(delivery) = self.inner.pending.borrow_mut().first().cloned() else {
                break;
            };
            self.inner.pending.borrow_mut().remove(0);
            self.inner.lifecycle.borrow_mut().value = delivery.0.clone();
            let outcome = {
                let delivery_context = without_abort_signal(delivery.1.clone());
                let mut listener = listener.borrow_mut();
                listener(&delivery.0, &delivery_context)
            };
            match outcome {
                Err(error) => {
                    if self.inner.lifecycle.borrow().end.is_none() {
                        if let Some(report) = &self.inner.lifecycle.borrow().report {
                            report(&error);
                        }
                        self.terminate(WatchEnd::ListenerError { error });
                    }
                    break;
                }
                Ok(()) => {}
            }
        }
        self.inner.lifecycle.borrow_mut().running = false;
    }

    fn terminate(&self, end: WatchEnd) {
        let (detach, terminated) = {
            let mut lifecycle = self.inner.lifecycle.borrow_mut();
            lifecycle.terminate(end)
        };
        if !terminated {
            return;
        }
        self.inner.pending.borrow_mut().clear();
        *self.inner.replace.borrow_mut() = None;
        *self.inner.listener.borrow_mut() = None;
        if let Some(detach) = detach {
            detach();
        }
    }
}

pub fn watch_context() -> Context {
    background_context()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delta::index::{assert_valid_op, op_to_json};
    use serde_json::json;

    #[test]
    fn watch_two_frame_folded_one_call_and_retired() {
        let watch = Watch::new(json!(0), None, None);
        let deliveries: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let deliveries = Rc::clone(&deliveries);
            watch
                .start(Rc::new(RefCell::new(
                    move |value: &Value, ops: &[Op], _ctx: &Context| {
                        deliveries.borrow_mut().push(json!({
                            "value": value,
                            "ops": ops.iter().map(op_to_json).collect::<Vec<_>>(),
                        }));
                        Ok(())
                    },
                )))
                .unwrap();
        }
        assert!(deliveries.borrow().is_empty());
        watch.advance(json!(2), &[assert_valid_op(&json!(["s", ["a"], 2])).unwrap()], watch_context());
        watch.advance(json!(3), &[assert_valid_op(&json!(["s", ["a"], 3])).unwrap()], watch_context());
        watch.pump();
        assert_eq!(deliveries.borrow().len(), 1);
        assert_eq!(deliveries.borrow()[0]["value"], json!(3));
        assert_eq!(deliveries.borrow()[0]["ops"], json!([["s", ["a"], 3]]));
        watch.retire(watch_context());
        watch.pump();
        assert_eq!(deliveries.borrow()[1]["ops"], json!([["r", null]]));
        assert_eq!(watch.closed(), Some(WatchEnd::Retired));
        assert_eq!(watch.value(), json!(null));
    }

    #[test]
    fn watch_listener_error_reported_and_ends() {
        let reports: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let watcher = {
            let reports = Rc::clone(&reports);
            Watch::new(
                json!(0),
                None,
                Some(Box::new(move |error: &str| {
                    reports.borrow_mut().push(error.to_string());
                })),
            )
        };
        watcher
            .start(Rc::new(RefCell::new(
                |_value: &Value, _ops: &[Op], _ctx: &Context| Err("boom".to_string()),
            )))
            .unwrap();
        watcher.advance(json!(1), &[], watch_context());
        watcher.pump();
        assert_eq!(
            watcher.closed(),
            Some(WatchEnd::ListenerError { error: "boom".to_string() })
        );
        assert_eq!(reports.borrow().clone(), vec!["boom".to_string()]);
        watcher.advance(json!(2), &[], watch_context());
        watcher.pump();
    }

    #[test]
    fn native_watch_hundred_more_collapses_to_replace() {
        let watch = NativeWatch::new(
            json!(0),
            None,
            None,
            Some(Box::new(|| json!("REPL"))),
        );
        let deliveries: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let deliveries = Rc::clone(&deliveries);
            watch
                .start(Rc::new(RefCell::new(move |value: &Value, _ctx: &Context| {
                    deliveries.borrow_mut().push(json!({ "value": value }));
                    Ok(())
                })))
                .unwrap();
        }
        for i in 1..=101 {
            watch.advance(json!(i), watch_context());
        }
        watch.pump();
        assert_eq!(deliveries.borrow().clone(), vec![json!({ "value": "REPL" })]);
        assert_eq!(watch.closed(), None);
        assert_eq!(watch.stop(), WatchEnd::Stopped);
        assert_eq!(watch.stop(), WatchEnd::Stopped);
    }

    #[test]
    fn watch_start_double_and_observe_cancellation() {
        let watch = Watch::new(json!(0), None, None);
        watch.start(Rc::new(RefCell::new(|_: &Value, _: &[Op], _: &Context| Ok(())))).unwrap();
        let twice = watch.start(Rc::new(RefCell::new(|_: &Value, _: &[Op], _: &Context| Ok(()))));
        assert_eq!(twice.unwrap_err().message(), "Watch is already started");
        let aborted = AbortState { aborted: true, reason: None };
        watch.observe_cancellation(&aborted).unwrap();
        assert_eq!(watch.closed(), Some(WatchEnd::Cancelled));
        let again = watch.observe_cancellation(&aborted);
        assert_eq!(
            again.unwrap_err().message(),
            "Watch cancellation is already installed"
        );
    }
}
