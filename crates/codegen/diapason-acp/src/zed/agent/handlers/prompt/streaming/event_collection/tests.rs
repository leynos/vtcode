//! Tests the side-effect-free classification of failed stream attempts.

use super::*;
use rstest::rstest;

const POLICY_DELAY: Duration = Duration::from_secs(1);

#[rstest]
#[case::retry_scheduled(0, false, RetryDisposition::RetryScheduled, Some(POLICY_DELAY))]
#[case::budget_exhausted(1, false, RetryDisposition::RetryExhausted, None)]
#[case::partial_output_visible(0, true, RetryDisposition::PartialOutputVisible, None)]
fn classification_pairs_the_disposition_with_the_retry_delay(
    #[case] attempt_index: u32,
    #[case] output_visible: bool,
    #[case] disposition: RetryDisposition,
    #[case] retry_delay: Option<Duration>,
) {
    let policy = RetryPolicy::from_retries(1, POLICY_DELAY, Duration::from_secs(8), 2.0);
    let error = LLMError::Network {
        message: "connection reset".to_string(),
        metadata: None,
    };

    let classification = classify_stream_failure(
        &policy,
        StreamFailure {
            error: &error,
            attempt: LlmRetryAttempt::new(attempt_index, SystemTime::UNIX_EPOCH),
            output_visible,
        },
        &mut RetryBackoff::new(),
    );

    assert_eq!(classification.disposition, disposition);
    assert_eq!(classification.retry_delay, retry_delay);
}
