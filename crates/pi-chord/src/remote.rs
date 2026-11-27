use std::cell::RefCell;
use std::rc::{Rc, Weak};

use serde_json::Value;

use crate::contract::{AnyContract, MemberDescription};
use crate::delta::index::{apply_immutable, op_to_json, Decoder};
use crate::errors::{ChordFailure, ChordError, ChordErrorCode};
use crate::types::{RefStatus, Shape, StateEvent};

pub type RefOwner = String;

pub trait RemoteChannel {
    fn hold(&mut self, binding_key: &str, again: bool) -> Option<f64>;
    fn release(&mut self, id: f64);
    fn want_state(&mut self, hold: f64, wanted: bool);
}

pub trait RemoteHost {
    fn in_factory(&self) -> f64;
    fn report(&mut self, error: &str);
    fn binding_idle(&mut self, binding_key: &str);
    fn forget_binding(&mut self, binding_key: &str);
}

#[derive(Clone, Debug)]
pub struct StateIn {
    /// `"snap" | "reset" | "ops" | "error"`.
    pub as_kind: String,
    pub value: Option<Value>,
    pub ops: Option<Vec<Value>>,
    pub error: Option<Value>,
}

struct MemberState {
    value: Value,
    decoder: Decoder,
}

impl MemberState {
    fn fresh(value: Value) -> MemberState {
        MemberState { value, decoder: Decoder::new() }
    }
}

struct PendingShape {
    shape: Shape,
    missing: Vec<String>,
    values: Vec<(String, MemberState)>,
}

/// Status binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingStatus {
    Loading,
    Live,
    Ended,
}

pub struct BindingInner {
    pub host: Rc<RefCell<dyn RemoteHost>>,
    pub key: String,
    pub contract: AnyContract,
    pub at: String,
    pub input: Value,
    pub principal: Value,
    pub status: BindingStatus,
    pub error: Option<ChordFailure>,
    pub shape: Option<Shape>,
    pub hydrated: bool,
    pub hold: Option<(Rc<RefCell<dyn RemoteChannel>>, f64)>,
    pub state_on: bool,
    views: Vec<Weak<RefCell<RemoteRefInner>>>,
    members: Vec<(String, MemberState)>,
    pub lingering: bool,
    listeners: Vec<(String, Vec<Rc<RefCell<ViewReadableCore>>>)>,
    pending: Option<PendingShape>,
    pub applied_once: bool,
}

/// `RemoteBinding` (remote.ts:96).
#[derive(Clone)]
pub struct RemoteBinding {
    inner: Rc<RefCell<BindingInner>>,
}

impl RemoteBinding {
    pub fn new(
        host: Rc<RefCell<dyn RemoteHost>>,
        key: &str,
        contract: AnyContract,
        at: &str,
        input: Value,
        principal: Value,
    ) -> RemoteBinding {
        RemoteBinding {
            inner: Rc::new(RefCell::new(BindingInner {
                host,
                key: key.to_string(),
                contract,
                at: at.to_string(),
                input,
                principal,
                status: BindingStatus::Loading,
                error: None,
                shape: None,
                hydrated: false,
                hold: None,
                state_on: false,
                views: Vec::new(),
                members: Vec::new(),
                lingering: false,
                listeners: Vec::new(),
                pending: None,
                applied_once: false,
            })),
        }
    }

    pub fn key(&self) -> String {
        self.inner.borrow().key.clone()
    }

    pub fn at(&self) -> String {
        self.inner.borrow().at.clone()
    }

    pub fn contract(&self) -> AnyContract {
        self.inner.borrow().contract.clone()
    }

    pub fn input(&self) -> Value {
        self.inner.borrow().input.clone()
    }

    pub fn principal(&self) -> Value {
        self.inner.borrow().principal.clone()
    }

    pub fn status(&self) -> BindingStatus {
        self.inner.borrow().status
    }

    pub fn shape(&self) -> Option<Shape> {
        self.inner.borrow().shape.clone()
    }

    pub fn hydrated(&self) -> bool {
        self.inner.borrow().hydrated
    }

    pub fn state_on(&self) -> bool {
        self.inner.borrow().state_on
    }

    pub fn applied(&self) -> bool {
        self.inner.borrow().applied_once
    }

    pub fn is_ended(&self) -> bool {
        self.inner.borrow().status == BindingStatus::Ended
    }

    pub fn state_views(&self) -> usize {
        self.views_of(|v| v.borrow().wants_state)
    }

    fn views_of(&self, pred: impl Fn(&Rc<RefCell<RemoteRefInner>>) -> bool) -> usize {
        let inner = self.inner.borrow();
        inner
            .views
            .iter()
            .filter_map(|v| v.upgrade())
            .filter(|v| pred(v))
            .count()
    }

    pub fn wants_state(&self) -> bool {
        let inner = self.inner.borrow();
        if inner.views.is_empty() {
            return inner.state_on;
        }
        inner
            .views
            .iter()
            .filter_map(|v| v.upgrade())
            .filter(|v| v.borrow().wants_state)
            .count()
            > 0
    }

    // ─── views ───

    /// `addView(view)`.
    pub fn add_view(&self, view: &Rc<RefCell<RemoteRefInner>>) {
        {
            let mut inner = self.inner.borrow_mut();
            if !inner.views.iter().any(|v| Weak::as_ptr(v) == Rc::as_ptr(view)) {
                inner.views.push(Rc::downgrade(view));
            }
            inner.lingering = false;
        }
        self.sync_state();
        ref_update(view);
    }

    /// `removeView(view)`.
    pub fn remove_view(&self, view: &Rc<RefCell<RemoteRefInner>>) {
        let has_more;
        {
            let mut inner = self.inner.borrow_mut();
            if !inner.views.iter().any(|v| Weak::as_ptr(v) == Rc::as_ptr(view)) {
                return;
            }
            inner.views.retain(|v| Weak::as_ptr(v) != Rc::as_ptr(view));
            for (_, set) in &mut inner.listeners {
                set.retain(|readable| {
                    Weak::as_ptr(&readable.borrow().view) != Rc::as_ptr(view)
                });
            }
            inner.listeners.retain(|(_, set)| !set.is_empty());
            has_more = !inner.views.is_empty();
        }
        if !has_more {
            let key = self.inner.borrow().key.clone();
            self.inner.borrow().host.borrow_mut().binding_idle(&key);
            return;
        }
        self.sync_state();
    }

    fn sync_state(&self) {
        let deliver_updates: Vec<Rc<RefCell<RemoteRefInner>>>;
        {
            let mut inner = self.inner.borrow_mut();
            if inner.status == BindingStatus::Ended || inner.views.is_empty() {
                return;
            }
            let wanted = inner
                .views
                .iter()
                .filter_map(|v| v.upgrade())
                .filter(|v| v.borrow().wants_state)
                .count()
                > 0;
            if wanted == inner.state_on {
                return;
            }
            inner.state_on = wanted;
            if !wanted {
                inner.hydrated = false;
                inner.members.clear();
                if let Some(pending) = &mut inner.pending {
                    pending.missing.clear();
                }
            }
            if let Some((channel, id)) = &inner.hold {
                channel.borrow_mut().want_state(*id, wanted);
            }
            deliver_updates = inner.views.iter().filter_map(|v| v.upgrade()).collect();
        }
        for view in &deliver_updates {
            ref_update(view);
        }
    }

    /// `listen(name, readable)`.
    pub fn listen(&self, name: &str, readable: Rc<RefCell<ViewReadableCore>>) {
        let mut inner = self.inner.borrow_mut();
        match inner.listeners.iter_mut().find(|(n, _)| n == name) {
            Some((_, set)) => {
                if !set.iter().any(|r| Rc::ptr_eq(r, &readable)) {
                    set.push(readable);
                }
            }
            None => inner.listeners.push((name.to_string(), vec![readable])),
        }
    }

    /// `unlisten(name, readable)`.
    pub fn unlisten(&self, name: &str, readable: &Rc<RefCell<ViewReadableCore>>) {
        let mut inner = self.inner.borrow_mut();
        if let Some((_, set)) = inner.listeners.iter_mut().find(|(n, _)| n == name) {
            set.retain(|r| !Rc::ptr_eq(r, readable));
        }
        inner.listeners.retain(|(_, set)| !set.is_empty());
    }

    pub fn in_variant(&self, name: &str) -> bool {
        let inner = self.inner.borrow();
        in_variant_of(&inner, name)
    }

    pub fn read(&self, name: &str) -> Result<Value, ChordFailure> {
        let inner = self.inner.borrow();
        if inner.status == BindingStatus::Ended {
            return Err(terminal_error_of(&inner));
        }
        if !inner.hydrated {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::NotReady,
                format!("{}.{} is not hydrated yet", inner.key, name),
                None,
                None,
            )));
        }
        if !in_variant_of(&inner, name) {
            return Err(ChordFailure::Chord(ChordError::new(
                ChordErrorCode::NotInVariant,
                format!(
                    "{}: {} is not a state member of variant {}",
                    inner.key,
                    name,
                    inner
                        .shape
                        .as_ref()
                        .and_then(|s| s.variant.clone())
                        .unwrap_or_default()
                ),
                None,
                None,
            )));
        }
        Ok(inner
            .members
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.value.clone())
            .unwrap_or(Value::Null))
    }

    pub fn when_hydrated(&self) -> Result<(), ChordFailure> {
        let inner = self.inner.borrow();
        if inner.hydrated {
            return Ok(());
        }
        if inner.status == BindingStatus::Ended {
            return Err(terminal_error_of(&inner));
        }
        Ok(())
    }

    /// `readable(name)`.
    pub fn readable(&self, name: &str) -> bool {
        let inner = self.inner.borrow();
        inner.status != BindingStatus::Ended && inner.hydrated && in_variant_of(&inner, name)
    }

    /// `terminalError()`.
    pub fn terminal_error(&self) -> ChordFailure {
        terminal_error_of(&self.inner.borrow())
    }

    /// `bound(channel, id)`.
    pub fn bound(&self, channel: Rc<RefCell<dyn RemoteChannel>>, id: f64) {
        let mut inner = self.inner.borrow_mut();
        inner.hold = Some((channel, id));
        inner.state_on = wants_state_of(&inner);
    }

    pub fn shaped(&self, shape: Shape, listed: &[String]) {
        let ready;
        {
            let mut inner = self.inner.borrow_mut();
            if inner.status == BindingStatus::Ended {
                return;
            }
            let previous = inner.pending.take();
            let mut missing: Vec<String> = Vec::new();
            if let Some(previous) = &previous {
                for name in &previous.missing {
                    if !missing.contains(name) {
                        missing.push(name.clone());
                    }
                }
            }
            for name in listed {
                if !missing.contains(name) {
                    missing.push(name.clone());
                }
            }
            let wanted = state_members_of(&inner, &shape);
            missing.retain(|name| wanted.contains(name) && inner.state_on);
            let values = previous.map(|p| p.values).unwrap_or_default();
            let pending = PendingShape { shape, missing, values };
            ready = pending.missing.is_empty();
            inner.pending = Some(pending);
        }
        if ready {
            self.apply();
        }
    }

    pub fn state(&self, name: &str, frame: StateIn) -> Result<(), ChordFailure> {
        if frame.as_kind == "error" {
            let mut ended_now = false;
            {
                let inner = self.inner.borrow();
                if inner.status == BindingStatus::Ended {
                    return Ok(());
                }
            }
            let converted = crate::wire::from_wire_error_json(frame.error.as_ref())?;
            let error = converted.failure;
            {
                let inner = self.inner.borrow();
                if !inner.hydrated && inner.state_on {
                    ended_now = true;
                } else {
                    let message = failure_message(&error);
                    inner.host.borrow_mut().report(&message);
                }
            }
            if ended_now {
                self.gone(error);
                self.close();
            }
            return Ok(());
        }
        let mut outcome: Option<StateOutcome> = None;
        {
            let mut inner = self.inner.borrow_mut();
            if inner.status == BindingStatus::Ended {
                return Ok(());
            }
            if frame.as_kind == "ops" {
                let in_pending = inner
                    .pending
                    .as_ref()
                    .map(|p| p.values.iter().any(|(n, _)| n == name))
                    .unwrap_or(false);
                let in_members = inner.members.iter().any(|(n, _)| n == name);
                let wire_ops: Vec<Value> = frame.ops.clone().unwrap_or_default();
                if in_pending {
                    let pending = inner.pending.as_mut().expect("pending exists");
                    let (_, state) = pending
                        .values
                        .iter_mut()
                        .find(|(n, _)| n == name)
                        .expect("pending value exists");
                    let Ok(ops) = state.decoder.decode(&wire_ops) else { return Ok(()) };
                    let Ok(value) = apply_immutable(Some(state.value.clone()), &ops) else { return Ok(()) };
                    state.value = value.clone();
                    outcome = Some(StateOutcome::PendingOps(ops, value));
                } else if in_members {
                    let (_, state) = inner
                        .members
                        .iter_mut()
                        .find(|(n, _)| n == name)
                        .expect("member exists");
                    let Ok(ops) = state.decoder.decode(&wire_ops) else { return Ok(()) };
                    let Ok(value) = apply_immutable(Some(state.value.clone()), &ops) else { return Ok(()) };
                    state.value = value.clone();
                    outcome = Some(StateOutcome::MemberOps(ops, value));
                }
            } else {
                let fresh = MemberState::fresh(frame.value.clone().unwrap_or(Value::Null));
                let waits_pending = inner
                    .pending
                    .as_ref()
                    .map(|p| p.missing.iter().any(|n| n == name) || p.values.iter().any(|(n, _)| n == name))
                    .unwrap_or(false);
                if waits_pending {
                    let pending = inner.pending.as_mut().expect("pending exists");
                    pending.values.retain(|(n, _)| n != name);
                    pending.values.push((name.to_string(), fresh));
                    pending.missing.retain(|n| n != name);
                    if pending.missing.is_empty() {
                        outcome = Some(StateOutcome::PendingReady);
                    }
                } else if in_variant_of(&inner, name) {
                    inner.members.retain(|(n, _)| n != name);
                    let value = fresh.value.clone();
                    inner.members.push((name.to_string(), fresh));
                    outcome = Some(StateOutcome::MemberReset(value));
                }
            }
        }
        match outcome {
            None => {}
            Some(StateOutcome::PendingOps(ops, value)) => {
                let _ = ops;
                let _ = value;
            }
            Some(StateOutcome::MemberOps(ops, value)) => {
                let ops_json: Vec<Value> = ops.iter().map(op_to_json).collect();
                self.deliver(name, StateEvent::Ops { ops: ops_json, value });
            }
            Some(StateOutcome::PendingReady) => self.apply(),
            Some(StateOutcome::MemberReset(value)) => {
                self.deliver(name, StateEvent::Reset { value });
            }
        }
        Ok(())
    }

    pub fn gone(&self, error: ChordFailure) {
        let views: Vec<Rc<RefCell<RemoteRefInner>>>;
        {
            let mut inner = self.inner.borrow_mut();
            if inner.status == BindingStatus::Ended {
                return;
            }
            inner.status = BindingStatus::Ended;
            inner.error = Some(error.clone());
            inner.hold = None;
            inner.pending = None;
            views = inner.views.iter().filter_map(|v| v.upgrade()).collect();
            inner.listeners.clear();
        }
        for view in &views {
            ref_end(view, &error);
        }
        self.forget();
    }

    pub fn detached(&self) {
        let views: Vec<Rc<RefCell<RemoteRefInner>>>;
        {
            let mut inner = self.inner.borrow_mut();
            if inner.status == BindingStatus::Ended {
                return;
            }
            inner.hold = None;
            inner.pending = None;
            if inner.status == BindingStatus::Live {
                inner.status = BindingStatus::Loading;
            }
            views = inner.views.iter().filter_map(|v| v.upgrade()).collect();
        }
        for view in &views {
            ref_update(view);
        }
    }

    pub fn close(&self) {
        let views: Vec<Rc<RefCell<RemoteRefInner>>>;
        let key;
        let was_ended;
        let hold;
        {
            let mut inner = self.inner.borrow_mut();
            inner.lingering = false;
            hold = inner.hold.take();
            was_ended = inner.status == BindingStatus::Ended;
            if !was_ended {
                inner.status = BindingStatus::Ended;
            }
            inner.pending = None;
            views = inner.views.iter().filter_map(|v| v.upgrade()).collect();
            inner.listeners.clear();
            key = inner.key.clone();
        }
        if let Some((channel, id)) = hold {
            channel.borrow_mut().release(id);
        }
        if !was_ended {
            let error = ChordFailure::Chord(ChordError::new(
                ChordErrorCode::Released,
                format!("reference {} released", key),
                None,
                None,
            ));
            for view in &views {
                ref_end(view, &error);
            }
        }
        self.forget();
    }

    fn forget(&self) {
        let inner = self.inner.borrow();
        let key = inner.key.clone();
        inner.host.borrow_mut().forget_binding(&key);
    }

    fn apply(&self) {
        let updates: Vec<Rc<RefCell<RemoteRefInner>>>;
        let resets: Vec<(String, Value)>;
        {
            let mut inner = self.inner.borrow_mut();
            let Some(pending) = inner.pending.take() else { return };
            inner.shape = Some(pending.shape.clone());
            let wanted = state_members_of(&inner, &pending.shape);
            inner.members.retain(|(name, _)| wanted.contains(name));
            resets = pending
                .values
                .iter()
                .filter(|(name, _)| wanted.contains(name))
                .map(|(name, s)| (name.clone(), s.value.clone()))
                .collect();
            for (name, state) in pending.values {
                if wanted.contains(&name) {
                    inner.members.retain(|(n, _)| n != &name);
                    inner.members.push((name, state));
                }
            }
            inner.hydrated = inner.state_on
                && wanted.iter().all(|name| inner.members.iter().any(|(n, _)| n == name));
            inner.status = BindingStatus::Live;
            inner.applied_once = true;
            updates = inner.views.iter().filter_map(|v| v.upgrade()).collect();
        }
        for view in &updates {
            ref_update(view);
        }
        for (name, value) in resets {
            self.deliver(&name, StateEvent::Reset { value });
        }
        for view in &updates {
            ref_shape_changed(view);
        }
    }

    /// `#deliver(name, event)`.
    fn deliver(&self, name: &str, event: StateEvent) {
        let readables: Vec<Rc<RefCell<ViewReadableCore>>> = {
            let inner = self.inner.borrow();
            inner
                .listeners
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, set)| set.clone())
                .unwrap_or_default()
        };
        for readable in readables {
            readable.borrow().deliver(&event);
        }
    }
}

enum StateOutcome {
    PendingOps(Vec<crate::delta::Op>, Value),
    MemberOps(Vec<crate::delta::Op>, Value),
    PendingReady,
    MemberReset(Value),
}

fn wants_state_of(inner: &BindingInner) -> bool {
    if inner.views.is_empty() {
        return inner.state_on;
    }
    inner
        .views
        .iter()
        .filter_map(|v| v.upgrade())
        .filter(|v| v.borrow().wants_state)
        .count()
        > 0
}

fn in_variant_of(inner: &BindingInner, name: &str) -> bool {
    let Some(variant) = inner.shape.as_ref().and_then(|s| s.variant.clone()) else {
        return false;
    };
    member_kind(&inner.contract, &variant, name) == Some("state")
}

fn terminal_error_of(inner: &BindingInner) -> ChordFailure {
    inner.error.clone().unwrap_or_else(|| {
        ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Released,
            format!("reference {} released", inner.key),
            None,
            None,
        ))
    })
}

fn state_members_of(inner: &BindingInner, shape: &Shape) -> Vec<String> {
    let Some(variant) = &shape.variant else {
        return Vec::new();
    };
    shape
        .members
        .iter()
        .filter(|name| member_kind(&inner.contract, variant, name) == Some("state"))
        .cloned()
        .collect()
}

fn member_kind(contract: &AnyContract, variant: &str, name: &str) -> Option<&'static str> {
    let (_, members) = contract
        .description
        .variants
        .iter()
        .find(|(kind, _)| kind == variant)?;
    let (_, member) = members.iter().find(|(n, _)| n == name)?;
    match member {
        MemberDescription::Method { .. } => Some("method"),
        MemberDescription::State { .. } => Some("state"),
        MemberDescription::Opaque { .. } => Some("opaque"),
    }
}

fn failure_message(failure: &ChordFailure) -> String {
    failure.message()
}

fn ref_update(this: &Rc<RefCell<RemoteRefInner>>) {
    let live;
    {
        let mut inner = this.borrow_mut();
        if inner.is_ended() {
            return;
        }
        let (binding_live, binding_held, binding_hydrated) = {
            let binding = inner.binding.borrow();
            (binding.status == BindingStatus::Live, binding.hold.is_some(), binding.hydrated)
        };
        live = binding_live && binding_held && (!inner.wants_state || binding_hydrated);
        let next = if live { RefStatus::Live } else { RefStatus::Loading };
        if next == inner.status {
            return;
        }
        inner.status = next;
        if live && inner.ready_outcome.is_none() {
            inner.ready_outcome = Some(Ok(()));
        }
    }
    ref_notify(this);
}

fn ref_end(this: &Rc<RefCell<RemoteRefInner>>, error: &ChordFailure) {
    {
        let mut inner = this.borrow_mut();
        if inner.is_ended() {
            return;
        }
        let released = matches!(error, ChordFailure::Chord(e) if e.code == ChordErrorCode::Released);
        inner.status = if released { RefStatus::Released } else { RefStatus::Gone };
        if !released {
            inner.error = Some(error.clone());
        }
        if inner.ready_outcome.is_none() {
            inner.ready_outcome = Some(Err(error.clone()));
        }
        for (_, readable) in &inner.readables {
            readable.borrow().stop(readable);
        }
    }
    ref_notify(this);
}

fn ref_shape_changed(this: &Rc<RefCell<RemoteRefInner>>) {
    let shape;
    let listeners;
    {
        let inner = this.borrow();
        shape = inner.binding.borrow().shape.clone();
        if shape.is_none() || inner.is_ended() {
            return;
        }
        listeners = inner.shape_listeners.clone();
    }
    for listener in listeners {
        (listener.borrow_mut())(shape.as_ref().expect("shape exists"));
    }
}

fn ref_notify(this: &Rc<RefCell<RemoteRefInner>>) {
    let listeners;
    {
        let inner = this.borrow();
        listeners = inner.status_listeners.clone();
    }
    for listener in listeners {
        let inner = this.borrow();
        (listener.borrow_mut())(inner.status, inner.error.as_ref());
    }
}

// ─── ViewReadable ───────────────────────────────────────────────────────────

pub type ValueListener = Rc<RefCell<dyn FnMut(&Value)>>;
/// Listener event state.
pub type EventListener = Rc<RefCell<dyn FnMut(&StateEvent)>>;

pub struct ViewReadableCore {
    view: Weak<RefCell<RemoteRefInner>>,
    name: String,
    values: RefCell<Vec<ValueListener>>,
    events: RefCell<Vec<(EventListener, bool)>>,
    binding: Weak<RefCell<BindingInner>>,
}

pub type ViewReadable = Rc<RefCell<ViewReadableCore>>;

fn event_value(event: &StateEvent) -> Value {
    match event {
        StateEvent::Ops { value, .. } => value.clone(),
        StateEvent::Reset { value } => value.clone(),
        StateEvent::Snap { value } => value.clone(),
    }
}

impl ViewReadableCore {
    pub fn value(this: &ViewReadable) -> Result<Value, ChordFailure> {
        let core = this.borrow();
        let view = core.view.upgrade().ok_or_else(readable_released)?;
        {
            let view = view.borrow();
            if view.is_ended() {
                return Err(view.terminal_error());
            }
        }
        let binding = RemoteBinding {
            inner: core.binding.upgrade().ok_or_else(readable_released)?,
        };
        binding.read(&core.name)
    }

    pub fn hydration_pending(this: &ViewReadable) -> bool {
        this.borrow()
            .binding
            .upgrade()
            .map(|b| RemoteBinding { inner: b }.hydrated())
            .unwrap_or(false)
    }

    pub fn subscribe(this: &ViewReadable, listener: ValueListener) -> crate::declare::Unsubscribe {
        {
            let core = this.borrow();
            core.values.borrow_mut().push(listener.clone());
            core.attach(this);
            if core.readable() {
                if let Some(value) = core.member_value() {
                    (listener.borrow_mut())(&value);
                }
            }
        }
        let weak = Rc::downgrade(this);
        Box::new(move || {
            let Some(core_rc) = weak.upgrade() else { return };
            let core = core_rc.borrow();
            core.values.borrow_mut().retain(|l| !Rc::ptr_eq(l, &listener));
            core.maybe_unlisten(&core_rc);
        })
    }

    pub fn events(this: &ViewReadable, listener: EventListener) -> crate::declare::Unsubscribe {
        {
            let core = this.borrow();
            let unseen = !core.readable();
            core.events.borrow_mut().push((listener.clone(), unseen));
            core.attach(this);
            if !unseen {
                if let Some(value) = core.member_value() {
                    (listener.borrow_mut())(&StateEvent::Snap { value });
                }
            }
        }
        let weak = Rc::downgrade(this);
        Box::new(move || {
            let Some(core_rc) = weak.upgrade() else { return };
            let core = core_rc.borrow();
            core.events
                .borrow_mut()
                .retain(|(l, _)| !Rc::ptr_eq(l, &listener));
            core.maybe_unlisten(&core_rc);
        })
    }

    pub fn deliver(&self, event: &StateEvent) {
        let events = self.events.borrow().clone();
        for (listener, unseen) in events {
            if unseen {
                Self::mark_seen_at(&self.events, &listener);
                if !matches!(event, StateEvent::Ops { .. }) {
                    (listener.borrow_mut())(&StateEvent::Snap { value: event_value(event) });
                }
            } else {
                (listener.borrow_mut())(event);
            }
        }
        let value = event_value(event);
        for listener in self.values.borrow().clone() {
            (listener.borrow_mut())(&value);
        }
    }

    fn mark_seen_at(events: &RefCell<Vec<(EventListener, bool)>>, listener: &EventListener) {
        if let Some(entry) = events.borrow_mut().iter_mut().find(|(l, _)| Rc::ptr_eq(l, listener)) {
            entry.1 = false;
        }
    }

    /// `stop()`.
    pub fn stop(&self, this: &ViewReadable) {
        self.values.borrow_mut().clear();
        self.events.borrow_mut().clear();
        if let Some(binding) = self.binding.upgrade() {
            RemoteBinding { inner: binding }.unlisten(&self.name, this);
        }
    }
    fn member_value(&self) -> Option<Value> {
        let binding = RemoteBinding { inner: self.binding.upgrade()? };
        binding.read(&self.name).ok()
    }

    fn readable(&self) -> bool {
        let Some(view) = self.view.upgrade() else { return false };
        if view.borrow().is_ended() {
            return false;
        }
        let Some(binding) = self.binding.upgrade() else { return false };
        RemoteBinding { inner: binding }.readable(&self.name)
    }

    fn attach(&self, this: &ViewReadable) {
        let Some(view) = self.view.upgrade() else { return };
        if view.borrow().is_ended() {
            return;
        }
        if let Some(binding) = self.binding.upgrade() {
            RemoteBinding { inner: binding }.listen(&self.name, Rc::clone(this));
        }
    }

    fn maybe_unlisten(&self, this: &ViewReadable) {
        if !self.values.borrow().is_empty() || !self.events.borrow().is_empty() {
            return;
        }
        if let Some(binding) = self.binding.upgrade() {
            RemoteBinding { inner: binding }.unlisten(&self.name, this);
        }
    }
}

fn readable_released() -> ChordFailure {
    ChordFailure::Chord(ChordError::new(
        ChordErrorCode::Released,
        "reference released".to_string(),
        None,
        None,
    ))
}

// ─── RemoteRef ──────────────────────────────────────────────────────────────

/// Listener shape.
pub type ShapeListener = Rc<RefCell<dyn FnMut(&Shape)>>;
/// Listener status (`StatusListener` object.ts:586).
pub type StatusListener = Rc<RefCell<dyn FnMut(RefStatus, Option<&ChordFailure>)>>;

pub struct RemoteRefInner {
    pub binding: Rc<RefCell<BindingInner>>,
    pub owner: RefOwner,
    pub wants_state: bool,
    pub status: RefStatus,
    pub error: Option<ChordFailure>,
    pub shape_listeners: Vec<ShapeListener>,
    pub status_listeners: Vec<StatusListener>,
    pub ready_outcome: Option<Result<(), ChordFailure>>,
    readables: Vec<(String, ViewReadable)>,
}

impl RemoteRefInner {
    pub fn is_ended(&self) -> bool {
        self.status == RefStatus::Released || self.status == RefStatus::Gone
    }

    /// `terminalError()`.
    pub fn terminal_error(&self) -> ChordFailure {
        if self.status == RefStatus::Gone {
            return self.error.clone().unwrap_or_else(|| released_failure_for(&self.binding));
        }
        released_failure_for(&self.binding)
    }
}

fn released_failure_for(binding: &Rc<RefCell<BindingInner>>) -> ChordFailure {
    ChordFailure::Chord(ChordError::new(
        ChordErrorCode::Released,
        format!("reference {} released", binding.borrow().key),
        None,
        None,
    ))
}

pub struct RemoteRef {
    inner: Rc<RefCell<RemoteRefInner>>,
}

impl RemoteRef {
    pub fn new(binding: &RemoteBinding, owner: RefOwner, wants_state: bool) -> RemoteRef {
        RemoteRef {
            inner: Rc::new(RefCell::new(RemoteRefInner {
                binding: Rc::clone(&binding.inner),
                owner,
                wants_state,
                status: RefStatus::Loading,
                error: None,
                shape_listeners: Vec::new(),
                status_listeners: Vec::new(),
                readables: Vec::new(),
                ready_outcome: None,
            })),
        }
    }

    pub fn handle(&self) -> Rc<RefCell<RemoteRefInner>> {
        Rc::clone(&self.inner)
    }

    /// `get contract`.
    pub fn contract(&self) -> AnyContract {
        self.inner.borrow().binding.borrow().contract.clone()
    }

    /// `get address` — key binding.
    pub fn address(&self) -> String {
        self.inner.borrow().binding.borrow().key.clone()
    }

    /// `get ended`.
    pub fn is_ended(&self) -> bool {
        self.inner.borrow().is_ended()
    }

    /// `get variant`.
    pub fn variant(&self) -> Option<String> {
        self.inner
            .borrow()
            .binding
            .borrow()
            .shape
            .as_ref()
            .and_then(|s| s.variant.clone())
    }

    /// `get shape`.
    pub fn shape(&self) -> Option<Shape> {
        self.inner.borrow().binding.borrow().shape.clone()
    }

    pub fn status(&self) -> RefStatus {
        self.inner.borrow().status
    }

    /// `onShape(listener)`.
    pub fn on_shape(&self, listener: ShapeListener) -> crate::declare::Unsubscribe {
        self.inner.borrow_mut().shape_listeners.push(listener.clone());
        let inner = Rc::downgrade(&self.inner);
        Box::new(move || {
            let Some(inner) = inner.upgrade() else { return };
            inner
                .borrow_mut()
                .shape_listeners
                .retain(|l| !Rc::ptr_eq(l, &listener));
        })
    }

    /// `onStatus(listener)`.
    pub fn on_status(&self, listener: StatusListener) -> crate::declare::Unsubscribe {
        self.inner.borrow_mut().status_listeners.push(listener.clone());
        let inner = Rc::downgrade(&self.inner);
        Box::new(move || {
            let Some(inner) = inner.upgrade() else { return };
            inner
                .borrow_mut()
                .status_listeners
                .retain(|l| !Rc::ptr_eq(l, &listener));
        })
    }

    /// `terminalError()`.
    pub fn terminal_error(&self) -> ChordFailure {
        self.inner.borrow().terminal_error()
    }

    pub fn release(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.is_ended() {
                return;
            }
            inner.status = RefStatus::Released;
            if inner.ready_outcome.is_none() {
                inner.ready_outcome =
                    Some(Err(released_failure_for(&inner.binding)));
            }
        }
        ref_notify(&self.inner);
        {
            let inner = self.inner.borrow();
            for (_, readable) in &inner.readables {
                readable.borrow().stop(readable);
            }
        }
        let binding = self.inner.borrow().binding.clone();
        RemoteBinding { inner: binding }.remove_view(&self.inner);
    }

    pub fn member_readable(&self, name: &str) -> ViewReadable {
        {
            let inner = self.inner.borrow();
            if let Some((_, existing)) = inner.readables.iter().find(|(n, _)| n == name) {
                return Rc::clone(existing);
            }
        }
        let core: ViewReadable = Rc::new(RefCell::new(ViewReadableCore {
            view: Rc::downgrade(&self.inner),
            name: name.to_string(),
            values: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
            binding: Rc::downgrade(&self.inner.borrow().binding),
        }));
        self.inner
            .borrow_mut()
            .readables
            .push((name.to_string(), Rc::clone(&core)));
        core
    }

    pub fn member_kind(&self, name: &str) -> Option<&'static str> {
        let inner = self.inner.borrow();
        let binding = inner.binding.borrow();
        for (variant, _) in &binding.contract.description.variants {
            if let Some(kind) = member_kind(&binding.contract, variant, name) {
                return Some(kind);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{MemberDescription, Scope};
    use serde_json::json;
    use std::cell::Cell;

    struct ScriptHost {
        idle: Rc<RefCell<Vec<String>>>,
        forgotten: Rc<RefCell<Vec<String>>>,
        reports: Rc<RefCell<Vec<String>>>,
    }

    impl RemoteHost for ScriptHost {
        fn in_factory(&self) -> f64 {
            0.0
        }
        fn report(&mut self, error: &str) {
            self.reports.borrow_mut().push(error.to_string());
        }
        fn binding_idle(&mut self, binding_key: &str) {
            self.idle.borrow_mut().push(binding_key.to_string());
        }
        fn forget_binding(&mut self, binding_key: &str) {
            self.forgotten.borrow_mut().push(binding_key.to_string());
        }
    }

    struct ScriptChannel {
        log: Rc<RefCell<Vec<String>>>,
        next: Cell<f64>,
    }

    impl RemoteChannel for ScriptChannel {
        fn hold(&mut self, _binding_key: &str, again: bool) -> Option<f64> {
            self.next.set(self.next.get() + 1.0);
            self.log.borrow_mut().push(format!("hold again={}", again));
            Some(self.next.get())
        }
        fn release(&mut self, id: f64) {
            self.log.borrow_mut().push(format!("release {}", id));
        }
        fn want_state(&mut self, hold: f64, wanted: bool) {
            self.log
                .borrow_mut()
                .push(format!("{} {}", if wanted { "sub" } else { "unsub" }, hold));
        }
    }

    fn calc_contract() -> AnyContract {
        let description = crate::contract::Description {
            name: "Calc".to_string(),
            scope: Scope::Remote,
            version: 1.0,
            input: Value::Null,
            host: Some(crate::contract::host_named("server").unwrap()),
            variants: vec![(
                "basic".to_string(),
                vec![
                    (
                        "total".to_string(),
                        MemberDescription::State { schema: json!({"type":"number"}) },
                    ),
                    (
                        "mode".to_string(),
                        MemberDescription::State { schema: json!({"type":"string"}) },
                    ),
                ],
            )],
        };
        crate::contract::contract_from_description(&description).unwrap()
    }

    fn state_frame(value: Value) -> StateIn {
        StateIn { as_kind: "snap".to_string(), value: Some(value), ops: None, error: None }
    }

    fn error_frame(error: Option<Value>) -> StateIn {
        StateIn { as_kind: "error".to_string(), value: None, ops: None, error }
    }

    fn live_binding(host: &Rc<RefCell<ScriptHost>>) -> RemoteBinding {
        RemoteBinding::new(host.clone(), "k", calc_contract(), "at", Value::Null, Value::Null)
    }

    #[test]
    fn hydration_two_member_apply_once_and_read() {
        let host = Rc::new(RefCell::new(ScriptHost {
            idle: Rc::new(RefCell::new(Vec::new())),
            forgotten: Rc::new(RefCell::new(Vec::new())),
            reports: Rc::new(RefCell::new(Vec::new())),
        }));
        let binding = RemoteBinding::new(host.clone(), "k", calc_contract(), "at", Value::Null, Value::Null);
        let statuses: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let r = RemoteRef::new(&binding, "v0".to_string(), true);
        {
            let statuses = Rc::clone(&statuses);
            let _ = r.on_status(Rc::new(RefCell::new(move |status: RefStatus, error: Option<&ChordFailure>| {
                let suffix = error.map(|e| format!(" {}", e.message())).unwrap_or_default();
                statuses.borrow_mut().push(format!("{}{}", status.as_str(), suffix));
            })));
        }
        binding.add_view(&r.handle());
        let channel = Rc::new(RefCell::new(ScriptChannel { log: Rc::new(RefCell::new(Vec::new())), next: Cell::new(0.0) }));
        binding.bound(Rc::clone(&channel) as Rc<RefCell<dyn RemoteChannel>>, 7.0);
        let shape = crate::types::Shape {
            variant: Some("basic".to_string()),
            members: vec!["total".to_string(), "mode".to_string()],
            contract: "fp".to_string(),
        };
        binding.shaped(shape, &["total".to_string(), "mode".to_string()]);
        binding.state("total", state_frame(json!(5))).unwrap();
        assert_eq!(binding.status(), BindingStatus::Loading);
        assert!(!binding.hydrated());
        assert_eq!(binding.read("total").unwrap_err().message(), "not_ready: k.total is not hydrated yet");
        binding.state("mode", state_frame(json!("x"))).unwrap();
        assert_eq!(binding.status(), BindingStatus::Live);
        assert!(binding.hydrated());
        assert!(binding.when_hydrated().is_ok());
        assert_eq!(binding.read("total").unwrap(), json!(5));
        assert!(binding.readable("mode"));
        let error = binding.read("absent").unwrap_err();
        assert_eq!(error.message(), "not_in_variant: k: absent is not a state member of variant basic");
        assert_eq!(statuses.borrow().clone(), vec!["live".to_string()]);
        let quiet = RemoteRef::new(&binding, "v1".to_string(), false);
        binding.add_view(&quiet.handle());
        r.release();
        assert_eq!(
            channel.borrow().log.borrow().clone(),
            vec!["unsub 7".to_string()]
        );
        quiet.release();
        assert_eq!(host.borrow().idle.borrow().clone(), vec!["k".to_string()]);
    }

    #[test]
    fn view_last_detached_calls_binding_idle() {
        let idle: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let host = Rc::new(RefCell::new(ScriptHost {
            idle: Rc::clone(&idle),
            forgotten: Rc::new(RefCell::new(Vec::new())),
            reports: Rc::new(RefCell::new(Vec::new())),
        }));
        let binding = RemoteBinding::new(host.clone(), "k", calc_contract(), "at", Value::Null, Value::Null);
        let r = RemoteRef::new(&binding, "v0".to_string(), false);
        binding.add_view(&r.handle());
        assert!(idle.borrow().is_empty());
        r.release();
        assert_eq!(idle.borrow().clone(), vec!["k".to_string()]);
    }

    #[test]
    fn gone_ends_all_view_and_forgets_binding() {
        let forgotten: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let host = Rc::new(RefCell::new(ScriptHost {
            idle: Rc::new(RefCell::new(Vec::new())),
            forgotten: Rc::clone(&forgotten),
            reports: Rc::new(RefCell::new(Vec::new())),
        }));
        let binding = RemoteBinding::new(host.clone(), "k", calc_contract(), "at", Value::Null, Value::Null);
        let statuses: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let r = RemoteRef::new(&binding, "v0".to_string(), true);
        {
            let statuses = Rc::clone(&statuses);
            let _ = r.on_status(Rc::new(RefCell::new(move |status: RefStatus, error: Option<&ChordFailure>| {
                let suffix = error.map(|e| format!(" {}", e.message())).unwrap_or_default();
                statuses.borrow_mut().push(format!("{}{}", status.as_str(), suffix));
            })));
        }
        binding.add_view(&r.handle());
        binding.gone(ChordFailure::Chord(ChordError::new(
            ChordErrorCode::Gone,
            "nope",
            None,
            None,
        )));
        assert_eq!(binding.status(), BindingStatus::Ended);
        assert_eq!(
            statuses.borrow().clone(),
            vec!["gone gone: nope".to_string()]
        );
        assert_eq!(forgotten.borrow().clone(), vec!["k".to_string()]);
        assert_eq!(binding.read("total").unwrap_err().message(), "gone: nope");
    }

    #[test]
    fn error_frame_without_payload_binding_remains_alive() {
        let host = Rc::new(RefCell::new(ScriptHost {
            idle: Rc::new(RefCell::new(Vec::new())),
            forgotten: Rc::new(RefCell::new(Vec::new())),
            reports: Rc::new(RefCell::new(Vec::new())),
        }));
        let binding = live_binding(&host);
        let r = RemoteRef::new(&binding, "v0".to_string(), true);
        binding.add_view(&r.handle());
        binding.bound(
            Rc::new(RefCell::new(ScriptChannel {
                log: Rc::new(RefCell::new(Vec::new())),
                next: std::cell::Cell::new(0.0),
            })) as Rc<RefCell<dyn RemoteChannel>>,
            7.0,
        );
        let shape = crate::types::Shape {
            variant: Some("basic".to_string()),
            members: vec!["total".to_string()],
            contract: "fp".to_string(),
        };
        binding.shaped(shape, &["total".to_string()]);
        binding.state("total", state_frame(json!(5))).unwrap();
        assert_eq!(binding.status(), BindingStatus::Live);

        let thrown = binding.state("total", error_frame(None)).unwrap_err();
        assert_eq!(
            thrown.message(),
            "undefined is not an object (evaluating 'error.code')"
        );
        assert_eq!(binding.status(), BindingStatus::Live);
        assert!(!binding.is_ended());
        assert_eq!(binding.read("total").unwrap(), json!(5));
        assert!(host.borrow().forgotten.borrow().is_empty());
        assert!(host.borrow().reports.borrow().is_empty());

        let thrown = binding.state("total", error_frame(Some(Value::Null))).unwrap_err();
        assert_eq!(
            thrown.message(),
            "null is not an object (evaluating 'error.code')"
        );
        assert_eq!(binding.status(), BindingStatus::Live);
    }

    #[test]
    fn error_without_code_gone_undefined_boom() {
        let host = Rc::new(RefCell::new(ScriptHost {
            idle: Rc::new(RefCell::new(Vec::new())),
            forgotten: Rc::new(RefCell::new(Vec::new())),
            reports: Rc::new(RefCell::new(Vec::new())),
        }));
        let binding = live_binding(&host);
        let statuses: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let r = RemoteRef::new(&binding, "v0".to_string(), true);
        {
            let statuses = Rc::clone(&statuses);
            let _ = r.on_status(Rc::new(RefCell::new(move |status: RefStatus, error: Option<&ChordFailure>| {
                let suffix = error.map(|e| format!(" {}", e.message())).unwrap_or_default();
                statuses.borrow_mut().push(format!("{}{}", status.as_str(), suffix));
            })));
        }
        binding.add_view(&r.handle());
        binding.bound(
            Rc::new(RefCell::new(ScriptChannel {
                log: Rc::new(RefCell::new(Vec::new())),
                next: std::cell::Cell::new(0.0),
            })) as Rc<RefCell<dyn RemoteChannel>>,
            7.0,
        );
        let shape = crate::types::Shape {
            variant: Some("basic".to_string()),
            members: vec!["total".to_string()],
            contract: "fp".to_string(),
        };
        binding.shaped(shape, &["total".to_string()]);
        binding
            .state("total", error_frame(Some(json!({"message": "boom"}))))
            .unwrap();
        assert_eq!(binding.status(), BindingStatus::Ended);
        assert_eq!(binding.read("total").unwrap_err().message(), "undefined: boom");
        assert_eq!(statuses.borrow().clone(), vec!["gone undefined: boom".to_string()]);
    }
}
