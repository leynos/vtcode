//! Defaults, overrides, and validation for provider quota headers.
use crate::core::custom_provider::{CustomProviderConfig, RateLimitHeaderConfig};

#[test]
fn baseten_style_headers_are_the_default_for_custom_provider_aliases() {
    let config = CustomProviderConfig {
        name: "baseten-glm".to_string(),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.requests_limit_per_minute.as_deref(), Some("x-ratelimit-limit-requests"));
    assert_eq!(headers.requests_remaining_per_minute.as_deref(), Some("x-ratelimit-remaining-requests"));
    assert_eq!(headers.tokens_limit_per_minute.as_deref(), Some("x-ratelimit-limit-tokens"));
    assert_eq!(headers.tokens_remaining_per_minute.as_deref(), Some("x-ratelimit-remaining-tokens"));
}

#[test]
fn fireworks_defaults_keep_limits_and_request_counters_distinct() {
    let config = CustomProviderConfig {
        name: "fireworks-private".to_string(),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.prompt_tokens_limit_per_second.as_deref(), Some("x-ratelimit-limit-tokens-prompt"));
    assert_eq!(
        headers.cache_adjusted_prompt_tokens_limit_per_second.as_deref(),
        Some("x-ratelimit-limit-tokens-cache-adjusted-prompt")
    );
    assert_eq!(headers.generated_tokens_limit_per_second.as_deref(), Some("x-ratelimit-limit-tokens-generated"));
    assert_eq!(headers.prompt_tokens.as_deref(), Some("fireworks-prompt-tokens"));
    assert_eq!(headers.cached_prompt_tokens.as_deref(), Some("fireworks-cached-prompt-tokens"));
}

#[test]
fn together_defaults_preserve_per_second_units_and_reset_header() {
    let config = CustomProviderConfig {
        name: "together-router".to_string(),
        ..CustomProviderConfig::default()
    };

    let headers = config.effective_rate_limit_headers();
    assert_eq!(headers.requests_limit_per_second.as_deref(), Some("x-ratelimit-limit"));
    assert_eq!(headers.tokens_limit_per_second.as_deref(), Some("x-tokenlimit-limit"));
    assert_eq!(headers.reset_after_seconds.as_deref(), Some("x-ratelimit-reset"));
}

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

#[test]
fn validation_rejects_invalid_rate_limit_header_names() {
    let config = CustomProviderConfig {
        name: "mycorp".to_string(),
        display_name: "MyCorp".to_string(),
        base_url: "https://llm.example/v1".to_string(),
        rate_limit_headers: RateLimitHeaderConfig {
            prompt_tokens: Some("not a header".to_string()),
            ..RateLimitHeaderConfig::default()
        },
        ..CustomProviderConfig::default()
    };

    assert!(config.validate().is_err_and(|error| error.contains("prompt_tokens")));
}
