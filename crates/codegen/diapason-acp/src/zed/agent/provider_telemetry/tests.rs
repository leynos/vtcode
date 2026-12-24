//! Tests bounded provider metric vocabulary and the safe failure projection.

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
    let tags = ProviderMetricContext::rate_limit_notification_failure(ProviderClass::Builtin, "rate_limit_snapshot")
        .into_map();

    assert_eq!(tags.len(), 3);
    assert_eq!(tags.get("provider_class").map(String::as_str), Some("builtin"));
    assert_eq!(tags.get("operation").map(String::as_str), Some("rate_limit_snapshot"));
    assert_eq!(tags.get("error_category").map(String::as_str), Some("Execution failed"));
}
