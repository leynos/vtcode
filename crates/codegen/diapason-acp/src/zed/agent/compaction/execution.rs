//! Provider admission and execution of one compaction attempt.
//!
//! The attempt acquires the admission permit, runs pre-compaction hooks, and
//! awaits the compactor under the total-generation deadline. Lifecycle
//! publication stays in the parent module, which owns the terminal activity.

use super::*;

impl ZedAgent {
    /// Run one compaction attempt under the provider admission permit.
    ///
    /// Suppression is lifted before the attempt so tool-driven compaction is
    /// not blocked by an earlier suppression, and restored afterwards.
    pub(super) async fn run_compaction(&self, run: CompactionRun<'_>) -> Result<CompactionAttempt> {
        let original_len = run.snapshot.history.len();
        run_pre_compact_hooks(run.session, run.provider, run.model, original_len).await?;

        let permit = run
            .runtime
            .acquire(&run.session.cancellation)
            .await
            .map_err(|error| match error {
                ProviderAdmissionError::Cancelled => CompactionFailure::cancelled().into_error(),
                ProviderAdmissionError::Closed { .. } | ProviderAdmissionError::QueueTimeout { .. } => {
                    CompactionFailure::provider_admission().into_error()
                }
            })?;
        let total_deadline = run
            .runtime
            .deadline_policy()
            .total_generation
            .map(|timeout| Instant::now() + timeout);
        let session = run.session;
        let (outcome_result, snapshot) = execute_compaction_engine(self, run, total_deadline).await?;
        drop(permit);

        {
            let mut data = session
                .data
                .lock()
                .map_err(|error| anyhow::anyhow!("ACP session lock poisoned: {error}"))?;
            data.auto_compact_suppressed = snapshot.auto_compact_suppressed;
        }
        let outcome = outcome_result?;

        Ok(CompactionAttempt {
            outcome,
            thread: snapshot.thread,
            history: snapshot.history,
        })
    }
}

/// Run compaction with resolved workspace state and return updated suppression state.
async fn execute_compaction_engine(
    agent: &ZedAgent,
    run: CompactionRun<'_>,
    total_deadline: Option<Instant>,
) -> Result<(Result<Option<AutoCompactionOutcome>>, CompactionSessionSnapshot)> {
    let CompactionRun {
        session,
        provider,
        model,
        vt_config,
        decision,
        snapshot,
        ..
    } = run;
    let CompactionSessionSnapshot {
        thread,
        session_id,
        mut history,
        mut auto_compact_suppressed,
    } = snapshot;
    let workspace_runtime = session
        .workspace_runtime()
        .context("reading ACP session workspace runtime for compaction")?;
    let workspace_root = workspace_runtime
        .as_ref()
        .map_or(agent.config.workspace.as_path(), |runtime| runtime.workspace_root.as_path());
    let outcome_result = {
        let compaction = auto_compact_messages(
            AutoCompactionInput {
                provider,
                model,
                session_id: &session_id,
                workspace_root,
                vt_cfg: Some(vt_config),
                current_token_usage: decision.prompt_tokens,
                touched_files: &[],
                engine_cfg: local_compaction_config(Some(vt_config), false),
                manual_options: ManualCompactionOptions {
                    max_output_tokens: Some(COMPACTION_SUMMARY_MAX_TOKENS),
                    ..ManualCompactionOptions::default()
                },
                placement: MemoryEnvelopePlacement::BeforeLastUserOrSummary,
                prefire: None,
                auto_compact_suppressed: &mut auto_compact_suppressed,
                force_compaction: decision.force_compaction,
                steering_update: None,
            },
            &mut history,
            &diapason_core::telemetry::PROCESS_AUTO_COMPACTION_OBSERVER,
            &SYSTEM_CLOCK,
        );
        tokio::pin!(compaction);
        await_compaction(session, total_deadline, compaction).await
    };
    Ok((
        outcome_result,
        CompactionSessionSnapshot {
            thread,
            session_id,
            history,
            auto_compact_suppressed,
        },
    ))
}

/// Run the session's pre-compaction hooks for an automatic attempt.
///
/// Hook messages are warnings rather than failures; only the hook call itself
/// can fail the attempt, and it does so under the pre-compact-hook category.
async fn run_pre_compact_hooks(
    session: &SessionHandle,
    provider: &dyn LLMProvider,
    model: &str,
    original_len: usize,
) -> Result<()> {
    let Some(hooks) = session
        .lifecycle_hooks()
        .map_err(|error| CompactionFailure::pre_compact_hook(&error).into_error())?
    else {
        return Ok(());
    };

    let compaction_mode = lifecycle_compaction_mode(manual_compaction_strategy(provider, model));
    let outcome = hooks
        .run_pre_compact(CompactionTrigger::Auto, compaction_mode, original_len, 0, None)
        .await
        .map_err(|error| CompactionFailure::pre_compact_hook(&error).into_error())?;
    for message in outcome.messages {
        warn_hook_message("PreCompact", &message);
    }
    Ok(())
}

/// Await a compaction attempt, mapping cancellation and timeout to their
/// failure categories and any other error to the provider category.
async fn await_compaction<F>(
    session: &SessionHandle,
    total_deadline: Option<Instant>,
    compaction: std::pin::Pin<&mut F>,
) -> Result<Option<AutoCompactionOutcome>>
where
    F: Future<Output = Result<Option<AutoCompactionOutcome>>>,
{
    if let Some(deadline) = total_deadline {
        tokio::select! {
            () = session.cancellation.cancelled() => Err(CompactionFailure::cancelled().into_error()),
            () = sleep_until(deadline) => Err(CompactionFailure::timeout().into_error()),
            result = compaction => result.map_err(|error| CompactionFailure::provider(&error).into_error()),
        }
    } else {
        tokio::select! {
            () = session.cancellation.cancelled() => Err(CompactionFailure::cancelled().into_error()),
            result = compaction => result.map_err(|error| CompactionFailure::provider(&error).into_error()),
        }
    }
}

/// Reject an attempt that left an over-budget prompt unchanged.
///
/// No outcome means the compactor found nothing to do, which is only harmless
/// while the prompt is still inside the admission budget.
pub(super) fn verify_compaction_result(
    outcome: Option<AutoCompactionOutcome>,
    decision: CompactionDecision,
) -> Result<Option<AutoCompactionOutcome>> {
    let Some(outcome) = outcome else {
        warn!(
            prompt_tokens = decision.prompt_tokens,
            configured_threshold = ?decision.configured_threshold,
            admission_budget = ?decision.admission_budget,
            "ACP context pressure crossed its admission budget but compaction made no change"
        );
        if decision.is_over_admission_budget(decision.prompt_tokens) {
            return Err(CompactionFailure::admission_budget(format!(
                "ACP prompt uses an estimated {} tokens, exceeds its safe provider admission budget, and automatic compaction made no change",
                decision.prompt_tokens
            ))
            .into_error());
        }
        return Ok(None);
    };
    Ok(Some(outcome))
}
