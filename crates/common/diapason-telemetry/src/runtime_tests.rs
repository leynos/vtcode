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
