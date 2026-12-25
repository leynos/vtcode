#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, test, or API-shape suppression."
)]
//! Reliability checks for the retry policy as consumers of the binary see it.
//!
//! These tests build provider failures from `diapason-commons` metadata,
//! including its typed `RetryHint`, and pass them to the `diapason-core`
//! `RetryPolicyCoreExt` adapter. They check that a rate-limit error waits for at
//! least the provider's delay and that an exhausted quota is never retried.

use std::time::Duration;

use diapason_commons::llm::RetryHint;
use diapason_core::llm::provider::{LLMError, LLMErrorMetadata};
use diapason_core::{RetryPolicy, RetryPolicyCoreExt};

#[test]
fn retry_policy_uses_retry_after_and_blocks_quota_exhaustion() {
    let policy = RetryPolicy::from_retries(2, Duration::from_secs(1), Duration::from_secs(4), 2.0);

    let rate_limited = LLMError::RateLimit {
        metadata: Some(
            LLMErrorMetadata::new(
                "Anthropic",
                Some(429),
                Some("rate_limit_error".to_string()),
                None,
                None,
                Some("5".to_string()),
                Some("try again later".to_string()),
            )
            .with_retry_hint(Some(RetryHint::Delay(Duration::from_secs(5)))),
        ),
    };
    let limited_decision = policy.decision_for_llm_error(&rate_limited, 0);
    assert!(limited_decision.retryable);
    assert_eq!(limited_decision.retry_after, Some(Duration::from_secs(5)));
    assert_eq!(limited_decision.delay, Some(Duration::from_secs(5)));

    let quota_exhausted = LLMError::RateLimit {
        metadata: Some(LLMErrorMetadata::new(
            "OpenAI",
            Some(429),
            Some("insufficient_quota".to_string()),
            None,
            None,
            None,
            Some("quota exceeded".to_string()),
        )),
    };
    let quota_decision = policy.decision_for_llm_error(&quota_exhausted, 0);
    assert!(!quota_decision.retryable);
}
