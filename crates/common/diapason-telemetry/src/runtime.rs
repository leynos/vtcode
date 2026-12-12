//! A caller-owned interaction scope. Nothing is installed globally.
use crate::outcome::Outcome;
use crate::{EventQueue, logs::encode_logs, metrics::Metrics, traces::Interaction, transport::Transport};
use anyhow::Result;
use chrono::Utc;
use diapason_exec_events::{
    ThreadEvent,
    projection::{EvidenceProvenance, ProjectionContext},
};
use std::cell::{Cell, RefCell};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{MissedTickBehavior, interval_at, timeout},
};
use uuid::Uuid;

tokio::task_local! {
    static CURRENT: Observer;
}

#[derive(Default)]
struct Observer {
    outcome: Cell<Outcome>,
    trace: RefCell<Option<Interaction>>,
    started: Cell<Option<Instant>>,
    queue: Option<Arc<EventQueue>>,
    metrics: Option<Arc<Metrics>>,
}

impl Observer {
    fn finish(&self, outcome: Outcome) -> Option<Interaction> {
        let started = self.started.take()?;
        if let Some(metrics) = &self.metrics {
            metrics.finish_interaction(outcome, started.elapsed());
        }
        let mut trace = self.trace.take();
        if let Some(span) = trace.as_mut() {
            span.end(outcome);
        }
        trace
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // Close local observations only. An aborted command cannot flush.
        drop(self.finish(Outcome::Abandoned));
    }
}

/// Observe once at the event owner, before forwarding to subscribers. Outside
/// an explicitly scoped interaction this is a no-op, including on other tasks.
pub fn observe(event: &ThreadEvent) {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let _scoped = CURRENT.try_with(|owner| {
        if let ThreadEvent::ThreadCompleted(terminal) = event {
            owner.outcome.set(owner.outcome.get().terminal(terminal.subtype));
        }
        if let Some(trace) = owner.trace.borrow_mut().as_mut() {
            trace.observe(event);
        }
        if let Some(queue) = &owner.queue {
            let now = Utc::now();
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let context = ProjectionContext::new(Uuid::new_v4(), sequence, now, now, EvidenceProvenance::Runtime);
            queue.observe(event, context);
        }
        if let Some(metrics) = &owner.metrics {
            metrics.observe(event);
        }
    });
}

/// Validated configuration supplied by the binary. Each transport has a
/// single destination and a separate worker. No ambient SDK providers.
pub struct TelemetryRuntime {
    /// Trusted service identity.
    pub service_name: String,
    /// Optional interaction sampler and trace transport.
    pub traces: Option<TraceOptions>,
    /// Optional bounded event queue and log transport.
    pub logs: Option<LogOptions>,
    /// Optional reader and metrics transport.
    pub metrics: Option<MetricOptions>,
    /// Shared shutdown deadline, capped at two seconds.
    pub shutdown: Duration,
}

/// Interaction sampling options.
pub struct TraceOptions {
    /// Probability between zero and one.
    pub ratio: f64,
    /// Dedicated OTLP client.
    pub client: Transport,
}

/// Log admission and export settings.
pub struct LogOptions {
    /// Bounded queue, exclusively owned by this interaction.
    pub queue: EventQueue,
    /// Dedicated OTLP client.
    pub client: Transport,
}

/// Aggregation and export settings.
pub struct MetricOptions {
    /// Collect delta values instead of cumulative totals.
    pub delta: bool,
    /// Periodic collection interval.
    pub interval: Duration,
    /// Dedicated OTLP client.
    pub client: Transport,
}

enum Source {
    Logs(Arc<EventQueue>, Option<opentelemetry::trace::SpanContext>),
    Metrics(Arc<Metrics>),
}

impl Source {
    fn collect(&self, service: &str) -> Result<Vec<Vec<u8>>> {
        match self {
            Self::Logs(queue, context) => encode_logs(service, queue.batch()?, context.as_ref()),
            Self::Metrics(metrics) => Ok(vec![metrics.collect()?]),
        }
    }

    fn has_pending(&self) -> bool {
        matches!(self,Self::Logs(queue, _) if !queue.pending.lock().entries.is_empty())
    }
}

async fn export(
    source: Source,
    service: String,
    client: Transport,
    period: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> bool {
    let mut healthy = true;
    let mut timer = interval_at(tokio::time::Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let stopping = tokio::select! {
            biased;
            _ = shutdown.changed() => true,
            _ = timer.tick() => false,
        };
        loop {
            let Ok(payloads) = source.collect(&service) else {
                return false;
            };
            for bytes in payloads {
                if !bytes.is_empty() {
                    healthy &= matches!(client.send(bytes).await, Ok(0));
                }
            }
            if !stopping || !source.has_pending() {
                break;
            }
        }
        if stopping {
            return healthy;
        }
    }
}

impl TelemetryRuntime {
    /// Instrument one operation. Finish the operation, including its durable
    /// writes, before requesting the last collection. Export failures cannot
    /// replace its result. Dropping this future aborts all owned worker tasks.
    pub async fn run<T>(self, operation: impl Future<Output = Result<T>>) -> Result<T> {
        let service_name = crate::traces::sanitize_service_name(&self.service_name);
        let trace = self
            .traces
            .map(|opts| (Interaction::start(&service_name, opts.ratio), opts.client));
        let mut workers = JoinSet::new();
        let (stop, rx) = watch::channel(false);
        let mut observer = Observer::default();
        if let Some(logs) = self.logs {
            let queue = Arc::new(logs.queue);
            let _worker = workers.spawn(export(
                Source::Logs(queue.clone(), trace.as_ref().and_then(|(span, _)| span.sampled_context())),
                service_name.clone(),
                logs.client,
                Duration::from_secs(1),
                rx.clone(),
            ));
            observer.queue = Some(queue);
        }
        if let Some(settings) = self.metrics {
            let metrics = Arc::new(Metrics::new(&service_name, settings.delta));
            let period = settings.interval.clamp(Duration::from_millis(1), Duration::from_secs(86400));
            let _worker = workers.spawn(export(
                Source::Metrics(metrics.clone()),
                service_name.clone(),
                settings.client,
                period,
                rx,
            ));
            observer.metrics = Some(metrics);
        }
        let client = trace.map(|(span, client)| {
            observer.trace = RefCell::new(Some(span));
            client
        });
        let queue = observer.queue.clone();
        observer.started.set(Some(Instant::now()));
        let (result, finished) = CURRENT
            .scope(observer, async {
                let result = operation.await;
                let finished = CURRENT.with(|owner| {
                    let outcome = if result.is_err() {
                        Outcome::Failure
                    } else {
                        owner.outcome.get()
                    };
                    owner.finish(outcome)
                });
                (result, finished)
            })
            .await;
        let _stop = stop.send(true);
        if let (Some(span), Some(client)) = (finished, client) {
            let _worker = workers.spawn(async move {
                match span.encode() {
                    Ok(Some(bytes)) => matches!(client.send(bytes).await, Ok(0)),
                    Ok(None) => true,
                    Err(_) => false,
                }
            });
        }
        let healthy = timeout(self.shutdown.min(Duration::from_secs(2)), async {
            let mut ok = true;
            while let Some(outcome) = workers.join_next().await {
                ok &= matches!(outcome, Ok(true));
            }
            ok
        })
        .await;
        if healthy.is_err() {
            workers.shutdown().await;
        }
        let dropped = queue.map_or(0, |queue| queue.dropped());
        if !matches!(healthy, Ok(true)) || dropped > 0 {
            tracing::warn!(dropped, "telemetry export incomplete");
        }
        result
    }
}

pub(crate) fn with_inference_owner<T>(
    create: impl FnOnce(Option<Arc<Metrics>>, Option<&mut Interaction>) -> Option<T>,
) -> Option<T> {
    CURRENT
        .try_with(|owner| create(owner.metrics.clone(), owner.trace.borrow_mut().as_mut()))
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[tokio::test]
    async fn aborted_scope_records_abandonment_locally() -> Result<()> {
        let metrics = Arc::new(Metrics::new("aborted", false));
        let owner = Observer {
            started: Cell::new(Some(Instant::now())),
            metrics: Some(metrics.clone()),
            outcome: Cell::default(),
            trace: RefCell::default(),
            queue: None,
        };
        let (ready, wait) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(CURRENT.scope(owner, async move {
            ready.send(()).expect("receiver alive");
            std::future::pending::<()>().await;
        }));
        wait.await?;
        task.abort();
        assert!(task.await.expect_err("task must abort").is_cancelled());
        let bytes = metrics.collect()?;
        let request = <opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest as prost::Message>::decode(bytes.as_slice())?;
        assert_eq!(crate::runtime_tests::interaction_outcome(&request), "abandoned");
        Ok(())
    }
}
