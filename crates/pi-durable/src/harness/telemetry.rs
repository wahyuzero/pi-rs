use pi_telemetry::js_map::JsMap;
use pi_telemetry::metrics::{MetricKind, TelemetryMetricAttributeDefinition, TelemetryMetricDefinition};
use pi_telemetry::{
    define_telemetry_schema, AttributeValue, TelemetryAttributeDefinition, TelemetryAttributeMetadata,
    TelemetryAttributeType, TelemetryEventDefinition, TelemetryParentDefinition, TelemetrySchemaDefinition,
    TelemetrySpanDefinition, TelemetrySpanStatusDefinition, TelemetryStartAttributeDefinition,
};

fn meta(description: &str, cardinality: Option<&str>) -> TelemetryAttributeMetadata {
    TelemetryAttributeMetadata {
        description: description.to_string(),
        sensitive: None,
        cardinality: cardinality.map(str::to_string),
    }
}

fn start(description: &str, attr_type: TelemetryAttributeType, required: bool, cardinality: Option<&str>) -> TelemetryStartAttributeDefinition {
    TelemetryStartAttributeDefinition {
        definition: TelemetryAttributeDefinition {
            metadata: meta(description, cardinality),
            attr_type,
            values: None,
            examples: None,
            element_values: None,
        },
        required,
    }
}

fn start_enum(
    description: &str,
    attr_type: TelemetryAttributeType,
    required: bool,
    values: &[&str],
) -> TelemetryStartAttributeDefinition {
    TelemetryStartAttributeDefinition {
        definition: TelemetryAttributeDefinition {
            metadata: meta(description, None),
            attr_type,
            values: Some(values.iter().map(|value| AttributeValue::Str((*value).to_string())).collect()),
            examples: None,
            element_values: None,
        },
        required,
    }
}

fn end(description: &str, attr_type: TelemetryAttributeType, cardinality: Option<&str>) -> TelemetryAttributeDefinition {
    TelemetryAttributeDefinition {
        metadata: meta(description, cardinality),
        attr_type,
        values: None,
        examples: None,
        element_values: None,
    }
}

fn end_enum(description: &str, attr_type: TelemetryAttributeType, values: &[&str]) -> TelemetryAttributeDefinition {
    TelemetryAttributeDefinition {
        metadata: meta(description, None),
        attr_type,
        values: Some(values.iter().map(|value| AttributeValue::Str((*value).to_string())).collect()),
        examples: None,
        element_values: None,
    }
}

fn report_attributes() -> JsMap<TelemetryStartAttributeDefinition> {
    let mut attributes = JsMap::new();
    attributes.insert(
        "type",
        start_enum(
            "ReportInfo type.",
            TelemetryAttributeType::String,
            true,
            &[
                "session_failed",
                "task_faulted",
                "task_parked",
                "migration_failed",
                "task_outdated",
                "task_error",
                "extension_error",
                "host_error",
                "listener_error",
            ],
        ),
    );
    attributes.insert(
        "reason",
        start_enum(
            "Fixed report reason, when present.",
            TelemetryAttributeType::String,
            false,
            &["threw", "restart_limit", "missing_task", "incompatible_task"],
        ),
    );
    attributes.insert(
        "extension",
        start("Registered extension name, when present.", TelemetryAttributeType::String, false, None),
    );
    attributes.insert(
        "task.id",
        start("Task ID, when present.", TelemetryAttributeType::Number, false, Some("high")),
    );
    attributes
}

/// `entry` (telemetry.ts:3-10).
fn entry_event() -> TelemetryEventDefinition {
    let mut attributes = JsMap::new();
    attributes.insert(
        "entry.id",
        start("Transcript entry ID.", TelemetryAttributeType::Number, true, Some("high")),
    );
    attributes.insert("entry.kind", start("Entry kind.", TelemetryAttributeType::String, true, None));
    TelemetryEventDefinition {
        description: "A transcript entry was committed; content remains in the transcript.".to_string(),
        attributes,
    }
}

/// `report` (telemetry.ts:38-41).
fn report_event() -> TelemetryEventDefinition {
    TelemetryEventDefinition {
        description: "A report was raised; no error payload is recorded.".to_string(),
        attributes: report_attributes(),
    }
}

/// `submission` (telemetry.ts:42-51).
fn submission_event() -> TelemetryEventDefinition {
    let mut attributes = JsMap::new();
    attributes.insert(
        "submission.id",
        start("Submission ID.", TelemetryAttributeType::Number, true, Some("high")),
    );
    attributes.insert(
        "status",
        start_enum("Settlement.", TelemetryAttributeType::String, true, &["done", "unanswered"]),
    );
    attributes.insert(
        "answer.entry_id",
        start("Answer entry ID.", TelemetryAttributeType::Number, false, Some("high")),
    );
    TelemetryEventDefinition {
        description: "A submission was settled.".to_string(),
        attributes,
    }
}

/// Span `pi.durable.submit` (telemetry.ts:57-82).
fn submit_span() -> TelemetrySpanDefinition {
    let mut start_attributes = JsMap::new();
    start_attributes.insert(
        "submission.type",
        start_enum("Submission type.", TelemetryAttributeType::String, true, &["input", "write"]),
    );
    start_attributes.insert(
        "conversation.id",
        start("Conversation ID.", TelemetryAttributeType::Number, true, Some("high")),
    );

    let mut end_attributes = JsMap::new();
    end_attributes.insert(
        "submission.id",
        end("Admitted submission ID.", TelemetryAttributeType::Number, Some("high")),
    );
    end_attributes.insert(
        "result",
        end_enum(
            "Admission result; stale writes report done.",
            TelemetryAttributeType::String,
            &["queued", "placed", "done"],
        ),
    );

    let mut events = JsMap::new();
    events.insert("pi.durable.entry", entry_event());
    events.insert("pi.durable.submission", submission_event());
    events.insert("pi.durable.report", report_event());

    TelemetrySpanDefinition {
        description: "Public submission admission and its commit. Inputs start root traces linked to their callers; writes are children. Internal admissions emit phase events only.".to_string(),
        parents: TelemetryParentDefinition::Any,
        start_attributes,
        end_attributes,
        events: Some(events),
        status: TelemetrySpanStatusDefinition {
            default: "ok".to_string(),
            error_when: "Admission failed.".to_string(),
        },
    }
}

/// Span `pi.durable.phase` (telemetry.ts:83-127).
fn phase_span() -> TelemetrySpanDefinition {
    let mut start_attributes = JsMap::new();
    start_attributes.insert(
        "task.id",
        start("Task ID.", TelemetryAttributeType::Number, true, Some("high")),
    );
    start_attributes.insert(
        "task.name",
        start("Registered task name.", TelemetryAttributeType::String, true, None),
    );
    start_attributes.insert(
        "phase",
        start("Invoked checkpoint phase.", TelemetryAttributeType::String, true, None),
    );
    start_attributes.insert(
        "kind",
        start_enum("Invocation kind.", TelemetryAttributeType::String, true, &["run", "abort"]),
    );
    start_attributes.insert(
        "attempt",
        start("Checkpoint attempt, when present.", TelemetryAttributeType::Number, false, None),
    );
    start_attributes.insert(
        "resumed",
        start(
            "First invocation of a task loaded in this process.",
            TelemetryAttributeType::Boolean,
            true,
            None,
        ),
    );

    let mut end_attributes = JsMap::new();
    end_attributes.insert(
        "outcome",
        end(
            "next=<phase>, waiting, sleeping, done, faulted, or aborted.",
            TelemetryAttributeType::String,
            None,
        ),
    );
    end_attributes.insert("tool.name", end("Called tool name.", TelemetryAttributeType::String, None));
    end_attributes.insert(
        "tool.call_id",
        end("Transcript tool call ID.", TelemetryAttributeType::String, Some("high")),
    );

    let mut checkpoint_attributes = JsMap::new();
    checkpoint_attributes.insert(
        "phase",
        start("Committed checkpoint phase.", TelemetryAttributeType::String, true, None),
    );
    let mut replay_attributes = JsMap::new();
    replay_attributes.insert(
        "tool.name",
        start("Called tool name.", TelemetryAttributeType::String, true, None),
    );

    let mut events = JsMap::new();
    events.insert("pi.durable.entry", entry_event());
    events.insert("pi.durable.submission", submission_event());
    events.insert("pi.durable.report", report_event());
    events.insert(
        "pi.durable.checkpoint",
        TelemetryEventDefinition {
            description: "The running checkpoint's phase changed while the invocation continued.".to_string(),
            attributes: checkpoint_attributes,
        },
    );
    events.insert(
        "pi.durable.replay",
        TelemetryEventDefinition {
            description: "A nested tool call was answered from its stored result.".to_string(),
            attributes: replay_attributes,
        },
    );

    TelemetrySpanDefinition {
        description: "One task phase invocation, including its decision commit, never a wait or restart.".to_string(),
        parents: TelemetryParentDefinition::Any,
        start_attributes,
        end_attributes,
        events: Some(events),
        status: TelemetrySpanStatusDefinition {
            default: "ok".to_string(),
            error_when: "Faulted, failed, and orphaned outcomes use task_faulted, task_failed, and task_orphaned with a diagnostic capped at 500 characters. Aborted outcomes keep status ok.".to_string(),
        },
    }
}

fn metrics() -> JsMap<TelemetryMetricDefinition> {
    let reports_type = report_attributes().get("type").cloned().expect("reportAttributes.type must exist");
    let mut reports_attributes: JsMap<TelemetryMetricAttributeDefinition> = JsMap::new();
    reports_attributes.insert("type", reports_type);

    let mut duration_attributes: JsMap<TelemetryMetricAttributeDefinition> = JsMap::new();
    duration_attributes.insert(
        "task",
        start("Registered task name.", TelemetryAttributeType::String, true, None),
    );
    duration_attributes.insert(
        "phase",
        start("Invoked checkpoint phase.", TelemetryAttributeType::String, true, None),
    );
    duration_attributes.insert(
        "outcome",
        start("Phase outcome.", TelemetryAttributeType::String, true, None),
    );

    let mut active_attributes: JsMap<TelemetryMetricAttributeDefinition> = JsMap::new();
    active_attributes.insert(
        "task",
        start("Registered task name.", TelemetryAttributeType::String, true, None),
    );

    let mut metrics = JsMap::new();
    metrics.insert(
        "pi.durable.reports",
        TelemetryMetricDefinition {
            description: "Reports raised, grouped by their fixed ReportInfo type.".to_string(),
            unit: None,
            attributes: reports_attributes,
            kind: MetricKind::Counter,
            boundaries: None,
        },
    );
    metrics.insert(
        "pi.durable.phase.duration",
        TelemetryMetricDefinition {
            description: "Duration of a phase invocation and its decision commit.".to_string(),
            unit: Some("ms".to_string()),
            attributes: duration_attributes,
            kind: MetricKind::Histogram,
            boundaries: None,
        },
    );
    metrics.insert(
        "pi.durable.tasks.active",
        TelemetryMetricDefinition {
            description: "Live tasks held by this Harness; decremented at terminal settlement or close.".to_string(),
            unit: None,
            attributes: active_attributes,
            kind: MetricKind::UpDownCounter,
            boundaries: None,
        },
    );
    metrics
}

pub fn durable_telemetry_schema() -> TelemetrySchemaDefinition {
    let mut spans = JsMap::new();
    spans.insert("pi.durable.submit", submit_span());
    spans.insert("pi.durable.phase", phase_span());
    define_telemetry_schema(TelemetrySchemaDefinition {
        version: 1.0,
        spans,
        metrics: Some(metrics()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_version_spans_metrics() {
        let schema = durable_telemetry_schema();
        assert_eq!(schema.version, 1.0);
        let span_names: Vec<&str> = schema.spans.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(span_names, vec!["pi.durable.submit", "pi.durable.phase"]);
        let metrics = schema.metrics.as_ref().expect("metrics must exist");
        let metric_names: Vec<&str> = metrics.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            metric_names,
            vec!["pi.durable.reports", "pi.durable.phase.duration", "pi.durable.tasks.active"]
        );
    }

    #[test]
    fn attributes_key_and_enum() {
        let schema = durable_telemetry_schema();
        let submit = schema.spans.get("pi.durable.submit").expect("submit");
        let start_names: Vec<&str> = submit.start_attributes.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(start_names, vec!["submission.type", "conversation.id"]);
        let submission_type = submit.start_attributes.get("submission.type").expect("submission.type");
        assert!(submission_type.required);
        assert_eq!(
            submission_type.definition.values.as_ref().expect("values").len(),
            2
        );
        let result: &TelemetryAttributeDefinition = submit.end_attributes.get("result").expect("result");
        assert_eq!(result.attr_type, TelemetryAttributeType::String);

        let phase = schema.spans.get("pi.durable.phase").expect("phase");
        let phase_start: Vec<&str> = phase.start_attributes.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            phase_start,
            vec!["task.id", "task.name", "phase", "kind", "attempt", "resumed"]
        );
        let events = phase.events.as_ref().expect("events");
        let event_names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            event_names,
            vec![
                "pi.durable.entry",
                "pi.durable.submission",
                "pi.durable.report",
                "pi.durable.checkpoint",
                "pi.durable.replay",
            ]
        );
    }

    #[test]
    fn metrics_kind_and_unit() {
        let schema = durable_telemetry_schema();
        let metrics = schema.metrics.as_ref().expect("metrics");
        assert_eq!(metrics.get("pi.durable.reports").expect("reports").kind, MetricKind::Counter);
        let duration = metrics.get("pi.durable.phase.duration").expect("duration");
        assert_eq!(duration.kind, MetricKind::Histogram);
        assert_eq!(duration.unit.as_deref(), Some("ms"));
        assert_eq!(
            metrics.get("pi.durable.tasks.active").expect("active").kind,
            MetricKind::UpDownCounter
        );
    }

    #[test]
    fn serialization_wire_uses_key_source() {
        let wire = serde_json::to_value(durable_telemetry_schema()).expect("serialize");
        assert_eq!(wire["version"], serde_json::json!(1.0));
        assert!(wire["spans"]["pi.durable.submit"]["startAttributes"]["submission.type"]["values"]
            .as_array()
            .expect("values")
            .contains(&serde_json::json!("write")));
        assert_eq!(wire["metrics"]["pi.durable.phase.duration"]["unit"], serde_json::json!("ms"));
        assert!(wire["metrics"]["pi.durable.reports"].get("unit").is_none());
        assert!(wire["metrics"]["pi.durable.reports"].get("boundaries").is_none());
    }
}
