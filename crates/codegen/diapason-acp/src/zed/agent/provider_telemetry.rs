//! Projects provider failures into bounded, client-safe ACP telemetry fields
//! without forwarding raw provider diagnostics.

use std::time::Duration;

use diapason_commons::ErrorCategory;
use diapason_core::llm::provider::{LLMError, LLMErrorMetadata};
use hashbrown::HashMap;

use crate::zed::provider_runtime::ProviderClass;

const PROVIDER_ATTEMPT_TOTAL: &str = "diapason.acp.provider_attempt_total";
const PROVIDER_RETRY_TOTAL: &str = "diapason.acp.provider_retry_total";
const PROVIDER_RETRY_DELAY_MS: &str = "diapason.acp.provider_retry_delay_ms";
const PROVIDER_GENERATION_MS: &str = "diapason.acp.provider_generation_ms";
const PROVIDER_RATE_LIMITED_TOTAL: &str = "diapason.acp.provider_rate_limited_total";
const RATE_LIMIT_NOTIFICATION_FAILURE_TOTAL: &str = "diapason.acp.rate_limit_notification_failure_total";

/// How a prompt turn reached the provider, or that it exited before one ran.
///
/// `PreInit` labels prompts that finish during admission, before a provider
/// turn is initialized, so every admitted prompt still records one outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProviderMode {
    Buffered,
    Stream,
    PreInit,
}

impl ProviderMode {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Buffered => "buffered",
            Self::Stream => "stream",
            Self::PreInit => "pre_init",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RetryDisposition {
    RetryScheduled,
    RetryExhausted,
    NonRetryable,
    PartialOutputVisible,
}

impl RetryDisposition {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::RetryScheduled => "retry_scheduled",
            Self::RetryExhausted => "retry_exhausted",
            Self::NonRetryable => "non_retryable",
            Self::PartialOutputVisible => "partial_output_visible",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProviderMetric {
    ProviderAttemptTotal,
    ProviderRetryTotal,
    ProviderRetryDelayMs,
    ProviderGenerationMs,
    ProviderRateLimitedTotal,
    RateLimitNotificationFailureTotal,
}

impl ProviderMetric {
    const fn name(self) -> &'static str {
        match self {
            Self::ProviderAttemptTotal => PROVIDER_ATTEMPT_TOTAL,
            Self::ProviderRetryTotal => PROVIDER_RETRY_TOTAL,
            Self::ProviderRetryDelayMs => PROVIDER_RETRY_DELAY_MS,
            Self::ProviderGenerationMs => PROVIDER_GENERATION_MS,
            Self::ProviderRateLimitedTotal => PROVIDER_RATE_LIMITED_TOTAL,
            Self::RateLimitNotificationFailureTotal => RATE_LIMIT_NOTIFICATION_FAILURE_TOTAL,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ProviderMetricContext {
    mode: Option<ProviderMode>,
    provider_class: ProviderClass,
    error_category: Option<ErrorCategory>,
    retry_disposition: Option<RetryDisposition>,
    operation: Option<&'static str>,
}

impl ProviderMetricContext {
    pub(super) const fn request(mode: ProviderMode, provider_class: ProviderClass) -> Self {
        Self {
            mode: Some(mode),
            provider_class,
            error_category: None,
            retry_disposition: None,
            operation: None,
        }
    }

    pub(super) const fn failure(
        mode: ProviderMode,
        provider_class: ProviderClass,
        error_category: ErrorCategory,
        retry_disposition: RetryDisposition,
    ) -> Self {
        Self {
            mode: Some(mode),
            provider_class,
            error_category: Some(error_category),
            retry_disposition: Some(retry_disposition),
            operation: None,
        }
    }

    pub(super) const fn rate_limit_notification_failure(
        provider_class: ProviderClass,
        operation: &'static str,
    ) -> Self {
        Self {
            mode: None,
            provider_class,
            error_category: Some(ErrorCategory::ExecutionError),
            retry_disposition: None,
            operation: Some(operation),
        }
    }

    fn into_map(self) -> HashMap<String, String> {
        let mut tags = HashMap::new();
        if let Some(mode) = self.mode {
            let _previous_mode = tags.insert("mode".to_owned(), mode.as_str().to_owned());
        }
        let _previous_provider_class =
            tags.insert("provider_class".to_owned(), self.provider_class.as_str().to_owned());
        if let Some(error_category) = self.error_category {
            let _previous_error_category = tags.insert("error_category".to_owned(), error_category.as_str().to_owned());
        }
        if let Some(retry_disposition) = self.retry_disposition {
            let _previous_retry_disposition =
                tags.insert("retry_disposition".to_owned(), retry_disposition.as_str().to_owned());
        }
        if let Some(operation) = self.operation {
            let _previous_operation = tags.insert("operation".to_owned(), operation.to_owned());
        }
        tags
    }
}

/// Closed observations emitted by the ACP provider retry paths.
///
/// Each variant owns the metric name, value semantics, and bounded context,
/// which keeps callers from constructing arbitrary provider metric labels.
#[derive(Clone, Copy, Debug)]
pub(super) enum ProviderMetricObservation {
    Attempt(ProviderMetricContext),
    Retry(ProviderMetricContext),
    RetryDelay {
        context: ProviderMetricContext,
        delay: Duration,
    },
    Generation {
        context: ProviderMetricContext,
        duration: Duration,
    },
    RateLimited(ProviderMetricContext),
    RateLimitNotificationFailure(ProviderMetricContext),
}

#[derive(Clone, Copy, Debug)]
struct ProviderMetricRecord {
    metric: ProviderMetric,
    value: f64,
    context: ProviderMetricContext,
}

impl ProviderMetricObservation {
    fn into_record(self) -> ProviderMetricRecord {
        match self {
            Self::Attempt(context) => ProviderMetricRecord {
                metric: ProviderMetric::ProviderAttemptTotal,
                value: 1.0,
                context,
            },
            Self::Retry(context) => ProviderMetricRecord {
                metric: ProviderMetric::ProviderRetryTotal,
                value: 1.0,
                context,
            },
            Self::RetryDelay { context, delay } => ProviderMetricRecord {
                metric: ProviderMetric::ProviderRetryDelayMs,
                value: delay.as_secs_f64() * 1000.0,
                context,
            },
            Self::Generation { context, duration } => ProviderMetricRecord {
                metric: ProviderMetric::ProviderGenerationMs,
                value: duration.as_secs_f64() * 1000.0,
                context,
            },
            Self::RateLimited(context) => ProviderMetricRecord {
                metric: ProviderMetric::ProviderRateLimitedTotal,
                value: 1.0,
                context,
            },
            Self::RateLimitNotificationFailure(context) => ProviderMetricRecord {
                metric: ProviderMetric::RateLimitNotificationFailureTotal,
                value: 1.0,
                context,
            },
        }
    }
}

/// Request-owned sink for the finite ACP provider metric vocabulary.
///
/// Production records use the process-wide perf pipeline. Tests provide their
/// own recorder, so recording remains awaited and no global test hook is
/// needed.
#[derive(Clone, Debug)]
pub(super) enum ProviderMetricSink {
    Process,
    #[cfg(test)]
    Test(std::sync::Arc<diapason_core::telemetry::perf::TestPerfRecorder>),
}

impl ProviderMetricSink {
    pub(super) const fn production() -> Self {
        Self::Process
    }

    #[cfg(test)]
    pub(super) fn test(recorder: std::sync::Arc<diapason_core::telemetry::perf::TestPerfRecorder>) -> Self {
        Self::Test(recorder)
    }

    pub(super) async fn record(&self, observation: ProviderMetricObservation) {
        let ProviderMetricRecord { metric, value, context } = observation.into_record();
        self.emit(metric.name(), value, context.into_map()).await;
    }

    /// Emits one bounded metric through the request-owned sink.
    ///
    /// Shared with the prompt telemetry vocabulary so both families use the
    /// same production and test seam.
    pub(super) async fn emit(&self, name: &'static str, value: f64, tags: HashMap<String, String>) {
        match self {
            Self::Process => diapason_core::telemetry::perf::record_value(name, value, tags),
            #[cfg(test)]
            Self::Test(recorder) => {
                if let Err(error) = recorder.record_value(name, value, tags).await {
                    tracing::debug!(%error, "test perf recorder rejected a provider metric");
                }
            }
        }
    }
}

/// The bounded provider failure detail that ACP may expose to a client or
/// structured tracing. Provider diagnostics remain inside the provider layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SafeProviderProjection {
    category: &'static str,
    status: Option<u16>,
    responses_tool_call_hint: Option<&'static str>,
}

impl SafeProviderProjection {
    pub(super) fn from_llm_error(error: &LLMError) -> Self {
        let metadata = error_metadata(error);
        let responses_tool_call_hint = match metadata.and_then(|metadata| metadata.code.as_deref()) {
            Some("responses_tool_call_identity_mismatch") => Some(
                "A streamed Responses tool call did not match a completed call. Check the provider's Responses compatibility; enable responses_allow_function_call_id_remap only when function names and complete JSON arguments match. No partial tool input was executed.",
            ),
            Some("responses_tool_call_remap_rejected") => Some(
                "Responses function-call ID remapping was rejected. Use a Responses endpoint with stable call IDs or one that emits a unique completed call for each streamed function with matching name and complete JSON arguments. No tool call from this response was executed.",
            ),
            Some("responses_tool_call_incomplete") => Some(
                "A streamed Responses function call lacked consistent completion evidence. Check that the endpoint emits complete function arguments in the terminal response or a matching argument or item completion event. No tool call from this response was executed.",
            ),
            _ => None,
        };
        Self {
            category: ErrorCategory::from(error).as_str(),
            status: metadata.and_then(|metadata| metadata.status),
            responses_tool_call_hint,
        }
    }

    pub(super) const fn execution_error() -> Self {
        Self {
            category: ErrorCategory::ExecutionError.as_str(),
            status: None,
            responses_tool_call_hint: None,
        }
    }

    pub(super) const fn category(self) -> &'static str {
        self.category
    }

    pub(super) const fn status(self) -> Option<u16> {
        self.status
    }

    pub(super) fn client_message(self) -> String {
        if let Some(hint) = self.responses_tool_call_hint {
            return format!("Provider failure category: {}. {hint}", self.category);
        }
        match self.status {
            Some(status) => format!("Provider failure category: {} (HTTP status {status}).", self.category),
            None => format!("Provider failure category: {}.", self.category),
        }
    }
}

fn error_metadata(error: &LLMError) -> Option<&LLMErrorMetadata> {
    match error {
        LLMError::Authentication { metadata, .. }
        | LLMError::RateLimit { metadata }
        | LLMError::InvalidRequest { metadata, .. }
        | LLMError::Network { metadata, .. }
        | LLMError::Provider { metadata, .. } => metadata.as_deref(),
    }
}

#[cfg(test)]
mod tests {
    use super::{ProviderMetric, ProviderMetricContext, ProviderMode, RetryDisposition, SafeProviderProjection};
    use crate::zed::provider_runtime::ProviderClass;
    use diapason_commons::ErrorCategory;
    use diapason_core::llm::provider::{LLMError, LLMErrorMetadata};

    #[test]
    fn safe_projection_excludes_provider_diagnostics() {
        let marker = "provider-marker://model/request/session/error-code/body";
        let error = LLMError::Provider {
            message: marker.to_string(),
            metadata: Some(LLMErrorMetadata::new(
                marker,
                Some(429),
                Some(marker.to_string()),
                Some(marker.to_string()),
                Some(marker.to_string()),
                None,
                Some(marker.to_string()),
            )),
        };

        let projection = SafeProviderProjection::from_llm_error(&error);

        assert_eq!(projection.category(), "Rate limit exceeded");
        assert_eq!(projection.status(), Some(429));
        assert!(!projection.client_message().contains(marker));
    }

    #[test]
    fn provider_metric_descriptors_use_exact_finite_vocabulary() {
        let descriptors = [
            ProviderMetric::ProviderAttemptTotal,
            ProviderMetric::ProviderRetryTotal,
            ProviderMetric::ProviderRetryDelayMs,
            ProviderMetric::ProviderGenerationMs,
            ProviderMetric::ProviderRateLimitedTotal,
            ProviderMetric::RateLimitNotificationFailureTotal,
        ];
        let names: Vec<_> = descriptors.into_iter().map(ProviderMetric::name).collect();

        assert_eq!(
            names,
            vec![
                "diapason.acp.provider_attempt_total",
                "diapason.acp.provider_retry_total",
                "diapason.acp.provider_retry_delay_ms",
                "diapason.acp.provider_generation_ms",
                "diapason.acp.provider_rate_limited_total",
                "diapason.acp.rate_limit_notification_failure_total",
            ]
        );
    }

    #[test]
    fn provider_metric_tags_exclude_raw_diagnostics() {
        let marker = "provider-marker://model/request/session/error-code/body";
        let tags = ProviderMetricContext::failure(
            ProviderMode::Stream,
            ProviderClass::Custom,
            ErrorCategory::RateLimit,
            RetryDisposition::PartialOutputVisible,
        )
        .into_map();

        assert_eq!(tags.len(), 4);
        assert_eq!(tags.get("mode").map(String::as_str), Some("stream"));
        assert_eq!(tags.get("provider_class").map(String::as_str), Some("custom"));
        assert_eq!(tags.get("error_category").map(String::as_str), Some("Rate limit exceeded"));
        assert_eq!(tags.get("retry_disposition").map(String::as_str), Some("partial_output_visible"));
        assert!(tags.iter().all(|(key, value)| !key.contains(marker) && !value.contains(marker)));
    }

    #[test]
    fn notification_failure_tags_name_the_bounded_operation() {
        let tags =
            ProviderMetricContext::rate_limit_notification_failure(ProviderClass::Builtin, "rate_limit_snapshot")
                .into_map();

        assert_eq!(tags.len(), 3);
        assert_eq!(tags.get("provider_class").map(String::as_str), Some("builtin"));
        assert_eq!(tags.get("operation").map(String::as_str), Some("rate_limit_snapshot"));
        assert_eq!(tags.get("error_category").map(String::as_str), Some("Execution failed"));
    }
}
