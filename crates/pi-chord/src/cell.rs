use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::delta::index::{op_to_json, Op, Seg};
use crate::delta::tracker::{Draft, Prepared, Tracker};
use crate::errors::{ChordError, ChordErrorCode, ChordFailure};
use crate::publish::PublicationQueue;
use crate::schema::assert_valid;
use crate::types::{Ctx, StateEvent};

pub const HYDRATION: &str = "chord.hydration";

/// `SourceOptions` (cell.ts:8).
#[derive(Clone)]
pub struct SourceOptions {
    pub dev: bool,
    pub report: Rc<dyn Fn(&ChordFailure)>,
}

pub type WriteGuard = Box<dyn Fn(&Ctx) -> Result<(), ChordFailure>>;

pub type Listener<T> = Rc<RefCell<dyn FnMut(&T)>>;
pub type Unsubscribe = Box<dyn FnMut()>;

fn call_report(listener: &Listener<Value>, value: &Value, report: &Rc<dyn Fn(&ChordFailure)>) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (listener.borrow_mut())(value);
    }));
    if result.is_err() {
        report(&ChordFailure::Generic("listener threw".to_string()));
    }
}

fn call_event_report(
    listener: &Listener<StateEvent>,
    event: &StateEvent,
    report: &Rc<dyn Fn(&ChordFailure)>,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (listener.borrow_mut())(event);
    }));
    if result.is_err() {
        report(&ChordFailure::Generic("listener threw".to_string()));
    }
}

pub struct Fanout {
    values: RefCell<Vec<(usize, Listener<Value>)>>,
    events: RefCell<Vec<(usize, Listener<StateEvent>)>>,
    next_id: std::cell::Cell<usize>,
    report: Rc<dyn Fn(&ChordFailure)>,
}

impl Fanout {
    pub fn new(report: Rc<dyn Fn(&ChordFailure)>) -> Fanout {
        Fanout {
            values: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
            next_id: std::cell::Cell::new(0),
            report,
        }
    }

    pub fn subscribe(&self, listener: Listener<Value>, current: &Value) -> Unsubscribe {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.values.borrow_mut().push((id, listener.clone()));
        call_report(&listener, current, &self.report);
        let values = self.values.clone();
        Box::new(move || values.borrow_mut().retain(|(vid, _)| *vid != id))
    }

    pub fn events(&self, listener: Listener<StateEvent>, current: &Value) -> Unsubscribe {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.events.borrow_mut().push((id, listener.clone()));
        call_event_report(&listener, &StateEvent::Snap { value: current.clone() }, &self.report);
        let events = self.events.clone();
        Box::new(move || events.borrow_mut().retain(|(eid, _)| *eid != id))
    }

    pub fn emit(&self, event: &StateEvent, queue: &Rc<PublicationQueue>) {
        let events: Vec<(usize, Listener<StateEvent>)> = self.events.borrow().clone();
        let values: Vec<(usize, Listener<Value>)> = self.values.borrow().clone();
        let self_events = self.events.clone();
        let self_values = self.values.clone();
        let report = self.report.clone();
        let event = event.clone();
        let value = event_value(&event);
        queue.enqueue(Rc::new(move || {
            for (id, listener) in &events {
                let still = self_events.borrow().iter().any(|(sid, _)| sid == id);
                if still {
                    call_event_report(listener, &event, &report);
                }
            }
            for (id, listener) in &values {
                let still = self_values.borrow().iter().any(|(sid, _)| sid == id);
                if still {
                    call_report(listener, &value, &report);
                }
            }
        }));
    }
}

fn event_value(event: &StateEvent) -> Value {
    match event {
        StateEvent::Snap { value } | StateEvent::Reset { value } => value.clone(),
        StateEvent::Ops { value, .. } => value.clone(),
    }
}

pub fn not_ready(what: &str) -> ChordError {
    ChordError::new(
        ChordErrorCode::NotReady,
        format!("{} is not ready", what),
        None,
        None,
    )
}

pub struct Cell {
    pub key: String,
    pub seq: usize,
    pub schema: RefCell<Value>,
    tracker: RefCell<Tracker>,
    guard: RefCell<Option<WriteGuard>>,
    options: SourceOptions,
    fanout: Rc<Fanout>,
    queue: Rc<PublicationQueue>,
    initialized: RefCell<bool>,
    pub dependents: RefCell<Vec<Rc<Derived>>>,
}

impl Cell {
    pub fn new(
        key: &str,
        schema: Value,
        initial: Option<Value>,
        guard: Option<WriteGuard>,
        options: SourceOptions,
        seq: usize,
        queue: Rc<PublicationQueue>,
    ) -> Result<Rc<Cell>, ChordFailure> {
        if let Some(value) = &initial {
            assert_valid("state", &format!("initial value of state {}", key), &schema, value)?;
        }
        let initial_value = initial.clone().unwrap_or(Value::Null);
        let report = options.report.clone();
        Ok(Rc::new(Cell {
            key: key.to_string(),
            seq,
            schema: RefCell::new(schema),
            tracker: RefCell::new(Tracker::new(serde_json::json!({ "v": initial_value })).expect("root wrapper is always a container")),
            guard: RefCell::new(guard),
            options,
            fanout: Rc::new(Fanout::new(report)),
            queue,
            initialized: RefCell::new(initial.is_some()),
            dependents: RefCell::new(Vec::new()),
        }))
    }

    pub fn initialize(&self, value: Value) -> Result<(), ChordFailure> {
        if *self.initialized.borrow() {
            return Err(ChordFailure::Generic(format!(
                "state {} is already initialized",
                self.key
            )));
        }
        let schema = self.schema.borrow().clone();
        assert_valid("state", &format!("initial value of state {}", self.key), &schema, &value)?;
        *self.tracker.borrow_mut() = Tracker::new(serde_json::json!({ "v": value })).expect("root wrapper is always a container");
        *self.initialized.borrow_mut() = true;
        Ok(())
    }

    pub fn value(&self) -> Result<Value, ChordFailure> {
        if !*self.initialized.borrow() {
            return Err(not_ready(&format!("state {} (its init has not run)", self.key)).into());
        }
        let tracker = self.tracker.borrow();
        Ok(tracker.value()["v"].clone())
    }

    pub fn change(
        self: &Rc<Self>,
        ctx: &Ctx,
        f: impl FnOnce(&Draft) -> Result<Option<Value>, ChordFailure>,
    ) -> Result<(), ChordFailure> {
        self.guard_check(ctx)?;
        if !*self.initialized.borrow() {
            return Err(not_ready(&format!("state {} (its init has not run)", self.key)).into());
        }
        let change = self.tracker.borrow().begin_change();
        let draft = change.draft()?;
        let outcome = (|| -> Result<Prepared, ChordFailure> {
            let returned = f(&draft)?;
            if let Some(value) = returned {
                let current = self.tracker.borrow().value()["v"].clone();
                if value != current {
                    let schema = self.schema.borrow().clone();
                    assert_valid("state", &format!("state {}", self.key), &schema, &value)?;
                }
                draft.set(&[Seg::Key("v".to_string())], value)?;
            }
            change.prepare()
        })();
        match outcome {
            Ok(prepared) => self.publish(prepared, "ops", true, None),
            Err(error) => Err(error),
        }
    }

    pub fn replace(self: &Rc<Self>, ctx: &Ctx, value: Value, diff: Option<bool>) -> Result<(), ChordFailure> {
        self.guard_check(ctx)?;
        if !*self.initialized.borrow() {
            return Err(not_ready(&format!("state {} (its init has not run)", self.key)).into());
        }
        let before = self.value()?;
        let use_diff = diff.unwrap_or_else(|| shares_structure(&before, &value));
        let ops = if use_diff {
            Some(crate::delta::diff::diff_revisions(&before, &value))
        } else {
            None
        };
        let prepared = self.tracker.borrow().prepare_replace(serde_json::json!({ "v": value }))?;
        self.publish(prepared, "ops", true, ops)
    }

    pub fn reset(self: &Rc<Self>, value: Value, schema: Value) -> Result<(), ChordFailure> {
        *self.schema.borrow_mut() = schema;
        let prepared = self.tracker.borrow().prepare_replace(serde_json::json!({ "v": value }))?;
        self.publish(prepared, "reset", false, None)
    }

    fn guard_check(&self, ctx: &Ctx) -> Result<(), ChordFailure> {
        if let Some(guard) = self.guard.borrow().as_ref() {
            guard(ctx)?;
        }
        Ok(())
    }

    fn publish(
        self: &Rc<Self>,
        prepared: Prepared,
        event_type: &str,
        validate: bool,
        ops_override: Option<Vec<Op>>,
    ) -> Result<(), ChordFailure> {
        if prepared.ops.is_empty() && event_type == "ops" {
            self.tracker.borrow().adopt(prepared)?;
            return Ok(());
        }
        let prepared_ops = prepared.ops.clone();
        let value = prepared.value["v"].clone();
        let candidates = (|| -> Result<Vec<(Rc<Derived>, Value)>, ChordFailure> {
            if validate {
                self.validate(&value)?;
            }
            compute_dependents(self, &value, validate)
        })();
        let candidates = match candidates {
            Ok(candidates) => candidates,
            Err(error) => {
                prepared.abort();
                return Err(error);
            }
        };
        let queue = self.queue.clone();
        let fanout = self.fanout.clone();
        let adopted: Result<(), ChordFailure> = queue.hold(|| -> Result<(), ChordFailure> {
            self.tracker.borrow().adopt(prepared)?;
            let published = match &ops_override {
                Some(ops) if !ops.is_empty() => ops.clone(),
                _ => unbox(&prepared_ops, &value),
            };
            let event = if event_type == "reset" {
                StateEvent::Reset { value: value.clone() }
            } else {
                StateEvent::Ops {
                    ops: published.iter().map(op_to_json).collect(),
                    value: value.clone(),
                }
            };
            fanout.emit(&event, &queue);
            for (derived, next) in candidates {
                derived.install(next, &queue);
            }
            Ok(())
        });
        adopted?;
        Ok(())
    }

    pub fn validate(&self, value: &Value) -> Result<(), ChordFailure> {
        if !self.options.dev {
            return Ok(());
        }
        let schema = self.schema.borrow().clone();
        assert_valid("state", &format!("state {}", self.key), &schema, value)?;
        Ok(())
    }

    /// `subscribe` (cell.ts:102).
    pub fn subscribe(&self, listener: Listener<Value>) -> Result<Unsubscribe, ChordFailure> {
        Ok(self.fanout.subscribe(listener, &self.value()?))
    }

    /// `events` (cell.ts:106).
    pub fn events(&self, listener: Listener<StateEvent>) -> Result<Unsubscribe, ChordFailure> {
        Ok(self.fanout.events(listener, &self.value()?))
    }

    pub fn fanout(&self) -> Rc<Fanout> {
        self.fanout.clone()
    }

    pub fn queue(&self) -> Rc<PublicationQueue> {
        self.queue.clone()
    }

    pub fn options(&self) -> &SourceOptions {
        &self.options
    }
}

pub fn unbox(ops: &[Op], value: &Value) -> Vec<Op> {
    let mut result: Vec<Op> = Vec::new();
    for op in ops {
        let path: &[Seg] = match op {
            Op::Set(path, _)
            | Op::Delete(path)
            | Op::Append(path, _)
            | Op::Truncate(path, _)
            | Op::Splice(path, ..)
            | Op::Permute(path, _) => path,
            Op::Replace(_) => return vec![Op::Replace(value.clone())],
        };
        if path.is_empty() {
            return vec![Op::Replace(value.clone())];
        }
        let stripped: Vec<Seg> = path[1..].to_vec();
        if stripped.is_empty() {
            return vec![Op::Replace(value.clone())];
        }
        match op {
            Op::Splice(_, index, remove, items) => {
                result.push(Op::Splice(stripped, *index, *remove, items.clone()))
            }
            Op::Permute(_, permutation) => result.push(Op::Permute(stripped, permutation.clone())),
            Op::Delete(_) => result.push(Op::Delete(stripped)),
            Op::Set(_, v) => result.push(Op::Set(stripped, v.clone())),
            Op::Append(_, text) => result.push(Op::Append(stripped, text.clone())),
            Op::Truncate(_, count) => result.push(Op::Truncate(stripped, *count)),
            Op::Replace(_) => unreachable!("covered above"),
        }
    }
    result
}

pub fn shares_structure(a: &Value, b: &Value) -> bool {
    let (Value::Object(a), Value::Object(b)) = (a, b) else {
        return false;
    };
    for (key, child) in b {
        if matches!(child, Value::Object(_) | Value::Array(_)) && a.get(key) == Some(child) {
            return true;
        }
    }
    false
}

pub enum SourceRef {
    Cell(Rc<Cell>),
    Derived(Rc<Derived>),
    External(Rc<dyn crate::types::Readable>),
}

pub struct Derived {
    pub key: String,
    pub seq: usize,
    pub sources: Vec<SourceRef>,
    compute: Rc<dyn Fn(&[Value]) -> Result<Value, ChordFailure>>,
    value: RefCell<Value>,
    options: SourceOptions,
    fanout: Rc<Fanout>,
    pub dependents: RefCell<Vec<Rc<Derived>>>,
    queue: Rc<PublicationQueue>,
    attached: RefCell<bool>,
}

impl Derived {
    /// `new Derived(key, sources, fn, options)` (cell.ts:326).
    pub fn new(
        key: &str,
        sources: Vec<SourceRef>,
        compute: Rc<dyn Fn(&[Value]) -> Result<Value, ChordFailure>>,
        options: SourceOptions,
        seq: usize,
        queue: Rc<PublicationQueue>,
    ) -> Rc<Derived> {
        let report = options.report.clone();
        Rc::new(Derived {
            key: key.to_string(),
            seq,
            sources,
            compute,
            value: RefCell::new(Value::Null),
            fanout: Rc::new(Fanout::new(report)),
            options,
            dependents: RefCell::new(Vec::new()),
            queue,
            attached: RefCell::new(false),
        })
    }

    /// `derived.value`.
    pub fn value(&self) -> Value {
        self.value.borrow().clone()
    }

    pub fn attach(self: &Rc<Self>, precomputed: Option<Value>) -> Result<(), ChordFailure> {
        let initial = match precomputed {
            Some(value) => value,
            None => self.compute_now()?,
        };
        *self.value.borrow_mut() = initial;
        for source in &self.sources {
            match source {
                SourceRef::Cell(cell) => {
                    cell.dependents.borrow_mut().push(self.clone());
                }
                SourceRef::Derived(other) => {
                    other.dependents.borrow_mut().push(self.clone());
                }
                SourceRef::External(_) => {}
            }
        }
        *self.attached.borrow_mut() = true;
        Ok(())
    }

    /// `detach()` (cell.ts:362).
    pub fn detach(self: &Rc<Self>) {
        self.unregister_from_sources();
        *self.attached.borrow_mut() = false;
    }

    fn unregister_from_sources(self: &Rc<Self>) {
        for source in &self.sources {
            match source {
                SourceRef::Cell(cell) => {
                    cell.dependents.borrow_mut().retain(|d| !Rc::ptr_eq(d, self));
                }
                SourceRef::Derived(other) => {
                    other.dependents.borrow_mut().retain(|d| !Rc::ptr_eq(d, self));
                }
                SourceRef::External(_) => {}
            }
        }
    }

    fn compute_now(&self) -> Result<Value, ChordFailure> {
        let values: Vec<Value> = self
            .sources
            .iter()
            .map(|source| match source {
                SourceRef::Cell(cell) => cell.value().unwrap_or(Value::Null),
                SourceRef::Derived(other) => other.value(),
                SourceRef::External(external) => external.value(),
            })
            .collect();
        (self.compute)(&values)
    }

    fn compute_with(
        &self,
        changed_cell: Option<(&Rc<Cell>, &Value)>,
        changed_derived: Option<(&Rc<Derived>, &Value)>,
        computed: &[(Rc<Derived>, Value)],
    ) -> Result<Value, ChordFailure> {
        let values: Vec<Value> = self
            .sources
            .iter()
            .map(|source| match source {
                SourceRef::Cell(cell) => match changed_cell {
                    Some((changed, value)) if Rc::ptr_eq(cell, changed) => value.clone(),
                    _ => cell.value().unwrap_or(Value::Null),
                },
                SourceRef::Derived(other) => match changed_derived {
                    Some((changed, value)) if Rc::ptr_eq(other, changed) => value.clone(),
                    _ => computed
                        .iter()
                        .find(|(d, _)| Rc::ptr_eq(d, other))
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| other.value()),
                },
                SourceRef::External(external) => external.value(),
            })
            .collect();
        (self.compute)(&values)
    }

    pub fn compute_with_lookup(
        &self,
        lookup: &mut dyn FnMut(&SourceRef) -> Result<Option<Value>, ChordFailure>,
    ) -> Result<Value, ChordFailure> {
        let mut values: Vec<Value> = Vec::with_capacity(self.sources.len());
        for source in &self.sources {
            let value = match lookup(source)? {
                Some(value) => value,
                None => match source {
                    SourceRef::Cell(cell) => cell.value().unwrap_or(Value::Null),
                    SourceRef::Derived(other) => other.value(),
                    SourceRef::External(external) => external.value(),
                },
            };
            values.push(value);
        }
        (self.compute)(&values)
    }

    pub fn validate(&self, value: &Value) -> Result<(), ChordFailure> {
        if !self.options.dev {
            return Ok(());
        }
        let _ = value;
        Ok(())
    }

    pub fn refresh(self: &Rc<Self>) {
        let outcome = (|| -> Result<(), ChordFailure> {
            let next = self.compute_now()?;
            let dependents = compute_dependents_from_derived(self, &next)?;
            let queue = self.queue.clone();
            queue.hold(|| -> Result<(), ChordFailure> {
                self.install(next, &queue);
                for (derived, value) in dependents {
                    derived.install(value, &queue);
                }
                Ok(())
            })?;
            Ok(())
        })();
        if let Err(error) = outcome {
            (self.options.report)(&error);
        }
    }

    pub fn install(&self, next: Value, queue: &Rc<PublicationQueue>) {
        let before = self.value.borrow().clone();
        let ops = if before.is_null() || next.is_null() {
            vec![Op::Replace(next.clone())]
        } else {
            crate::delta::diff::diff_revisions(&before, &next)
        };
        *self.value.borrow_mut() = next.clone();
        if !ops.is_empty() {
            self.fanout.emit(
                &StateEvent::Ops { ops: ops.iter().map(op_to_json).collect(), value: next },
                queue,
            );
        }
    }

        /// `derived.subscribe` (cell.ts:102 via Source).
    pub fn subscribe(&self, listener: Listener<Value>) -> Unsubscribe {
        self.fanout.subscribe(listener, &self.value.borrow().clone())
    }

    /// `derived.events` (cell.ts:106 via Source).
    pub fn events(&self, listener: Listener<StateEvent>) -> Unsubscribe {
        self.fanout.events(listener, &self.value.borrow().clone())
    }

pub fn fanout(&self) -> Rc<Fanout> {
        self.fanout.clone()
    }

    pub fn queue(&self) -> Rc<PublicationQueue> {
        self.queue.clone()
    }

    pub fn options(&self) -> &SourceOptions {
        &self.options
    }
}

pub fn compute_dependents(
    changed: &Rc<Cell>,
    value: &Value,
    validate: bool,
) -> Result<Vec<(Rc<Derived>, Value)>, ChordFailure> {
    let mut pending: Vec<Rc<Derived>> = Vec::new();
    fn visit_cell(cell: &Rc<Cell>, pending: &mut Vec<Rc<Derived>>) {
        for derived in cell.dependents.borrow().iter() {
            if pending.iter().any(|p| Rc::ptr_eq(p, derived)) {
                continue;
            }
            pending.push(derived.clone());
            visit_derived(derived, pending);
        }
    }
    fn visit_derived(derived: &Rc<Derived>, pending: &mut Vec<Rc<Derived>>) {
        for next in derived.dependents.borrow().iter() {
            if pending.iter().any(|p| Rc::ptr_eq(p, next)) {
                continue;
            }
            pending.push(next.clone());
            visit_derived(next, pending);
        }
    }
    visit_cell(changed, &mut pending);
    pending.sort_by_key(|d| d.seq);
    let mut computed: Vec<(Rc<Derived>, Value)> = Vec::new();
    for derived in pending {
        let next = derived.compute_with(Some((changed, value)), None, &computed)?;
        if validate {
            derived.validate(&next)?;
        }
        computed.push((derived.clone(), next));
    }
    Ok(computed)
}

fn compute_dependents_from_derived(
    changed: &Rc<Derived>,
    value: &Value,
) -> Result<Vec<(Rc<Derived>, Value)>, ChordFailure> {
    let mut pending: Vec<Rc<Derived>> = Vec::new();
    fn visit(derived: &Rc<Derived>, pending: &mut Vec<Rc<Derived>>) {
        for next in derived.dependents.borrow().iter() {
            if pending.iter().any(|p| Rc::ptr_eq(p, next)) {
                continue;
            }
            pending.push(next.clone());
            visit(next, pending);
        }
    }
    visit(changed, &mut pending);
    pending.sort_by_key(|d| d.seq);
    let mut computed: Vec<(Rc<Derived>, Value)> = Vec::new();
    for derived in pending {
        let next = derived.compute_with(None, Some((changed, value)), &computed)?;
        computed.push((derived.clone(), next));
    }
    Ok(computed)
}
