use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::context::Context;
use crate::delta::tracker::{Draft, Tracker};
use crate::errors::ChordFailure;
use crate::types::Ctx;

/// `ReplicatedStateDelivery` (state.ts:9) — kind + sequence commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplicatedStateDelivery {
    Hydrate { sequence: u64 },
    Update { sequence: u64 },
}

impl ReplicatedStateDelivery {
    pub fn kind(&self) -> &'static str {
        match self {
            ReplicatedStateDelivery::Hydrate { .. } => "hydrate",
            ReplicatedStateDelivery::Update { .. } => "update",
        }
    }

    pub fn sequence(&self) -> u64 {
        match self {
            ReplicatedStateDelivery::Hydrate { sequence } | ReplicatedStateDelivery::Update { sequence } => {
                *sequence
            }
        }
    }
}

/// Listener state: `(value, context, delivery)`.
pub type StateListener = Rc<dyn Fn(&Value, &Context, ReplicatedStateDelivery)>;
pub type Unsubscribe = Box<dyn FnMut()>;

const MAX_PENDING: usize = 100;

fn assert_cursor(cursor: f64, kind: &str) -> Result<(), ChordFailure> {
    // Number.isSafeInteger (state.ts:382).
    let safe = cursor.is_finite() && cursor.fract() == 0.0 && cursor.abs() <= 9_007_199_254_740_991.0;
    if !safe {
        return Err(ChordFailure::Type(format!(
            "Replicated state source {} cursor must be a safe integer",
            kind
        )));
    }
    Ok(())
}

struct StateSubscriber {
    listener: StateListener,
    pending: RefCell<Vec<(Value, Context, ReplicatedStateDelivery)>>,
    running: RefCell<bool>,
    started: RefCell<bool>,
    closed: RefCell<bool>,
    report: Rc<dyn Fn(&ChordFailure)>,
}

impl StateSubscriber {
    fn new(listener: StateListener, report: Rc<dyn Fn(&ChordFailure)>) -> Rc<StateSubscriber> {
        Rc::new(StateSubscriber {
            listener,
            pending: RefCell::new(Vec::new()),
            running: RefCell::new(false),
            started: RefCell::new(false),
            closed: RefCell::new(false),
            report,
        })
    }

    fn push(&self, value: Value, context: Context, delivery: ReplicatedStateDelivery) {
        if *self.closed.borrow() {
            return;
        }
        let mut pending = self.pending.borrow_mut();
        if pending.len() == MAX_PENDING {
            let hydration = if *self.started.borrow() { None } else { pending.first().cloned() };
            pending.clear();
            if let Some(hydration) = hydration {
                pending.push(hydration);
            }
        }
        pending.push((value, context, delivery));
    }

    /// `drain()` (state.ts:126).
    fn drain(self: &Rc<Self>) {
        if *self.running.borrow() || *self.closed.borrow() {
            return;
        }
        *self.running.borrow_mut() = true;
        loop {
            let frame = self.pending.borrow_mut().first().cloned();
            let Some((value, context, delivery)) = frame else { break };
            self.pending.borrow_mut().remove(0);
            *self.started.borrow_mut() = true;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.listener)(&value, &context, delivery);
            }));
            if let Err(_) = result {
                (self.report)(&ChordFailure::Generic("listener threw".to_string()));
            }
        }
        *self.running.borrow_mut() = false;
    }

    /// `close()` (state.ts:154).
    fn close(&self) {
        *self.closed.borrow_mut() = true;
        self.pending.borrow_mut().clear();
    }
}

struct Publication {
    value: Value,
    sequence: u64,
    context: Context,
}

pub struct ReplicatedStatePublisher {
    listeners: RefCell<Vec<(Rc<StateSubscriber>, u64)>>,
    report: Rc<dyn Fn(&ChordFailure)>,
    publications: RefCell<Vec<Publication>>,
    value: RefCell<Value>,
    sequence: RefCell<u64>,
    delivering: RefCell<bool>,
}

impl ReplicatedStatePublisher {
    pub fn new(initial: Value, report: Rc<dyn Fn(&ChordFailure)>) -> Rc<ReplicatedStatePublisher> {
        Rc::new(ReplicatedStatePublisher {
            listeners: RefCell::new(Vec::new()),
            report,
            publications: RefCell::new(Vec::new()),
            value: RefCell::new(initial),
            sequence: RefCell::new(0),
            delivering: RefCell::new(false),
        })
    }

    /// `publisher.value`.
    pub fn value(&self) -> Value {
        self.value.borrow().clone()
    }

    /// `snapshot()` (state.ts:197).
    pub fn snapshot(&self) -> (Value, u64) {
        (self.value.borrow().clone(), *self.sequence.borrow())
    }

    pub fn subscribe(&self, listener: StateListener, background: &Context) -> Unsubscribe {
        let (value, sequence) = self.snapshot();
        let subscriber = StateSubscriber::new(listener, self.report.clone());
        self.listeners.borrow_mut().push((subscriber.clone(), sequence));
        subscriber.push(value, background.clone(), ReplicatedStateDelivery::Hydrate { sequence });
        subscriber.drain();
        let listeners = self.listeners.clone();
        let weak = Rc::downgrade(&subscriber);
        Box::new(move || {
            subscriber.close();
            listeners.borrow_mut().retain(|(sub, _)| {
                weak.upgrade().map(|w| !Rc::ptr_eq(&w, sub)).unwrap_or(true)
            });
        })
    }

    pub fn publish(&self, value: Value, context: &Context) {
        *self.value.borrow_mut() = value.clone();
        let sequence = {
            let mut seq = self.sequence.borrow_mut();
            *seq += 1;
            *seq
        };
        self.publications.borrow_mut().push(Publication { value, sequence, context: context.clone() });
        if *self.delivering.borrow() {
            return;
        }
        *self.delivering.borrow_mut() = true;
        loop {
            let publication = self.publications.borrow_mut().first().map(|p| (p.value.clone(), p.sequence, p.context.clone()));
            let Some((value, sequence, context)) = publication else { break };
            self.publications.borrow_mut().remove(0);
            let delivery = ReplicatedStateDelivery::Update { sequence };
            for (subscriber, hydrated_sequence) in self.listeners.borrow().clone() {
                if sequence <= hydrated_sequence {
                    continue;
                }
                subscriber.push(value.clone(), context.clone(), delivery);
                subscriber.drain();
            }
        }
        *self.delivering.borrow_mut() = false;
    }
}

pub struct MutableReplicatedState {
    tracker: Tracker,
    publisher: Rc<ReplicatedStatePublisher>,
    background: Context,
    changing: RefCell<bool>,
}

impl MutableReplicatedState {
    /// `replicated_state(initial)` (state.ts:412).
    pub fn new(
        initial: Value,
        report: Rc<dyn Fn(&ChordFailure)>,
        background: Context,
    ) -> Result<Rc<MutableReplicatedState>, ChordFailure> {
        let tracker = Tracker::new(initial)?;
        let publisher = ReplicatedStatePublisher::new(tracker.value(), report);
        Ok(Rc::new(MutableReplicatedState {
            tracker,
            publisher,
            background,
            changing: RefCell::new(false),
        }))
    }

    /// `state.value`.
    pub fn value(&self) -> Value {
        self.tracker.value()
    }

    pub fn change(
        &self,
        _context: &Ctx,
        mutate: impl FnOnce(&Draft) -> Result<(), ChordFailure>,
    ) -> Result<(), ChordFailure> {
        if *self.changing.borrow() {
            return Err(ChordFailure::Generic(
                "Replicated state cannot be changed reentrantly from a change callback".to_string(),
            ));
        }
        *self.changing.borrow_mut() = true;
        let outcome = (|| -> Result<crate::delta::tracker::Prepared, ChordFailure> {
            let change = self.tracker.begin_change();
            let draft = change.draft()?;
            let result = mutate(&draft);
            match result {
                Err(error) => {
                    change.abort();
                    return Err(error);
                }
                Ok(()) => {}
            }
            match change.prepare() {
                Ok(prepared) => Ok(prepared),
                Err(error) => Err(error),
            }
        })();
        *self.changing.borrow_mut() = false;
        let prepared = outcome?;
        let publishes = !prepared.ops.is_empty();
        let published_value = prepared.value.clone();
        self.tracker.adopt(prepared)?;
        if publishes {
            self.publisher.publish(published_value, &self.background);
        }
        Ok(())
    }

    /// `state.replace(context, value)` (state.ts:280).
    pub fn replace(&self, context: &Ctx, value: Value) -> Result<(), ChordFailure> {
        if *self.changing.borrow() {
            return Err(ChordFailure::Generic(
                "Replicated state cannot be replaced from a change callback".to_string(),
            ));
        }
        let prepared = self.tracker.prepare_replace(value)?;
        let publishes = !prepared.ops.is_empty();
        let published_value = prepared.value.clone();
        self.tracker.adopt(prepared)?;
        if publishes {
            self.publisher.publish(published_value, &self.background);
        }
        let _ = context;
        Ok(())
    }

    /// `state.subscribe(listener)`.
    pub fn subscribe(&self, listener: StateListener) -> Unsubscribe {
        self.publisher.subscribe(listener, &self.background)
    }
}

/// `AttachedReplicatedState`
pub struct AttachedReplicatedState {
    publisher: Rc<ReplicatedStatePublisher>,
    disposed: RefCell<bool>,
    cursor: RefCell<f64>,
    report: Rc<dyn Fn(&ChordFailure)>,
    dispose_sink: RefCell<Option<Box<dyn Fn()>>>,
    background: Context,
}

impl AttachedReplicatedState {
    pub fn attach(
        snapshot: (Value, f64),
        report: Rc<dyn Fn(&ChordFailure)>,
        background: Context,
    ) -> Result<Rc<AttachedReplicatedState>, ChordFailure> {
        let (value, cursor) = snapshot;
        assert_cursor(cursor, "snapshot")?;
        Ok(Rc::new(AttachedReplicatedState {
            publisher: ReplicatedStatePublisher::new(value, report.clone()),
            disposed: RefCell::new(false),
            cursor: RefCell::new(cursor),
            report,
            dispose_sink: RefCell::new(None),
            background,
        }))
    }

    /// `state.value`.
    pub fn value(&self) -> Value {
        self.publisher.value()
    }

    /// `state.subscribe(listener)`.
    pub fn subscribe(&self, listener: StateListener, background: &Context) -> Unsubscribe {
        self.publisher.subscribe(listener, background)
    }

    pub fn receive(&self, cursor: f64, value: Value, context: &Context) {
        let _ = &self.background;
        if *self.disposed.borrow() {
            return;
        }
        let outcome = (|| -> Result<(), ChordFailure> {
            assert_cursor(cursor, "frame")?;
            let expected = *self.cursor.borrow() + 1.0;
            if cursor != expected {
                return Err(ChordFailure::Generic(format!(
                    "Replicated state source cursor has a gap: expected {}, received {}",
                    crate::jscompat::js_number_to_string(expected),
                    crate::jscompat::js_number_to_string(cursor)
                )));
            }
            *self.cursor.borrow_mut() = cursor;
            self.publisher.publish(value, context);
            Ok(())
        })();
        if let Err(error) = outcome {
            self.fail(error);
        }
    }

    fn fail(&self, error: ChordFailure) {
        if *self.disposed.borrow() {
            return;
        }
        *self.disposed.borrow_mut() = true;
        if let Some(dispose) = self.dispose_sink.borrow_mut().take() {
            dispose();
        }
        (self.report)(&error);
    }

    pub fn dispose(&self) {
        if *self.disposed.borrow() {
            return;
        }
        *self.disposed.borrow_mut() = true;
        if let Some(dispose) = self.dispose_sink.borrow_mut().take() {
            dispose();
        }
    }

    pub fn set_dispose_sink(&self, sink: Box<dyn Fn()>) {
        *self.dispose_sink.borrow_mut() = Some(sink);
    }
}

pub fn replicated_state(
    initial: Value,
    report: Rc<dyn Fn(&ChordFailure)>,
    background: Context,
) -> Result<Rc<MutableReplicatedState>, ChordFailure> {
    MutableReplicatedState::new(initial, report, background)
}

pub trait ReplicatedStateSource {
    fn attach(&self) -> Result<(Value, f64), ChordFailure>;
}
