//! Combine a provider's parsed retry hint with any configured reset interval.
//!
//! Parsing the `Retry-After` header is an adapter concern: the LLM provider
//! layer owns the response headers and their HTTP wire grammar, and stores the
//! result as [`LLMErrorMetadata::retry_hint`]. This module only resolves the
//! typed hint against an observation instant and combines it with the quota
//! reset interval the same adapter extracted. It never parses a wire value.

use std::time::{Duration, SystemTime};

use diapason_commons::llm::LLMErrorMetadata;

/// The wait a retry of this failure must observe, resolved at `observed_at`.
///
/// Takes the larger of the provider's `Retry-After` hint resolved against
/// `observed_at` and any configured reset interval. A missing or malformed hint
/// leaves the reset interval, and both absent yields `None` so the ordinary
/// policy applies.
pub(crate) fn retry_after_from_llm_metadata(metadata: &LLMErrorMetadata, observed_at: SystemTime) -> Option<Duration> {
    let retry_after = metadata.resolved_retry_hint().map(|hint| hint.wait_from(observed_at));
    let reset_after = metadata
        .rate_limit
        .as_ref()
        .and_then(|rate_limit| rate_limit.reset_after_millis)
        .map(Duration::from_millis);
    retry_after.max(reset_after)
}

/// The provider floor that may be retained for later attempts.
///
/// A relative delay is a durable minimum; an absolute deadline describes one
/// instant, so it is excluded and only the reset interval is retained.
pub(crate) fn retained_retry_floor(metadata: &LLMErrorMetadata) -> Option<Duration> {
    let reset_after = metadata
        .rate_limit
        .as_ref()
        .and_then(|rate_limit| rate_limit.reset_after_millis)
        .map(Duration::from_millis);
    let retained = metadata
        .resolved_retry_hint()
        .filter(|hint| hint.is_retained_floor())
        .map(|hint| hint.wait_from(SystemTime::UNIX_EPOCH));
    retained.max(reset_after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use diapason_commons::llm::{RateLimitMetadata, RetryHint};

    /// Metadata carrying a retry hint and a reset interval.
    fn metadata_with(retry_hint: Option<RetryHint>, reset_after_millis: u64) -> Box<LLMErrorMetadata> {
        LLMErrorMetadata::new("Together", Some(429), None, None, None, None, None)
            .with_retry_hint(retry_hint)
            .with_rate_limit(Some(RateLimitMetadata {
                reset_after_millis: Some(reset_after_millis),
                ..RateLimitMetadata::default()
            }))
    }

    const OBSERVED: SystemTime = SystemTime::UNIX_EPOCH;

    #[test]
    fn metadata_uses_larger_of_retry_hint_and_rate_limit_reset() {
        assert_eq!(
            retry_after_from_llm_metadata(
                &metadata_with(Some(RetryHint::Delay(Duration::from_millis(500))), 750),
                OBSERVED
            ),
            Some(Duration::from_millis(750))
        );
        assert_eq!(
            retry_after_from_llm_metadata(
                &metadata_with(Some(RetryHint::Delay(Duration::from_secs(2))), 750),
                OBSERVED
            ),
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn absolute_deadline_resolves_against_the_observation_instant() {
        let deadline = OBSERVED + Duration::from_secs(60);

        assert_eq!(
            retry_after_from_llm_metadata(&metadata_with(Some(RetryHint::Deadline(deadline)), 0), OBSERVED),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            retry_after_from_llm_metadata(&metadata_with(Some(RetryHint::Deadline(deadline)), 0), deadline),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn absolute_deadline_is_not_a_retained_floor() {
        let deadline = OBSERVED + Duration::from_secs(60);
        let only_deadline = LLMErrorMetadata::new("Together", Some(429), None, None, None, None, None)
            .with_retry_hint(Some(RetryHint::Deadline(deadline)));
        let deadline_and_reset = metadata_with(Some(RetryHint::Deadline(deadline)), 500);

        assert_eq!(retained_retry_floor(&only_deadline), None);
        assert_eq!(retained_retry_floor(&deadline_and_reset), Some(Duration::from_millis(500)));
    }

    #[test]
    fn relative_delay_is_a_retained_floor() {
        assert_eq!(
            retained_retry_floor(&metadata_with(Some(RetryHint::Delay(Duration::from_secs(7))), 0)),
            Some(Duration::from_secs(7))
        );
    }

    /// Constructor callers and stored errors carry only the raw header value.
    #[test]
    fn a_raw_numeric_delay_survives_construction_and_serialization() {
        let raw = Some("7".to_string());
        let built = LLMErrorMetadata::new("Together", Some(429), None, None, None, raw, None);
        let stored = serde_json::to_string(&built).expect("metadata should serialize");
        let restored: LLMErrorMetadata = serde_json::from_str(&stored).expect("metadata should deserialize");

        for metadata in [&*built, &restored] {
            assert_eq!(retry_after_from_llm_metadata(metadata, OBSERVED), Some(Duration::from_secs(7)));
            assert_eq!(retained_retry_floor(metadata), Some(Duration::from_secs(7)));
        }
    }

    #[test]
    fn absent_hints_yield_no_floor() {
        let metadata = LLMErrorMetadata::new("Together", Some(429), None, None, None, None, None);
        assert_eq!(retry_after_from_llm_metadata(&metadata, OBSERVED), None);
        assert_eq!(retained_retry_floor(&metadata), None);
    }
}
