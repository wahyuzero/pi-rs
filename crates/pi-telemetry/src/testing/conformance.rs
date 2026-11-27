use std::rc::Rc;

use serde_json::json;

use crate::{
    AttributeValue, CallbackFailure, SpanAttributes, SpanLink, SpanOptions, SpanStatus,
    TelemetryCarrier,
};
use crate::memory::TelemetryContext;

use super::types::{TelemetryAdapterConformanceCase, TelemetryAdapterFixture};

fn ok(condition: bool, message: &str) {
    assert!(condition, "{message}");
}

fn strict_eq<T: PartialEq + std::fmt::Debug>(left: T, right: T) {
    assert_eq!(left, right);
}

fn deep_eq<T: PartialEq + std::fmt::Debug>(left: T, right: T) {
    assert_eq!(left, right);
}

fn s(value: &str) -> AttributeValue {
    AttributeValue::Str(value.to_string())
}

fn n(value: f64) -> AttributeValue {
    AttributeValue::Num(value)
}

fn attrs(pairs: &[(&str, AttributeValue)]) -> SpanAttributes {
    let mut map = crate::js_map::JsMap::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value.clone());
    }
    map
}

fn find_span<'a>(
    spans: &'a [crate::memory::RecordedSpan],
    name: &str,
) -> &'a crate::memory::RecordedSpan {
    spans
        .iter()
        .find(|candidate| candidate.name == name)
        .unwrap_or_else(|| panic!("Expected recorded span {name}"))
}

fn rejects_with_same_value(
    operation: Result<serde_json::Value, CallbackFailure>,
    expected: &CallbackFailure,
) {
    match operation {
        Ok(_) => panic!("Expected operation to reject"),
        Err(failure) => strict_eq(failure, expected.clone()),
    }
}

fn json_roundtrip_carrier(carrier: &TelemetryCarrier) -> TelemetryCarrier {
    let value = serde_json::to_value(carrier).expect("serialize carrier");
    serde_json::from_value(value).expect("parse carrier")
}

fn create_case(
    factory: std::rc::Rc<dyn Fn() -> TelemetryAdapterFixture>,
    group: &'static str,
    name: &'static str,
    test: std::rc::Rc<dyn Fn(&TelemetryAdapterFixture)>,
) -> TelemetryAdapterConformanceCase {
    TelemetryAdapterConformanceCase {
        group,
        name,
        run: Box::new(move || {
            let fixture = factory();
            test(&fixture);
        }),
    }
}

pub fn create_telemetry_adapter_conformance(
    factory: impl Fn() -> TelemetryAdapterFixture + 'static,
) -> Vec<TelemetryAdapterConformanceCase> {
    let factory: std::rc::Rc<dyn Fn() -> TelemetryAdapterFixture> = std::rc::Rc::new(factory);
    vec![
        // --- capabilities: carries adapter capabilities through contexts and spans ---
        create_case(
            factory.clone(),
            "capabilities",
            "carries adapter capabilities through contexts and spans",
            Rc::new(|fixture| {
                let metrics = fixture.context.metrics();
                let propagation = fixture.context.propagation();
                let assert_capabilities = |context: &TelemetryContext| {
                    ok(context.metrics().ptr_eq(&metrics), "metrics identity");
                    ok(
                        context.propagation().ptr_eq(&propagation),
                        "propagation identity",
                    );
                };
                assert_capabilities(&fixture.context);
                let context = fixture.context.clone();
                context
                    .start_span(
                        SpanOptions {
                            name: "capabilities".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            assert_capabilities(span);
                            span.start_span(
                                SpanOptions {
                                    name: "capabilities.child".to_string(),
                                    ..Default::default()
                                },
                                |child| {
                                    assert_capabilities(child);
                                    Ok(json!(null))
                                },
                            )?;
                            if propagation.inject(span).is_some() {
                                let parent = propagation.extract(span.carrier());
                                assert_capabilities(&parent);
                                parent.start_span(
                                    SpanOptions {
                                        name: "capabilities.extracted".to_string(),
                                        ..Default::default()
                                    },
                                    |child| {
                                        assert_capabilities(child);
                                        Ok(json!(null))
                                    },
                                )?;
                            }
                            Ok(json!(null))
                        },
                    )
                    .expect("capabilities span");
                let inert = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "capabilities.probe".to_string(),
                            ..Default::default()
                        },
                        |span| Ok(span.clone()),
                    )
                    .expect("probe span");
                inert
                    .start_span(
                        SpanOptions {
                            name: "capabilities.inert".to_string(),
                            ..Default::default()
                        },
                        |inert_child| {
                            assert_capabilities(inert_child);
                            Ok(json!(null))
                        },
                    )
                    .expect("inert span");
            }),
        ),
        // --- metrics: records ordered measurements ---
        create_case(
            factory.clone(),
            "metrics",
            "records ordered measurements and optional histogram exemplars",
            Rc::new(|fixture| {
                let metrics = fixture.context.metrics();
                metrics.counter(
                    "bytes",
                    Some(crate::metrics::InstrumentOptions {
                        description: Some("Encoded bytes".to_string()),
                        unit: Some("By".to_string()),
                    }),
                )
                    .add(12.0, Some(&attrs(&[("direction", s("out"))])));
                let active = metrics.up_down_counter("active", None);
                active.add(1.0, None);
                active.add(-1.0, None);
                let histogram = metrics.histogram(
                    "duration",
                    Some(crate::metrics::HistogramOptions {
                        unit: Some("ms".to_string()),
                        boundaries: Some(vec![1.0, 10.0]),
                        ..Default::default()
                    }),
                );
                let context = fixture.context.clone();
                context
                    .start_span(
                        SpanOptions {
                            name: "measured".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            histogram.record(5.0, Some(&attrs(&[("method", s("read"))])), Some(span));
                            Ok(json!(null))
                        },
                    )
                    .expect("measured span");
                let measurements = fixture.context.get_metrics();
                deep_eq(
                    measurements
                        .iter()
                        .map(|m| {
                            (
                                m.kind,
                                m.name.as_str(),
                                m.value,
                            )
                        })
                        .collect::<Vec<_>>(),
                    vec![
                        (crate::metrics::MetricKind::Counter, "bytes", 12.0),
                        (crate::metrics::MetricKind::UpDownCounter, "active", 1.0),
                        (crate::metrics::MetricKind::UpDownCounter, "active", -1.0),
                        (crate::metrics::MetricKind::Histogram, "duration", 5.0),
                    ],
                );
                deep_eq(measurements[0].attributes.clone(), attrs(&[("direction", s("out"))]));
                strict_eq(
                    measurements[0].description.as_deref(),
                    Some("Encoded bytes"),
                );
                strict_eq(measurements[0].unit.as_deref(), Some("By"));
                deep_eq(measurements[3].boundaries.clone(), Some(vec![1.0, 10.0]));
                let spans = fixture.context.get_spans();
                deep_eq(
                    measurements[3].context.clone(),
                    Some(find_span(&spans, "measured").context.clone()),
                );
            }),
        ),
        // --- metrics: copies instrument metadata and measurement attributes ---
        create_case(
            factory.clone(),
            "metadata",
            "copies instrument metadata and measurement attributes",
            Rc::new(|fixture| {
                let metrics = fixture.context.metrics();
                let mut boundaries = vec![1.0, 10.0];
                let mut options = crate::metrics::HistogramOptions {
                    description: Some("Original".to_string()),
                    boundaries: Some(boundaries.clone()),
                    ..Default::default()
                };
                let histogram = metrics.histogram("snapshot", Some(options.clone()));
                boundaries.push(100.0);
                options.description = Some("Changed".to_string());
                strict_eq(options.description.as_deref(), Some("Changed"));
                let mut tags = attrs(&[("tags", AttributeValue::Array(vec![s("original")]))]);
                histogram.record(-1.0, Some(&tags), None);
                tags.insert(
                    "tags".to_string(),
                    AttributeValue::Array(vec![s("original"), s("changed")]),
                );
                let measurements = fixture.context.get_metrics();
                strict_eq(measurements.len(), 1);
                deep_eq(
                    measurements[0].attributes.clone(),
                    attrs(&[("tags", AttributeValue::Array(vec![s("original")]))]),
                );
                deep_eq(measurements[0].boundaries.clone(), Some(vec![1.0, 10.0]));
                strict_eq(measurements[0].description.as_deref(), Some("Original"));
                strict_eq(measurements[0].context.clone(), None);
            }),
        ),
        // --- links: records initial and late links without changing parents ---
        create_case(
            factory.clone(),
            "links",
            "records initial and late links without changing parents",
            Rc::new(|fixture| {
                let target = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "target".to_string(),
                            ..Default::default()
                        },
                        |span| Ok(span.clone()),
                    )
                    .expect("target span");
                let mut attributes = attrs(&[("reason", AttributeValue::Array(vec![s("initial")]))]);
                let context = fixture.context.clone();
                context
                    .start_span(
                        SpanOptions {
                            name: "linked".to_string(),
                            attributes: None,
                            links: vec![SpanLink {
                                context: target.clone(),
                                attributes: Some(attributes.clone()),
                            }],
                        },
                        |span| {
                            attributes.insert(
                                "reason".to_string(),
                                AttributeValue::Array(vec![s("initial"), s("mutated")]),
                            );
                            span.add_link(SpanLink {
                                context: target.clone(),
                                attributes: Some(attrs(&[("reason", s("late"))])),
                            });
                            span.add_link(SpanLink {
                                context: TelemetryContext::noop(),
                                attributes: None,
                            });
                            Ok(json!(null))
                        },
                    )
                    .expect("linked span");
                let spans = fixture.context.get_spans();
                let linked = find_span(&spans, "linked");
                strict_eq(linked.parent_id, None);
                strict_eq(linked.parent_context.clone(), None);
                let target_context = find_span(&spans, "target").context.clone();
                deep_eq(
                    linked.links.clone(),
                    vec![
                        crate::memory::RecordedLinkSnapshot {
                            context: target_context.clone(),
                            attributes: attrs(&[("reason", AttributeValue::Array(vec![s("initial")]))]),
                        },
                        crate::memory::RecordedLinkSnapshot {
                            context: target_context,
                            attributes: attrs(&[("reason", s("late"))]),
                        },
                    ],
                );
            }),
        ),
        // --- links: ignores links added after source settlement ---
        create_case(
            factory.clone(),
            "links",
            "ignores links added after source settlement",
            Rc::new(|fixture| {
                let source = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "link-source".to_string(),
                            ..Default::default()
                        },
                        |span| Ok(span.clone()),
                    )
                    .expect("source span");
                source.add_link(SpanLink {
                    context: source.clone(),
                    attributes: None,
                });
                let spans = fixture.context.get_spans();
                deep_eq(find_span(&spans, "link-source").links.clone(), vec![]);
            }),
        ),
        // --- propagation: roundtrips parent identity through JSON ---
        create_case(
            factory.clone(),
            "propagation",
            "roundtrips parent identity through JSON without retaining the carrier",
            Rc::new(|fixture| {
                let propagation = fixture.context.propagation();
                let context = fixture.context.clone();
                context
                    .start_span(
                        SpanOptions {
                            name: "sender".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            let carrier = propagation.inject(span).expect("carrier sender");
                            let wire = json_roundtrip_carrier(&carrier);
                            let parent = propagation.extract(Some(&wire));
                            let mut mutated = wire.clone();
                            for (_, value) in mutated.iter_mut() {
                                *value = crate::CarrierValue::Str("mutated".to_string());
                            }
                            let _ = mutated;
                            parent
                                .start_span(
                                    SpanOptions {
                                        name: "receiver".to_string(),
                                        ..Default::default()
                                    },
                                    |_| Ok(json!(42)),
                                )
                                .expect("receiver span");
                            deep_eq(propagation.inject(span), Some(carrier));
                            Ok(json!(null))
                        },
                    )
                    .expect("sender span");
                let spans = fixture.context.get_spans();
                deep_eq(
                    find_span(&spans, "receiver").parent_context.clone(),
                    Some(find_span(&spans, "sender").context.clone()),
                );
            }),
        ),
        // --- propagation: absent and unknown carriers produce recorded roots ---
        create_case(
            factory.clone(),
            "propagation",
            "absent and unknown carriers produce recorded roots",
            Rc::new(|fixture| {
                let propagation = fixture.context.propagation();
                strict_eq(propagation.inject(&TelemetryContext::noop()), None);
                let empty: TelemetryCarrier = crate::js_map::JsMap::new();
                let mut unknown: TelemetryCarrier = crate::js_map::JsMap::new();
                unknown.insert(
                    "unknown".to_string(),
                    crate::CarrierValue::Str("format".to_string()),
                );
                for (index, carrier) in [None, Some(&empty), Some(&unknown)].into_iter().enumerate() {
                    let context = propagation.extract(carrier);
                    let result = context
                        .start_span(
                            SpanOptions {
                                name: format!("fallback-{index}"),
                                ..Default::default()
                            },
                            |_| Ok(json!(42)),
                        )
                        .expect("fallback span");
                    strict_eq(result, json!(42));
                }
                for span in fixture.context.get_spans() {
                    strict_eq(span.parent_context, None);
                }
            }),
        ),
        // --- propagation: propagates across fresh adapters and multiple hops ---
        create_case(
            factory.clone(),
            "propagation",
            "propagates across fresh adapters and multiple hops",
            Rc::new(|fixture| {
                let receiver = TelemetryAdapterFixture::in_memory();
                let worker = TelemetryAdapterFixture::in_memory();
                let sender_propagation = fixture.context.propagation();
                let sender_carrier = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "sender".to_string(),
                            ..Default::default()
                        },
                        |span| Ok(sender_propagation.inject(span)),
                    )
                    .expect("sender span");
                ok(sender_carrier.is_some(), "sender carrier present");
                let receiver_propagation = receiver.context.propagation();
                let receiver_hop = receiver_propagation.extract(
                    sender_carrier
                        .as_ref()
                        .map(|c| json_roundtrip_carrier(c))
                        .as_ref(),
                );
                let receiver_carrier = {
                    let mut captured: Option<crate::TelemetryCarrier> = None;
                    receiver_hop
                        .start_span(
                            SpanOptions {
                                name: "receiver".to_string(),
                                ..Default::default()
                            },
                            |span| {
                                captured = receiver_propagation.inject(span);
                                Ok(json!(null))
                            },
                        )
                        .expect("receiver span");
                    captured
                };
                ok(receiver_carrier.is_some(), "receiver carrier present");
                let worker_propagation = worker.context.propagation();
                let worker_hop = worker_propagation.extract(
                    receiver_carrier
                        .as_ref()
                        .map(|c| json_roundtrip_carrier(c))
                        .as_ref(),
                );
                worker_hop
                    .start_span(
                        SpanOptions {
                            name: "worker".to_string(),
                            ..Default::default()
                        },
                        |_| Ok(json!(null)),
                    )
                    .expect("worker span");
                let receiver_spans = receiver.context.get_spans();
                let worker_spans = worker.context.get_spans();
                deep_eq(
                    find_span(&receiver_spans, "receiver").parent_context.clone(),
                    sender_carrier,
                );
                deep_eq(
                    find_span(&worker_spans, "worker").parent_context.clone(),
                    receiver_carrier,
                );
            }),
        ),
        // --- callback lifecycle: admits once synchronously and preserves the result ---
        create_case(
            factory.clone(),
            "callback lifecycle",
            "admits once synchronously and preserves the result",
            Rc::new(|fixture| {
                let expected = json!({"value": 42});
                let result = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "success".to_string(),
                            ..Default::default()
                        },
                        |_| Ok(expected.clone()),
                    )
                    .expect("success span");
                strict_eq(result, expected);
                let spans = fixture.context.get_spans();
                deep_eq(find_span(&spans, "success").status.clone(), SpanStatus::Ok);
                strict_eq(find_span(&spans, "success").settled, true);
            }),
        ),
        // --- callback lifecycle: preserves rejection values ---
        create_case(
            factory.clone(),
            "callback lifecycle",
            "preserves synchronous and asynchronous rejection values",
            Rc::new(|fixture| {
                let sync_error = CallbackFailure::Error {
                    name: "Error".to_string(),
                    message: "sync".to_string(),
                };
                rejects_with_same_value(
                    fixture.context.start_span(
                        SpanOptions {
                            name: "sync-error".to_string(),
                            ..Default::default()
                        },
                        |_| Err(sync_error.clone()),
                    ),
                    &sync_error,
                );

                let async_error = CallbackFailure::Other(json!({"kind": "async"}));
                rejects_with_same_value(
                    fixture.context.start_span(
                        SpanOptions {
                            name: "async-error".to_string(),
                            ..Default::default()
                        },
                        |_| Err(async_error.clone()),
                    ),
                    &async_error,
                );

                rejects_with_same_value(
                    fixture.context.start_span(
                        SpanOptions {
                            name: "undefined-error".to_string(),
                            ..Default::default()
                        },
                        |_| Err(CallbackFailure::Other(serde_json::Value::Null)),
                    ),
                    &CallbackFailure::Other(serde_json::Value::Null),
                );

                let spans = fixture.context.get_spans();
                for name in ["sync-error", "async-error", "undefined-error"] {
                    ok(
                        find_span(&spans, name).status.is_error(),
                        "error status recorded",
                    );
                }
            }),
        ),
        // --- status: uses last explicit status without automatic overwrite ---
        create_case(
            factory.clone(),
            "status",
            "uses last explicit status without automatic overwrite",
            Rc::new(|fixture| {
                let error_status = |message: &str| {
                    SpanStatus::Error {
                        error: Some(crate::StatusError {
                            name: "Expected".to_string(),
                            message: message.to_string(),
                        }),
                    }
                };
                fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "last-status".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            span.set_status(error_status("first"));
                            span.set_status(SpanStatus::Ok);
                            Ok(json!(null))
                        },
                    )
                    .expect("last-status span");

                rejects_with_same_value(
                    fixture.context.start_span(
                        SpanOptions {
                            name: "explicit-before-throw".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            span.set_status(SpanStatus::Ok);
                            Err(CallbackFailure::Error {
                                name: "Error".to_string(),
                                message: "after explicit status".to_string(),
                            })
                        },
                    ),
                    &CallbackFailure::Error {
                        name: "Error".to_string(),
                        message: "after explicit status".to_string(),
                    },
                );

                rejects_with_same_value(
                    fixture.context.start_span(
                        SpanOptions {
                            name: "explicit-before-rejection".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            span.set_status(error_status("async failure"));
                            Err(CallbackFailure::Error {
                                name: "Error".to_string(),
                                message: "after async explicit status".to_string(),
                            })
                        },
                    ),
                    &CallbackFailure::Error {
                        name: "Error".to_string(),
                        message: "after async explicit status".to_string(),
                    },
                );

                fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "expected-failure".to_string(),
                            ..Default::default()
                        },
                        |span| {
                            span.set_status(error_status("returned failure"));
                            Ok(json!({"ok": false}))
                        },
                    )
                    .expect("expected-failure span");

                let spans = fixture.context.get_spans();
                deep_eq(find_span(&spans, "last-status").status.clone(), SpanStatus::Ok);
                deep_eq(
                    find_span(&spans, "explicit-before-throw").status.clone(),
                    SpanStatus::Ok,
                );
                deep_eq(
                    find_span(&spans, "explicit-before-rejection").status.clone(),
                    error_status("async failure"),
                );
                deep_eq(
                    find_span(&spans, "expected-failure").status.clone(),
                    error_status("returned failure"),
                );
            }),
        ),
        // --- recording: merges attributes and records ordered events ---
        create_case(
            factory.clone(),
            "recording",
            "merges attributes and records ordered events",
            Rc::new(|fixture| {
                let context = fixture.context.clone();
                context
                    .start_span(
                        SpanOptions {
                            name: "recording".to_string(),
                            attributes: Some(attrs(&[
                                ("start", s("value")),
                                ("overwrite", s("start")),
                                ("ignored", AttributeValue::Undefined),
                            ])),
                            links: Vec::new(),
                        },
                        |span| {
                            span.set_attributes(&attrs(&[
                                ("count", n(1.0)),
                                ("overwrite", s("middle")),
                            ]));
                            span.set_attributes(&attrs(&[
                                ("count", AttributeValue::Undefined),
                                ("overwrite", s("end")),
                            ]));
                            span.add_event(
                                "first",
                                Some(&attrs(&[
                                    ("index", n(1.0)),
                                    ("ignored", AttributeValue::Undefined),
                                ])),
                            );
                            span.add_event("second", Some(&attrs(&[("index", n(2.0))])));
                            Ok(json!(null))
                        },
                    )
                    .expect("recording span");

                let spans = fixture.context.get_spans();
                let span = find_span(&spans, "recording");
                deep_eq(
                    span.attributes.clone(),
                    attrs(&[("start", s("value")), ("overwrite", s("end")), ("count", n(1.0))]),
                );
                deep_eq(
                    span.events.clone(),
                    vec![
                        crate::memory::RecordedEventSnapshot {
                            name: "first".to_string(),
                            attributes: attrs(&[("index", n(1.0))]),
                        },
                        crate::memory::RecordedEventSnapshot {
                            name: "second".to_string(),
                            attributes: attrs(&[("index", n(2.0))]),
                        },
                    ],
                );
            }),
        ),
        // --- recording: makes calls after settlement inert ---
        create_case(
            factory.clone(),
            "recording",
            "makes calls after settlement inert",
            Rc::new(|fixture| {
                let captured = fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "settled".to_string(),
                            attributes: Some(attrs(&[("value", s("initial"))])),
                            links: Vec::new(),
                        },
                        |span| Ok(span.clone()),
                    )
                    .expect("settled span");

                captured.set_attributes(&attrs(&[("value", s("late"))]));
                captured.add_event("late", Some(&attrs(&[("value", AttributeValue::Bool(true))])));
                captured.set_status(SpanStatus::Error { error: None });
                let child_result = captured
                    .start_span(
                        SpanOptions {
                            name: "late-child".to_string(),
                            ..Default::default()
                        },
                        |_| Ok(json!(7)),
                    )
                    .expect("late-child (inert) span");
                strict_eq(child_result, json!(7));

                let spans = fixture.context.get_spans();
                strict_eq(spans.len(), 1);
                deep_eq(spans[0].attributes.clone(), attrs(&[("value", s("initial"))]));
                deep_eq(spans[0].events.clone(), vec![]);
                deep_eq(spans[0].status.clone(), SpanStatus::Ok);
            }),
        ),
        create_case(
            factory.clone(),
            "parentage",
            "records nested child relationships with end sequence order",
            Rc::new(|fixture| {
                fixture
                    .context
                    .start_span(
                        SpanOptions {
                            name: "parent".to_string(),
                            ..Default::default()
                        },
                        |parent| {
                            parent
                                .start_span(
                                    SpanOptions {
                                        name: "first-child".to_string(),
                                        ..Default::default()
                                    },
                                    |_| Ok(json!("done")),
                                )
                                .expect("first-child span");
                            let second = parent
                                .start_span(
                                    SpanOptions {
                                        name: "second-child".to_string(),
                                        ..Default::default()
                                    },
                                    |_| Ok(json!("done")),
                                )
                                .expect("second-child span");
                            strict_eq(second, json!("done"));
                            Ok(json!(null))
                        },
                    )
                    .expect("parent span");

                let spans = fixture.context.get_spans();
                let parent = find_span(&spans, "parent");
                let first = find_span(&spans, "first-child");
                let second = find_span(&spans, "second-child");
                strict_eq(parent.parent_id, None);
                strict_eq(first.parent_id, Some(parent.id));
                strict_eq(second.parent_id, Some(parent.id));
                let parent_seq = parent.end_sequence.expect("endSequence parent");
                let first_seq = first.end_sequence.expect("endSequence first");
                let second_seq = second.end_sequence.expect("endSequence second");
                ok(first_seq < parent_seq, "first < parent");
                ok(second_seq < parent_seq, "second < parent");
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::types::TelemetryAdapterFixture;
    use super::create_telemetry_adapter_conformance;

    #[test]
    fn in_memory_adapter_passes_all_conformance_cases() {
        let cases = create_telemetry_adapter_conformance(TelemetryAdapterFixture::in_memory);
        assert!(cases.len() >= 14);
        for case in &cases {
            (case.run)();
        }
    }
}
