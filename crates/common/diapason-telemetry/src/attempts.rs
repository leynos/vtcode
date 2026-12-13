//! Physical provider request accounting, scoped to the future polling the adapter.
use crate::{
    metrics::Metrics,
    outcome::Outcome,
    traces::{AttemptSpan, InferenceSpan},
};
use monotony::{MonotonicClock, MonotonicClockExt};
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
    usage: Option<SharedUsage>,
    clock: Option<Arc<dyn MonotonicClock>>,
}

impl AttemptScope {
    pub(crate) fn new(
        parent: Option<&InferenceSpan>,
        metrics: Option<Arc<Metrics>>,
        usage: Option<SharedUsage>,
        clock: Option<Arc<dyn MonotonicClock>>,
    ) -> Self {
        Self {
            parent: parent.map(InferenceSpan::context),
            metrics,
            index: Cell::new(0),
            usage,
            clock,
        }
    }

    /// Isolate retries to this inference even when multiple futures share a task.
    pub fn run<F: Future>(self, dispatch: F) -> impl Future<Output = F::Output> {
        DISPATCH.scope(self, dispatch)
    }

    fn start(&self) -> Option<Attempt> {
        let clock = self.clock.as_ref()?;
        let index = self.index.get().saturating_add(1);
        self.index.set(index);
        if let Some(usage) = &self.usage {
            let mut state = usage.lock();
            state.index = index;
            state.ledger.start();
        }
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
            start: clock.now(),
            clock: Arc::clone(clock),
            outcome: Outcome::Abandoned,
            class: None,
        })
    }
}

struct Attempt {
    span: Option<AttemptSpan>,
    metrics: Option<Arc<Metrics>>,
    clock: Arc<dyn MonotonicClock>,
    start: Instant,
    outcome: Outcome,
    class: Option<&'static str>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let elapsed = self.clock.elapsed_since(self.start);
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

/// Observe one generation event on an established WebSocket. Never inspect
/// response content or error text. Dropping the future records abandonment.
pub async fn observe_provider_websocket<T, E>(exchange: impl Future<Output = Result<T, E>>) -> Result<T, E> {
    let mut attempt = DISPATCH.try_with(AttemptScope::start).ok().flatten();
    let result = exchange.await;
    if let Some(attempt) = attempt.as_mut() {
        if result.is_ok() {
            attempt.outcome = Outcome::Success;
        } else {
            attempt.outcome = Outcome::Failure;
            attempt.class = Some("provider");
        }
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

#[derive(Default)]
pub(crate) struct UsageState {
    index: u32,
    pub(crate) ledger: crate::usage::Ledger,
}
pub(crate) type SharedUsage = Arc<parking_lot::Mutex<UsageState>>;

/// An adapter may pass this handle to a decoder running on another task.
/// It can report only numeric usage for the originating physical request.
pub struct UsageRecorder {
    state: std::sync::Weak<parking_lot::Mutex<UsageState>>,
    index: u32,
}

/// Capture the attempt before spawning a decoder. No allocation outside a
/// telemetry scope. Requests that never send HTTP can still report usage.
pub fn usage_recorder() -> Option<UsageRecorder> {
    DISPATCH
        .try_with(|scope| {
            Some(UsageRecorder {
                state: Arc::downgrade(scope.usage.as_ref()?),
                index: scope.index.get(),
            })
        })
        .ok()
        .flatten()
}

impl UsageRecorder {
    /// Late frames cannot be charged to a subsequent attempt or operation.
    pub fn record(&self, frame: crate::UsageFrame) {
        if let Some(usage) = self.state.upgrade() {
            let mut state = usage.lock();
            if self.index == state.index {
                state.ledger.observe(frame);
            }
        }
    }
}
