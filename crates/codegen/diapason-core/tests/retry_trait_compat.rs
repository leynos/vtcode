//! Compile and exercise the pre-existing retry extension contract as an external consumer.

use std::time::{Duration, SystemTime};

use diapason_commons::llm::RetryHint;
use diapason_core::error::DiapasonError;
use diapason_core::llm::provider::{LLMError, LLMErrorMetadata};
use diapason_core::retry::{LlmRetryAttempt, RetryBackoff, RetryDecision, RetryPolicy, RetryPolicyCoreExt, RetryStep};
use diapason_core::tools::registry::ToolExecutionError;
use diapason_core::tools::unified_error::UnifiedToolError;

struct ExistingConsumer(RetryPolicy);

// Only methods required by the parent revision are implemented here. Adding a
// new required method to RetryPolicyCoreExt makes this integration test fail to compile.
impl RetryPolicyCoreExt for ExistingConsumer {
    fn decision_for_diapason_error(
        &self,
        error: &DiapasonError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> RetryDecision {
        self.0.decision_for_diapason_error(error, attempt_index, tool_name)
    }

    fn decision_for_anyhow(&self, error: &anyhow::Error, attempt_index: u32, tool_name: Option<&str>) -> RetryDecision {
        self.0.decision_for_anyhow(error, attempt_index, tool_name)
    }

    fn decision_for_llm_error(&self, error: &LLMError, attempt_index: u32) -> RetryDecision {
        self.0.decision_for_llm_error(error, attempt_index)
    }

    fn decision_for_tool_error(&self, error: &UnifiedToolError, attempt_index: u32) -> RetryDecision {
        self.0.decision_for_tool_error(error, attempt_index)
    }

    fn decision_for_tool_execution_error(&self, error: &ToolExecutionError, attempt_index: u32) -> RetryDecision {
        self.0.decision_for_tool_execution_error(error, attempt_index)
    }

    fn step_for_diapason_error(&self, error: DiapasonError, attempt_index: u32, tool_name: Option<&str>) -> RetryStep {
        self.0.step_for_diapason_error(error, attempt_index, tool_name)
    }

    fn apply_to_tool_execution_error(
        &self,
        error: ToolExecutionError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> ToolExecutionError {
        self.0.apply_to_tool_execution_error(error, attempt_index, tool_name)
    }
}

fn rate_limit_error(retry_hint: Option<RetryHint>) -> LLMError {
    LLMError::RateLimit {
        metadata: Some(
            LLMErrorMetadata::new("test-provider", Some(429), None, None, None, None, None).with_retry_hint(retry_hint),
        ),
    }
}

#[test]
fn external_legacy_implementation_keeps_retry_floor_and_injected_time() {
    let policy = ExistingConsumer(RetryPolicy::from_retries(3, Duration::from_secs(1), Duration::from_secs(8), 2.0));
    let observed_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_445_412_420);
    let attempt = LlmRetryAttempt::new(0, observed_at);
    assert_eq!(attempt.index().get(), 0);
    assert_eq!(attempt.observed_at(), observed_at);

    let mut backoff = RetryBackoff::new();
    let first = policy.decision_for_llm_error_with_backoff_at(
        &rate_limit_error(Some(RetryHint::Delay(Duration::from_secs(7)))),
        attempt,
        &mut backoff,
    );
    let later = policy.decision_for_llm_error_with_backoff_at(
        &rate_limit_error(None),
        LlmRetryAttempt::new(1, observed_at + Duration::from_secs(1)),
        &mut backoff,
    );
    assert_eq!(first.delay, Some(Duration::from_secs(7)));
    assert_eq!(backoff.provider_floor(), Some(Duration::from_secs(7)));
    assert!(later.delay.is_some_and(|delay| delay >= Duration::from_secs(7)));

    backoff.reset();
    let deadline = Some(RetryHint::Deadline(observed_at + Duration::from_secs(60)));
    let dated = policy.decision_for_llm_error_with_backoff_at(&rate_limit_error(deadline), attempt, &mut backoff);
    assert_eq!(dated.retry_after, Some(Duration::from_secs(60)));
    assert_eq!(dated.delay, Some(Duration::from_secs(60)));
    assert_eq!(backoff.provider_floor(), None, "an absolute deadline is not a persistent floor");

    let wrapped = anyhow::Error::new(rate_limit_error(None));
    assert_eq!(
        policy.is_retryable_anyhow(&wrapped, 0, None),
        policy.decision_for_anyhow(&wrapped, 0, None).retryable
    );
}
