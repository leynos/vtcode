//! Physical provider request accounting, scoped to the future polling the adapter.
use crate::{
    metrics::Metrics,
    outcome::Outcome,
    traces::{AttemptSpan, InferenceSpan},
};
use opentelemetry::trace::SpanContext;
use std::{cell::Cell, sync::Arc, time::Instant};

tokio::task_local! {
    static DISPATCH: AttemptScope;
    static AGENT_ATTEMPT: Option<uuid::Uuid>;
}

/// Context captured separately for each inference, including concurrent calls.
pub struct AttemptScope {
    parent: Option<SpanContext>,
    metrics: Option<Arc<Metrics>>,
    index: Cell<u32>,
}

impl AttemptScope {
    pub(crate) fn new(parent: Option<&InferenceSpan>, metrics: Option<Arc<Metrics>>) -> Self {
        Self {
            parent: parent.map(InferenceSpan::context),
            metrics,
            index: Cell::new(0),
        }
    }

    /// Isolate retries to this inference even when multiple futures share a task.
    pub fn run<F: Future>(self, dispatch: F) -> impl Future<Output = F::Output> {
        DISPATCH.scope(self, dispatch)
    }

    fn start(&self) -> Option<Attempt> {
        let index = self.index.get().saturating_add(1);
        self.index.set(index);
        let span = self
            .parent
            .as_ref()
            .and_then(|parent| crate::runtime::with_inference_owner(|_, trace| trace?.attempt(parent, index)));
        if let Some(metrics) = &self.metrics
            && index > 1
        {
            metrics.provider_retry();
        }
        (span.is_some() || self.metrics.is_some()).then(|| Attempt {
            span,
            metrics: self.metrics.clone(),
            start: Instant::now(),
            outcome: Outcome::Abandoned,
            class: None,
        })
    }
}

struct Attempt {
    span: Option<AttemptSpan>,
    metrics: Option<Arc<Metrics>>,
    start: Instant,
    outcome: Outcome,
    class: Option<&'static str>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        if let Some(metrics) = &self.metrics {
            metrics.finish_attempt(self.outcome, elapsed);
        }
        if let Some(span) = self.span.take() {
            span.finish(self.outcome, elapsed, self.class);
        }
    }
}

/// Poll a provider HTTP send through headers. Neither headers nor body are
/// inspected. A cancelled future closes its attempt as abandoned.
pub async fn observe_provider_http(
    send: impl Future<Output = reqwest::Result<reqwest::Response>>,
) -> reqwest::Result<reqwest::Response> {
    let mut attempt = DISPATCH.try_with(AttemptScope::start).ok().flatten();
    let result = send.await;
    if let Some(attempt) = attempt.as_mut() {
        attempt.class = match &result {
            Ok(response) => match response.status().as_u16() {
                200..=299 => None,
                401 | 403 => Some("authentication"),
                408 | 504 => Some("timeout"),
                429 => Some("rate_limit"),
                _ => Some("provider"),
            },
            Err(error) if error.is_timeout() => Some("timeout"),
            Err(_) => Some("transport"),
        };
        attempt.outcome = if attempt.class.is_some() {
            Outcome::Failure
        } else {
            Outcome::Success
        };
    }
    result
}

/// Assign local identity to one execution of the agent task. This is separate
/// from an external orchestrator's task or invocation identifier.
pub fn agent_attempt<F: Future>(operation: F) -> impl Future<Output = F::Output> {
    let sampled = crate::runtime::with_inference_owner(|_, trace| trace?.sampled_context());
    AGENT_ATTEMPT.scope(sampled.map(|_| uuid::Uuid::new_v4()), operation)
}

pub(crate) fn agent_id() -> Option<uuid::Uuid> {
    AGENT_ATTEMPT.try_with(|id| *id).ok().flatten()
}

/// Count an outer retry when the runner schedules its backoff.
pub fn agent_retry() {
    let _observed = crate::runtime::with_inference_owner(|metrics, _| {
        metrics?.agent_retry();
        Some(())
    });
}
