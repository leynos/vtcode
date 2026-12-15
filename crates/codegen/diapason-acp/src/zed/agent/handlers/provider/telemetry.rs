//! Provider request latency, retry, and failure telemetry.
use std::time::Duration;
use tokio::time::Instant;
use tracing::{info, warn};

use super::{
    GenerationFailure, GenerationTelemetry, LLMError, LLMResponse, ProviderMetricContext, ProviderMetricObservation,
    ProviderMetricSink, ProviderMode, ProviderRequestRuntime, RetryDecision, RetryDisposition,
};

/// Provider error codes this bridge is willing to log.
///
/// `LLMErrorMetadata` is deserializable and its `code` is free-form, so the
/// value is not bounded or trusted. Only a code named here reaches a log;
/// every other value is reported as [`UNKNOWN_ERROR_CODE`], which keeps the
/// field's cardinality fixed and arbitrary text out of the record.
pub(in crate::zed::agent::handlers) const KNOWN_ERROR_CODES: &[&str] = &[
    "acp_timeout_first_token",
    "acp_timeout_inter_token_idle",
    "acp_timeout_total_generation",
    "authentication_error",
    "capacity_exhausted",
    "custom_provider_admission_closed",
    "custom_provider_admission_timeout",
    "insufficient_balance",
    "insufficient_quota",
    "invalid_parameters",
    "invalid_request",
    "local_server_down",
    "quota_exceeded",
    "rate_limit",
    "rate_limit_error",
    "reqwest_body_error",
    "reqwest_connect_error",
    "reqwest_decode_error",
    "reqwest_redirect_error",
    "reqwest_request_error",
    "reqwest_status_error",
    "reqwest_timeout_error",
    "reqwest_unknown_error",
];

/// The bounded stand-in for a code outside [`KNOWN_ERROR_CODES`].
const UNKNOWN_ERROR_CODE: &str = "other";

/// Map a metadata code onto the bounded set an operator may see.
fn bounded_error_code(code: &str) -> &'static str {
    KNOWN_ERROR_CODES
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or(UNKNOWN_ERROR_CODE)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::zed::agent::handlers) struct ProviderErrorTelemetry {
    pub(in crate::zed::agent::handlers) category: &'static str,
    pub(in crate::zed::agent::handlers) code: Option<&'static str>,
    pub(in crate::zed::agent::handlers) status: Option<u16>,
    pub(in crate::zed::agent::handlers) timeout_phase: Option<&'static str>,
}

pub(in crate::zed::agent::handlers) fn provider_error_telemetry(error: &LLMError) -> ProviderErrorTelemetry {
    let metadata = match error {
        LLMError::Authentication { metadata, .. }
        | LLMError::RateLimit { metadata }
        | LLMError::InvalidRequest { metadata, .. }
        | LLMError::Network { metadata, .. }
        | LLMError::Provider { metadata, .. } => metadata.as_deref(),
    };
    let Some(metadata) = metadata else {
        return ProviderErrorTelemetry {
            category: super::SafeProviderProjection::from_llm_error(error).category(),
            ..Default::default()
        };
    };
    let code = metadata.code.as_deref();
    let timeout_phase = match code {
        Some("acp_timeout_first_token") => Some("first_token"),
        Some("acp_timeout_inter_token_idle") => Some("inter_token_idle"),
        Some("acp_timeout_total_generation") => Some("total_generation"),
        _ => None,
    };
    ProviderErrorTelemetry {
        code: if timeout_phase.is_some() {
            None
        } else {
            code.map(bounded_error_code)
        },
        category: super::SafeProviderProjection::from_llm_error(error).category(),
        status: metadata.status,
        timeout_phase,
    }
}
impl GenerationTelemetry {
    pub(in crate::zed::agent::handlers) fn start(
        runtime: &ProviderRequestRuntime,
        metric_sink: ProviderMetricSink,
        mode: ProviderMode,
    ) -> Self {
        Self {
            metric_sink,
            mode,
            started_at: Instant::now(),
            first_output_at: None,
            estimated_output_tokens: 0,
            runtime: runtime.clone(),
            finished: false,
            #[cfg(test)]
            failure_observer: runtime.failure_observer(),
        }
    }

    pub(in crate::zed::agent::handlers) async fn record_attempt(&self, runtime: &ProviderRequestRuntime) {
        self.metric_sink
            .record(ProviderMetricObservation::Attempt(ProviderMetricContext::request(
                self.mode,
                runtime.provider_class(),
            )))
            .await;
    }

    /// Accumulate a rough token count and record the first-output time once.
    ///
    /// Each delta contributes one estimated token per four Unicode scalar
    /// values, rounded up. Only the first observed delta supplies the logged
    /// time-to-first-token and retry count.
    pub(in crate::zed::agent::handlers) fn observe_output(
        &mut self,
        runtime: &ProviderRequestRuntime,
        delta: &str,
        retry_count: u32,
    ) {
        let estimated_delta = u64::try_from(delta.chars().count().div_ceil(4)).unwrap_or(u64::MAX);
        self.estimated_output_tokens = self.estimated_output_tokens.saturating_add(estimated_delta);
        if self.first_output_at.is_some() {
            return;
        }

        let now = Instant::now();
        self.first_output_at = Some(now);
        let snapshot = runtime.telemetry_snapshot();
        info!(
            provider_class = runtime.provider_class().as_str(),
            time_to_first_token_ms = duration_millis(now.duration_since(self.started_at)),
            retry_count,
            acp_local_queue_depth = snapshot.acp_local_queue_depth,
            active_acp_requests = snapshot.active_acp_requests,
            configured_provider_limit = ?snapshot.configured_provider_limit,
            circuit_breaker_state = snapshot.circuit_breaker_state,
            "ACP provider produced its first output"
        );
    }

    pub(in crate::zed::agent::handlers) fn has_observed_output(&self) -> bool {
        self.first_output_at.is_some()
    }

    /// Log completed generation telemetry and record its duration metric.
    ///
    /// A positive provider completion-token count is authoritative; otherwise
    /// the estimate accumulated by [`Self::observe_output`] is used. That
    /// estimate rounds each output delta's character count up per four
    /// Unicode scalar values. If no output was observed, elapsed generation
    /// time is reported as time to first token.
    pub(in crate::zed::agent::handlers) async fn complete(
        &mut self,
        runtime: &ProviderRequestRuntime,
        response: &LLMResponse,
        retry_count: u32,
    ) {
        let elapsed = self.started_at.elapsed();
        let elapsed_ms = duration_millis(elapsed).max(1);
        let (output_tokens, token_count_source) = response
            .usage
            .as_ref()
            .filter(|usage| usage.completion_tokens > 0)
            .map(|usage| (u64::from(usage.completion_tokens), "provider"))
            .unwrap_or((self.estimated_output_tokens, "estimated"));
        let tokens_per_second = output_tokens.saturating_mul(1_000) / elapsed_ms;
        runtime.record_attempt_succeeded(
            elapsed_ms,
            self.first_output_at
                .map(|first| duration_millis(first.duration_since(self.started_at))),
        );
        self.finished = true;
        let snapshot = runtime.telemetry_snapshot();
        info!(
            provider_class = runtime.provider_class().as_str(),
            generation_elapsed_ms = elapsed_ms,
            time_to_first_token_ms = self
                .first_output_at
                .map(|first| duration_millis(first.duration_since(self.started_at)))
                .unwrap_or(elapsed_ms),
            ttft_observation = match self.mode {
                ProviderMode::Buffered => "buffered_response",
                ProviderMode::Stream => "stream_event",
                // Generation telemetry only starts for a provider turn, so a
                // pre-initialization prompt never reaches this span.
                ProviderMode::PreInit => "pre_init",
            },
            output_tokens,
            token_count_source,
            tokens_per_second,
            retry_count,
            acp_local_queue_depth = snapshot.acp_local_queue_depth,
            active_acp_requests = snapshot.active_acp_requests,
            configured_provider_limit = ?snapshot.configured_provider_limit,
            circuit_breaker_state = snapshot.circuit_breaker_state,
            "ACP provider generation completed"
        );
        self.metric_sink
            .record(ProviderMetricObservation::Generation {
                context: ProviderMetricContext::request(self.mode, runtime.provider_class()),
                duration: elapsed,
            })
            .await;
    }

    /// Log a bounded error projection and record applicable failure metrics.
    ///
    /// Error detail in the warning is limited to safe category and status
    /// fields. Rate-limit metrics are recorded for rate-limit errors; retry
    /// and optional retry-delay metrics are recorded when a retry is scheduled.
    pub(in crate::zed::agent::handlers) async fn failed(&mut self, failure: GenerationFailure<'_>) {
        let GenerationFailure {
            runtime,
            retry_count,
            retry_disposition,
            retry_delay,
            error,
        } = failure;
        #[cfg(test)]
        if let Some(observer) = &self.failure_observer {
            observer(error);
        }
        let elapsed_ms = duration_millis(self.started_at.elapsed());
        let first_output_ms = self
            .first_output_at
            .map(|first| duration_millis(first.duration_since(self.started_at)));
        runtime.record_attempt_failed(elapsed_ms, first_output_ms);
        if retry_disposition == RetryDisposition::RetryScheduled {
            runtime.record_retry_scheduled();
        }
        self.finished = true;
        let snapshot = runtime.telemetry_snapshot();
        let error_telemetry = provider_error_telemetry(error);
        warn!(
            provider_class = runtime.provider_class().as_str(),
            generation_elapsed_ms = duration_millis(self.started_at.elapsed()),
            retry_count,
            max_retries = runtime.retry_policy().max_attempts.saturating_sub(1),
            retry_disposition = retry_disposition.as_str(),
            acp_local_queue_depth = snapshot.acp_local_queue_depth,
            active_acp_requests = snapshot.active_acp_requests,
            configured_provider_limit = ?snapshot.configured_provider_limit,
            circuit_breaker_state = snapshot.circuit_breaker_state,
            error_category = error_telemetry.category,
            provider_error_code = ?error_telemetry.code,
            error_status = ?error_telemetry.status,
            provider_timeout_phase = error_telemetry.timeout_phase,
            "ACP provider generation attempt failed"
        );
        let error_category = diapason_commons::ErrorCategory::from(error);
        if error_category == diapason_commons::ErrorCategory::RateLimit {
            self.metric_sink
                .record(ProviderMetricObservation::RateLimited(ProviderMetricContext::failure(
                    self.mode,
                    runtime.provider_class(),
                    error_category,
                    retry_disposition,
                )))
                .await;
        }
        if retry_disposition == RetryDisposition::RetryScheduled {
            self.metric_sink
                .record(ProviderMetricObservation::Retry(ProviderMetricContext::failure(
                    self.mode,
                    runtime.provider_class(),
                    error_category,
                    RetryDisposition::RetryScheduled,
                )))
                .await;
            if let Some(delay) = retry_delay {
                self.metric_sink
                    .record(ProviderMetricObservation::RetryDelay {
                        context: ProviderMetricContext::failure(
                            self.mode,
                            runtime.provider_class(),
                            error_category,
                            RetryDisposition::RetryScheduled,
                        ),
                        delay,
                    })
                    .await;
            }
        }
    }
}

impl Drop for GenerationTelemetry {
    fn drop(&mut self) {
        if !self.finished {
            let first_output_ms = self
                .first_output_at
                .map(|first| duration_millis(first.duration_since(self.started_at)));
            self.runtime
                .record_attempt_cancelled(duration_millis(self.started_at.elapsed()), first_output_ms);
            self.finished = true;
        }
    }
}

pub(in crate::zed::agent::handlers) fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(in crate::zed::agent::handlers) fn retry_disposition(decision: &RetryDecision) -> RetryDisposition {
    if decision.retryable {
        RetryDisposition::RetryScheduled
    } else if decision.category.is_retryable() {
        RetryDisposition::RetryExhausted
    } else {
        RetryDisposition::NonRetryable
    }
}
