use std::rc::Rc;

use crate::memory::{CtxInner, TelemetryContext};
use crate::metrics::{TelemetryMetrics, TelemetryPropagation};

pub fn noop_telemetry_context() -> TelemetryContext {
    TelemetryContext::from_inner(Rc::new(CtxInner::Noop))
}

pub fn noop_metrics() -> TelemetryMetrics {
    TelemetryMetrics::noop()
}

pub fn noop_propagation() -> TelemetryPropagation {
    TelemetryPropagation::noop()
}
