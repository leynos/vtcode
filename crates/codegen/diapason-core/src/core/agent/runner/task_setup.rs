//! Task execution setup extracted from `execute_task`.
//!
//! Encapsulates the initialization phase that runs before the main
//! turn loop: harness alignment, conversation building, session state
//! creation, and orchestration planning.

use anyhow::{Error, Result};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;
use tokio::task::spawn_blocking;

use crate::core::agent::events::{ExecEventRecorder, SessionStoreSinkHandle};
use crate::core::agent::harness_artefacts;
use crate::core::agent::progress_monitor::ProgressMonitor;
use crate::core::agent::runner::continuation::ContinuationController;
use crate::core::agent::runtime::AgentRuntime;
use crate::core::agent::session::AgentSessionState;
use crate::core::agent::task::{ContextItem, Task};

use super::AgentRunner;

type PromptBundleFuture<'a> = Pin<Box<dyn Future<Output = Result<super::execute::RuntimePromptBundle>> + Send + 'a>>;

/// Result of the task execution setup phase.
///
/// Contains everything the main turn loop needs, pre-computed and validated.
pub struct TaskSetup {
    pub agent_prefix: String,
    pub event_recorder: ExecEventRecorder,
    pub session_store_handle: Option<SessionStoreSinkHandle>,
    pub run_started_at: Instant,
    pub is_simple_task: bool,
    pub prompt_bundle: super::execute::RuntimePromptBundle,
    pub preserve_recent_turns: usize,
    pub max_tool_loops: usize,
    pub max_context_tokens: usize,
    pub runtime: AgentRuntime,
    pub continuation_controller: ContinuationController,
    pub effective_task: Task,
    pub orchestration_enabled: bool,
    pub max_budget_usd: Option<f64>,
    pub max_revision_rounds: usize,
}

async fn finish_failed_setup(
    event_recorder: &mut ExecEventRecorder,
    session_id: &str,
    error: Error,
    session_store_handle: SessionStoreSinkHandle,
) -> Error {
    event_recorder.thread_failed(session_id, &error.to_string(), 1);
    finish_failed_setup_result(error, session_id, session_store_handle.close().await)
}

/// Marks a missing terminal event without exposing the underlying store error.
#[derive(Debug, thiserror::Error)]
#[error("terminal setup events may be missing from canonical history: session persistence failed")]
pub(crate) struct TerminalPersistenceFailure;

pub(crate) fn finish_failed_setup_result(error: Error, session_id: &str, close_result: Result<()>) -> Error {
    if let Err(close_error) = close_result {
        tracing::error!(
            session_id,
            error = %close_error,
            "failed to close canonical session store after setup failure"
        );
        return error.context(TerminalPersistenceFailure);
    }
    error
}

impl AgentRunner {
    /// Prepare everything needed before entering the turn loop.
    ///
    /// This extracts the setup phase from `execute_task` into a testable unit.
    pub(super) async fn prepare_task_execution(&mut self, task: &Task, contexts: &[ContextItem]) -> Result<TaskSetup> {
        self.prepare_task_execution_with_prompt_bundle_builder(task, contexts, |runner, is_simple_task| {
            Box::pin(runner.build_validated_runtime_prompt_bundle(is_simple_task))
        })
        .await
    }

    /// Prepare task execution with the prompt-bundle construction supplied by
    /// the caller.
    ///
    /// The ordinary execution path supplies the validated builder above. The
    /// shared setup flow keeps task publication and failure terminalization
    /// around that single construction point, so focused tests can exercise a
    /// prompt-build error without reproducing setup state.
    pub(super) async fn prepare_task_execution_with_prompt_bundle_builder<F>(
        &mut self,
        task: &Task,
        contexts: &[ContextItem],
        prompt_bundle_builder: F,
    ) -> Result<TaskSetup>
    where
        F: for<'a> Fn(&'a AgentRunner, bool) -> PromptBundleFuture<'a>,
    {
        // Align harness context with runner session/task for structured telemetry
        self.tool_registry.set_harness_session(self.session_id.clone());
        self.tool_registry.set_harness_task(Some(task.id.clone()));

        let steering_receiver = self.steering_receiver.lock().take();

        let retention_workspace = self.workspace().to_path_buf();
        let retention_session_id = self.session_id.clone();
        match spawn_blocking(move || {
            diapason_memory::apply_retention_preserving(
                &retention_workspace,
                diapason_memory::RetentionPolicy::default(),
                Some(retention_session_id.as_str()),
            )
        })
        .await
        {
            Ok(Ok(removed)) if removed > 0 => {
                tracing::debug!(removed, "pruned closed canonical sessions before AgentRunner execution");
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "canonical session retention failed before AgentRunner execution");
            }
            Err(error) => {
                tracing::warn!(error = %error, "canonical session retention task failed before AgentRunner execution");
            }
        }

        let agent_prefix = format!("[{}]", self.agent_type);
        // Persist every recorded event to the unified per-session store so it
        // becomes the single source of truth for session state/history.
        let (session_sink, session_store_handle) =
            crate::core::agent::events::session_store_sink_with_handle(self.workspace(), &self.session_id).await?;
        let event_sink = crate::core::agent::events::combine_event_sinks(self.event_sink.clone(), Some(session_sink));
        let mut event_recorder =
            ExecEventRecorder::new(self.session_id.clone(), event_sink, Some(self.thread_handle.clone()));
        event_recorder.turn_started();
        self.runner_println(format_args!("{agent_prefix} Analysing request and planning approach..."));

        self.runner_println(format_args!(
            "{} Executing {} task: {}",
            crate::utils::colours::style("[AGENT]").magenta().bold().on_black(),
            self.agent_type,
            task.title
        ));

        let run_started_at = Instant::now();
        let is_simple_task = Self::is_simple_task(task, contexts);
        let mut conversation = crate::core::agent::conversation::conversation_from_messages(&self.bootstrap_messages);
        conversation.extend(crate::core::agent::conversation::build_conversation(task, contexts));

        let conversation_messages = crate::core::agent::conversation::build_messages_from_conversation(&conversation);
        // Publish the accepted task before prompt/catalog construction. If
        // setup fails, the child controller archives session_messages() and
        // must retain the real delegated user task, not only bootstrap history.
        self.thread_handle.replace_messages(conversation_messages.clone());

        let prompt_bundle = match prompt_bundle_builder(self, is_simple_task).await {
            Ok(bundle) => bundle,
            Err(error) => {
                return Err(
                    finish_failed_setup(&mut event_recorder, &self.session_id, error, session_store_handle).await
                );
            }
        };

        let review_like = super::continuation::is_review_like_task(task);
        let full_auto_active = self.tool_registry.current_full_auto_allowlist().await.is_some();

        let max_tool_loops = self.config().tools.max_tool_loops;
        let preserve_recent_turns = self.config().context.preserve_recent_turns;
        let max_context_tokens = crate::compaction::effective_context_budget(
            Some(self.config()),
            self.provider_client.as_ref(),
            &self.model,
        );

        let mut session_state =
            AgentSessionState::new(self.session_id.clone(), self.max_turns, max_tool_loops, max_context_tokens);
        session_state.conversation = conversation;
        session_state.messages = Arc::new(conversation_messages);
        session_state.reconcile_token_count();
        session_state.last_processed_message_idx = session_state.conversation.len();

        // Context reset: if a reset manifest exists from a previous session
        // (written by `maybe_write_reset_after_compaction` or
        // `maybe_write_reset_on_stall`), clear the conversation history so
        // this session starts fresh from external artefacts only. The orient
        // context in the system prompt already includes the reset banner.
        self.apply_context_reset_if_pending(&mut session_state).await;

        let mut runtime = AgentRuntime::new(session_state, None, steering_receiver);

        if prompt_bundle.system_prompt_report.over_budget && self.config().agent.system_prompt_budget_warning {
            runtime.state.push_warning(format!(
                "Base system prompt is ~{} tokens (budget {}); later appendices (session context, runtime line, subagents roster) add more. Consider a leaner system prompt mode or enable agent.trim_system_prompt.",
                prompt_bundle.system_prompt_report.token_estimate,
                self.config().agent.max_system_prompt_tokens
            ));
        }

        if let Err(err) = self.tool_registry.initialize_async().await {
            tracing::warn!(
                error = %err,
                "Tool registry initialization failed at task start"
            );
            runtime.state.push_warning(format!("Tool registry init failed: {err}"));
        }

        let orchestration_enabled = self.harness_plan_build_evaluate_enabled(full_auto_active, review_like);

        let planner_artefacts = if orchestration_enabled {
            match self.run_planner_phase(task, &mut event_recorder).await {
                Ok(artefacts) => Some(artefacts),
                Err(planner_error) => {
                    return Err(finish_failed_setup(
                        &mut event_recorder,
                        &self.session_id,
                        planner_error,
                        session_store_handle,
                    )
                    .await);
                }
            }
        } else {
            None
        };

        let effective_task = planner_artefacts
            .as_ref()
            .map(|artefacts| self.augment_generator_task(task, artefacts))
            .unwrap_or_else(|| task.clone());

        let mut continuation_controller = ContinuationController::new(
            self._workspace.clone(),
            self.tool_registry.planning_workflow_state(),
            self.config().agent.harness.continuation_policy.clone(),
            full_auto_active,
            self.tool_registry.is_planning_active(),
            review_like,
            self.config().agent.harness.context_reset_mode.clone(),
            self.config().agent.harness.context_reset_stall_threshold,
        )
        .with_progress_monitor(
            ProgressMonitor::with_persistence_async(
                self.workspace().to_path_buf(),
                &self.session_id,
                &effective_task.id,
            )
            .await,
        );
        if self.is_subagent() {
            continuation_controller = continuation_controller.without_internal_scaffold();
            if planner_artefacts.is_some() {
                continuation_controller = continuation_controller.with_planner_tracker();
            }
        }
        if let Err(error) = continuation_controller.prepare(&effective_task).await {
            return Err(finish_failed_setup(&mut event_recorder, &self.session_id, error, session_store_handle).await);
        }

        let max_budget_usd = self.config().agent.harness.max_budget_usd;
        let max_revision_rounds = self.config().agent.harness.max_revision_rounds;

        Ok(TaskSetup {
            agent_prefix,
            event_recorder,
            session_store_handle: Some(session_store_handle),
            run_started_at,
            is_simple_task,
            prompt_bundle,
            preserve_recent_turns,
            max_tool_loops,
            max_context_tokens,
            runtime,
            continuation_controller,
            effective_task,
            orchestration_enabled,
            max_budget_usd,
            max_revision_rounds,
        })
    }

    /// Check for a pending context reset manifest and clear conversation
    /// history if one exists.
    ///
    /// This completes the context reset mechanism (TD-017): the manifest was
    /// written by `maybe_write_reset_after_compaction` or
    /// `maybe_write_reset_on_stall` during a previous session, and this method
    /// acts on it by clearing the conversation history so the agent starts
    /// fresh from external artefacts only. The manifest is consumed (deleted)
    /// so it only triggers once.
    async fn apply_context_reset_if_pending(&self, session_state: &mut AgentSessionState) {
        let manifest_path = harness_artefacts::current_context_reset_path(&self._workspace);

        if !tokio::fs::try_exists(&manifest_path).await.unwrap_or(false) {
            return;
        }

        tracing::info!("Context reset manifest detected — clearing conversation history for fresh start");
        session_state.clear_conversation_history();

        // Consume the manifest so it only triggers once.
        if let Err(e) = tokio::fs::remove_file(&manifest_path).await {
            tracing::warn!(
                error = %e,
                path = %manifest_path.display(),
                "Failed to remove context reset manifest after applying reset"
            );
        }
    }
}

#[cfg(test)]
mod persistence_failure_tests {
    use super::finish_failed_setup_result;
    use crate::core::agent::runner::orchestration::{PlanningDiagnostic, PlanningFailureKind};

    #[test]
    fn persistence_failure_is_reported_without_losing_planner_cause() {
        let original = PlanningDiagnostic::provider("planner request failed");
        let error = finish_failed_setup_result(original.into(), "child-session", Err(anyhow::anyhow!("sink failed")));
        assert!(error.to_string().contains("session persistence failed"));
        assert!(!error.to_string().contains("sink failed"));
        assert!(error.chain().any(|cause| {
            cause
                .downcast_ref::<PlanningDiagnostic>()
                .is_some_and(|diagnostic| diagnostic.kind == PlanningFailureKind::ProviderTransport)
        }));
    }
}
