//! Telemetry spans, metrics, and conformance utilities for pi-rs.

#![forbid(unsafe_code)]

pub mod js_json;
pub mod js_map;
pub mod memory;
pub mod metrics;
pub mod noop;
pub mod render;
pub mod testing;

use serde::{Deserialize, Serialize};

use js_map::JsMap;

pub use memory::{
    RecordedEventSnapshot, RecordedLinkSnapshot, RecordedMeasurement, RecordedSpan, TelemetryClock,
};
pub use metrics::{
    create_typed_metrics, HistogramOptions, InstrumentOptions, MetricKind, TelemetryCounter,
    TelemetryHistogram, TelemetryMetricDefinition, TelemetryMetrics, TelemetryUpDownCounter,
    TypedMetrics,
};
pub use noop::{noop_metrics, noop_propagation, noop_telemetry_context};
pub use render::render_trace;
pub use testing::conformance::create_telemetry_adapter_conformance;
pub use testing::types::{TelemetryAdapterConformanceCase, TelemetryAdapterFixture};

use memory::TelemetryContext;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum AttributeValue {
    #[default]
    Undefined,
    Str(String),
    Num(f64),
    Bool(bool),
    Array(Vec<AttributeValue>),
}

impl Serialize for AttributeValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            AttributeValue::Undefined => serializer.serialize_none(),
            AttributeValue::Str(s) => serializer.serialize_str(s),
            AttributeValue::Num(n) => serializer.serialize_f64(*n),
            AttributeValue::Bool(b) => serializer.serialize_bool(*b),
            AttributeValue::Array(items) => items.serialize(serializer),
        }
    }
}

impl AttributeValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            AttributeValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            AttributeValue::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn from_json_value(value: serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::Null => Some(AttributeValue::Undefined),
            serde_json::Value::String(s) => Some(AttributeValue::Str(s)),
            serde_json::Value::Number(num) => Some(AttributeValue::Num(num.as_f64()?)),
            serde_json::Value::Bool(b) => Some(AttributeValue::Bool(b)),
            serde_json::Value::Array(items) => {
                let converted: Option<Vec<AttributeValue>> =
                    items.into_iter().map(Self::from_json_value).collect();
                Some(AttributeValue::Array(converted?))
            }
            serde_json::Value::Object(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for AttributeValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_json_value(value)
            .ok_or_else(|| serde::de::Error::custom("attribute value must be primitive or primitive array"))
    }
}

pub type SpanAttributes = JsMap<AttributeValue>;

#[derive(Clone, Debug, PartialEq)]
pub enum QueryValue {
    Str(String),
    Num(f64),
    Bool(bool),
}

pub fn attr_matches_query(attr: Option<&AttributeValue>, query: &QueryValue) -> bool {
    match (attr, query) {
        (Some(AttributeValue::Str(a)), QueryValue::Str(b)) => a == b,
        (Some(AttributeValue::Num(a)), QueryValue::Num(b)) => a == b,
        (Some(AttributeValue::Bool(a)), QueryValue::Bool(b)) => a == b,
        _ => false,
    }
}

// ======================================================================
// Carrier (src/index.ts: TelemetryCarrier = Record<string, string>)
// ======================================================================

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CarrierValue {
    Str(String),
    Num(f64),
}

impl CarrierValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CarrierValue::Str(s) => Some(s),
            _ => None,
        }
    }
}

pub type TelemetryCarrier = JsMap<CarrierValue>;

// ======================================================================
// Status (src/index.ts: SpanStatus)
// ======================================================================

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StatusError {
    pub name: String,
    pub message: String,
}

/// `SpanStatus`: { status: "ok" } | { status: "error", error?: {...} }.
#[derive(Clone, Debug, PartialEq)]
pub enum SpanStatus {
    Ok,
    Error { error: Option<StatusError> },
}

impl SpanStatus {
    pub fn is_error(&self) -> bool {
        matches!(self, SpanStatus::Error { .. })
    }
}

impl Serialize for SpanStatus {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            SpanStatus::Ok => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("status", "ok")?;
                map.end()
            }
            SpanStatus::Error { error: None } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("status", "error")?;
                map.end()
            }
            SpanStatus::Error { error: Some(err) } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("status", "error")?;
                map.serialize_entry("error", err)?;
                map.end()
            }
        }
    }
}

#[derive(Clone)]
pub struct SpanLink {
    pub context: TelemetryContext,
    pub attributes: Option<SpanAttributes>,
}

#[derive(Clone, Default)]
pub struct SpanOptions {
    pub name: String,
    pub attributes: Option<SpanAttributes>,
    pub links: Vec<SpanLink>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredSpanEvent {
    pub name: String,
    #[serde(rename = "timeMs")]
    pub time_ms: f64,
    pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredSpanLink {
    #[serde(rename = "traceId")]
    pub trace_id: String,
    #[serde(rename = "spanId")]
    pub span_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<SpanAttributes>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredSpan {
    pub id: String,
    #[serde(rename = "traceId")]
    pub trace_id: String,
    #[serde(rename = "parentId", skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
    #[serde(rename = "startedMs")]
    pub started_ms: f64,
    #[serde(rename = "endedMs")]
    pub ended_ms: f64,
    pub attributes: SpanAttributes,
    pub events: Vec<StoredSpanEvent>,
    pub links: Vec<StoredSpanLink>,
    pub status: SpanStatus,
}

/// `StoredTrace`.
#[derive(Clone, Debug, Serialize)]
pub struct StoredTrace {
    #[serde(rename = "traceId")]
    pub trace_id: String,
    pub spans: Vec<StoredSpan>,
}

/// `TraceQuery`.
#[derive(Clone, Debug, Default)]
pub struct TraceQuery {
    pub name: Option<String>,
    pub attributes: Option<JsMap<QueryValue>>,
    pub errors: Option<bool>,
    pub start_min: Option<f64>,
    pub start_max: Option<f64>,
    pub limit: Option<f64>,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MetricQuery {
    pub name: String,
    pub start_min: Option<f64>,
    pub start_max: Option<f64>,
    pub attributes: Option<JsMap<QueryValue>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredMetric {
    #[serde(rename = "intervalMs")]
    pub interval_ms: f64,
    pub name: String,
    pub kind: MetricKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub attributes: SpanAttributes,
    pub count: f64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TracePage {
    pub traces: Vec<StoredTrace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceQueryError {
    pub message: String,
}

impl TraceQueryError {
    pub const LIMIT: &'static str = "query.limit must be a positive number";
    pub const CURSOR: &'static str = "invalid cursor";

    fn limit() -> Self {
        TraceQueryError {
            message: Self::LIMIT.to_string(),
        }
    }

    fn cursor() -> Self {
        TraceQueryError {
            message: Self::CURSOR.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallbackFailure {
    Error { name: String, message: String },
    Other(serde_json::Value),
}

/// `TelemetryAttributeType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetryAttributeType {
    #[serde(rename = "string")]
    String,
    #[serde(rename = "number")]
    Number,
    #[serde(rename = "boolean")]
    Boolean,
    #[serde(rename = "string[]")]
    StringArray,
    #[serde(rename = "number[]")]
    NumberArray,
    #[serde(rename = "boolean[]")]
    BooleanArray,
}

/// `TelemetryAttributeMetadata`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryAttributeMetadata {
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cardinality: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryAttributeDefinition {
    #[serde(flatten)]
    pub metadata: TelemetryAttributeMetadata,
    #[serde(rename = "type")]
    pub attr_type: TelemetryAttributeType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<AttributeValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub examples: Option<Vec<AttributeValue>>,
    #[serde(rename = "elementValues", default, skip_serializing_if = "Option::is_none")]
    pub element_values: Option<Vec<AttributeValue>>,
}

/// `TelemetryStartAttributeDefinition` / `TelemetryEventAttributeDefinition`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryStartAttributeDefinition {
    #[serde(flatten)]
    pub definition: TelemetryAttributeDefinition,
    pub required: bool,
}

/// `TelemetryEventDefinition`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryEventDefinition {
    pub description: String,
    pub attributes: JsMap<TelemetryStartAttributeDefinition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum TelemetryParentDefinition {
    #[serde(rename = "any")]
    Any,
    #[serde(rename = "root_or_external")]
    RootOrExternal,
    #[serde(rename = "spans")]
    Spans { spans: Vec<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetrySpanStatusDefinition {
    #[serde(default = "default_status")]
    pub default: String,
    #[serde(rename = "errorWhen")]
    pub error_when: String,
}

fn default_status() -> String {
    "ok".to_string()
}

/// `TelemetrySpanDefinition`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetrySpanDefinition {
    pub description: String,
    pub parents: TelemetryParentDefinition,
    #[serde(rename = "startAttributes")]
    pub start_attributes: JsMap<TelemetryStartAttributeDefinition>,
    #[serde(rename = "endAttributes")]
    pub end_attributes: JsMap<TelemetryAttributeDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<JsMap<TelemetryEventDefinition>>,
    pub status: TelemetrySpanStatusDefinition,
}

/// `TelemetrySchemaDefinition`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetrySchemaDefinition {
    pub version: f64,
    pub spans: JsMap<TelemetrySpanDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<JsMap<TelemetryMetricDefinition>>,
}

pub fn define_telemetry_schema(schema: TelemetrySchemaDefinition) -> TelemetrySchemaDefinition {
    schema
}

// ======================================================================
// createTypedSpanStarter (index.ts:427-457)
// ======================================================================

#[derive(Clone)]
pub struct TypedSpanStarter {
    context: TelemetryContext,
}

impl TypedSpanStarter {
    pub fn start<T>(
        &self,
        name: &str,
        attributes: SpanAttributes,
        callback: impl FnOnce(&TelemetryContext, &TypedSpanStarter) -> Result<T, CallbackFailure>,
    ) -> Result<T, CallbackFailure> {
        let options = SpanOptions {
            name: name.to_string(),
            attributes: Some(attributes),
            links: Vec::new(),
        };
        self.context.start_span(options, |span| {
            let child = TypedSpanStarter {
                context: span.clone(),
            };
            callback(span, &child)
        })
    }
}

pub fn create_typed_span_starter(
    telemetry_context: &TelemetryContext,
    _schemas: &[TelemetrySchemaDefinition],
) -> TypedSpanStarter {
    TypedSpanStarter {
        context: telemetry_context.clone(),
    }
}
