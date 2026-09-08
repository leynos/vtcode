//! Defaults, overrides, and validation for provider quota headers.
use crate::core::custom_provider::{CustomProviderConfig, RateLimitHeaderConfig};

#[test]
fn explicit_header_mapping_wins_over_provider_defaults() {
    let config = CustomProviderConfig {
        name: "together-proxy".to_string(),
        rate_limit_headers: RateLimitHeaderConfig {
            tokens_limit_per_second: Some("x-proxy-token-limit".to_string()),
            ..RateLimitHeaderConfig::default()
        },
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.tokens_limit_per_second.as_deref(), Some("x-proxy-token-limit"));
    assert_eq!(headers.reset_after_seconds.as_deref(), Some("x-ratelimit-reset"));
}

