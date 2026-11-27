use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use crate::errors::ChordFailure;

#[derive(Clone, Debug)]
pub struct ContextKey {
    token: usize,
    description: String,
}

static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);

fn next_token() -> usize {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// `createContextKey(description)` (context/index.ts:81).
pub fn create_context_key(description: impl Into<String>) -> ContextKey {
    ContextKey { token: next_token(), description: description.into() }
}

pub trait TelemetrySpan {
    fn start_span(
        &self,
        options: &Value,
        f: &mut dyn FnMut(&Context) -> Result<Value, ChordFailure>,
    ) -> Result<Value, ChordFailure>;
}

pub struct NoopTelemetrySpan;

impl TelemetrySpan for NoopTelemetrySpan {
    fn start_span(
        &self,
        _options: &Value,
        f: &mut dyn FnMut(&Context) -> Result<Value, ChordFailure>,
    ) -> Result<Value, ChordFailure> {
        f(&Context {
            node: Rc::new(ContextNode::Empty { name: "[span]".to_string() }),
            telemetry: Rc::new(NoopTelemetrySpan),
        })
    }
}

enum ContextNode {
    Empty { name: String },
    WithValue { parent: Context, key: ContextKey, value: Value },
}

/// `Context` (context/index.ts:11).
#[derive(Clone)]
pub struct Context {
    node: Rc<ContextNode>,
    telemetry: Rc<dyn TelemetrySpan>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AbortState {
    pub aborted: bool,
    pub reason: Option<Value>,
}

impl AbortState {
    fn to_value(&self) -> Value {
        Value::Array(vec![
            Value::Bool(self.aborted),
            self.reason.clone().unwrap_or(Value::Null),
        ])
    }

    fn from_value(value: &Value) -> Option<AbortState> {
        let items = value.as_array()?;
        Some(AbortState {
            aborted: items.first().and_then(|v| v.as_bool()).unwrap_or(false),
            reason: items.get(1).filter(|v| !v.is_null()).cloned(),
        })
    }
}

impl Context {
    /// `context.value(key)` (context/index.ts:14).
    pub fn value(&self, key: &ContextKey) -> Option<Value> {
        match &*self.node {
            ContextNode::Empty { .. } => None,
            ContextNode::WithValue { parent, key: node_key, value } => {
                if node_key.token == key.token {
                    Some(value.clone())
                } else {
                    parent.value(key)
                }
            }
        }
    }

    pub fn telemetry(&self) -> Rc<dyn TelemetrySpan> {
        self.telemetry.clone()
    }

    /// `context.abortSignal` (context/index.ts:30).
    pub fn abort_state(&self) -> AbortState {
        self.value(&abort_signal_key())
            .and_then(|v| AbortState::from_value(&v))
            .unwrap_or_default()
    }

    /// `toString()` (context/index.ts:51).
    pub fn to_string(&self) -> String {
        match &*self.node {
            ContextNode::Empty { name } => name.clone(),
            ContextNode::WithValue { parent, key, .. } => {
                format!("{}.WithValue({})", parent.to_string(), key.description)
            }
        }
    }
}

fn abort_signal_key() -> ContextKey {
    ContextKey { token: usize::MAX - 1, description: "chord.abortSignal".to_string() }
}

fn telemetry_key() -> ContextKey {
    ContextKey { token: usize::MAX, description: "chord.telemetry".to_string() }
}

/// `BACKGROUND_CONTEXT` (context/index.ts:78).
pub fn background_context() -> Context {
    Context {
        node: Rc::new(ContextNode::Empty { name: "[Context BACKGROUND_CONTEXT]".to_string() }),
        telemetry: Rc::new(NoopTelemetrySpan),
    }
}

/// `TODO_CONTEXT` (context/index.ts:79).
pub fn todo_context() -> Context {
    Context {
        node: Rc::new(ContextNode::Empty { name: "[Context TODO_CONTEXT]".to_string() }),
        telemetry: Rc::new(NoopTelemetrySpan),
    }
}

/// `withContextValue(key, value, parent)` (context/index.ts:86).
pub fn with_context_value(key: ContextKey, value: Value, parent: Context) -> Context {
    let telemetry = parent.telemetry.clone();
    Context {
        node: Rc::new(ContextNode::WithValue { parent, key, value }),
        telemetry,
    }
}

/// `withTelemetry(telemetry, context)` (context/index.ts:91).
pub fn with_telemetry(telemetry: Rc<dyn TelemetrySpan>, context: Context) -> Context {
    Context {
        node: Rc::new(ContextNode::WithValue {
            parent: context,
            key: telemetry_key(),
            value: Value::Null,
        }),
        telemetry,
    }
}

pub fn trace_in<T>(
    options: &Value,
    f: impl FnOnce(&Context) -> Result<T, ChordFailure>,
    context: &Context,
) -> Result<T, ChordFailure> {
    let mut f = Some(f);
    let slot: RefCell<Option<Result<T, ChordFailure>>> = RefCell::new(None);
    context.telemetry().start_span(options, &mut |span| {
        let result = (f.take().expect("called once"))(span);
        *slot.borrow_mut() = Some(result);
        Ok(Value::Null)
    })?;
    slot.into_inner().expect("startSpan callback invoked")
}

pub fn with_abort_signal(signal: AbortState, context: Context) -> Context {
    let parent = context.abort_state();
    let combined = if parent.aborted { parent } else { signal };
    with_context_value(abort_signal_key(), combined.to_value(), context)
}

pub fn without_abort_signal(context: Context) -> Context {
    with_context_value(abort_signal_key(), AbortState::default().to_value(), context)
}

/// `withCancel(context)` (context/index.ts:123) — context + handle cancel
/// (controller.abort(reason)).
pub fn with_cancel(context: Context) -> (Context, CancelHandle) {
    let state = Rc::new(RefCell::new(AbortState::default()));
    let handle = CancelHandle { state };
    let derived = with_context_value(abort_signal_key(), AbortState::default().to_value(), context);
    (derived, handle)
}

pub struct CancelHandle {
    state: Rc<RefCell<AbortState>>,
}

impl CancelHandle {
    /// `cancel(reason?)` (context/index.ts:130).
    pub fn cancel(&self, reason: Option<Value>) {
        let mut state = self.state.borrow_mut();
        state.aborted = true;
        if let Some(reason) = reason {
            state.reason = Some(reason);
        }
    }

    pub fn state(&self) -> AbortState {
        self.state.borrow().clone()
    }
}

pub fn await_with_context<T>(
    f: impl FnOnce() -> Result<T, ChordFailure>,
    context: &Context,
) -> Result<T, ChordFailure> {
    let signal = context.abort_state();
    if signal.aborted {
        return Err(abort_error(&signal));
    }
    f()
}

fn abort_error(signal: &AbortState) -> ChordFailure {
    match &signal.reason {
        Some(reason) => ChordFailure::Generic(crate::jscompat::js_to_string(reason)),
        None => ChordFailure::Generic("The operation was aborted".to_string()),
    }
}
