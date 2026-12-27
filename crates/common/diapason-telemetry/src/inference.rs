//! One logical provider operation. No request, response or error text is retained.
use crate::{metrics::Metrics, outcome::Outcome, traces::InferenceSpan};
use monotony::{MonotonicClock, MonotonicClockExt, StdMonotonicClock};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Terminal state reported by the logical inference owner.
#[derive(Clone, Copy)]
pub enum InferenceResult {
    /// The provider sent a successful terminal response.
    Complete,
    /// A user explicitly cancelled the request.
    Cancelled,
    /// The adapter or the provider reported a failure.
    Failed,
}

#[derive(Clone, Copy)]
pub(crate) struct Identity {
    pub(crate) provider: &'static str,
    pub(crate) model: Option<&'static str>,
}

impl Identity {
    fn classify(provider: &str, model: &str) -> Self {
        // Only exact public identifiers. Never infer a model from a prefix.
        let provider = match provider {
            "openai" => "openai",
            "anthropic" => "anthropic",
            "ollama" => "ollama",
            _ => "other",
        };
        let model = match (provider, model) {
            ("openai", "gpt-4") => Some("gpt-4"),
            ("openai", "gpt-4o") => Some("gpt-4o"),
            ("openai", "gpt-4o-mini") => Some("gpt-4o-mini"),
            _ => None,
        };
        Self { provider, model }
    }

    pub(crate) fn attributes(self) -> [opentelemetry::KeyValue; 3] {
        use opentelemetry::KeyValue;
        [
            KeyValue::new("gen_ai.operation.name", "chat"),
            if self.provider == "other" {
                KeyValue::new("diapason.provider.group", "other")
            } else {
                KeyValue::new("gen_ai.provider.name", self.provider)
            },
            match self.model {
                Some(model) => KeyValue::new("gen_ai.request.model", model),
                None => KeyValue::new("diapason.model.group", "other"),
            },
        ]
    }
}

struct Measurement<C> {
    clock: Arc<C>,
    usage: crate::attempts::SharedUsage,
    identity: Identity,
    metrics: Option<Arc<Metrics>>,
    span: Option<InferenceSpan>,
    start: Instant,
    first: Option<Duration>,
}

/// A scope-bound timer. Dropping an unfinished timer records abandonment.
#[must_use]
pub struct Inference<C: MonotonicClock = StdMonotonicClock> {
    active: Option<Measurement<C>>,
}

impl Inference {
    /// Start before dispatch, including authentication and internal retries.
    pub fn start(provider: &str, model: &str) -> Self {
        Self::with_clock(provider, model, StdMonotonicClock)
    }
}

impl<C: MonotonicClock> Inference<C> {
    pub(crate) fn with_clock(provider: &str, model: &str, clock: C) -> Self {
        let active = crate::runtime::with_inference_owner(|metrics, trace| {
            let identity = Identity::classify(provider, model);
            let span = trace.and_then(|trace| trace.inference(identity));
            (metrics.is_some() || span.is_some()).then(|| Measurement {
                start: clock.now(),
                clock: Arc::new(clock),
                usage: Default::default(),
                identity,
                metrics,
                span,
                first: None,
            })
        });
        Self { active }
    }

    /// Capture a new per-dispatch context before polling the adapter.
    pub fn attempts(&self) -> crate::AttemptScope
    where
        C: 'static,
    {
        crate::AttemptScope::new(
            self.active.as_ref().and_then(|a| a.span.as_ref()),
            self.active.as_ref().and_then(|a| a.metrics.clone()),
            self.active.as_ref().map(|a| Arc::clone(&a.usage)),
            self.active.as_ref().map(|a| a.clock.clone() as Arc<dyn MonotonicClock>),
        )
    }

    /// Call only after decoding non-empty output. Repeated chunks do no work.
    pub fn output(&mut self) {
        if let Some(active) = &mut self.active
            && active.first.is_none()
        {
            active.first = Some(active.clock.elapsed_since(active.start));
        }
    }

    /// End once, after stream completion and final usage reconciliation.
    pub fn finish(self, result: InferenceResult) {
        self.finish_with_cost(result, crate::CostEvidence::default());
    }

    /// End with reconciled monetary evidence for this whole operation.
    pub fn finish_with_cost(mut self, result: InferenceResult, cost: crate::CostEvidence) {
        self.end(
            match result {
                InferenceResult::Complete => Outcome::Success,
                InferenceResult::Cancelled => Outcome::Cancelled,
                InferenceResult::Failed => Outcome::Failure,
            },
            cost,
        );
    }

    fn end(&mut self, outcome: Outcome, cost: crate::CostEvidence) {
        if let Some(active) = self.active.take() {
            let selected = cost.select();
            let elapsed = active.clock.elapsed_since(active.start);
            let summary = std::mem::take(&mut active.usage.lock().ledger).finish();
            if let Some(metrics) = active.metrics {
                metrics.tokens.record(active.identity, &summary);
                metrics.tokens.record_cost(active.identity, selected);
                metrics.finish_inference(active.identity, outcome, elapsed, active.first);
            }
            if let Some(mut span) = active.span {
                span.usage(summary.status());
                span.cost(selected);
                span.finish(outcome, elapsed, active.first);
            }
        }
    }
}

impl<C: MonotonicClock> Drop for Inference<C> {
    fn drop(&mut self) {
        self.end(Outcome::Abandoned, crate::CostEvidence::default());
    }
}
