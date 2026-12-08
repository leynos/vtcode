//! Responses stream terminal counters and their export boundary.
//!
//! This module owns the Responses-specific slice of the metrics surface: the
//! bounded counter types, the consumer-owned sampling port, the collector
//! methods that read and emit them, and the Prometheus rendering. Keeping it
//! separate leaves the core collector modules focused on their own families.

use super::*;
use std::fmt::Write;

/// Bounded Responses stream terminal counters.
///
/// Every label comes from a closed enum, so the series count is fixed: two
/// streaming implementations times eleven terminal outcomes, plus two recovery
/// counters. No response text, tool input, request identifier or provider
/// diagnostic is included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsesStreamMetrics {
    /// One entry per `(stream path, terminal outcome)` pair.
    pub outcomes: Vec<ResponsesStreamOutcomeMetric>,
    /// WebSocket attempts that failed after output began, so replay was refused.
    pub websocket_replay_prohibited_total: u64,
    /// WebSocket attempts that fell back to HTTP.
    pub websocket_http_fallback_total: u64,
}

/// One terminal counter for a Responses stream path and outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsesStreamOutcomeMetric {
    /// Streaming implementation label (`shared` or `legacy`).
    pub path: String,
    /// Terminal outcome label.
    pub outcome: String,
    /// Cumulative attempts that terminated with this outcome.
    pub total: u64,
}

/// Consumer-owned port for sampling the process-wide Responses stream counters.
///
/// As with [`ProviderAdmissionMetricsSource`], the concrete provider adapter is
/// injected at the composition boundary so this module never names a provider
/// API. Implementations must read the live counters on every call.
pub trait ResponsesMetricsSource: std::fmt::Debug + Send + Sync {
    /// Read the current process-wide Responses stream counters.
    fn snapshot(&self) -> ResponsesStreamMetrics;
}

/// Responses source for collectors that must export deterministic zeros.
///
/// Tests and alternate hosts that do not sample the real process counters use
/// this source so a snapshot never depends on unrelated global activity.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZeroResponsesMetricsSource;

impl ResponsesMetricsSource for ZeroResponsesMetricsSource {
    fn snapshot(&self) -> ResponsesStreamMetrics {
        ResponsesStreamMetrics::default()
    }
}

/// Render one stream path's `(outcome, total)` pairs for a tracing record.
///
/// Labels come from the closed provider vocabulary, so the rendered string is
/// bounded and contains no payload text.
fn path_outcome_totals(metrics: &ResponsesStreamMetrics, path: &str) -> String {
    let mut totals = String::new();
    for metric in metrics.outcomes.iter().filter(|metric| metric.path == path) {
        let _ = write!(totals, "{}={},", metric.outcome, metric.total);
    }
    totals
}

impl MetricsCollector {
    /// Get the bounded Responses stream terminal counters.
    ///
    /// The counters are sampled from the injected [`ResponsesMetricsSource`] on
    /// every call, so the result is never cached. They are process-wide and
    /// monotonic: consumers sample deltas rather than resetting them.
    pub fn get_responses_stream_metrics(&self) -> ResponsesStreamMetrics {
        self.responses_metrics_source.snapshot()
    }

    /// Emit the Responses stream counters as one bounded tracing record.
    ///
    /// This is the operator-facing view of the same snapshot returned by
    /// [`Self::get_responses_stream_metrics`]: a fixed per-path outcome series
    /// plus the two WebSocket recovery counters. The record carries aggregate
    /// counts only, so response text, tool arguments, request identifiers and
    /// provider diagnostics never enter the log. Callers that own a collector
    /// emit it at the boundary they monitor; the ACP agent emits it once per
    /// prompt turn.
    pub fn emit_responses_stream_metrics(&self) {
        let metrics = self.get_responses_stream_metrics();
        tracing::debug!(
            target: "diapason::metrics::responses_stream",
            shared_outcomes = %path_outcome_totals(&metrics, "shared"),
            legacy_outcomes = %path_outcome_totals(&metrics, "legacy"),
            websocket_replay_prohibited_total = metrics.websocket_replay_prohibited_total,
            websocket_http_fallback_total = metrics.websocket_http_fallback_total,
            "Responses stream terminal outcome counters"
        );
    }
}

impl PrometheusMetricsSnapshot {
    /// Render the bounded Responses stream terminal counters.
    ///
    /// `path` and `outcome` come from closed enums in the provider layer, so the
    /// family has a fixed 22-series ceiling and never carries payload text.
    pub(super) fn append_responses_stream(&self, output: &mut String) {
        let _ = write!(
            output,
            "# HELP diapason_responses_stream_outcomes_total Responses stream attempts by path and terminal outcome\n\
             # TYPE diapason_responses_stream_outcomes_total counter\n"
        );
        for metric in &self.responses_stream.outcomes {
            let _ = writeln!(
                output,
                "diapason_responses_stream_outcomes_total{{path=\"{}\",outcome=\"{}\"}} {}",
                metric.path, metric.outcome, metric.total
            );
        }
        let _ = write!(
            output,
            "\n# HELP diapason_responses_websocket_replay_prohibited_total WebSocket failures that prohibited automatic replay\n\
             # TYPE diapason_responses_websocket_replay_prohibited_total counter\n\
             diapason_responses_websocket_replay_prohibited_total {}\n\n\
             # HELP diapason_responses_websocket_http_fallback_total WebSocket exchanges that fell back to HTTP\n\
             # TYPE diapason_responses_websocket_http_fallback_total counter\n\
             diapason_responses_websocket_http_fallback_total {}\n\n",
            self.responses_stream.websocket_replay_prohibited_total,
            self.responses_stream.websocket_http_fallback_total
        );
    }
}
