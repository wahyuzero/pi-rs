use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::{SpanAttributes, TelemetrySchemaDefinition};
use crate::memory::{Rec, TelemetryContext};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricKind {
    #[serde(rename = "counter")]
    Counter,
    #[serde(rename = "upDownCounter")]
    UpDownCounter,
    #[serde(rename = "histogram")]
    Histogram,
}

/// `InstrumentOptions`.
#[derive(Clone, Debug, Default)]
pub struct InstrumentOptions {
    pub description: Option<String>,
    pub unit: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct HistogramOptions {
    pub description: Option<String>,
    pub unit: Option<String>,
    pub boundaries: Option<Vec<f64>>,
}

pub type TelemetryMetricAttributeDefinition = crate::TelemetryStartAttributeDefinition;

/// `TelemetryMetricDefinition`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryMetricDefinition {
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub attributes: crate::js_map::JsMap<TelemetryMetricAttributeDefinition>,
    pub kind: MetricKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundaries: Option<Vec<f64>>,
}

// ======================================================================
// Instrumen (analog closure createMeasurementRecorder, memory.ts:248)
// ======================================================================

pub(crate) struct InstrumentCore {
    rec: Rc<Rec>,
    kind: MetricKind,
    name: String,
    description: Option<String>,
    unit: Option<String>,
    boundaries: Option<Vec<f64>>,
}

impl InstrumentCore {
    fn record(
        &self,
        value: f64,
        attributes: Option<&SpanAttributes>,
        context: Option<&TelemetryContext>,
    ) {
        let carrier = context.and_then(|ctx| ctx.carrier().cloned());
        self.rec
            .state
            .borrow_mut()
            .measurements
            .push(crate::memory::MeasurementRow {
                interval_ms: (self.rec.clock.date_now() / 10_000.0).floor() * 10_000.0,
                measurement: crate::memory::RecordedMeasurement {
                    kind: self.kind,
                    name: self.name.clone(),
                    description: self.description.clone(),
                    unit: self.unit.clone(),
                    boundaries: self.boundaries.clone(),
                    value,
                    attributes: crate::memory::copy_attributes(attributes),
                    context: carrier,
                },
            });
    }
}

/// `TelemetryCounter` — `add(value, attributes?)`.
#[derive(Clone)]
pub struct TelemetryCounter(Option<Rc<InstrumentCore>>);

impl TelemetryCounter {
    pub fn add(&self, value: f64, attributes: Option<&SpanAttributes>) {
        if let Some(core) = &self.0 {
            core.record(value, attributes, None);
        }
    }
}

/// `TelemetryUpDownCounter` — `add(value, attributes?)`.
#[derive(Clone)]
pub struct TelemetryUpDownCounter(Option<Rc<InstrumentCore>>);

impl TelemetryUpDownCounter {
    pub fn add(&self, value: f64, attributes: Option<&SpanAttributes>) {
        if let Some(core) = &self.0 {
            core.record(value, attributes, None);
        }
    }
}

/// `TelemetryHistogram` — `record(value, attributes?, context?)`.
#[derive(Clone)]
pub struct TelemetryHistogram(Option<Rc<InstrumentCore>>);

impl TelemetryHistogram {
    pub fn record(
        &self,
        value: f64,
        attributes: Option<&SpanAttributes>,
        context: Option<&TelemetryContext>,
    ) {
        if let Some(core) = &self.0 {
            core.record(value, attributes, context);
        }
    }
}

enum MetricsInner {
    Noop,
    Rec(Rc<Rec>),
}

#[derive(Clone)]
pub struct TelemetryMetrics(Rc<MetricsInner>);

impl TelemetryMetrics {
    pub(crate) fn noop() -> Self {
        TelemetryMetrics(Rc::new(MetricsInner::Noop))
    }

    pub(crate) fn for_rec(rec: Rc<Rec>) -> Self {
        TelemetryMetrics(Rc::new(MetricsInner::Rec(rec)))
    }

    pub fn ptr_eq(&self, other: &TelemetryMetrics) -> bool {
        match (&*self.0, &*other.0) {
            (MetricsInner::Rec(a), MetricsInner::Rec(b)) => Rc::ptr_eq(a, b),
            (MetricsInner::Noop, MetricsInner::Noop) => true,
            _ => false,
        }
    }

    fn core(
        &self,
        kind: MetricKind,
        name: &str,
        description: Option<String>,
        unit: Option<String>,
        boundaries: Option<Vec<f64>>,
    ) -> Option<Rc<InstrumentCore>> {
        match &*self.0 {
            MetricsInner::Noop => None,
            MetricsInner::Rec(rec) => Some(Rc::new(InstrumentCore {
                rec: rec.clone(),
                kind,
                name: name.to_string(),
                description,
                unit,
                boundaries,
            })),
        }
    }

    /// `counter(name, options?)`.
    pub fn counter(&self, name: &str, options: Option<InstrumentOptions>) -> TelemetryCounter {
        let options = options.unwrap_or_default();
        TelemetryCounter(self.core(
            MetricKind::Counter,
            name,
            options.description,
            options.unit,
            None,
        ))
    }

    /// `upDownCounter(name, options?)`.
    pub fn up_down_counter(
        &self,
        name: &str,
        options: Option<InstrumentOptions>,
    ) -> TelemetryUpDownCounter {
        let options = options.unwrap_or_default();
        TelemetryUpDownCounter(self.core(
            MetricKind::UpDownCounter,
            name,
            options.description,
            options.unit,
            None,
        ))
    }

    pub fn histogram(&self, name: &str, options: Option<HistogramOptions>) -> TelemetryHistogram {
        let options = options.unwrap_or_default();
        TelemetryHistogram(self.core(
            MetricKind::Histogram,
            name,
            options.description,
            options.unit,
            options.boundaries,
        ))
    }
}

enum PropagationInner {
    Noop,
    Rec(Rc<Rec>),
}

#[derive(Clone)]
pub struct TelemetryPropagation(Rc<PropagationInner>);

impl TelemetryPropagation {
    pub(crate) fn noop() -> Self {
        TelemetryPropagation(Rc::new(PropagationInner::Noop))
    }

    pub(crate) fn for_rec(rec: Rc<Rec>) -> Self {
        TelemetryPropagation(Rc::new(PropagationInner::Rec(rec)))
    }

    pub fn ptr_eq(&self, other: &TelemetryPropagation) -> bool {
        match (&*self.0, &*other.0) {
            (PropagationInner::Rec(a), PropagationInner::Rec(b)) => Rc::ptr_eq(a, b),
            (PropagationInner::Noop, PropagationInner::Noop) => true,
            _ => false,
        }
    }

    pub fn inject(&self, context: &TelemetryContext) -> Option<crate::TelemetryCarrier> {
        match &*self.0 {
            PropagationInner::Noop => None,
            PropagationInner::Rec(_) => context.carrier().cloned(),
        }
    }

    pub fn extract(&self, carrier: Option<&crate::TelemetryCarrier>) -> TelemetryContext {
        match &*self.0 {
            PropagationInner::Noop => crate::noop::noop_telemetry_context(),
            PropagationInner::Rec(rec) => Rec::extract_parent(rec, carrier),
        }
    }
}

// ======================================================================
// createTypedMetrics (metrics.ts:129)
// ======================================================================

#[derive(Clone)]
pub struct TypedMetrics {
    metrics: TelemetryMetrics,
    definitions: crate::js_map::JsMap<TelemetryMetricDefinition>,
}

impl TypedMetrics {
    /// TS: `metrics.counter(name, definitions.get(name))`.
    pub fn counter(&self, name: &str) -> TelemetryCounter {
        let options = self.definitions.get(name).map(|d| InstrumentOptions {
            description: Some(d.description.clone()),
            unit: d.unit.clone(),
        });
        self.metrics.counter(name, options)
    }

    pub fn up_down_counter(&self, name: &str) -> TelemetryUpDownCounter {
        let options = self.definitions.get(name).map(|d| InstrumentOptions {
            description: Some(d.description.clone()),
            unit: d.unit.clone(),
        });
        self.metrics.up_down_counter(name, options)
    }

    pub fn histogram(&self, name: &str) -> TelemetryHistogram {
        let options = self.definitions.get(name).map(|d| HistogramOptions {
            description: Some(d.description.clone()),
            unit: d.unit.clone(),
            boundaries: d.boundaries.clone(),
        });
        self.metrics.histogram(name, options)
    }
}

pub fn create_typed_metrics(
    metrics: TelemetryMetrics,
    schemas: &[TelemetrySchemaDefinition],
) -> TypedMetrics {
    let mut definitions = crate::js_map::JsMap::new();
    for schema in schemas {
        if let Some(defs) = &schema.metrics {
            for (name, definition) in defs {
                definitions.insert(name.clone(), definition.clone());
            }
        }
    }
    TypedMetrics {
        metrics,
        definitions,
    }
}
