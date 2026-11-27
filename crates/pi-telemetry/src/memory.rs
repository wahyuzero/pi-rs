use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;

use serde::Serialize;
use serde_json::Value;

use crate::js_json::{
    js_carrier_template_str, js_normalize_key_order, js_num_cmp, js_number_from_string,
    js_number_to_string, js_str_cmp,
};
use crate::{
    attr_matches_query, AttributeValue, CallbackFailure, CarrierValue, MetricQuery, SpanAttributes,
    SpanLink, SpanOptions, SpanStatus, StatusError, StoredMetric, StoredSpan, StoredSpanEvent,
    StoredSpanLink, StoredTrace, TelemetryCarrier, TracePage, TraceQuery,
};
use crate::metrics::{MetricKind, TelemetryMetrics, TelemetryPropagation};

pub trait TelemetryClock {
    fn date_now(&self) -> f64;
    fn performance_now(&self) -> f64;
}

pub struct FixedClock {
    now_ms: Cell<f64>,
    perf_ms: Cell<f64>,
}

impl FixedClock {
    pub fn new(now_ms: f64, perf_ms: f64) -> Self {
        FixedClock {
            now_ms: Cell::new(now_ms),
            perf_ms: Cell::new(perf_ms),
        }
    }

    pub fn advance_ms(&self, ms: f64) {
        self.now_ms.set(self.now_ms.get() + ms);
        self.perf_ms.set(self.perf_ms.get() + ms);
    }

    pub fn date_now_value(&self) -> f64 {
        self.now_ms.get()
    }

    pub fn performance_now_value(&self) -> f64 {
        self.perf_ms.get()
    }
}

impl TelemetryClock for FixedClock {
    fn date_now(&self) -> f64 {
        self.now_ms.get()
    }

    fn performance_now(&self) -> f64 {
        self.perf_ms.get()
    }
}

pub struct SystemClock {
    epoch: std::time::Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        SystemClock {
            epoch: std::time::Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryClock for SystemClock {
    fn date_now(&self) -> f64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs_f64() * 1000.0,
            Err(_) => 0.0,
        }
    }

    fn performance_now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }
}

// ======================================================================
// State internal (MutableRecordedTelemetrySpan dkk., memory.ts:63-108)
// ======================================================================

pub(crate) struct RecState {
    pub(crate) spans: Vec<Rc<SpanSlot>>,
    pub(crate) measurements: Vec<MeasurementRow>,
    pub(crate) next_span_id: f64,
    pub(crate) next_end_sequence: f64,
}

pub(crate) struct Rec {
    pub(crate) scope: String,
    pub(crate) clock: Rc<dyn TelemetryClock>,
    pub(crate) state: RefCell<RecState>,
}

pub(crate) struct SpanSlot {
    id: f64,
    started_ms: f64,
    clock: f64,
    parent_id: Option<f64>,
    carrier: TelemetryCarrier,
    parent_context: Option<TelemetryCarrier>,
    data: RefCell<SpanData>,
}

pub(crate) struct SpanData {
    name: String,
    settled: bool,
    explicit_status: bool,
    status: SpanStatus,
    attributes: SpanAttributes,
    events: Vec<RecordedEvent>,
    links: Vec<RecordedLink>,
    ended_ms: Option<f64>,
    end_sequence: Option<f64>,
}

pub(crate) struct ParentRef {
    context: TelemetryCarrier,
    local_id: Option<f64>,
    span: Option<Rc<SpanSlot>>,
}

pub(crate) enum Role {
    Root,
    Span(Rc<SpanSlot>),
    Extracted {
        carrier: TelemetryCarrier,
        local_id: Option<f64>,
    },
    Inert,
}

pub(crate) enum CtxInner {
    Noop,
    Rec { rec: Rc<Rec>, role: Role },
}

pub(crate) struct MeasurementRow {
    pub(crate) interval_ms: f64,
    pub(crate) measurement: RecordedMeasurement,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RecordedEventSnapshot {
    pub name: String,
    pub attributes: SpanAttributes,
}

/// `RecordedTelemetryLink` (snapshot getSpans).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RecordedLinkSnapshot {
    pub context: TelemetryCarrier,
    pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecordedMeasurement {
    pub kind: MetricKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundaries: Option<Vec<f64>>,
    pub value: f64,
    pub attributes: SpanAttributes,
    pub context: Option<TelemetryCarrier>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecordedSpan {
    pub id: f64,
    #[serde(rename = "parentId")]
    pub parent_id: Option<f64>,
    pub context: TelemetryCarrier,
    #[serde(rename = "parentContext")]
    pub parent_context: Option<TelemetryCarrier>,
    pub links: Vec<RecordedLinkSnapshot>,
    pub name: String,
    pub attributes: SpanAttributes,
    pub events: Vec<RecordedEventSnapshot>,
    pub status: SpanStatus,
    pub settled: bool,
    #[serde(rename = "endSequence", skip_serializing_if = "Option::is_none")]
    pub end_sequence: Option<f64>,
}

pub(crate) struct RecordedEvent {
    pub(crate) name: String,
    pub(crate) time_ms: f64,
    pub(crate) attributes: SpanAttributes,
}

pub(crate) struct RecordedLink {
    pub(crate) context: TelemetryCarrier,
    pub(crate) attributes: SpanAttributes,
}

fn carrier_id(carrier: &TelemetryCarrier) -> String {
    let as_json = |v: &CarrierValue| -> Value {
        match v {
            CarrierValue::Str(s) => Value::String(s.clone()),
            CarrierValue::Num(n) => serde_json::Number::from_f64(*n)
                .map(Value::Number)
                .unwrap_or(Value::Null),
        }
    };
    format!(
        "{}:{}",
        js_carrier_template_str(carrier.get("pi-memory-scope").map(as_json).as_ref()),
        js_carrier_template_str(carrier.get("pi-memory-span").map(as_json).as_ref()),
    )
}

pub(crate) fn copy_attributes(attributes: Option<&crate::SpanAttributes>) -> crate::SpanAttributes {
    let mut out = crate::js_map::JsMap::new();
    if let Some(attrs) = attributes {
        for (name, value) in attrs {
            if matches!(value, AttributeValue::Undefined) {
                continue; // memory.ts:113
            }
            out.insert(name.clone(), value.clone());
        }
    }
    js_normalize_key_order(out)
}

pub(crate) fn copy_link(link: &SpanLink) -> Option<RecordedLink> {
    let context = link.context.carrier()?;
    Some(RecordedLink {
        context: context.clone(),
        attributes: copy_attributes(link.attributes.as_ref()),
    })
}

pub(crate) fn copy_status(status: &SpanStatus) -> SpanStatus {
    match status {
        SpanStatus::Ok => SpanStatus::Ok,
        SpanStatus::Error { error } => SpanStatus::Error {
            error: error.as_ref().map(|e| StatusError {
                name: e.name.clone(),
                message: e.message.clone(),
            }),
        },
    }
}

#[derive(Clone)]
pub struct TelemetryContext(Rc<CtxInner>);

impl TelemetryContext {
    pub(crate) fn from_inner(inner: Rc<CtxInner>) -> Self {
        TelemetryContext(inner)
    }

    pub fn in_memory(scope: impl Into<String>, clock: Rc<dyn TelemetryClock>) -> Self {
        TelemetryContext(Rc::new(CtxInner::Rec {
            rec: Rc::new(Rec {
                scope: scope.into(),
                clock,
                state: RefCell::new(RecState {
                    spans: Vec::new(),
                    measurements: Vec::new(),
                    next_span_id: 1.0,
                    next_end_sequence: 1.0,
                }),
            }),
            role: Role::Root,
        }))
    }

    /// `NOOP_TELEMETRY_CONTEXT` (noop.ts:37).
    pub fn noop() -> Self {
        crate::noop::noop_telemetry_context()
    }

    pub fn ptr_eq(&self, other: &TelemetryContext) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_noop(&self) -> bool {
        matches!(&*self.0, CtxInner::Noop)
    }

    pub(crate) fn carrier(&self) -> Option<&TelemetryCarrier> {
        match &*self.0 {
            CtxInner::Noop => None,
            CtxInner::Rec { role, .. } => match role {
                Role::Span(slot) => Some(&slot.carrier),
                Role::Extracted { carrier, .. } => Some(carrier),
                Role::Root | Role::Inert => None,
            },
        }
    }

    pub fn metrics(&self) -> TelemetryMetrics {
        match &*self.0 {
            CtxInner::Noop => TelemetryMetrics::noop(),
            CtxInner::Rec { rec, .. } => TelemetryMetrics::for_rec(rec.clone()),
        }
    }

    pub fn propagation(&self) -> TelemetryPropagation {
        match &*self.0 {
            CtxInner::Noop => TelemetryPropagation::noop(),
            CtxInner::Rec { rec, .. } => TelemetryPropagation::for_rec(rec.clone()),
        }
    }

    pub fn start_span<T>(
        &self,
        options: SpanOptions,
        callback: impl FnOnce(&TelemetryContext) -> Result<T, CallbackFailure>,
    ) -> Result<T, CallbackFailure> {
        match &*self.0 {
            CtxInner::Noop => callback(&TelemetryContext::noop()),
            CtxInner::Rec { rec, role } => {
                let parent = match role {
                    Role::Root => None,
                    Role::Span(slot) => Some(ParentRef {
                        context: slot.carrier.clone(),
                        local_id: Some(slot.id),
                        span: Some(slot.clone()),
                    }),
                    Role::Extracted { carrier, local_id } => Some(ParentRef {
                        context: carrier.clone(),
                        local_id: *local_id,
                        span: None,
                    }),
                    Role::Inert => return start_inert_span(rec, options, callback),
                };
                start_in_memory_span(rec, parent, options, callback)
            }
        }
    }

    pub fn add_link(&self, link: SpanLink) {
        if let CtxInner::Rec {
            role: Role::Span(slot),
            ..
        } = &*self.0
        {
            let mut data = slot.data.borrow_mut();
            if !data.settled {
                if let Some(copy) = copy_link(&link) {
                    data.links.push(copy);
                }
            }
        }
    }

    /// `addEvent` — timeMs = performance.now() - clock span (memory.ts:211).
    pub fn add_event(&self, name: &str, attributes: Option<&crate::SpanAttributes>) {
        if let CtxInner::Rec { rec, role: Role::Span(slot) } = &*self.0 {
            let mut data = slot.data.borrow_mut();
            if !data.settled {
                data.events.push(RecordedEvent {
                    name: name.to_string(),
                    time_ms: rec.clock.performance_now() - slot.clock,
                    attributes: copy_attributes(attributes),
                });
            }
        }
    }

    pub fn set_attributes(&self, attributes: &crate::SpanAttributes) {
        if let CtxInner::Rec {
            role: Role::Span(slot),
            ..
        } = &*self.0
        {
            let mut data = slot.data.borrow_mut();
            if !data.settled {
                let fresh = copy_attributes(Some(attributes));
                let mut merged = data.attributes.clone();
                for (key, value) in fresh {
                    merged.insert(key, value);
                }
                data.attributes = js_normalize_key_order(merged);
            }
        }
    }

    pub fn set_status(&self, status: SpanStatus) {
        if let CtxInner::Rec {
            role: Role::Span(slot),
            ..
        } = &*self.0
        {
            let mut data = slot.data.borrow_mut();
            if !data.settled {
                data.status = copy_status(&status);
                data.explicit_status = true;
            }
        }
    }

    /// `getTrace` (memory.ts:363) — `undefined` → `None`.
    pub fn get_trace(&self, trace_id: &str) -> Option<StoredTrace> {
        let rec = self.rec()?;
        let spans: Vec<StoredSpan> = stored_spans(&rec)
            .into_iter()
            .filter(|span| span.trace_id == trace_id)
            .collect();
        if spans.is_empty() {
            None
        } else {
            Some(StoredTrace {
                trace_id: trace_id.to_string(),
                spans,
            })
        }
    }

    pub fn find_traces(&self, query: &TraceQuery) -> Result<TracePage, crate::TraceQueryError> {
        let after = parse_cursor(query.cursor.as_deref())?;
        if let Some(limit) = query.limit {
            if limit < 1.0 {
                return Err(crate::TraceQueryError::limit());
            }
        }
        let Some(rec) = self.rec() else {
            return Ok(TracePage {
                traces: Vec::new(),
                cursor: None,
            });
        };
        let limit = query.limit.unwrap_or(20.0);
        let stored = stored_spans(&rec);

        let mut grouped: crate::js_map::JsMap<Vec<StoredSpan>> = crate::js_map::JsMap::new();
        for span in &stored {
            grouped
                .entry_or_default(&span.trace_id)
                .push(span.clone());
        }

        let mut matches: Vec<StoredTrace> = Vec::new();
        for (trace_id, spans) in &grouped {
            let first = &spans[0];
            let after_ok = match &after {
                AfterFilter::Unfiltered => true,
                AfterFilter::NoMatch => false,
                AfterFilter::Pair {
                    ms,
                    strict_eq,
                    after_id,
                } => {
                    first.started_ms < *ms
                        || (*strict_eq
                            && first.started_ms == *ms
                            && match after_id {
                                Some(id) => js_str_cmp(trace_id, id) == Ordering::Greater,
                                None => false,
                            })
                }
            };
            let name_ok = query.name.as_ref().map_or(true, |n| *n == first.name);
            let min_ok = query.start_min.map_or(true, |m| first.started_ms >= m);
            let max_ok = query.start_max.map_or(true, |m| first.started_ms <= m);
            let errors_ok = if query.errors == Some(true) {
                spans.iter().any(|span| span.status.is_error())
            } else {
                true
            };
            let attrs_ok = match &query.attributes {
                None => true,
                Some(wanted) => spans.iter().any(|span| {
                    wanted
                        .iter()
                        .all(|(key, value)| attr_matches_query(span.attributes.get(key), value))
                }),
            };
            if after_ok && name_ok && min_ok && max_ok && errors_ok && attrs_ok {
                matches.push(StoredTrace {
                    trace_id: trace_id.clone(),
                    spans: spans.clone(),
                });
            }
        }

        matches.sort_by(|a, b| {
            js_num_cmp(b.spans[0].started_ms, a.spans[0].started_ms)
                .then_with(|| js_str_cmp(&a.trace_id, &b.trace_id))
        });

        let count = limit.trunc().max(0.0) as usize;
        let traces: Vec<StoredTrace> = matches.iter().take(count).cloned().collect();

        let cursor = if (matches.len() as f64) > limit {
            traces
                .last()
                .map(|last| js_cursor_json(last.spans[0].started_ms, &last.trace_id))
        } else {
            None
        };

        Ok(TracePage { traces, cursor })
    }

    pub fn find_metrics(&self, query: &MetricQuery) -> Vec<StoredMetric> {
        let Some(rec) = self.rec() else {
            return Vec::new();
        };
        let state = rec.state.borrow();
        state
            .measurements
            .iter()
            .filter(|row| {
                let m = &row.measurement;
                let name_ok = m.name == query.name;
                let min_ok = query.start_min.map_or(true, |v| row.interval_ms >= v);
                let max_ok = query.start_max.map_or(true, |v| row.interval_ms <= v);
                let attrs_ok = match &query.attributes {
                    None => true,
                    Some(wanted) => wanted
                        .iter()
                        .all(|(key, value)| attr_matches_query(m.attributes.get(key), value)),
                };
                name_ok && min_ok && max_ok && attrs_ok
            })
            .map(|row| StoredMetric {
                interval_ms: row.interval_ms,
                name: row.measurement.name.clone(),
                kind: row.measurement.kind,
                unit: row.measurement.unit.clone(),
                attributes: copy_attributes(Some(&row.measurement.attributes)),
                count: 1.0,
                sum: row.measurement.value,
                min: row.measurement.value,
                max: row.measurement.value,
            })
            .collect()
    }

    pub fn get_metrics(&self) -> Vec<RecordedMeasurement> {
        let Some(rec) = self.rec() else {
            return Vec::new();
        };
        let state = rec.state.borrow();
        state
            .measurements
            .iter()
            .map(|row| {
                let m = &row.measurement;
                RecordedMeasurement {
                    kind: m.kind,
                    name: m.name.clone(),
                    description: m.description.clone(),
                    unit: m.unit.clone(),
                    boundaries: m.boundaries.clone(),
                    value: m.value,
                    attributes: copy_attributes(Some(&m.attributes)),
                    context: m.context.clone(),
                }
            })
            .collect()
    }

    pub fn get_spans(&self) -> Vec<RecordedSpan> {
        let Some(rec) = self.rec() else {
            return Vec::new();
        };
        let state = rec.state.borrow();
        state
            .spans
            .iter()
            .map(|slot| {
                let data = slot.data.borrow();
                RecordedSpan {
                    id: slot.id,
                    parent_id: slot.parent_id,
                    context: slot.carrier.clone(),
                    parent_context: slot.parent_context.clone(),
                    links: data
                        .links
                        .iter()
                        .map(|link| RecordedLinkSnapshot {
                            context: link.context.clone(),
                            attributes: copy_attributes(Some(&link.attributes)),
                        })
                        .collect(),
                    name: data.name.clone(),
                    attributes: copy_attributes(Some(&data.attributes)),
                    events: data
                        .events
                        .iter()
                        .map(|event| RecordedEventSnapshot {
                            name: event.name.clone(),
                            attributes: copy_attributes(Some(&event.attributes)),
                        })
                        .collect(),
                    status: copy_status(&data.status),
                    settled: data.settled,
                    end_sequence: data.end_sequence,
                }
            })
            .collect()
    }

    fn rec(&self) -> Option<Rc<Rec>> {
        match &*self.0 {
            CtxInner::Rec { rec, .. } => Some(rec.clone()),
            CtxInner::Noop => None,
        }
    }
}

impl Rec {
    pub(crate) fn extract_parent(self: &Rc<Self>, carrier: Option<&TelemetryCarrier>) -> TelemetryContext {
        let get = |key: &str| carrier.and_then(|c| c.get(key)).and_then(CarrierValue::as_str);
        let (scope, span, trace) = match (
            get("pi-memory-scope"),
            get("pi-memory-span"),
            get("pi-memory-trace"),
        ) {
            (Some(s), Some(sp), Some(t)) => (s, sp, t),
            _ => return TelemetryContext(Rc::new(CtxInner::Rec { rec: self.clone(), role: Role::Root })),
        };
        let mut context = crate::js_map::JsMap::new();
        context.insert("pi-memory-scope".to_string(), CarrierValue::Str(scope.to_string()));
        context.insert("pi-memory-span".to_string(), CarrierValue::Str(span.to_string()));
        context.insert("pi-memory-trace".to_string(), CarrierValue::Str(trace.to_string()));
        let local_id = if scope == self.scope {
            Some(js_number_from_string(span))
        } else {
            None
        };
        TelemetryContext(Rc::new(CtxInner::Rec {
            rec: self.clone(),
            role: Role::Extracted {
                carrier: context,
                local_id,
            },
        }))
    }
}

// ======================================================================
// Siklus startSpan (memory.ts:130-246)
// ======================================================================

fn start_inert_span<T>(
    rec: &Rc<Rec>,
    _options: SpanOptions,
    callback: impl FnOnce(&TelemetryContext) -> Result<T, CallbackFailure>,
) -> Result<T, CallbackFailure> {
    let inert = TelemetryContext(Rc::new(CtxInner::Rec {
        rec: rec.clone(),
        role: Role::Inert,
    }));
    callback(&inert)
}

fn start_in_memory_span<T>(
    rec: &Rc<Rec>,
    parent: Option<ParentRef>,
    options: SpanOptions,
    callback: impl FnOnce(&TelemetryContext) -> Result<T, CallbackFailure>,
) -> Result<T, CallbackFailure> {
    if parent
        .as_ref()
        .and_then(|p| p.span.as_ref())
        .map(|slot| slot.data.borrow().settled)
        .unwrap_or(false)
    {
        return start_inert_span(rec, options, callback);
    }

    let slot = create_span(rec, parent.as_ref(), &options);
    rec.state.borrow_mut().spans.push(slot.clone()); // memory.ts:191

    let span = TelemetryContext(Rc::new(CtxInner::Rec {
        rec: rec.clone(),
        role: Role::Span(slot.clone()),
    }));

    let result = callback(&span); // memory.ts:233

    if let Err(failure) = &result {
        let mut data = slot.data.borrow_mut();
        if !data.explicit_status {
            data.status = match failure {
                CallbackFailure::Error { name, message } => SpanStatus::Error {
                    error: Some(StatusError {
                        name: name.clone(),
                        message: message.clone(),
                    }),
                },
                CallbackFailure::Other(_) => SpanStatus::Error { error: None },
            };
        }
    }

    // finally (memory.ts:241-245).
    {
        let mut data = slot.data.borrow_mut();
        data.settled = true;
        data.ended_ms = Some(slot.started_ms + (rec.clock.performance_now() - slot.clock));
        let mut state = rec.state.borrow_mut();
        data.end_sequence = Some(state.next_end_sequence);
        state.next_end_sequence += 1.0;
    }

    result // rethrow
}

fn create_span(rec: &Rec, parent: Option<&ParentRef>, options: &SpanOptions) -> Rc<SpanSlot> {
    let name = options.name.clone();
    let attributes = copy_attributes(options.attributes.as_ref());
    let mut links: Vec<RecordedLink> = Vec::new();
    for link in &options.links {
        if let Some(copy) = copy_link(link) {
            links.push(copy); // memory.ts:138-141
        }
    }
    let id = {
        let mut state = rec.state.borrow_mut();
        let id = state.next_span_id;
        state.next_span_id += 1.0;
        id
    };
    let started_ms = rec.clock.date_now(); // memory.ts:144
    let clock = rec.clock.performance_now(); // memory.ts:145
    let parent_id = parent.and_then(|p| p.local_id); // parent?.localId ?? null
    let mut carrier = crate::js_map::JsMap::new();
    carrier.insert(
        "pi-memory-scope".to_string(),
        CarrierValue::Str(rec.scope.clone()),
    );
    carrier.insert(
        "pi-memory-span".to_string(),
        CarrierValue::Str(js_number_to_string(id)), // String(id)
    );
    let trace = parent
        .and_then(|p| p.context.get("pi-memory-trace").cloned())
        .unwrap_or_else(|| {
            CarrierValue::Str(format!("{}:{}", rec.scope, js_number_to_string(id)))
        });
    carrier.insert("pi-memory-trace".to_string(), trace);
    let parent_context = parent.map(|p| p.context.clone()); // {...parent.context}

    Rc::new(SpanSlot {
        id,
        started_ms,
        clock,
        parent_id,
        carrier,
        parent_context,
        data: RefCell::new(SpanData {
            name,
            settled: false,
            explicit_status: false,
            status: SpanStatus::Ok,
            attributes,
            events: Vec::new(),
            links,
            ended_ms: None,
            end_sequence: None,
        }),
    })
}

// ======================================================================
// Query helpers
// ======================================================================

enum AfterFilter {
    Unfiltered,
    NoMatch,
    Pair {
        ms: f64,
        strict_eq: bool,
        after_id: Option<String>,
    },
}

fn cursor_elem_to_number(elem: Option<&Value>) -> Option<f64> {
    match elem {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let n = js_number_from_string(s);
            if n.is_nan() { None } else { Some(n) }
        }
        Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn parse_cursor(cursor: Option<&str>) -> Result<AfterFilter, crate::TraceQueryError> {
    let Some(text) = cursor else {
        return Ok(AfterFilter::Unfiltered);
    };
    let parsed: Value =
        serde_json::from_str(text).map_err(|_| crate::TraceQueryError::cursor())?;
    Ok(match parsed {
        // `query.cursor === undefined ? undefined : JSON.parse(...)` + `!after`.
        Value::Null => AfterFilter::Unfiltered,
        Value::Array(items) => {
            let ms = cursor_elem_to_number(items.first());
            let Some(ms) = ms else {
                return Ok(AfterFilter::NoMatch);
            };
            AfterFilter::Pair {
                ms,
                strict_eq: matches!(items.first(), Some(Value::Number(_))),
                after_id: items.get(1).and_then(Value::as_str).map(str::to_string),
            }
        }
        _ => AfterFilter::NoMatch,
    })
}

fn stored_spans(rec: &Rec) -> Vec<StoredSpan> {
    let state = rec.state.borrow();
    let mut spans: Vec<StoredSpan> = state
        .spans
        .iter()
        .filter(|slot| slot.data.borrow().settled)
        .map(|slot| {
            let data = slot.data.borrow();
            StoredSpan {
                id: carrier_id(&slot.carrier),
                trace_id: slot
                    .carrier
                    .get("pi-memory-trace")
                    .and_then(CarrierValue::as_str)
                    .expect("invariant: recorded span carrier always has pi-memory-trace string")
                    .to_string(),
                parent_id: slot.parent_context.as_ref().map(|p| carrier_id(p)),
                name: data.name.clone(),
                started_ms: slot.started_ms,
                ended_ms: data
                    .ended_ms
                    .expect("invariant: settled span always has endedMs"),
                attributes: copy_attributes(Some(&data.attributes)),
                events: data
                    .events
                    .iter()
                    .map(|event| StoredSpanEvent {
                        name: event.name.clone(),
                        time_ms: event.time_ms,
                        attributes: copy_attributes(Some(&event.attributes)),
                    })
                    .collect(),
                links: data
                    .links
                    .iter()
                    .map(|link| StoredSpanLink {
                        trace_id: link
                            .context
                            .get("pi-memory-trace")
                            .and_then(CarrierValue::as_str)
                            .expect("invariant: link carrier always has pi-memory-trace string")
                            .to_string(),
                        span_id: carrier_id(&link.context),
                        attributes: Some(copy_attributes(Some(&link.attributes))),
                    })
                    .collect(),
                status: copy_status(&data.status),
            }
        })
        .collect();
    drop(state);
    // memory.ts:360: a.startedMs - b.startedMs || (a.id < b.id ? -1 : ...)
    spans.sort_by(|a, b| {
        js_num_cmp(a.started_ms, b.started_ms).then_with(|| js_str_cmp(&a.id, &b.id))
    });
    spans
}

fn js_cursor_json(started_ms: f64, trace_id: &str) -> String {
    format!(
        "[{},{}]",
        crate::js_json::js_number_to_string(started_ms),
        crate::js_json::json_quote(trace_id)
    )
}
