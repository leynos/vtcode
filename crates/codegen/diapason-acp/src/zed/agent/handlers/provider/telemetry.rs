//! Provider request latency, retry, and failure telemetry.
use std::time::Duration;
use tokio::time::Instant;
use tracing::{info, warn};

use super::{
    GenerationFailure, GenerationTelemetry, LLMError, LLMResponse, ProviderMetricContext, ProviderMetricObservation,
    ProviderMetricSink, ProviderMode, ProviderRequestRuntime, RetryDecision, RetryDisposition,
};
use diapason_core::retry::{AttemptIndex, RetryPolicy};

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

    pub(in crate::zed::agent::handlers) async fn complete(
        &mut self,
        runtime: &ProviderRequestRuntime,
        response: &LLMResponse,
        retry_count: u32,
        buffered: bool,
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
            ttft_observation = if buffered { "buffered_response" } else { "stream_event" },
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

    pub(in crate::zed::agent::handlers) async fn failed(&mut self, failure: GenerationFailure<'_>) {
        let GenerationFailure {
            runtime,
            retry_count,
            retry_disposition,
            retry_delay,
            error,
        } = failure;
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

/// Classify why a retry was, or was not, scheduled.
///
/// A retryable category with attempts left but no scheduled delay was declined
/// because its deadline cannot be represented, which is a different outcome
/// from an exhausted attempt budget: the budget never ran out, and the attempt
/// is terminal rather than eligible for a shorter wait.
pub(in crate::zed::agent::handlers) fn retry_disposition(
    policy: &RetryPolicy,
    attempt_index: u32,
    decision: &RetryDecision,
) -> RetryDisposition {
    if decision.retryable {
        RetryDisposition::RetryScheduled
    } else if !decision.category.is_retryable() {
        RetryDisposition::NonRetryable
    } else if policy.has_remaining_attempts(AttemptIndex::new(attempt_index)) {
        RetryDisposition::RetryUnschedulable
    } else {
        RetryDisposition::RetryExhausted
    }
}

#[cfg(test)]
mod tests {
    use super::{AttemptIndex, RetryDecision, RetryDisposition, RetryPolicy, retry_disposition};
    use diapason_commons::ErrorCategory;
    use std::time::Duration;

    fn decision(category: ErrorCategory, retryable: bool) -> RetryDecision {
        RetryDecision {
            category,
            retryable,
            delay: None,
            retry_after: None,
        }
    }

    /// One retryable category with attempts left but no representable deadline
    /// is unschedulable, not exhausted; the same category at the last attempt
    /// is exhausted, and a non-retryable category is never exhausted.
    #[test]
    fn unschedulable_retry_is_distinct_from_an_exhausted_budget() {
        let policy = RetryPolicy::from_retries(2, Duration::from_secs(1), Duration::from_secs(8), 2.0);

        assert!(policy.has_remaining_attempts(AttemptIndex::new(0)));
        assert_eq!(
            retry_disposition(&policy, 0, &decision(ErrorCategory::RateLimit, false)),
            RetryDisposition::RetryUnschedulable
        );
        assert_eq!(
            retry_disposition(&policy, 2, &decision(ErrorCategory::RateLimit, false)),
            RetryDisposition::RetryExhausted
        );
        assert_eq!(
            retry_disposition(&policy, 0, &decision(ErrorCategory::Authentication, false)),
            RetryDisposition::NonRetryable
        );
        assert_eq!(
            retry_disposition(&policy, 0, &decision(ErrorCategory::RateLimit, true)),
            RetryDisposition::RetryScheduled
        );
    }
}
