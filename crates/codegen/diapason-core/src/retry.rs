//! Domain-specific retry adapters for Diapason.
//!
//! The retry *policy math* (attempt budgets, backoff, jitter, category-based
//! decisions) lives in [`diapason_commons::retry`]; this module re-exports the
//! canonical [`RetryPolicy`] / [`RetryDecision`] and layers the workspace's
//! domain knowledge on top via [`RetryPolicyCoreExt`]: typed error downcasts
//! (`DiapasonError`, `LLMError`, tool errors), LLM `Retry-After` extraction,
//! and the tool-aware command-timeout rule.

use std::future::Future;
use std::result::Result as StdResult;
use std::time::{Duration, SystemTime};

use crate::error::{DiapasonError, ErrorCategory};
use crate::retry_after::{retained_retry_floor, retry_after_from_llm_metadata};
use crate::tools::registry::ToolExecutionError;
use crate::tools::tool_intent::is_command_tool;
use crate::tools::unified_error::UnifiedToolError;
use diapason_commons::llm::{LLMError, LLMErrorMetadata};

pub use diapason_commons::retry::{
    AttemptIndex, MAX_SCHEDULABLE_RETRY_DELAY, RetryAttempt, RetryBackoff, RetryDecision, RetryPolicy,
};

/// One LLM retry attempt paired with the wall-clock instant it was observed.
///
/// A provider `Retry-After` value may be an absolute HTTP date, which is only
/// meaningful relative to the moment the failure was seen, so the ordinal and
/// the observation travel together.
#[derive(Debug, Clone, Copy)]
pub struct LlmRetryAttempt {
    attempt_index: u32,
    observed_at: SystemTime,
}

impl LlmRetryAttempt {
    #[must_use]
    pub const fn new(attempt_index: u32, observed_at: SystemTime) -> Self {
        Self { attempt_index, observed_at }
    }

    /// Pair an attempt ordinal with the current wall-clock time.
    #[must_use]
    pub fn now(attempt_index: u32) -> Self {
        Self::new(attempt_index, SystemTime::now())
    }

    /// Return the zero-based attempt ordinal for this observation.
    #[must_use]
    pub const fn index(self) -> AttemptIndex {
        AttemptIndex::new(self.attempt_index)
    }

    /// Return the injected time at which this failure was observed.
    #[must_use]
    pub const fn observed_at(self) -> SystemTime {
        self.observed_at
    }
}

/// Domain-aware retry decisions layered over the shared [`RetryPolicy`].
///
/// Import this trait to call the `decision_for_*` / `step_for_*` methods on
/// a policy; the policy struct itself is defined in `diapason-commons`.
pub trait RetryPolicyCoreExt {
    fn decision_for_diapason_error(
        &self,
        error: &DiapasonError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> RetryDecision;

    fn decision_for_anyhow(&self, error: &anyhow::Error, attempt_index: u32, tool_name: Option<&str>) -> RetryDecision;

    /// Report whether an `anyhow::Error` is retryable without reading the clock.
    ///
    /// Retry eligibility is a property of the error category (and the remaining
    /// attempt budget); only the delay depends on the instant a failure was
    /// observed. This predicate mirrors [`Self::decision_for_anyhow`]'s typed
    /// downcast chain but never extracts a provider `Retry-After` value in the
    /// built-in policy. Existing implementers inherit their own decision logic.
    fn is_retryable_anyhow(&self, error: &anyhow::Error, attempt_index: u32, tool_name: Option<&str>) -> bool {
        self.decision_for_anyhow(error, attempt_index, tool_name).retryable
    }

    /// Classify an LLM error without reading the wall clock.
    ///
    /// A relative `Retry-After` delay and a configured reset interval set the
    /// retry floor. The provider adapter parsed the header, so nothing here
    /// reads a wire format. An absolute deadline needs an observation instant,
    /// so callers that know when the failure was observed use
    /// [`Self::decision_for_llm_error_at`] instead.
    fn decision_for_llm_error(&self, error: &LLMError, attempt_index: u32) -> RetryDecision;

    /// Classify an LLM error observed at `observed_at`.
    ///
    /// Existing implementers inherit a compatibility fallback that starts from
    /// their clock-free decision and applies the hint resolved at `observed_at`.
    /// [`RetryPolicy`] overrides this method to build the decision directly.
    fn decision_for_llm_error_at(
        &self,
        error: &LLMError,
        attempt_index: u32,
        observed_at: SystemTime,
    ) -> RetryDecision {
        let mut decision = self.decision_for_llm_error(error, attempt_index);
        if let Some(retry_after) =
            llm_metadata(error).and_then(|metadata| retry_after_from_llm_metadata(metadata, observed_at))
        {
            decision.retry_after = Some(decision.retry_after.map_or(retry_after, |floor| floor.max(retry_after)));
            if decision.retryable {
                decision.delay = Some(decision.delay.unwrap_or(Duration::ZERO).max(retry_after));
            }
        }
        decision
    }

    /// Classify an LLM error while retaining a provider retry floor across
    /// attempts in the current logical segment.
    ///
    /// Existing implementers inherit a floor-preserving fallback built from
    /// their decision. The built-in policy overrides it to apply its exact
    /// backoff curve and schedulability check.
    fn decision_for_llm_error_with_backoff_at(
        &self,
        error: &LLMError,
        attempt: LlmRetryAttempt,
        backoff: &mut RetryBackoff,
    ) -> RetryDecision {
        let mut decision = self.decision_for_llm_error_at(error, attempt.index().get(), attempt.observed_at());
        // The shared policy owns RetryBackoff's state transition. Its decision
        // is discarded: this implementer's decision remains authoritative.
        // An absolute deadline has already raised this decision, so falling back
        // to `decision.retry_after` would retain it for later attempts.
        let retained_floor = match llm_metadata(error) {
            Some(metadata) if metadata.resolved_retry_hint().is_some_and(|hint| !hint.is_retained_floor()) => {
                retained_retry_floor(metadata)
            }
            _ => decision.retry_after,
        };
        let _ = RetryPolicy::DEFAULT.decision_for_category_with_backoff(RetryAttempt::new(
            decision.category,
            attempt.index(),
            retained_floor,
            backoff,
        ));
        if decision.retryable
            && let Some(floor) = backoff.provider_floor()
        {
            decision.delay = Some(decision.delay.unwrap_or(Duration::ZERO).max(floor));
        }
        decision
    }

    fn decision_for_tool_error(&self, error: &UnifiedToolError, attempt_index: u32) -> RetryDecision;

    fn decision_for_tool_execution_error(&self, error: &ToolExecutionError, attempt_index: u32) -> RetryDecision;

    /// Classify a `DiapasonError` failure into a typed [`RetryStep`].
    ///
    /// This consolidates the "decision -> sleep or give-up" branching used by
    /// agent-level retry loops, removing the brittle
    /// `decision.delay.expect("retryable decisions need delay")` calls and
    /// guaranteeing a delay is always available for retryable steps.
    fn step_for_diapason_error(&self, error: DiapasonError, attempt_index: u32, tool_name: Option<&str>) -> RetryStep;

    fn apply_to_tool_execution_error(
        &self,
        error: ToolExecutionError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> ToolExecutionError;
}

impl RetryPolicyCoreExt for RetryPolicy {
    fn decision_for_diapason_error(
        &self,
        error: &DiapasonError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> RetryDecision {
        decision_for_category_with_tool(self, error.category, attempt_index, error.retry_after(), tool_name)
    }

    fn decision_for_anyhow(&self, error: &anyhow::Error, attempt_index: u32, tool_name: Option<&str>) -> RetryDecision {
        if let Some(diapason_error) = error.downcast_ref::<DiapasonError>() {
            return self.decision_for_diapason_error(diapason_error, attempt_index, tool_name);
        }
        if let Some(llm_error) = error.downcast_ref::<LLMError>() {
            return self.decision_for_llm_error(llm_error, attempt_index);
        }
        if let Some(tool_error) = error.downcast_ref::<UnifiedToolError>() {
            let tool_name = tool_name.or_else(|| {
                tool_error
                    .debug_context
                    .as_ref()
                    .map(|ctx| ctx.tool_name.as_str())
                    .filter(|tool_name| !tool_name.is_empty())
            });
            return decision_for_category_with_tool(self, tool_error.category(), attempt_index, None, tool_name);
        }

        let category = diapason_commons::classify_anyhow_error(error);
        decision_for_category_with_tool(self, category, attempt_index, None, tool_name)
    }

    fn is_retryable_anyhow(&self, error: &anyhow::Error, attempt_index: u32, tool_name: Option<&str>) -> bool {
        if let Some(diapason_error) = error.downcast_ref::<DiapasonError>() {
            return decision_for_category_with_tool(self, diapason_error.category, attempt_index, None, tool_name)
                .retryable;
        }
        if let Some(llm_error) = error.downcast_ref::<LLMError>() {
            return decision_for_category_with_tool(self, ErrorCategory::from(llm_error), attempt_index, None, None)
                .retryable;
        }
        if let Some(tool_error) = error.downcast_ref::<UnifiedToolError>() {
            let tool_name = tool_name.or_else(|| {
                tool_error
                    .debug_context
                    .as_ref()
                    .map(|ctx| ctx.tool_name.as_str())
                    .filter(|tool_name| !tool_name.is_empty())
            });
            return decision_for_category_with_tool(self, tool_error.category(), attempt_index, None, tool_name)
                .retryable;
        }

        let category = diapason_commons::classify_anyhow_error(error);
        decision_for_category_with_tool(self, category, attempt_index, None, tool_name).retryable
    }

    fn decision_for_llm_error(&self, error: &LLMError, attempt_index: u32) -> RetryDecision {
        // Clock-free: only a relative delay and the reset interval are known
        // without an observation instant, so an absolute deadline contributes
        // nothing here. Callers with an instant use the `_at` variant.
        let retry_after = llm_metadata(error).and_then(retained_retry_floor);
        decision_for_category_with_tool(self, ErrorCategory::from(error), attempt_index, retry_after, None)
    }

    fn decision_for_llm_error_at(
        &self,
        error: &LLMError,
        attempt_index: u32,
        observed_at: SystemTime,
    ) -> RetryDecision {
        let retry_after = llm_metadata(error).and_then(|metadata| retry_after_from_llm_metadata(metadata, observed_at));
        decision_for_category_with_tool(self, ErrorCategory::from(error), attempt_index, retry_after, None)
    }

    fn decision_for_llm_error_with_backoff_at(
        &self,
        error: &LLMError,
        attempt: LlmRetryAttempt,
        backoff: &mut RetryBackoff,
    ) -> RetryDecision {
        decision_for_llm_error_with_backoff_at_impl(self, error, attempt, backoff)
    }

    fn decision_for_tool_error(&self, error: &UnifiedToolError, attempt_index: u32) -> RetryDecision {
        let tool_name = error
            .debug_context
            .as_ref()
            .map(|ctx| ctx.tool_name.as_str())
            .filter(|tool_name| !tool_name.is_empty());
        decision_for_category_with_tool(self, error.category(), attempt_index, None, tool_name)
    }

    fn decision_for_tool_execution_error(&self, error: &ToolExecutionError, attempt_index: u32) -> RetryDecision {
        decision_for_category_with_tool(
            self,
            error.category,
            attempt_index,
            error.retry_after(),
            Some(error.tool_name.as_str()),
        )
    }

    fn step_for_diapason_error(&self, error: DiapasonError, attempt_index: u32, tool_name: Option<&str>) -> RetryStep {
        let decision = self.decision_for_diapason_error(&error, attempt_index, tool_name);
        if decision.retryable {
            let delay = decision
                .delay
                .unwrap_or_else(|| self.delay_for_attempt(AttemptIndex::new(attempt_index)));
            RetryStep::Backoff { delay, decision, error }
        } else {
            RetryStep::GiveUp { decision, error }
        }
    }

    fn apply_to_tool_execution_error(
        &self,
        error: ToolExecutionError,
        attempt_index: u32,
        tool_name: Option<&str>,
    ) -> ToolExecutionError {
        let decision = decision_for_category_with_tool(
            self,
            error.category,
            attempt_index,
            error.retry_after(),
            tool_name.or(Some(error.tool_name.as_str())),
        );
        error.with_retry_decision(decision)
    }
}

fn decision_for_llm_error_with_backoff_at_impl(
    policy: &RetryPolicy,
    error: &LLMError,
    attempt: LlmRetryAttempt,
    backoff: &mut RetryBackoff,
) -> RetryDecision {
    let category = ErrorCategory::from(error);
    let Some(metadata) = llm_metadata(error) else {
        return policy.decision_for_category_with_backoff(RetryAttempt::new(category, attempt.index(), None, backoff));
    };

    // The resolved hint is what this attempt must honour. An absolute deadline
    // is deliberately excluded from the retained floor: it describes one
    // instant, so a later failure without the header retains only the reset
    // interval.
    let retry_after = retry_after_from_llm_metadata(metadata, attempt.observed_at());
    let retained_floor = retained_retry_floor(metadata);
    let mut decision = policy.decision_for_category_with_backoff(RetryAttempt::new(
        category,
        attempt.index(),
        retained_floor,
        backoff,
    ));
    if let Some(retry_after) = retry_after
        && decision.retryable
    {
        // Raising the delay can push it past the scheduling limit, so the limit
        // is applied again rather than assumed from the policy's own delay.
        let local_delay = decision.delay.unwrap_or(Duration::ZERO);
        decision = decision.scheduled_after(local_delay.max(retry_after));
        decision.retry_after = Some(decision.retry_after.map_or(retry_after, |floor| floor.max(retry_after)));
    }
    decision
}

fn decision_for_category_with_tool(
    policy: &RetryPolicy,
    category: ErrorCategory,
    attempt_index: u32,
    retry_after: Option<Duration>,
    tool_name: Option<&str>,
) -> RetryDecision {
    if is_non_retryable_command_timeout(category, tool_name) {
        return RetryDecision {
            category,
            retryable: false,
            delay: None,
            retry_after,
        };
    }

    policy.decision_for_category(category, AttemptIndex::new(attempt_index), retry_after)
}

/// The single tool-aware retry rule: command tool timeouts are never
/// retryable because the underlying process may still be running, so a
/// retry can contend for locks or duplicate side effects.
pub(crate) fn is_non_retryable_command_timeout(category: ErrorCategory, tool_name: Option<&str>) -> bool {
    matches!(category, ErrorCategory::Timeout) && tool_name.is_some_and(is_command_tool)
}

/// Typed step produced by [`RetryPolicyCoreExt::step_for_diapason_error`].
///
/// Callers match on this instead of re-deriving the
/// `if decision.retryable { sleep(decision.delay.expect(...)) }` pattern.
#[derive(Debug)]
pub enum RetryStep {
    /// Wait `delay` then retry; `error` is the failure being retried.
    Backoff {
        delay: Duration,
        decision: RetryDecision,
        error: DiapasonError,
    },
    /// Give up immediately and surface `error`.
    GiveUp {
        decision: RetryDecision,
        error: DiapasonError,
    },
}

/// Lifecycle event emitted by [`run_with_retry`] so callers can attach
/// logging, metrics, or stats updates without re-implementing the loop.
///
/// `category_was_retryable` is provided alongside `GiveUp` and `Backoff`
/// because call sites frequently need to distinguish "non-retryable
/// category" from "retryable category, budget exhausted" — the distinction
/// is otherwise invisible once `step_for_diapason_error` collapses both
/// into `GiveUp`.
#[derive(Debug)]
pub enum RetryEvent<'a> {
    /// An attempt is about to start. `attempt` is 0-indexed.
    AttemptStart { attempt: u32, max_attempts: u32 },
    /// The operation succeeded on the given attempt.
    Success { attempt: u32 },
    /// The policy decided to give up and surface `error` immediately.
    GiveUp {
        attempt: u32,
        error: &'a DiapasonError,
        decision: &'a RetryDecision,
        category_was_retryable: bool,
    },
    /// The policy decided to back off and retry. The driver will sleep
    /// for `delay` before invoking the operation again.
    Backoff {
        attempt: u32,
        error: &'a DiapasonError,
        decision: &'a RetryDecision,
        delay: Duration,
        category_was_retryable: bool,
    },
    /// All attempts were exhausted. `last_error` is the most recent
    /// error captured from a `Backoff` step.
    Exhausted { last_error: Option<&'a DiapasonError> },
}

/// Drive a retry loop per `policy`, invoking `on_event` for each
/// lifecycle event. Returns the first successful result, or the final
/// error if the policy gives up or all attempts are exhausted.
///
/// `state` is reborrowed mutably and passed to each callback on every
/// invocation, so callers can use it to thread a `&mut self` (or any
/// other mutable context) through the loop without resorting to
/// `RefCell` or split borrows. The `operation` callback must return a
/// boxed future so the helper can `await` it without tying its lifetime
/// to the closure's own borrow of `state`.
///
/// The returned future is `Send` so it can be passed to `tokio::spawn`.
///
/// `synthesize_exhausted_error` is invoked only in the (degenerate)
/// case where the loop completes without ever recording a `Backoff`
/// error. The closure receives the `&RetryPolicy` so it can attach
/// site-specific context (e.g. `policy.max_attempts`) without having
/// to capture the policy in its environment — which is exactly the
/// pattern that conflicts with `&mut state`.
#[allow(
    clippy::too_many_arguments,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
pub async fn run_with_retry<T, E, S, F, OnEvent, Synthesize>(
    policy: &RetryPolicy,
    state: &mut S,
    mut on_event: OnEvent,
    mut operation: F,
    synthesize_exhausted_error: Synthesize,
) -> crate::error::Result<T>
where
    F: for<'a> FnMut(&'a mut S) -> std::pin::Pin<Box<dyn Future<Output = StdResult<T, E>> + Send + 'a>>,
    E: Into<DiapasonError>,
    OnEvent: FnMut(&mut S, RetryEvent<'_>),
    Synthesize: FnOnce(&RetryPolicy) -> DiapasonError,
{
    use tokio::time::sleep;

    let mut last_error: Option<DiapasonError> = None;
    for attempt in 0..policy.max_attempts {
        on_event(state, RetryEvent::AttemptStart { attempt, max_attempts: policy.max_attempts });
        match operation(state).await {
            Ok(value) => {
                on_event(state, RetryEvent::Success { attempt });
                return Ok(value);
            }
            Err(err) => {
                let err: DiapasonError = err.into();
                let category_was_retryable = err.category.is_retryable();
                let step = policy.step_for_diapason_error(err, attempt, None);
                match step {
                    RetryStep::GiveUp { decision, error } => {
                        on_event(
                            state,
                            RetryEvent::GiveUp {
                                attempt,
                                error: &error,
                                decision: &decision,
                                category_was_retryable,
                            },
                        );
                        return Err(error);
                    }
                    RetryStep::Backoff { delay, decision, error } => {
                        on_event(
                            state,
                            RetryEvent::Backoff {
                                attempt,
                                error: &error,
                                decision: &decision,
                                delay,
                                category_was_retryable,
                            },
                        );
                        last_error = Some(error);
                        sleep(delay).await;
                    }
                }
            }
        }
    }
    let final_error = last_error.unwrap_or_else(|| synthesize_exhausted_error(policy));
    on_event(state, RetryEvent::Exhausted { last_error: Some(&final_error) });
    Err(final_error)
}

fn llm_metadata(error: &LLMError) -> Option<&LLMErrorMetadata> {
    match error {
        LLMError::Authentication { metadata, .. }
        | LLMError::RateLimit { metadata }
        | LLMError::InvalidRequest { metadata, .. }
        | LLMError::Network { metadata, .. }
        | LLMError::Provider { metadata, .. } => metadata.as_deref(),
    }
}

pub fn decision_for_diapason_error(
    error: &DiapasonError,
    attempt_index: u32,
    tool_name: Option<&str>,
    policy_override: Option<&RetryPolicy>,
) -> RetryDecision {
    let policy = policy_override.unwrap_or(&RetryPolicy::DEFAULT);
    policy.decision_for_diapason_error(error, attempt_index, tool_name)
}

pub fn decision_for_anyhow_error(
    error: &anyhow::Error,
    attempt_index: u32,
    tool_name: Option<&str>,
    policy_override: Option<&RetryPolicy>,
) -> RetryDecision {
    let policy = policy_override.unwrap_or(&RetryPolicy::DEFAULT);
    policy.decision_for_anyhow(error, attempt_index, tool_name)
}

/// Report whether an `anyhow::Error` is retryable under the default policy.
///
/// This predicate never reads the wall clock: retry eligibility depends only on
/// the typed error category, so a provider `Retry-After` date cannot change it.
pub fn is_retryable_anyhow_error(error: &anyhow::Error) -> bool {
    RetryPolicy::DEFAULT.is_retryable_anyhow(error, 0, None)
}

#[cfg(test)]
mod tests;
