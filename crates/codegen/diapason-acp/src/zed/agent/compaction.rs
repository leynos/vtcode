//! ACP automatic compaction and its provider admission boundary.
//!
//! A core engine result is only a candidate: ACP validates its complete resolved
//! prompt, including system/tool overhead and output reservation, before replacing
//! live history. Refusal leaves history and checkpoint bytes untouched. Accepted
//! history is published before checkpointing; aggregate admission metrics remain
//! separate from the engine's compaction result and per-session activity updates.

use super::super::types::SessionHandle;
use super::redaction::{identifier_correlation, session_correlation};
use super::{ZedAgent, warn_hook_message};
use crate::zed::agent::session_state::checkpoint_failure_label;
use crate::zed::provider_runtime::{ProviderAdmissionError, ProviderRequestRuntime};
use anyhow::{Context, Result};
use diapason_core::compaction::auto::{AutoCompactionInput, AutoCompactionOutcome, auto_compact_messages};
use diapason_core::compaction::memory_envelope::{MemoryEnvelopePlacement, local_compaction_config};
use diapason_core::compaction::{
    CompactionStrategy, ManualCompactionOptions, SYSTEM_CLOCK, manual_compaction_strategy,
};
use diapason_core::exec::events::{CompactionMode, CompactionTrigger};
use diapason_core::llm::provider::{LLMProvider, Message, ToolDefinition};
use std::future::Future;
use std::sync::Arc;
use tokio::time::{Instant, sleep_until};
use tracing::{Instrument, info, warn};

mod admission;
mod execution;
mod failure;

mod plan;

mod report;
use admission::{AdmissionCandidate, AdmissionMetricSink, StaleCompactionSnapshot, admit_and_publish};
use execution::verify_compaction_result;
use failure::CompactionFailure;
pub(super) use plan::{
    CompactionAttempt, CompactionCommit, CompactionDecision, CompactionRun, CompactionSessionSnapshot,
    estimated_prompt_tokens,
};
#[cfg(test)]
pub(super) use plan::{admission_prompt_budget, should_compact};
use report::{AdoptedCompaction, CompactionAttemptResult, CompactionReport};

const COMPACTION_SUMMARY_MAX_TOKENS: u32 = 4_096;

/// Supplies the identity and monotonic clock for one compaction activity.
///
/// This is a driven port. The command boundary asks for the activity identity
/// and the instants it needs, so the published activity and its duration stay a
/// function of explicit inputs. Production wiring installs the system edge; a
/// command test substitutes fixed values and asserts exact durations.
pub(super) trait CompactionActivitySource: Send + Sync {
    /// Return the identity for a newly started activity.
    fn activity_id(&self) -> uuid::Uuid;

    /// Return the current monotonic instant.
    fn now(&self) -> std::time::Instant;
}

/// System implementation of [`CompactionActivitySource`].
///
/// This source supplies activity identities and monotonic instants. The
/// generation deadline uses its own process instant in `execution`.
struct SystemCompactionActivitySource;

impl CompactionActivitySource for SystemCompactionActivitySource {
    fn activity_id(&self) -> uuid::Uuid {
        uuid::Uuid::new_v4()
    }

    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// Return the process-wide compaction activity source.
pub(super) fn compaction_activity_source() -> Arc<dyn CompactionActivitySource> {
    Arc::new(SystemCompactionActivitySource)
}

pub(super) struct CompactionRequest<'a> {
    pub(super) session: &'a SessionHandle,
    pub(super) provider: &'a dyn LLMProvider,
    pub(super) runtime: &'a ProviderRequestRuntime,
    pub(super) model: &'a str,
    pub(super) tools: Option<&'a Arc<Vec<ToolDefinition>>>,
}

/// Validate the candidate, including resolved prompt and tool overhead, before
/// the caller publishes live history or writes its checkpoint.
fn admit_compacted_history(
    history: &[Message],
    prompt_tokens: usize,
    original_history_tokens: usize,
    admission_budget: Option<usize>,
) -> Result<usize> {
    let compacted_prompt_tokens = prompt_tokens
        .saturating_sub(original_history_tokens)
        .saturating_add(history.iter().map(Message::estimate_tokens).sum::<usize>());
    if admission_budget.is_some_and(|budget| compacted_prompt_tokens >= budget) {
        anyhow::bail!(
            "ACP compaction reduced the prompt from an estimated {prompt_tokens} to {compacted_prompt_tokens} tokens, which still exceeds its safe provider admission budget"
        );
    }
    Ok(compacted_prompt_tokens)
}

impl ZedAgent {
    /// Compact the session before a prompt when a budget requires it.
    ///
    /// Publishes the whole activity lifecycle over ACP, including a terminal
    /// update that reports why a failed or cancelled attempt did not compact.
    /// Returns whether the history was actually reduced.
    pub(super) async fn maybe_compact_session(&self, request: CompactionRequest<'_>) -> Result<bool> {
        let CompactionRequest { session, provider, runtime, model, tools } = request;
        let Some(vt_config) = self.vt_config.as_deref() else {
            return Ok(false);
        };

        let resolved_messages = self.resolved_messages(session)?;
        let prompt_tokens = estimated_prompt_tokens(&resolved_messages, tools);
        let Some(decision) = CompactionDecision::for_prompt(Some(vt_config), provider, model, prompt_tokens) else {
            return Ok(false);
        };

        let snapshot = CompactionSessionSnapshot::load(session)?;
        let acp_session_id = crate::acp::SessionId::new(snapshot.session_id.clone());
        // Logs and spans correlate on a bounded key rather than the raw id.
        let session_key = session_correlation(&snapshot.session_id);
        self.compaction_recorder.record_started();
        // The port supplies the identity and clock so the activity projection
        // stays a pure function of explicit inputs.
        let activity = super::lody_activity::CompactionActivity::begin(
            &acp_session_id,
            prompt_tokens,
            self.compaction_activity_source.activity_id(),
            self.compaction_activity_source.now(),
        );
        self.publish_compaction_update(
            &acp_session_id,
            activity.started_update(),
            &session_key,
            "publish_started",
            "serialize_started",
        )
        .await;
        let span = tracing::info_span!(
            "acp_lody_compaction",
            operation = "context_compaction",
            session_correlation = %session_key,
            provider_correlation = %identifier_correlation(provider.name()),
            provider_bytes = provider.name().len(),
            model_correlation = %identifier_correlation(model),
            model_bytes = model.len(),
            prompt_tokens,
            outcome = tracing::field::Empty,
            error_category = tracing::field::Empty,
            elapsed_ms = tracing::field::Empty,
        );
        let attempt = self
            .run_compaction_attempt(
                CompactionRun {
                    session,
                    provider,
                    runtime,
                    model,
                    vt_config,
                    decision,
                    snapshot,
                },
                tools,
            )
            .instrument(span.clone())
            .await;
        let finished_at = self.compaction_activity_source.now();
        let failure_category = self.record_compaction_outcome(
            &span,
            &attempt,
            CompactionReport {
                provider: provider.name(),
                model,
                prompt_tokens,
                session_key: &session_key,
                elapsed_ms: activity.elapsed_millis(finished_at),
            },
        );
        self.publish_compaction_update(
            &acp_session_id,
            activity.finished_update(finished_at, attempt.compacted, attempt.used_tokens_after, failure_category),
            &session_key,
            "publish_finished",
            "serialize_finished",
        )
        .await;
        match attempt.failure {
            Some(error) => Err(error),
            None => Ok(attempt.compacted),
        }
    }

    /// Run one compaction attempt and report what it achieved.
    ///
    /// A failure is carried in the result rather than returned because an
    /// estimate can fail after admission has published the history. Refusal at
    /// admission remains uncommitted; a later failure reports the replacement.
    async fn run_compaction_attempt(
        &self,
        run: CompactionRun<'_>,
        tools: Option<&Arc<Vec<ToolDefinition>>>,
    ) -> CompactionAttemptResult {
        // Bind the copyable inputs before `run` is consumed by the attempt.
        let session = run.session;
        let provider = run.provider;
        let model = run.model;
        let decision = run.decision;
        let original_len = run.snapshot.history.len();
        let source_history = run.snapshot.history.clone();
        let attempt = match self.run_compaction(run).await {
            Ok(attempt) => attempt,
            Err(error) => return CompactionAttemptResult::failed(error),
        };
        if attempt.outcome.is_none() {
            return Self::admit_unchanged_attempt(attempt, decision).await;
        }
        let outcome = match verify_compaction_result(attempt.outcome, decision) {
            Ok(Some(outcome)) => outcome,
            Ok(None) => return CompactionAttemptResult::no_change(),
            Err(error) => return CompactionAttemptResult::failed(error),
        };
        let adopted = match self
            .commit_compacted_history(CompactionCommit {
                session,
                thread: attempt.thread,
                source_history,
                history: attempt.history,
                tools,
                decision,
            })
            .await
        {
            Ok(adopted) => adopted,
            // Admission refuses before publication. Only a later estimate
            // failure can leave a committed replacement without a token count.
            Err(CompactionCommitFailure::Refused(error)) => return CompactionAttemptResult::failed(error),
            Err(CompactionCommitFailure::CommittedWithoutEstimate(error)) => return committed_without_estimate(error),
        };
        info!(
            provider_correlation = %identifier_correlation(provider.name()),
            provider_bytes = provider.name().len(),
            model_correlation = %identifier_correlation(model),
            model_bytes = model.len(),
            prompt_tokens = decision.prompt_tokens,
            compacted_prompt_tokens = adopted.prompt_tokens,
            original_len,
            compacted_len = outcome.compacted_len,
            compaction_mode = outcome.mode.as_str(),
            configured_threshold = ?decision.configured_threshold,
            admission_budget = ?decision.admission_budget,
            "Applied automatic ACP conversation compaction"
        );
        if adopted.over_budget {
            return CompactionAttemptResult::compacted_over_budget(
                adopted.prompt_tokens,
                CompactionFailure::admission_budget(format!(
                    "ACP compaction reduced the prompt from an estimated {} to {} tokens, which still exceeds its safe provider admission budget",
                    decision.prompt_tokens, adopted.prompt_tokens
                ))
                .into_error(),
            );
        }
        CompactionAttemptResult::compacted(adopted.prompt_tokens)
    }

    async fn admit_unchanged_attempt(
        attempt: CompactionAttempt,
        decision: CompactionDecision,
    ) -> CompactionAttemptResult {
        let unchanged = admit_and_publish(
            AdmissionCandidate {
                thread: attempt.thread,
                source_history: Vec::new(),
                history: attempt.history,
                prompt_tokens: decision.prompt_tokens,
                original_history_tokens: 0,
                configured_threshold: decision.configured_threshold,
                admission_budget: decision.admission_budget,
                changed: false,
            },
            &AdmissionMetricSink::Process,
            &SYSTEM_CLOCK,
        )
        .await;
        match unchanged {
            Ok(_) => CompactionAttemptResult::no_change(),
            Err(error) => {
                CompactionAttemptResult::failed(CompactionFailure::admission_budget(error.to_string()).into_error())
            }
        }
    }

    /// Admit a candidate before publication, then checkpoint and estimate it.
    ///
    /// A stale source snapshot or budget refusal leaves history and checkpoint
    /// unchanged. A later estimate failure reports committed effects so the
    /// caller cannot replay them.
    async fn commit_compacted_history(
        &self,
        commit: CompactionCommit<'_>,
    ) -> std::result::Result<AdoptedCompaction, CompactionCommitFailure> {
        let CompactionCommit {
            session,
            thread,
            source_history,
            history,
            tools,
            decision,
        } = commit;
        let original_history_tokens = source_history.iter().map(Message::estimate_tokens).sum();
        let prompt_tokens = estimated_prompt_tokens(
            &self
                .resolved_messages(session)
                .map_err(|error| CompactionCommitFailure::Refused(CompactionFailure::provider(&error).into_error()))?,
            tools,
        );
        let admitted_tokens = admit_and_publish(
            AdmissionCandidate {
                thread,
                source_history,
                history,
                prompt_tokens,
                original_history_tokens,
                configured_threshold: decision.configured_threshold,
                admission_budget: decision.admission_budget,
                changed: true,
            },
            &AdmissionMetricSink::Process,
            &SYSTEM_CLOCK,
        )
        .await
        .map_err(|error| {
            // Keep the ACP failure vocabulary stable. The admission metric
            // distinguishes stale source history from a budget refusal.
            let failure = if error.is::<StaleCompactionSnapshot>() {
                CompactionFailure::provider(&error)
            } else {
                CompactionFailure::admission_budget(error.to_string())
            };
            CompactionCommitFailure::Refused(failure.into_error())
        })?;
        if let Err(error) = self.checkpoint_session(session).await {
            warn!(
                operation = "session_checkpoint",
                error_category = checkpoint_failure_label(&error),
                error_chain_depth = error.chain().count(),
                "Failed to persist compacted ACP session checkpoint"
            );
        }
        let prompt_tokens = estimated_prompt_tokens(
            &self
                .resolved_messages(session)
                .map_err(CompactionCommitFailure::CommittedWithoutEstimate)?,
            tools,
        );
        Ok(AdoptedCompaction {
            prompt_tokens,
            over_budget: decision.is_over_admission_budget(prompt_tokens)
                || decision.is_over_admission_budget(admitted_tokens),
        })
    }
}

/// Preserve whether a failed commit changed live history. Admission refuses
/// before publication; only a later estimate failure has committed effects.
enum CompactionCommitFailure {
    Refused(anyhow::Error),
    CommittedWithoutEstimate(anyhow::Error),
}

/// Report an attempt that replaced the history but could not estimate it.
///
/// [`ZedAgent::commit_compacted_history`] replaces the thread history before
/// its only fallible step, so an error from it still leaves a committed
/// compaction. The failure category is retained so the terminal activity names
/// the closed-set cause, and `compacted` stays true because the replacement is
/// installed in the session.
fn committed_without_estimate(error: anyhow::Error) -> CompactionAttemptResult {
    CompactionAttemptResult {
        compacted: true,
        used_tokens_after: None,
        failure: Some(error),
    }
}

/// Report which engine lifecycle hooks should assume for a strategy.
fn lifecycle_compaction_mode(strategy: CompactionStrategy) -> CompactionMode {
    match strategy {
        CompactionStrategy::Local => CompactionMode::Local,
        CompactionStrategy::NativeStandalone | CompactionStrategy::NativeInline => CompactionMode::Provider,
    }
}

#[cfg(test)]
#[path = "compaction/tests.rs"]
mod tests;
