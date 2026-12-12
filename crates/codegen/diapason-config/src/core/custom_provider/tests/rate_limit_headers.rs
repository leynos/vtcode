//! Defaults, overrides, and validation for provider quota headers.
use crate::core::custom_provider::{CustomProviderConfig, RateLimitHeaderConfig};
use diapason_commons::llm::RateLimitResetDimension;

#[test]
fn explicit_header_mapping_wins_over_provider_defaults() {
    let config = CustomProviderConfig {
        name: "together-proxy".to_string(),
        rate_limit_headers: Some(RateLimitHeaderConfig {
            tokens_limit_per_second: Some("x-proxy-token-limit".to_string()),
            ..RateLimitHeaderConfig::default()
        }),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.tokens_limit_per_second.as_deref(), Some("x-proxy-token-limit"));
    assert_eq!(headers.reset_after_seconds.as_deref(), Some("x-ratelimit-reset"));
    assert_eq!(headers.reset_dimension, Some(RateLimitResetDimension::RequestsPerSecond));
}

#[test]
fn overriding_together_reset_header_does_not_inherit_request_provenance() {
    let config = CustomProviderConfig {
        name: "together-proxy".to_string(),
        rate_limit_headers: Some(RateLimitHeaderConfig {
            reset_after_seconds: Some("x-proxy-token-reset".to_string()),
            ..RateLimitHeaderConfig::default()
        }),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.reset_after_seconds.as_deref(), Some("x-proxy-token-reset"));
    assert_eq!(headers.reset_dimension, None);
}

/// Assert an omitted mapping reads the provider's own documented headers.
///
/// The generic `x-ratelimit-*` defaults would match nothing on an
/// Anthropic-compatible endpoint, so omission has to resolve to the
/// provider-specific names rather than the type's default.
#[test]
fn omitted_header_mapping_uses_provider_specific_defaults() {
    let config = CustomProviderConfig {
        name: "anthropic-proxy".to_string(),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.requests_limit_per_minute.as_deref(), Some("anthropic-ratelimit-requests-limit"));
    assert_eq!(headers.requests_remaining_per_minute.as_deref(), Some("anthropic-ratelimit-requests-remaining"));
    assert_eq!(headers.tokens_limit_per_minute.as_deref(), Some("anthropic-ratelimit-tokens-limit"));
    assert_eq!(headers.tokens_remaining_per_minute.as_deref(), Some("anthropic-ratelimit-tokens-remaining"));
}

/// Assert an explicit generic mapping overrides the provider defaults.
///
/// Only fields the explicit mapping leaves unset fall back, so a proxy that
/// deliberately forwards generic header names keeps them.
#[test]
fn explicit_generic_header_mapping_survives_provider_defaults() {
    let config = CustomProviderConfig {
        name: "anthropic-proxy".to_string(),
        rate_limit_headers: Some(RateLimitHeaderConfig {
            requests_limit_per_minute: Some("x-ratelimit-limit-requests".to_string()),
            requests_remaining_per_minute: None,
            tokens_limit_per_minute: None,
            tokens_remaining_per_minute: None,
            ..RateLimitHeaderConfig::default()
        }),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.requests_limit_per_minute.as_deref(), Some("x-ratelimit-limit-requests"));
    assert_eq!(headers.tokens_limit_per_minute.as_deref(), Some("anthropic-ratelimit-tokens-limit"));
}
