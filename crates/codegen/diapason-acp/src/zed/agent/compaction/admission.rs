//! Observes ACP admission decisions and publishes only admitted history.
//!
//! The core engine has already returned successfully at this boundary. These
//! metrics describe ACP acceptance/refusal, never generic engine failure. Metric
//! names and both label values form a closed vocabulary; no request identifiers,
//! provider/model names, diagnostics, prompts or token budgets enter the sink.

use super::admit_compacted_history;
use anyhow::Result;
use diapason_core::compaction::MonotonicClock;
use diapason_core::core::threads::ThreadRuntimeHandle;
use diapason_core::llm::provider::Message;
use hashbrown::HashMap;
use std::time::Duration;
use tracing::warn;

const ATTEMPT_TOTAL: &str = "diapason.acp.compaction_admission_attempt_total";
const RESULT_TOTAL: &str = "diapason.acp.compaction_admission_result_total";
const DURATION_MS: &str = "diapason.acp.compaction_admission_duration_ms";

pub(super) struct AdmissionCandidate {
    pub(super) thread: ThreadRuntimeHandle,
    pub(super) source_history: Vec<Message>,
    pub(super) history: Vec<Message>,
    pub(super) prompt_tokens: usize,
    pub(super) original_history_tokens: usize,
    pub(super) configured_threshold: Option<usize>,
    pub(super) admission_budget: Option<usize>,
    pub(super) changed: bool,
}

/// The live thread changed while a candidate was being prepared.
#[derive(Debug, thiserror::Error)]
#[error("ACP compaction source history changed before publication")]
pub(super) struct StaleCompactionSnapshot;

impl AdmissionCandidate {
    /// Validate the candidate against the provider admission budget, returning
    /// the prompt size to publish or a refusal error.
    fn admit(&self) -> Result<usize> {
        if self.changed {
            return admit_compacted_history(
                &self.history,
                self.prompt_tokens,
                self.original_history_tokens,
                self.admission_budget,
            );
        }
        warn!(
            prompt_tokens = self.prompt_tokens,
            configured_threshold = ?self.configured_threshold,
            admission_budget = ?self.admission_budget,
            "ACP context pressure crossed its admission budget but compaction made no change"
        );
        if self.admission_budget.is_some_and(|budget| self.prompt_tokens >= budget) {
            anyhow::bail!(
                "ACP prompt uses an estimated {} tokens, exceeds its safe provider admission budget, and automatic compaction made no change",
                self.prompt_tokens,
            );
        }
        Ok(self.prompt_tokens)
    }
}

/// The same boundary serves runtime and recorder-owned tests. Admission remains
/// pure; source comparison and publication share one thread lock, then the
/// decision is observed. The caller checkpoints only after acceptance.
/// `clock` supplies the monotonic instants used for the duration metric.
pub(super) async fn admit_and_publish(
    candidate: AdmissionCandidate,
    sink: &AdmissionMetricSink,
    clock: &dyn MonotonicClock,
) -> Result<usize> {
    let started_at = clock.now();
    let changed = candidate.changed;
    let result = candidate.admit().and_then(|prompt_tokens| {
        if !changed {
            return Ok(prompt_tokens);
        }
        let AdmissionCandidate { thread, source_history, history, .. } = candidate;
        thread.mutate_messages(|live| {
            if live.as_slice() != source_history.as_slice() {
                return Err(StaleCompactionSnapshot.into());
            }
            *live = history;
            Ok(prompt_tokens)
        })
    });
    let outcome = AdmissionOutcome::from_result(changed, &result);
    sink.record(outcome, clock.now().saturating_duration_since(started_at)).await;
    result
}

#[derive(Clone, Copy)]
enum AdmissionOutcome {
    Accepted,
    NoChange,
    CandidateOverBudget,
    UnchangedOverBudget,
    StaleSnapshot,
}

impl AdmissionOutcome {
    /// Classify the boundary decision from whether history changed and whether
    /// admission accepted it.
    fn from_result(changed: bool, result: &Result<usize>) -> Self {
        if result.as_ref().is_err_and(|error| error.is::<StaleCompactionSnapshot>()) {
            return Self::StaleSnapshot;
        }
        match (changed, result.is_ok()) {
            (true, true) => Self::Accepted,
            (false, true) => Self::NoChange,
            (true, false) => Self::CandidateOverBudget,
            (false, false) => Self::UnchangedOverBudget,
        }
    }

    /// Stable `outcome` label for the closed metric vocabulary.
    const fn outcome(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::NoChange => "no_change",
            Self::CandidateOverBudget | Self::UnchangedOverBudget | Self::StaleSnapshot => "refused",
        }
    }

    /// Stable `reason` label for the closed metric vocabulary.
    const fn reason(self) -> &'static str {
        match self {
            Self::Accepted => "within_budget",
            Self::NoChange => "unchanged_within_budget",
            Self::CandidateOverBudget => "candidate_over_budget",
            Self::UnchangedOverBudget => "unchanged_over_budget",
            Self::StaleSnapshot => "stale_snapshot",
        }
    }

    /// Build the finite label set attached to result and duration metrics.
    fn tags(self) -> HashMap<String, String> {
        HashMap::from([
            ("outcome".to_owned(), self.outcome().to_owned()),
            ("reason".to_owned(), self.reason().to_owned()),
        ])
    }
}

/// Production uses the existing opt-in perf pipeline; tests own their recorder
/// and await each event without installing global state or a capture hook.
pub(super) enum AdmissionMetricSink {
    Process,
    #[cfg(test)]
    Test(std::sync::Arc<diapason_core::telemetry::perf::TestPerfRecorder>),
}

impl AdmissionMetricSink {
    /// Emit the attempt, result, and duration metrics for one boundary decision.
    async fn record(&self, outcome: AdmissionOutcome, elapsed: Duration) {
        self.record_value(ATTEMPT_TOTAL, 1.0, HashMap::new()).await;
        self.record_value(RESULT_TOTAL, 1.0, outcome.tags()).await;
        self.record_value(DURATION_MS, elapsed.as_secs_f64() * 1_000.0, outcome.tags())
            .await;
    }

    /// Route one metric to the process pipeline or the test recorder.
    async fn record_value(&self, name: &'static str, value: f64, tags: HashMap<String, String>) {
        match self {
            Self::Process => diapason_core::telemetry::perf::record_value(name, value, tags),
            #[cfg(test)]
            Self::Test(recorder) => recorder
                .record_value(name, value, tags)
                .await
                .expect("record ACP admission metric"),
        }
    }
}

#[cfg(test)]
mod tests;
