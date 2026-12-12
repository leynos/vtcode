//! Responses stream metric coverage at the export and transport boundaries.
//!
//! These tests pin the operator-facing view of the Responses counters: the
//! Prometheus families, the JSON summary, the tracing record, and the two
//! transport recovery paths that advance the live counters.

use super::*;
mod transport;
use std::sync::Arc;

/// Responses source with fixed samples, so the exported labels and values
/// are deterministic.
#[derive(Debug)]
struct StaticResponsesSource {
    metrics: ResponsesStreamMetrics,
}

impl ResponsesMetricsSource for StaticResponsesSource {
    fn snapshot(&self) -> ResponsesStreamMetrics {
        self.metrics.clone()
    }
}

#[test]
fn responses_stream_prometheus_exports_bounded_path_and_outcome_labels() {
    let collector = MetricsCollector::with_responses_metrics_source(Arc::new(StaticResponsesSource {
        metrics: ResponsesStreamMetrics {
            outcomes: vec![
                ResponsesStreamOutcomeMetric {
                    path: "shared".to_string(),
                    outcome: "completed".to_string(),
                    total: 3,
                },
                ResponsesStreamOutcomeMetric {
                    path: "legacy".to_string(),
                    outcome: "reconciliation_failed".to_string(),
                    total: 2,
                },
            ],
            websocket_replay_prohibited_total: 5,
            websocket_http_fallback_total: 1,
        },
    }));

    let prometheus = collector.export_prometheus();
    assert!(prometheus.contains("diapason_responses_stream_outcomes_total{path=\"shared\",outcome=\"completed\"} 3"));
    assert!(
        prometheus
            .contains("diapason_responses_stream_outcomes_total{path=\"legacy\",outcome=\"reconciliation_failed\"} 2")
    );
    assert!(prometheus.contains("diapason_responses_websocket_replay_prohibited_total 5"));
    assert!(prometheus.contains("diapason_responses_websocket_http_fallback_total 1"));
    assert!(!prometheus.contains("provider-input"), "counters must not carry streamed input");
}

#[test]
fn responses_stream_metrics_reach_the_json_summary() {
    let collector = MetricsCollector::with_responses_metrics_source(Arc::new(StaticResponsesSource {
        metrics: ResponsesStreamMetrics {
            outcomes: vec![ResponsesStreamOutcomeMetric {
                path: "shared".to_string(),
                outcome: "abandoned".to_string(),
                total: 4,
            }],
            websocket_replay_prohibited_total: 1,
            websocket_http_fallback_total: 2,
        },
    }));

    let summary = collector.get_summary();

    assert_eq!(summary.responses_stream.websocket_replay_prohibited_total, 1);
    assert_eq!(summary.responses_stream.websocket_http_fallback_total, 2);
    assert_eq!(summary.responses_stream.outcomes.len(), 1);
    assert_eq!(summary.responses_stream.outcomes[0].outcome, "abandoned");
}

/// Terminal count for one `(path, outcome)` pair, or zero when unrecorded.
fn total_for(
    metrics: &ResponsesStreamMetrics,
    path: diapason_llm::providers::shared::ResponsesStreamPath,
    outcome: diapason_llm::providers::shared::ResponsesStreamOutcome,
) -> u64 {
    metrics
        .outcomes
        .iter()
        .find(|metric| metric.path == path.as_str() && metric.outcome == outcome.as_str())
        .map_or(0, |metric| metric.total)
}

/// A `tracing` writer that collects formatted output for one test only.
#[derive(Clone, Default)]
struct CaptureWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .map_err(|poisoned| std::io::Error::other(format!("capture poisoned: {poisoned}")))?;
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CaptureWriter {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The ACP prompt turn emits the counters through this operator-facing
/// record, so it must carry the same per-path series the structured exports
/// report — and must not carry the provider identity.
#[test]
#[serial_test::serial(responses_stream_counters)]
fn emitted_responses_stream_record_carries_the_exported_series() {
    use diapason_llm::providers::shared::{
        ResponsesObservation, ResponsesStreamOutcome, ResponsesStreamPath, process_responses_recovery_telemetry,
        process_responses_telemetry,
    };

    const PROVIDER_NAME: &str = "tracing-boundary-probe";
    let path = ResponsesStreamPath::Shared;
    let outcome = ResponsesStreamOutcome::Completed;
    let collector = MetricsCollector::new();
    process_responses_telemetry().record(&ResponsesObservation { path, provider: PROVIDER_NAME.to_string(), outcome });
    let recovery_telemetry = process_responses_recovery_telemetry();
    recovery_telemetry.replay_prohibited();
    recovery_telemetry.http_fallback();
    let exported = collector.get_responses_stream_metrics();
    let expected_total = total_for(&exported, path, outcome);
    assert!(expected_total > 0, "precondition: the recorded outcome is counted");
    assert!(
        exported.websocket_replay_prohibited_total > 0 && exported.websocket_http_fallback_total > 0,
        "precondition: both recovery counters are recorded"
    );

    let captured = CaptureWriter::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let recovery_before = collector.get_responses_stream_metrics();
    tracing::subscriber::with_default(subscriber, || collector.emit_responses_stream_metrics());
    let recovery_after = collector.get_responses_stream_metrics();

    let output = String::from_utf8(captured.0.lock().expect("capture lock").clone()).expect("captured output is UTF-8");
    assert!(output.contains("diapason::metrics::responses_stream"), "record target missing: {output}");
    assert!(output.contains("shared_outcomes="), "shared series missing: {output}");
    assert!(output.contains("legacy_outcomes="), "legacy series missing: {output}");
    assert!(
        output.contains(&format!("completed={expected_total},")),
        "record must carry the counted total: {output}"
    );
    for (name, before, after) in [
        (
            "websocket_replay_prohibited_total",
            recovery_before.websocket_replay_prohibited_total,
            recovery_after.websocket_replay_prohibited_total,
        ),
        (
            "websocket_http_fallback_total",
            recovery_before.websocket_http_fallback_total,
            recovery_after.websocket_http_fallback_total,
        ),
    ] {
        let rendered = rendered_counter(&output, name);
        assert!(
            (before..=after).contains(&rendered),
            "record must carry the live {name}: rendered {rendered}, sampled {before}..={after}"
        );
    }
    assert!(!output.contains(PROVIDER_NAME), "provider identity leaked into the record: {output}");
}

/// Parse one rendered counter value out of a captured tracing record.
fn rendered_counter(record: &str, name: &str) -> u64 {
    let field = format!("{name}=");
    let start = record
        .find(&field)
        .unwrap_or_else(|| panic!("record is missing {name}: {record}"))
        + field.len();
    let digits: String = record[start..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().expect("a rendered counter must be a number")
}

/// Parse the sample value of one unlabelled Prometheus family.
fn prometheus_sample(export: &str, name: &str) -> u64 {
    export
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or_else(|| panic!("export is missing the {name} sample: {export}"))
}

/// An outcome recorded through the provider sink must reach the JSON and
/// Prometheus views a production collector exports.
///
/// The counters are process-wide, so the assertions compare against the
/// value read immediately before recording rather than an absolute total.
#[test]
#[serial_test::serial(responses_stream_counters)]
fn recorded_responses_outcomes_reach_the_export_boundary() {
    use diapason_llm::providers::shared::{
        ResponsesObservation, ResponsesStreamOutcome, ResponsesStreamPath, process_responses_telemetry,
    };

    const PROVIDER_NAME: &str = "export-boundary-probe";
    let shared_outcome = ResponsesStreamOutcome::Completed;
    let legacy_outcome = ResponsesStreamOutcome::ProviderFailure;
    let collector = MetricsCollector::new();
    let before = collector.get_responses_stream_metrics();
    let shared_before = total_for(&before, ResponsesStreamPath::Shared, shared_outcome);
    let legacy_before = total_for(&before, ResponsesStreamPath::Legacy, legacy_outcome);

    for (path, outcome) in [
        (ResponsesStreamPath::Shared, shared_outcome),
        (ResponsesStreamPath::Legacy, legacy_outcome),
    ] {
        process_responses_telemetry().record(&ResponsesObservation {
            path,
            provider: PROVIDER_NAME.to_string(),
            outcome,
        });
    }

    collector.emit_responses_stream_metrics();
    let after = collector.get_responses_stream_metrics();
    let shared_after = total_for(&after, ResponsesStreamPath::Shared, shared_outcome);
    let legacy_after = total_for(&after, ResponsesStreamPath::Legacy, legacy_outcome);
    assert!(shared_after > shared_before, "shared outcome must be counted");
    assert!(legacy_after > legacy_before, "legacy outcome must be counted");

    // Trigger both recovery paths through the production sink before the
    // exports are rendered, so neither a zero-valued nor a stale sample can
    // satisfy the assertions below.
    let recovery_telemetry = diapason_llm::providers::shared::process_responses_recovery_telemetry();
    let recovery_before = diapason_llm::providers::shared::responses_websocket_metrics();
    recovery_telemetry.replay_prohibited();
    recovery_telemetry.http_fallback();

    let prometheus = collector.export_prometheus();
    for (path, outcome, total) in [
        ("shared", shared_outcome.as_str(), shared_after),
        ("legacy", legacy_outcome.as_str(), legacy_after),
    ] {
        let series =
            format!("diapason_responses_stream_outcomes_total{{path=\"{path}\",outcome=\"{outcome}\"}} {total}");
        assert!(prometheus.contains(&series), "missing exported series {series}");
    }
    for (name, before) in [
        ("diapason_responses_websocket_replay_prohibited_total", recovery_before.replay_prohibited_total),
        ("diapason_responses_websocket_http_fallback_total", recovery_before.http_fallback_total),
    ] {
        let rendered = prometheus_sample(&prometheus, name);
        assert!(rendered > before, "{name} must advance past {before}, rendered {rendered}");
    }

    let websocket_before = diapason_llm::providers::shared::responses_websocket_metrics();
    let json = collector.export_json().expect("metrics export must serialize");
    let websocket_after = diapason_llm::providers::shared::responses_websocket_metrics();
    let responses = json.get("responses_stream").expect("summary must carry the Responses counters");

    // The WebSocket recovery counters are process-wide and monotonic, so the
    // exported value must fall inside the window sampled around the export.
    // That proves the export carries the live counter instead of a label
    // with a constant or zero-filled value.
    let exported_replay = responses
        .get("websocket_replay_prohibited_total")
        .and_then(serde_json::Value::as_u64)
        .expect("JSON must carry the replay-prohibited counter");
    assert!(
        (websocket_before.replay_prohibited_total..=websocket_after.replay_prohibited_total).contains(&exported_replay),
        "JSON replay-prohibited total {exported_replay} is outside the live sample window"
    );
    assert!(
        exported_replay > recovery_before.replay_prohibited_total,
        "JSON replay-prohibited total {exported_replay} did not advance past {}",
        recovery_before.replay_prohibited_total
    );
    let exported_fallback = responses
        .get("websocket_http_fallback_total")
        .and_then(serde_json::Value::as_u64)
        .expect("JSON must carry the HTTP fallback counter");
    assert!(
        (websocket_before.http_fallback_total..=websocket_after.http_fallback_total).contains(&exported_fallback),
        "JSON HTTP fallback total {exported_fallback} is outside the live sample window"
    );
    assert!(
        exported_fallback > recovery_before.http_fallback_total,
        "JSON HTTP fallback total {exported_fallback} did not advance past {}",
        recovery_before.http_fallback_total
    );
    let json = serde_json::to_string(&json).expect("exported JSON must render");
    for export in [&prometheus, &json] {
        assert!(!export.contains(PROVIDER_NAME), "provider identity leaked into the export");
        assert!(!export.contains("tool_arguments"), "payload field leaked into the export");
    }
}
