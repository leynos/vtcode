//! Canonical retry policy shared across the workspace.
//!
//! This module owns the retry *policy math*: attempt budgets, exponential
//! backoff with an optional deterministic jitter, and category-based retry
//! decisions built on [`ErrorCategory::is_retryable`]. Domain-specific
//! adapters (typed error downcasts, tool-aware timeout rules, LLM
//! `Retry-After` extraction) live in `diapason-core::retry` as an extension
//! trait over this policy.
//!
//! Wire-level HTTP clients that only need "should I retry this call?" use
//! [`RetryPolicy::classify_anyhow`] / [`RetryPolicy::classify_status`];
//! richer loops use [`RetryPolicy::decision_for_category`].

use std::time::Duration;

use num_traits::ToPrimitive;

use crate::error_category::{ErrorCategory, classify_anyhow_error};

/// Longest wait an automatic retry may schedule.
///
/// The bound is a fixed 100 years rather than a probe of the current clock, so
/// retry decisions stay deterministic. It sits below the range that platform
/// timers can represent, and no useful retry waits that long.
pub const MAX_SCHEDULABLE_RETRY_DELAY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

fn saturating_float_to_u64(value: f64) -> u64 {
    if value.is_nan() || value <= 0.0 {
        return 0;
    }

    value.to_u64().unwrap_or(u64::MAX)
}

/// Zero-based ordinal of an attempt inside one retry segment.
///
/// Keeping the ordinal in its own type stops bare integers standing in for it
/// at policy boundaries, where an off-by-one shifts the whole backoff curve.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct AttemptIndex(u32);

impl AttemptIndex {
    /// Ordinal of the first attempt in a segment.
    pub const INITIAL: Self = Self(0);

    /// Wrap a zero-based attempt number.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// Return the zero-based attempt number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Ordinal of the following attempt, saturating at [`u32::MAX`].
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl From<u32> for AttemptIndex {
    fn from(index: u32) -> Self {
        Self(index)
    }
}

impl From<AttemptIndex> for u32 {
    fn from(index: AttemptIndex) -> Self {
        index.0
    }
}

/// Inputs for one category-based retry decision.
///
/// Bundles the attempt ordinal, the classified failure category, the wait the
/// provider advertised for this attempt, and the segment's retained floor so a
/// decision takes one domain value instead of four loosely related parameters.
#[derive(Debug)]
pub struct RetryAttempt<'a> {
    category: ErrorCategory,
    index: AttemptIndex,
    retry_after: Option<Duration>,
    backoff: &'a mut RetryBackoff,
}

impl<'a> RetryAttempt<'a> {
    /// Borrow the backoff state for a single observed failure.
    #[must_use]
    pub const fn new(
        category: ErrorCategory,
        index: AttemptIndex,
        retry_after: Option<Duration>,
        backoff: &'a mut RetryBackoff,
    ) -> Self {
        Self { category, index, retry_after, backoff }
    }
}

/// Typed retry policy shared across runtime layers.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RetryPolicy {
    /// Maximum number of total attempts, including the initial call.
    pub max_attempts: u32,
    /// Delay before the first retry.
    pub initial_delay: Duration,
    /// Upper bound on the delay between attempts.
    pub max_delay: Duration,
    /// Exponential growth factor applied to each successive delay.
    pub multiplier: f64,
    /// Fraction of the delay added as pseudo-random jitter.
    pub jitter: f64,
}

impl RetryPolicy {
    /// Default policy: three attempts, 1s initial delay, capped at 60s.
    pub const DEFAULT: Self = Self::from_retries(2, Duration::from_secs(1), Duration::from_secs(60), 2.0);

    /// Create a policy from an absolute attempt count.
    pub const fn new(max_attempts: u32, initial_delay: Duration, max_delay: Duration, multiplier: f64) -> Self {
        Self {
            max_attempts: if max_attempts < 1 { 1 } else { max_attempts },
            initial_delay,
            max_delay,
            multiplier: if multiplier < 1.0 { 1.0 } else { multiplier },
            jitter: 0.0,
        }
    }

    /// Create a policy from a retry count, adding the initial attempt.
    pub const fn from_retries(max_retries: u32, initial_delay: Duration, max_delay: Duration, multiplier: f64) -> Self {
        Self::new(max_retries.saturating_add(1), initial_delay, max_delay, multiplier)
    }

    /// Build a test policy from the base and maximum durations.
    ///
    /// Uses a 2.0 multiplier and no jitter, so
    /// [`Self::delay_for_attempt`] reproduces the classic
    /// doubling curve from `base_delay`, capped at `max_delay`.
    #[cfg(test)]
    fn simple(max_retries: u32, base_delay: Duration, max_delay: Duration) -> Self {
        Self::from_retries(max_retries, base_delay, max_delay, 2.0)
    }

    /// Return the delay to wait before the given zero-based retry attempt.
    pub fn delay_for_attempt(&self, attempt_index: AttemptIndex) -> Duration {
        self.delay_for_attempt_with_floor(attempt_index, None)
    }

    /// Calculate the delay for an attempt while respecting a provider's
    /// minimum wait.
    ///
    /// The ordinary policy curve remains capped by [`Self::max_delay`]. When
    /// a provider supplies a positive floor, its curve starts at the larger
    /// of that floor and [`Self::initial_delay`] and grows without being
    /// reduced by the local cap. Jitter is additive, so it can never shorten
    /// either minimum.
    #[expect(
        clippy::float_arithmetic,
        reason = "The policy scales delay jitter before duration conversion."
    )]
    pub fn delay_for_attempt_with_floor(
        &self,
        attempt_index: AttemptIndex,
        provider_floor: Option<Duration>,
    ) -> Duration {
        let policy_delay = exponential_delay(self.initial_delay, self.multiplier, attempt_index).min(self.max_delay);
        let minimum_delay =
            provider_floor
                .filter(|provider_floor| !provider_floor.is_zero())
                .map_or(policy_delay, |provider_floor| {
                    let provider_base = self.initial_delay.max(provider_floor);
                    policy_delay.max(exponential_delay(provider_base, self.multiplier, attempt_index))
                });

        if !self.jitter.is_finite() || self.jitter <= 0.0 {
            return minimum_delay;
        }

        let minimum_delay_ms = minimum_delay.as_millis().to_f64().unwrap_or(f64::MAX);
        let jitter_ms = (minimum_delay_ms * self.jitter).round();
        let max_jitter_ms = saturating_float_to_u64(jitter_ms);
        if max_jitter_ms == 0 {
            return minimum_delay;
        }

        let offset = (u64::from(attempt_index.get()) * 31) % max_jitter_ms.saturating_add(1);
        minimum_delay.saturating_add(Duration::from_millis(offset))
    }

    /// Whether another attempt is still within this policy's budget.
    ///
    /// The single definition of attempt exhaustion: the policy uses it to
    /// decline a retry, and callers use it to tell an exhausted budget apart
    /// from a retry that was declined for another reason.
    #[must_use]
    pub const fn has_remaining_attempts(&self, attempt_index: AttemptIndex) -> bool {
        attempt_index.get().saturating_add(1) < self.max_attempts
    }

    /// Classify a failure and decide whether, and after how long, to retry.
    pub fn decision_for_category(
        &self,
        category: ErrorCategory,
        attempt_index: AttemptIndex,
        retry_after: Option<Duration>,
    ) -> RetryDecision {
        if !category.is_retryable() || !self.has_remaining_attempts(attempt_index) {
            return RetryDecision {
                category,
                retryable: false,
                delay: None,
                retry_after,
            };
        }

        let delay = self.delay_for_attempt_with_floor(attempt_index, retry_after);
        RetryDecision {
            category,
            retryable: true,
            delay: None,
            retry_after,
        }
        .scheduled_after(delay)
    }

    /// Make a retry decision while retaining provider backoff state across
    /// attempts. Later, larger floors raise the retained minimum; missing or
    /// smaller floors do not lower it.
    pub fn decision_for_category_with_backoff(&self, attempt: RetryAttempt<'_>) -> RetryDecision {
        let RetryAttempt {
            category,
            index: attempt_index,
            retry_after,
            backoff,
        } = attempt;
        backoff.observe(retry_after);

        let mut decision = self.decision_for_category(category, attempt_index, backoff.provider_floor);
        decision.retry_after = retry_after;
        decision
    }

    /// Classify an `anyhow::Error` for retry eligibility.
    ///
    /// Attempt-agnostic: `retryable` reflects only the error category, not
    /// the remaining attempt budget. Wire clients that manage their own
    /// attempt counting use this; loops that want budget-aware decisions
    /// use [`Self::decision_for_category`].
    pub fn classify_anyhow(&self, error: &anyhow::Error) -> RetryDecision {
        let category = classify_anyhow_error(error);
        RetryDecision {
            category,
            retryable: category.is_retryable(),
            delay: None,
            retry_after: None,
        }
    }

    /// Classify an HTTP status code for retry eligibility.
    ///
    /// Attempt-agnostic, like [`Self::classify_anyhow`].
    pub fn classify_status(&self, status: u16) -> RetryDecision {
        let category = match status {
            429 => ErrorCategory::RateLimit,
            500 | 502 | 504 => ErrorCategory::Network,
            503 => ErrorCategory::ServiceUnavailable,
            401 | 403 => ErrorCategory::Authentication,
            _ => ErrorCategory::ExecutionError,
        };
        RetryDecision {
            category,
            retryable: category.is_retryable(),
            delay: None,
            retry_after: None,
        }
    }
}

fn exponential_delay(base: Duration, multiplier: f64, attempt_index: AttemptIndex) -> Duration {
    let exponent = i32::try_from(attempt_index.get()).unwrap_or(i32::MAX);
    let multiplier = if multiplier.is_finite() && multiplier >= 1.0 {
        multiplier
    } else {
        1.0
    };
    Duration::try_from_secs_f64(base.as_secs_f64() * multiplier.powi(exponent))
        .unwrap_or(Duration::MAX)
        .max(base)
}

/// Provider-supplied retry floor retained for one logical retry segment.
///
/// Reuse this value across the attempts belonging to one generation or tool
/// segment, then call [`Self::reset`] before starting the next segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetryBackoff {
    provider_floor: Option<Duration>,
}

impl RetryBackoff {
    /// Create empty backoff state for a new logical retry segment.
    #[must_use]
    pub const fn new() -> Self {
        Self { provider_floor: None }
    }

    /// Return the largest provider floor observed in this segment.
    #[must_use]
    pub const fn provider_floor(&self) -> Option<Duration> {
        self.provider_floor
    }

    /// Clear the retained floor before a new generation or tool segment.
    pub fn reset(&mut self) {
        self.provider_floor = None;
    }

    fn observe(&mut self, retry_after: Option<Duration>) {
        if let Some(retry_after) = retry_after {
            self.provider_floor = Some(self.provider_floor.map_or(retry_after, |floor| floor.max(retry_after)));
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::from_retries(2, Duration::from_secs(1), Duration::from_secs(60), 2.0)
    }
}

/// Result of classifying a failure for retry handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryDecision {
    /// Category assigned to the failure.
    pub category: ErrorCategory,
    /// Whether another attempt should be made.
    pub retryable: bool,
    /// Computed backoff delay, when retrying.
    pub delay: Option<Duration>,
    /// Provider-supplied retry delay, when one was reported.
    pub retry_after: Option<Duration>,
}

impl RetryDecision {
    /// Schedule this retry after `delay`, or decline it when the wait exceeds
    /// [`MAX_SCHEDULABLE_RETRY_DELAY`].
    ///
    /// An excessive wait must never turn into an earlier retry, so it clears
    /// both the delay and the retry instead of being shortened. A decision that
    /// already declined the retry stays declined.
    #[must_use]
    pub fn scheduled_after(mut self, delay: Duration) -> Self {
        self.retryable &= delay <= MAX_SCHEDULABLE_RETRY_DELAY;
        self.delay = self.retryable.then_some(delay);
        self
    }
}

#[cfg(test)]
mod tests;
