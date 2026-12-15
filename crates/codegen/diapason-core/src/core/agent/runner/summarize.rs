//! Drive automatic compaction for the core `AgentRunner`.
//!
//! This runtime adapter delegates candidate creation to `compaction::auto`,
//! then applies its session effects. It supplies the process observer and
//! system clock so the shared engine does not own those runtime resources.

use super::AgentRunner;
use crate::compaction::SYSTEM_CLOCK;
use crate::compaction::auto::{AutoCompactionInput, AutoCompactionOutcome, auto_compact_messages};
use crate::compaction::memory_envelope::{MemoryEnvelopePlacement, local_compaction_config};
use crate::core::agent::compaction_checkpoint::write_compaction_checkpoint_async;
use crate::core::agent::context_reset::maybe_write_reset_after_compaction_async;
use crate::core::agent::conversation::conversation_from_messages;
use crate::core::agent::session::AgentSessionState;
use crate::exec::events::CompactionTrigger;
use crate::telemetry::PROCESS_AUTO_COMPACTION_OBSERVER;
use std::sync::Arc;
use tracing::{info, warn};

impl AgentRunner {
    /// Compress the conversation trace when automatic compaction should fire.
    ///
    /// Delegates to the shared compaction orchestrator (the same path the
    /// binary unified runloop uses) so both runloops keep identical
    /// continuity behaviour: the provider-native or local-LLM summary is built,
    /// a recoverable full-history artefact is written, and a session memory
    /// envelope is injected so the model retains what it was doing. A
    /// `thread.compact_boundary` event is emitted and the Gemini `conversation`
    /// view is rebuilt from the compacted universal `messages`.
    pub(super) async fn maybe_auto_compact(
        &mut self,
        session_state: &mut AgentSessionState,
        event_recorder: &mut crate::core::agent::events::ExecEventRecorder,
        turn_model: &str,
        preserve_recent_turns: usize,
    ) {
        let mut engine_cfg = local_compaction_config(Some(self.config()), false);
        // Honour the existing `context.preserve_recent_turns` knob: keep at least
        // this many recent messages verbatim before any summarization fires.
        engine_cfg.keep_last_messages = preserve_recent_turns;
        let outcome = match auto_compact_messages(
            AutoCompactionInput {
                provider: self.provider_client.as_ref(),
                model: turn_model,
                session_id: &self.session_id,
                workspace_root: self._workspace.as_path(),
                vt_cfg: Some(self.config()),
                current_token_usage: session_state.total_tokens(),
                touched_files: &session_state.modified_files,
                engine_cfg,
                manual_options: crate::compaction::ManualCompactionOptions::default(),
                placement: MemoryEnvelopePlacement::BeforeLastUserOrSummary,
                prefire: None,
                auto_compact_suppressed: &mut session_state.auto_compact_suppressed,
                force_compaction: false,
                steering_update: None,
            },
            Arc::make_mut(&mut session_state.messages),
            &PROCESS_AUTO_COMPACTION_OBSERVER,
            &SYSTEM_CLOCK,
        )
        .await
        {
            Ok(Some(outcome)) => outcome,
            Ok(None) => return,
            Err(error) => {
                warn!(
                    error = %error,
                    "Automatic context compaction failed; continuing with full history"
                );
                return;
            }
        };

        let original_len = outcome.original_len;
        let compacted_len = outcome.compacted_len;
        let mode = outcome.mode;
        self.apply_auto_compaction_outcome(session_state, event_recorder, outcome).await;
        info!(
            provider = %self.provider_client.name(),
            model = turn_model,
            original_len,
            compacted_len,
            compaction_mode = %mode.as_str(),
            "Applied automatic conversation compaction (core loop)"
        );
    }

    /// Apply the compacted history and publish its persistent and event effects.
    async fn apply_auto_compaction_outcome(
        &mut self,
        session_state: &mut AgentSessionState,
        event_recorder: &mut crate::core::agent::events::ExecEventRecorder,
        outcome: AutoCompactionOutcome,
    ) {
        session_state.conversation = conversation_from_messages(&session_state.messages);
        session_state.normalize();
        session_state.last_processed_message_idx = session_state.conversation.len();

        if let Some(ref envelope) = outcome.envelope {
            write_compaction_checkpoint_async(self._workspace.as_path(), envelope).await;
        }

        let reset_mode = self.config().agent.harness.context_reset_mode.as_str().to_owned();
        let workspace = self._workspace.clone();
        match maybe_write_reset_after_compaction_async(workspace.as_path(), &reset_mode).await {
            Ok(true) => info!("Context reset manifest written after compaction (mode: {})", reset_mode),
            Ok(false) => {}
            Err(error) => warn!(error = %error, "Failed to write context reset manifest after compaction"),
        }

        event_recorder.compact_boundary(
            CompactionTrigger::Auto,
            outcome.mode,
            outcome.original_len,
            outcome.compacted_len,
            outcome.history_artefact_path.as_deref(),
        );
    }
}
