//! The caller's command outcome takes precedence over exporter failures.
use super::*;
use crate::transport::{Signal, Transport};
use diapason_exec_events::{ThreadEvent, ThreadStartedEvent};
use opentelemetry_proto::tonic::collector::{
    logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest, trace::v1::ExportTraceServiceRequest,
};
use prost::Message;
use rstest::rstest;
use std::time::Duration;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

fn runtime(origin: &str) -> Result<TelemetryRuntime> {
    let client =
        |signal, route: &str| Transport::new(signal, &format!("{origin}/v1/{route}"), None, Duration::from_secs(1));
    Ok(TelemetryRuntime {
        service_name: "diapason-test".to_owned(),
        traces: Some(TraceOptions {
            ratio: 1.0,
            client: client(Signal::Traces, "traces")?,
        }),
        metrics: Some(MetricOptions {
            delta: false,
            interval: Duration::from_secs(10),
            client: client(Signal::Metrics, "metrics")?,
        }),
        logs: Some(LogOptions {
            queue: EventQueue::new(10, 16384, 1024)?,
            client: client(Signal::Logs, "logs")?,
        }),
        shutdown: Duration::from_secs(2),
    })
}

fn emit() {
    observe(&ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "CONTENT_CANARY".to_owned() }));
}

#[rstest]
#[tokio::test]
async fn exports_three_independent_signals() -> Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(Vec::<u8>::new())
                .insert_header("content-type", "application/x-protobuf"),
        )
        .mount(&server)
        .await;
    emit();
    let output = runtime(&server.uri())?
        .run(async {
            emit();
            Ok(42)
        })
        .await?;
    emit();
    assert_eq!(output, 42);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);
    let mut seen = std::collections::BTreeSet::new();
    let mut log_context = None;
    let mut trace_context = None;
    for request in requests {
        assert!(seen.insert(request.url.path().to_owned()));
        assert!(!String::from_utf8_lossy(&request.body).contains("CONTENT_CANARY"));
        let bytes = request.body.as_slice();
        match request.url.path() {
            "/v1/logs" => {
                let logs = ExportLogsServiceRequest::decode(bytes)?;
                let record = &logs.resource_logs[0].scope_logs[0].log_records[0];
                assert_eq!(record.flags, 1);
                log_context = Some((record.trace_id.clone(), record.span_id.clone()));
                assert_eq!(logs.resource_logs[0].scope_logs[0].log_records.len(), 1);
            }
            "/v1/traces" => {
                let traces = ExportTraceServiceRequest::decode(bytes)?;
                let span = &traces.resource_spans[0].scope_spans[0].spans[0];
                trace_context = Some((span.trace_id.clone(), span.span_id.clone()));
                assert_eq!(traces.resource_spans[0].scope_spans[0].spans[0].name, "diapason.interaction");
            }
            "/v1/metrics" => {
                let metrics = ExportMetricsServiceRequest::decode(bytes)?;
                assert!(!metrics.resource_metrics[0].scope_metrics[0].metrics.is_empty());
            }
            _ => panic!("unexpected route"),
        }
    }
    assert!(trace_context.is_some());
    assert_eq!(trace_context, log_context);
    Ok(())
}

#[rstest]
#[tokio::test]
async fn collector_timeout_preserves_failure() -> Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(20)))
        .mount(&server)
        .await;
    let mut setup = runtime(&server.uri())?;
    setup.shutdown = Duration::from_millis(50);
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        setup.run(async {
            emit();
            Err::<(), _>(anyhow::anyhow!("operation failed"))
        }),
    )
    .await?;
    assert_eq!(result.unwrap_err().to_string(), "operation failed");
    Ok(())
}

fn terminal(subtype: diapason_exec_events::ThreadCompletionSubtype) -> ThreadEvent {
    ThreadEvent::ThreadCompleted(diapason_exec_events::ThreadCompletedEvent {
        thread_id: "CONTENT_CANARY".into(),
        session_id: "CONTENT_CANARY".into(),
        subtype,
        outcome_code: "CONTENT_CANARY".into(),
        result: None,
        stop_reason: None,
        usage: Default::default(),
        total_cost_usd: None,
        num_turns: 1,
    })
}

#[rstest]
#[tokio::test]
async fn overlapping_commands_report_their_own_thread_outcome() -> Result<()> {
    use diapason_exec_events::ThreadCompletionSubtype::{Cancelled, ErrorDuringExecution, Success, Unknown};
    use opentelemetry_proto::tonic::trace::v1::status::StatusCode;
    for failure in [Cancelled, ErrorDuringExecution, Unknown] {
        let left = MockServer::start().await;
        let right = MockServer::start().await;
        for server in [&left, &right] {
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200))
                .mount(server)
                .await;
        }
        let failed = runtime(&left.uri())?;
        let mut passed = runtime(&right.uri())?;
        passed.logs = None;
        let (a, b) = tokio::join!(
            failed.run(async {
                observe(&terminal(failure));
                tokio::task::yield_now().await;
                Ok(123)
            }),
            passed.run(async {
                observe(&terminal(Success));
                tokio::task::yield_now().await;
                Ok(456)
            }),
        );
        assert_eq!((a?, b?), (123, 456));
        for (server, status, label) in [
            (
                &left,
                if failure == Cancelled {
                    StatusCode::Unset
                } else {
                    StatusCode::Error
                },
                if failure == Cancelled { "cancelled" } else { "failure" },
            ),
            (&right, StatusCode::Ok, "success"),
        ] {
            let requests = server.received_requests().await.expect("recorded requests");
            let body = |path: &str| {
                let bytes = &requests.iter().find(|request| request.url.path() == path).expect("signal").body;
                assert!(!String::from_utf8_lossy(bytes).contains("CONTENT_CANARY"));
                bytes.as_slice()
            };
            let traces = ExportTraceServiceRequest::decode(body("/v1/traces"))?;
            let span = &traces.resource_spans[0].scope_spans[0].spans[0];
            assert_eq!(span.status.as_ref().expect("status").code(), status);
            let metrics = ExportMetricsServiceRequest::decode(body("/v1/metrics"))?;
            assert_eq!(interaction_outcome(&metrics), label);
        }
    }
    Ok(())
}

pub(super) fn interaction_outcome(request: &ExportMetricsServiceRequest) -> &str {
    use opentelemetry_proto::tonic::{common::v1::any_value::Value, metrics::v1::metric::Data};
    let counter = request.resource_metrics[0].scope_metrics[0]
        .metrics
        .iter()
        .find(|metric| metric.name == "diapason.interaction.completed")
        .expect("interaction counter");
    let Some(Data::Sum(sum)) = &counter.data else {
        panic!("expected a sum")
    };
    assert_eq!(sum.data_points.len(), 1);
    let label = sum.data_points[0]
        .attributes
        .iter()
        .find(|kv| kv.key == "outcome")
        .expect("outcome");
    let Some(Value::StringValue(text)) = label.value.as_ref().and_then(|v| v.value.as_ref()) else {
        panic!("expected outcome text");
    };
    text
}

#[rstest]
fn turn_budget_reserves_root_and_closes_each_turn_once() -> Result<()> {
    use crate::traces::Interaction;
    use diapason_exec_events::{TurnCompletedEvent, TurnStartedEvent};
    let mut trace = Interaction::start("bounded", 1.0);
    let start = ThreadEvent::TurnStarted(TurnStartedEvent::default());
    let end = ThreadEvent::TurnCompleted(TurnCompletedEvent { usage: Default::default() });
    trace.observe(&start);
    for _ in 0..100 {
        trace.observe(&start);
        trace.observe(&end);
        trace.observe(&end);
    }
    trace.end(outcome::Outcome::Success);
    let bytes = trace.encode()?.expect("sampled");
    let traces = ExportTraceServiceRequest::decode(bytes.as_slice())?;
    let spans = &traces.resource_spans[0].scope_spans[0].spans;
    assert_eq!(spans.len(), 33);
    let root = &spans[0];
    assert_eq!(root.name, "diapason.interaction");
    for (index, turn) in spans[1..].iter().enumerate() {
        assert_eq!(turn.name, "diapason.turn");
        assert_eq!(turn.parent_span_id, root.span_id);
        assert_eq!(turn.trace_id, root.trace_id);
        assert!(turn.start_time_unix_nano >= root.start_time_unix_nano);
        assert!(turn.end_time_unix_nano <= root.end_time_unix_nano);
        let expected = if index == 0 { "abandoned" } else { "success" };
        let attr = turn
            .attributes
            .iter()
            .find(|a| a.key == "diapason.outcome")
            .expect("safe attribute");
        assert_eq!(
            attr.value.as_ref().and_then(|v| v.value.clone()),
            Some(opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(expected.into()))
        );
    }
    Ok(())
}

#[rstest]
#[case(Some(InferenceResult::Complete), true, "success")]
#[case(Some(InferenceResult::Failed), true, "failure")]
#[case(Some(InferenceResult::Cancelled), false, "cancelled")]
#[case(None, false, "abandoned")]
#[tokio::test]
async fn inference_observes_first_output_once(
    #[case] terminal: Option<InferenceResult>,
    #[case] output: bool,
    #[case] outcome: &str,
) -> Result<()> {
    use monotony::test_util::SharedManualMonotonicClock;
    use opentelemetry_proto::tonic::metrics::v1::metric::Data;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let mut options = runtime(&server.uri())?;
    options.logs = None;
    options
        .run(async {
            observe(&ThreadEvent::TurnStarted(Default::default()));
            let clock = SharedManualMonotonicClock::new(std::time::Instant::now());
            let mut call = Inference::with_clock("PROVIDER_CANARY", "MODEL_CANARY", clock.clone());
            clock.advance(Duration::from_millis(125));
            if output {
                call.output();
            }
            clock.advance(Duration::from_millis(375));
            if output {
                call.output();
            }
            clock.advance(Duration::from_millis(500));
            if let Some(result) = terminal {
                call.finish(result);
            }
            Ok(())
        })
        .await?;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let body = request.body.as_slice();
        assert!(!String::from_utf8_lossy(body).contains("CANARY"));
        if request.url.path() == "/v1/metrics" {
            let metrics = ExportMetricsServiceRequest::decode(body)?;
            let mut values = std::collections::BTreeMap::new();
            for metric in &metrics.resource_metrics[0].scope_metrics[0].metrics {
                if !metric.name.starts_with("gen_ai.") {
                    continue;
                }
                let Some(Data::Histogram(histogram)) = &metric.data else {
                    panic!("expected histogram")
                };
                assert_eq!(metric.unit, "s");
                assert_eq!(histogram.data_points.len(), 1);
                let point = &histogram.data_points[0];
                assert_eq!(point.count, 1);
                assert_eq!(point.explicit_bounds.last(), Some(&81.92));
                assert!(values.insert(metric.name.as_str(), point.sum.unwrap()).is_none());
            }
            assert_eq!(values.get("gen_ai.client.inference.duration"), Some(&1.0));
            assert_eq!(values.get("gen_ai.client.inference.time_to_first_chunk").copied(), output.then_some(0.125));
        } else {
            let traces = ExportTraceServiceRequest::decode(body)?;
            let spans = &traces.resource_spans[0].scope_spans[0].spans;
            assert_eq!(spans.len(), 3);
            let chat = spans.iter().find(|s| s.name == "chat").unwrap();
            let turn = spans.iter().find(|s| s.name == "diapason.turn").unwrap();
            assert_eq!(chat.parent_span_id, turn.span_id);
            assert_eq!(chat.end_time_unix_nano - chat.start_time_unix_nano, 1_000_000_000);
            assert_eq!(chat.dropped_attributes_count, 0);
            let value = chat.attributes.iter().find(|a| a.key == "diapason.outcome").unwrap();
            assert_eq!(
                value.value.as_ref().unwrap().value,
                Some(opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(outcome.into()))
            );
        }
    }
    Ok(())
}

#[rstest]
fn full_inference_budget_preserves_turns_and_root() -> Result<()> {
    let mut trace = traces::Interaction::start(&"x".repeat(64), 1.0);
    for _ in 0..100 {
        trace.observe(&ThreadEvent::TurnStarted(Default::default()));
        let identity = inference::Identity { provider: "openai", model: Some("gpt-4o-mini") };
        if let Some(mut span) = trace.inference(identity) {
            span.usage("complete");
            span.cost(
                CostEvidence {
                    reported: Some(Charge {
                        nanos: u64::MAX,
                        complete: true,
                        currency: Currency::USD,
                        evidence_id: uuid::Uuid::from_u128(1),
                        pricing_model_id: uuid::Uuid::from_u128(2),
                        revision: Some(uuid::Uuid::from_u128(3)),
                    }),
                    estimated: None,
                }
                .select(),
            );
            if let Some(request) = trace.attempt(&span.context(), u32::MAX) {
                request.finish(outcome::Outcome::Failure, Duration::ZERO, Some("authentication"));
            }
            span.finish(outcome::Outcome::Abandoned, Duration::ZERO, Some(Duration::ZERO));
        }
    }
    trace.end(outcome::Outcome::Abandoned);
    let bytes = trace.encode()?.unwrap();
    let traces = ExportTraceServiceRequest::decode(bytes.as_slice())?;
    let spans = &traces.resource_spans[0].scope_spans[0].spans;
    assert_eq!(spans[0].name, "diapason.interaction");
    assert_eq!(spans.len(), 61);
    assert!(bytes.len() <= 16 * 1024);
    assert!(spans.iter().any(|s| s.dropped_attributes_count == 7));
    for span in spans.iter().filter(|s| s.name.starts_with("chat ")) {
        assert!(span.attributes.iter().any(|a| a.key == "diapason.outcome"));
        let billing = span.attributes.iter().filter(|a| a.key.starts_with("diapason.cost.")).count();
        assert!(matches!((billing, span.dropped_attributes_count), (7, 0) | (0, 7)));
    }
    Ok(())
}

#[rstest]
#[case(false)]
#[case(true)]
#[tokio::test]
async fn concurrent_dispatches_isolate_physical_retries(#[case] websocket_first: bool) -> Result<()> {
    use opentelemetry_proto::tonic::{
        common::v1::any_value::Value,
        metrics::v1::{metric::Data, number_data_point},
    };
    let sink = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&sink)
        .await;
    let provider = MockServer::start().await;
    for (path, status) in [("/busy", 429), ("/ok", 200)] {
        Mock::given(wiremock::matchers::path(path))
            .respond_with(ResponseTemplate::new(status).set_body_string("CONTENT_CANARY"))
            .mount(&provider)
            .await;
    }
    let client = reqwest::Client::builder().no_proxy().build()?;
    let send = |path: &str| observe_provider_http(client.post(format!("{}{path}", provider.uri())).send());
    let call = |retry: bool| async move {
        let clock = monotony::test_util::SharedManualMonotonicClock::new(std::time::Instant::now());
        let inference = Inference::with_clock("openai", "gpt-4", clock.clone());
        inference
            .attempts()
            .run(async {
                if retry {
                    if websocket_first {
                        let failed = async {
                            clock.advance(Duration::from_millis(17));
                            Err::<(), _>("SOCKET_CANARY")
                        };
                        assert_eq!(observe_provider_websocket(failed).await, Err("SOCKET_CANARY"));
                    } else {
                        assert_eq!(send("/busy").await.unwrap().status(), 429);
                    }
                }
                if websocket_first && !retry {
                    let success = async {
                        clock.advance(Duration::from_millis(17));
                        Ok::<_, ()>("REPLY_CANARY")
                    };
                    assert_eq!(observe_provider_websocket(success).await, Ok("REPLY_CANARY"));
                } else {
                    assert_eq!(send("/ok").await.unwrap().status(), 200);
                }
            })
            .await;
        inference.finish(InferenceResult::Complete);
    };
    runtime(&sink.uri())?
        .run(async {
            agent_retry();
            tokio::join!(agent_attempt(call(true)), agent_attempt(call(false)));
            Ok(())
        })
        .await?;
    let requests = sink.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let body = request.body.as_slice();
        assert!(!String::from_utf8_lossy(body).contains("CANARY"));
        if request.url.path() == "/v1/metrics" {
            let metrics = ExportMetricsServiceRequest::decode(body)?;
            let records = &metrics.resource_metrics[0].scope_metrics[0].metrics;
            let metric = |name: &str| records.iter().find(|m| m.name == name).unwrap().data.as_ref().unwrap();
            let Data::Sum(sum) = metric("diapason.retry.count") else {
                panic!("retry count")
            };
            assert_eq!(sum.data_points.len(), 2);
            let mut layers = Vec::new();
            for point in &sum.data_points {
                assert_eq!(point.value, Some(number_data_point::Value::AsInt(1)));
                assert_eq!(point.attributes[0].key, "layer");
                let Some(Value::StringValue(layer)) = &point.attributes[0].value.as_ref().unwrap().value else {
                    panic!("retry layer")
                };
                layers.push(layer.as_str());
            }
            layers.sort();
            assert_eq!(layers, ["agent", "provider"]);
            for (name, count) in [
                ("diapason.operation.duration", 3),
                ("gen_ai.client.inference.duration", 2),
            ] {
                let Data::Histogram(histogram) = metric(name) else {
                    panic!("duration")
                };
                assert_eq!(histogram.data_points.iter().map(|p| p.count).sum::<u64>(), count);
            }
        } else {
            let traces = ExportTraceServiceRequest::decode(body)?;
            let spans = &traces.resource_spans[0].scope_spans[0].spans;
            assert_eq!(spans.len(), 6);
            let mut counts = Vec::new();
            let mut ids = std::collections::BTreeSet::new();
            for parent in spans.iter().filter(|s| s.name == "chat gpt-4") {
                for key in ["diapason.operation.id", "diapason.agent.attempt.id"] {
                    let id = parent.attributes.iter().find(|a| a.key == key).unwrap();
                    let Some(Value::StringValue(value)) = &id.value.as_ref().unwrap().value else {
                        panic!("unique id")
                    };
                    assert!(ids.insert(value));
                }
                let mut indices = Vec::new();
                for child in spans.iter().filter(|s| s.parent_span_id == parent.span_id) {
                    assert_eq!(child.name, "diapason.provider.attempt");
                    let id = child.attributes.iter().find(|a| a.key == "diapason.attempt.id").unwrap();
                    let Some(Value::StringValue(value)) = &id.value.as_ref().unwrap().value else {
                        panic!("attempt id")
                    };
                    assert!(ids.insert(value));
                    let attr = child.attributes.iter().find(|a| a.key == "diapason.attempt.index").unwrap();
                    let Some(Value::IntValue(index)) = attr.value.as_ref().unwrap().value else {
                        panic!("attempt index")
                    };
                    let elapsed = child.end_time_unix_nano - child.start_time_unix_nano;
                    let expected = if websocket_first && index == 1 { 17_000_000 } else { 0 };
                    assert_eq!(elapsed, expected);
                    indices.push(index);
                }
                counts.push(indices);
            }
            counts.sort();
            assert_eq!(counts, [vec![1], vec![1, 2]]);
            assert_eq!(String::from_utf8_lossy(body).matches("rate_limit").count(), usize::from(!websocket_first));
        }
    }
    Ok(())
}

#[rstest]
#[case(true)]
#[case(false)]
#[tokio::test]
async fn exported_usage_is_terminal_and_attempt_scoped(#[case] retry: bool) -> Result<()> {
    use opentelemetry_proto::tonic::metrics::v1::{metric::Data, number_data_point};
    let sink = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&sink)
        .await;
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&provider)
        .await;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let mut options = runtime(&sink.uri())?;
    options.traces = None;
    assert!(usage_recorder().is_none());
    options
        .run(async {
            let call = Inference::start("openai", "gpt-4");
            call.attempts()
                .run(async {
                    let send = || observe_provider_http(client.post(provider.uri()).send());
                    let late = if retry {
                        let _response = send().await?;
                        let first = usage_recorder().unwrap();
                        first.record(UsageFrame::Snapshot(Tokens { input: Some(100), ..Tokens::default() }));
                        Some(first)
                    } else {
                        None
                    };
                    let _response = send().await?;
                    if let Some(late) = late {
                        late.record(UsageFrame::Invalid);
                    }
                    let terminal = UsageFrame::Final(Tokens {
                        input: Some(1000),
                        output: Some(200),
                        cache_read: Some(300),
                        cache_write: Some(0),
                        reasoning: Some(50),
                    });
                    let recorder = usage_recorder().unwrap();
                    recorder.record(terminal);
                    recorder.record(terminal);
                    Ok::<_, anyhow::Error>(())
                })
                .await?;
            call.finish(InferenceResult::Complete);
            Ok(())
        })
        .await?;
    let requests = sink.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let metrics = ExportMetricsServiceRequest::decode(requests[0].body.as_slice())?;
    let records = &metrics.resource_metrics[0].scope_metrics[0].metrics;
    let data = |name: &str| records.iter().find(|m| m.name == name).and_then(|m| m.data.as_ref());
    for (suffix, expected) in [
        ("input_tokens", if retry { 1100 } else { 1000 }),
        ("output_tokens", 200),
        ("cache_read.input_tokens", 300),
        ("reasoning.output_tokens", 50),
    ] {
        let Some(Data::Sum(sum)) = data(&format!("gen_ai.client.inference.usage.{suffix}")) else {
            panic!("missing {suffix}")
        };
        assert_eq!(sum.data_points.len(), 1);
        assert_eq!(sum.data_points[0].value, Some(number_data_point::Value::AsInt(expected)));
    }
    assert!(data("gen_ai.client.inference.usage.cache_write.input_tokens").is_none());
    let Some(Data::Sum(unknown)) = data("diapason.usage.unknown") else {
        panic!("missing unpriced operation")
    };
    assert_eq!(unknown.data_points.len(), 1 + usize::from(retry));
    assert!(data("diapason.usage.cost").is_none());
    for direction in ["input", "output"] {
        let histogram = data(&format!("gen_ai.client.inference.operation.{direction}_tokens"));
        assert_eq!(matches!(histogram, Some(Data::Histogram(_))), !retry);
    }
    Ok(())
}

#[rstest]
#[case::reported(Some("USD"), true, Some(("provider_reported", 0.125)), None)]
#[case::partial(Some("USD"), false, Some(("provider_reported", 0.125)), Some("partial_cost"))]
#[case::estimate(None, true, Some(("estimated", 0.5)), None)]
#[case::foreign(Some("EUR"), true, None, Some("non_usd"))]
#[tokio::test]
async fn terminal_cost_selects_one_basis(
    #[case] reported: Option<&str>,
    #[case] complete: bool,
    #[case] expected: Option<(&str, f64)>,
    #[case] unknown: Option<&str>,
) -> Result<()> {
    use opentelemetry_proto::tonic::{
        common::v1::any_value::Value,
        metrics::v1::{metric::Data, number_data_point},
    };
    let sink = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&sink)
        .await;
    let estimate = Charge {
        nanos: 500_000_000,
        currency: Currency::USD,
        complete: true,
        evidence_id: uuid::Uuid::new_v4(),
        pricing_model_id: uuid::Uuid::new_v4(),
        revision: Some(uuid::Uuid::new_v4()),
    };
    let evidence = CostEvidence {
        reported: reported.map(|code| Charge {
            currency: Currency::parse(code).unwrap(),
            complete,
            nanos: 125_000_000,
            ..estimate
        }),
        estimated: Some(estimate),
    };
    runtime(&sink.uri())?
        .run(async {
            let call = Inference::start("openai", "gpt-4");
            call.attempts()
                .run(async {
                    usage_recorder().unwrap().record(UsageFrame::Final(Tokens {
                        input: Some(100),
                        output: Some(20),
                        cache_read: Some(50),
                        reasoning: Some(5),
                        ..Default::default()
                    }));
                })
                .await;
            call.finish_with_cost(InferenceResult::Complete, evidence);
            Ok(())
        })
        .await?;
    let requests = sink.received_requests().await.unwrap();
    let body = |path: &str| requests.iter().find(|r| r.url.path() == path).unwrap().body.as_slice();
    let metrics = ExportMetricsServiceRequest::decode(body("/v1/metrics"))?;
    let records = &metrics.resource_metrics[0].scope_metrics[0].metrics;
    let point = |name: &str| {
        let metric = records.iter().find(|metric| metric.name == name)?;
        let Some(Data::Sum(sum)) = &metric.data else {
            panic!("expected counter")
        };
        assert_eq!(sum.data_points.len(), 1);
        sum.data_points.first()
    };
    let cost = point("diapason.usage.cost");
    assert_eq!(cost.and_then(|p| p.value), expected.map(|(_, amount)| number_data_point::Value::AsDouble(amount)));
    for (sample, key, label) in [
        (cost, "basis", expected.map(|(basis, _)| basis)),
        (point("diapason.usage.unknown"), "reason", unknown),
    ] {
        assert_eq!(sample.is_some(), label.is_some());
        if let Some(sample) = sample {
            let attr = sample.attributes.iter().find(|a| a.key == key).unwrap();
            assert_eq!(attr.value.as_ref().unwrap().value, Some(Value::StringValue(label.unwrap().into())));
        }
    }
    let traces = ExportTraceServiceRequest::decode(body("/v1/traces"))?;
    let attributes = &traces
        .resource_spans
        .iter()
        .flat_map(|r| &r.scope_spans)
        .flat_map(|s| &s.spans)
        .find(|s| s.name == "chat gpt-4")
        .expect("logical inference span")
        .attributes;
    assert!(attributes.iter().any(|a| a.key == "diapason.outcome"));
    let attr = attributes.iter().find(|a| a.key == "diapason.cost.currency").unwrap();
    assert_eq!(attr.value.as_ref().unwrap().value, Some(Value::StringValue(reported.unwrap_or("USD").into())));
    for id in [
        estimate.evidence_id,
        estimate.pricing_model_id,
        estimate.revision.unwrap(),
    ] {
        assert!(format!("{attributes:?}").contains(&id.to_string()));
        assert!(!format!("{records:?}").contains(&id.to_string()));
    }
    Ok(())
}
