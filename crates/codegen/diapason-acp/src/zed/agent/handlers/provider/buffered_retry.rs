//! Buffered provider attempts, backoff and retry observations.
//!
//! `handlers/provider.rs` re-exports these items for the buffered prompt path
//! and for compaction. Streaming attempts have their own loop in
//! `handlers/prompt/streaming.rs` and share only the retry policy and telemetry.
use super::*;

pub(in crate::zed::agent::handlers) type RetryObservationClock<'clock> = dyn Fn() -> SystemTime + Send + Sync + 'clock;

/// The provider call a retry loop owns, and where its failures are announced.
pub(in crate::zed::agent::handlers) struct RetryRequest<'a> {
    pub(in crate::zed::agent::handlers) provider: &'a dyn LLMProvider,
    pub(in crate::zed::agent::handlers) request: LLMRequest,
    pub(in crate::zed::agent::handlers) runtime: &'a ProviderRequestRuntime,
    pub(in crate::zed::agent::handlers) cancellation: &'a SessionCancellation,
    pub(in crate::zed::agent::handlers) failure_sink: Option<&'a dyn AttemptFailureSink>,
}

impl<'a> RetryRequest<'a> {
    pub(in crate::zed::agent::handlers) fn new(
        provider: &'a dyn LLMProvider,
        request: LLMRequest,
        runtime: &'a ProviderRequestRuntime,
        cancellation: &'a SessionCancellation,
    ) -> Self {
        Self {
            provider,
            request,
            runtime,
            cancellation,
            failure_sink: None,
        }
    }

    pub(in crate::zed::agent::handlers) fn with_failure_sink(
        mut self,
        failure_sink: &'a dyn AttemptFailureSink,
    ) -> Self {
        self.failure_sink = Some(failure_sink);
        self
    }
}

#[cfg(test)]
pub(in crate::zed::agent::handlers) async fn generate_with_retry(
    request: RetryRequest<'_>,
) -> Result<LLMResponse, ProviderCallError> {
    generate_with_retry_with_observer(request, &SystemTime::now).await
}

#[cfg(test)]
pub(in crate::zed::agent::handlers) async fn generate_with_retry_with_observer(
    request: RetryRequest<'_>,
    retry_observed_at: &RetryObservationClock<'_>,
) -> Result<LLMResponse, ProviderCallError> {
    generate_with_retry_with_observer_and_metric_sink(request, retry_observed_at, &ProviderMetricSink::production())
        .await
}

enum GenerateOutcome {
    /// Boxed because a full response dwarfs the other two variants.
    Completed(Box<LLMResponse>),
    Failed(LLMError),
    Cancelled,
}

/// Runs one buffered provider request under the total-generation deadline.
async fn generate_once(retry_request: &RetryRequest<'_>, attempt_index: u32) -> GenerateOutcome {
    let RetryRequest { provider, request, runtime, cancellation, .. } = retry_request;
    let deadline_policy = runtime.deadline_policy();
    let total_deadline = deadline_after(deadline_policy.total_generation);
    let span = tracing::info_span!(
        "acp_provider_generate",
        provider_class = runtime.provider_class().as_str(),
        attempt = attempt_index,
        outcome = tracing::field::Empty,
        status = tracing::field::Empty,
        elapsed_ms = tracing::field::Empty
    );
    let started_at = Instant::now();
    let outcome = tokio::select! {
        () = cancellation.cancelled() => GenerateOutcome::Cancelled,
        () = sleep_until_optional(total_deadline) => GenerateOutcome::Failed(provider_timeout_error(
            runtime.provider_name(),
            StreamTimeoutPhase::TotalGeneration,
            deadline_policy.total_generation,
        )),
        result = provider.generate(request.clone()).instrument(span.clone()) => match result {
            Ok(response) => GenerateOutcome::Completed(Box::new(response)),
            Err(error) => GenerateOutcome::Failed(error),
        },
    };
    let _ = span.record("elapsed_ms", duration_millis(started_at.elapsed()));
    match &outcome {
        GenerateOutcome::Completed(_) => {
            let _ = span.record("outcome", "completed");
        }
        GenerateOutcome::Failed(error) => {
            let _ = span.record("outcome", "failed");
            if let Some(status) = SafeProviderProjection::from_llm_error(error).status() {
                let _ = span.record("status", status);
            }
        }
        GenerateOutcome::Cancelled => {
            let _ = span.record("outcome", "cancelled");
        }
    }
    outcome
}

fn observe_buffered_response(
    telemetry: &mut GenerationTelemetry,
    runtime: &ProviderRequestRuntime,
    response: &LLMResponse,
    attempt_index: u32,
) {
    if let Some(content) = response.content.as_deref() {
        telemetry.observe_output(runtime, content, attempt_index);
    }
    if let Some(reasoning) = response.reasoning.as_deref() {
        telemetry.observe_output(runtime, reasoning, attempt_index);
    }
}

fn log_retry_scheduled(runtime: &ProviderRequestRuntime, policy: &RetryPolicy, attempt_index: u32, delay: Duration) {
    info!(
        provider_class = runtime.provider_class().as_str(),
        next_attempt = attempt_index + 2,
        retry_count = attempt_index + 1,
        max_retries = policy.max_attempts.saturating_sub(1),
        ?delay,
        "Retrying transient ACP provider request"
    );
}

/// One failed attempt, with the context it needs to record and decide itself.
///
/// Grouping the retry policy, backoff, observation instant and sinks keeps the
/// retry loop's failure arm to a single decision instead of threading seven
/// values through it.
struct FailedAttempt<'a> {
    provider_name: &'a str,
    error: LLMError,
    runtime: &'a ProviderRequestRuntime,
    failure_sink: Option<&'a dyn AttemptFailureSink>,
    metric_sink: &'a ProviderMetricSink,
    policy: &'a RetryPolicy,
    backoff: &'a mut RetryBackoff,
    attempt_index: u32,
    observed_at: SystemTime,
}

impl FailedAttempt<'_> {
    /// Record the failure and return the delay before the next attempt.
    ///
    /// A failure the policy will not retry returns the terminal error instead,
    /// so the caller's control flow stays one decision. The permit is released
    /// before the announcement, and the delay is computed once from the
    /// decision's own delay or the policy's backoff for this attempt.
    async fn record_and_decide(
        self,
        telemetry: &mut GenerationTelemetry,
        permit: crate::zed::provider_runtime::ProviderPermit,
    ) -> Result<Duration, ProviderCallError> {
        let Self {
            provider_name,
            error,
            runtime,
            failure_sink,
            metric_sink,
            policy,
            backoff,
            attempt_index,
            observed_at,
        } = self;
        let decision = policy.decision_for_llm_error_with_backoff_at(
            &error,
            LlmRetryAttempt::new(attempt_index, observed_at),
            backoff,
        );
        let retry_delay = decision.retryable.then(|| {
            decision
                .delay
                .unwrap_or_else(|| policy.delay_for_attempt(AttemptIndex::new(attempt_index)))
        });
        telemetry
            .failed(GenerationFailure {
                runtime,
                retry_count: attempt_index,
                retry_disposition: retry_disposition(policy, attempt_index, &decision),
                retry_delay,
                error: &error,
            })
            .await;
        drop(permit);
        if let Some(sink) = failure_sink {
            sink.announce(AttemptFailure {
                provider: provider_name,
                error: &error,
                retry_delay,
                observed_at,
                metric_sink,
                provider_class: runtime.provider_class(),
            })
            .await;
        }
        let Some(delay) = retry_delay else {
            return Err(ProviderCallError::Failed(SafeProviderProjection::from_llm_error(&error)));
        };
        Ok(delay)
    }
}

pub(in crate::zed::agent::handlers) async fn generate_with_retry_with_observer_and_metric_sink(
    retry_request: RetryRequest<'_>,
    retry_observed_at: &RetryObservationClock<'_>,
    metric_sink: &ProviderMetricSink,
) -> Result<LLMResponse, ProviderCallError> {
    let runtime = retry_request.runtime;
    let cancellation = retry_request.cancellation;
    let failure_sink = retry_request.failure_sink;
    let policy = runtime.retry_policy();
    let mut attempt_index = 0;
    let mut backoff = RetryBackoff::new();

    loop {
        let permit = runtime.acquire(cancellation).await?;
        let mut telemetry = GenerationTelemetry::start(runtime, metric_sink.clone(), ProviderMode::Buffered);
        telemetry.record_attempt(runtime).await;
        match generate_once(&retry_request, attempt_index).await {
            GenerateOutcome::Cancelled => return Err(ProviderCallError::Cancelled),
            GenerateOutcome::Completed(response) => {
                observe_buffered_response(&mut telemetry, runtime, &response, attempt_index);
                telemetry.complete(runtime, &response, attempt_index, true).await;
                drop(permit);
                return Ok(*response);
            }
            GenerateOutcome::Failed(error) => {
                let delay = FailedAttempt {
                    provider_name: retry_request.provider.name(),
                    error,
                    runtime,
                    failure_sink,
                    metric_sink,
                    policy: &policy,
                    backoff: &mut backoff,
                    attempt_index,
                    observed_at: retry_observed_at(),
                }
                .record_and_decide(&mut telemetry, permit)
                .await?;
                log_retry_scheduled(runtime, &policy, attempt_index, delay);
                cancellable_backoff(delay, cancellation, runtime.provider_class()).await?;
                attempt_index = attempt_index.saturating_add(1);
            }
        }
    }
}
