//! Foreground subagent run state: child records, controller state and outcomes.
//!
//! A delegated child's record is runtime state, not a projection or a tool
//! contract, so it lives apart from the public status types.
use chrono::{DateTime, Utc};
use diapason_config::{DiscoveredSubagents, SubagentSpec};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::ChildArchivePersistenceFailure;
use super::ledger_view::BackgroundRecord;
use super::status::{ChildTerminalClassification, SubagentStatus, SubagentStatusEntry};
use crate::config::DiapasonConfig;
use crate::core::agent::runner::{PlanningDiagnostic, PlanningFailureKind};
use crate::core::agent::task::TaskOutcome;
use crate::core::threads::ThreadRuntimeHandle;
use crate::llm::provider::{LLMError, Message};
use crate::utils::session_archive::SessionArchiveMetadata;

// ─── Internal Records ───────────────────────────────────────────────────────

pub struct ChildRecord {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) parent_thread_id: String,
    pub(crate) spec: SubagentSpec,
    pub(crate) display_label: String,
    pub(crate) status: SubagentStatus,
    pub(crate) background: bool,
    pub(crate) depth: usize,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    pub(crate) completed_at: Option<DateTime<Utc>>,
    pub(crate) summary: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) terminal_classification: Option<ChildTerminalClassification>,
    pub(crate) archive_metadata: Option<SessionArchiveMetadata>,
    pub(crate) archive_path: Option<PathBuf>,
    pub(crate) transcript_path: Option<PathBuf>,
    pub(crate) effective_config: Option<DiapasonConfig>,
    pub(crate) stored_messages: Vec<Message>,
    pub(crate) last_prompt: Option<String>,
    pub(crate) queued_prompts: VecDeque<String>,
    pub(crate) max_turns: Option<usize>,
    pub(crate) model_override: Option<String>,
    pub(crate) reasoning_override: Option<String>,
    pub(crate) thread_handle: Option<ThreadRuntimeHandle>,
    pub(crate) handle: Option<JoinHandle<()>>,
    pub(crate) notify: Arc<Notify>,
    /// Optional worktree path for isolated subagents. When set, the child
    /// agent runs in this worktree instead of the parent workspace root.
    pub(crate) worktree_path: Option<PathBuf>,
    /// The generation of the run that last claimed [`Self::worktree_path`].
    ///
    /// A launch that is refused must reclaim the checkout it created, but only
    /// while no later run has used it. Status alone cannot tell the two apart:
    /// a resumed run that executes and settles is terminal again by the time
    /// the refused launch cleans up, so it would look exactly like a record
    /// nothing ever ran in. This counter is bumped whenever a run begins, so
    /// the launch that created the checkout can see that a later run claimed
    /// it. Zero means no run has ever started in it.
    pub(crate) worktree_claim: u64,
    /// Child-scoped subagent controller used to enable nested delegation.
    /// Created once on the first nested-capable run and reused across resumes
    /// so grandchildren spawned by this child remain reachable for the child's
    /// lifetime.
    pub(crate) child_controller: Option<Arc<super::super::SubagentController>>,
    /// Whether the user explicitly closed this child.
    ///
    /// [`SubagentStatus::Closed`] cannot carry this by itself: `close_single`
    /// deliberately keeps a settled `Completed` or `Failed` outcome visible,
    /// because a transport projects `Closed` as a failure and a user closure
    /// must not turn a successful task into a visible failure. The closure is
    /// therefore recorded beside the outcome, so `send_input` still refuses a
    /// task the user closed and `reopen_single` releases it again. Every access
    /// already holds the controller state lock, so the record is the one
    /// authority for it.
    pub(crate) closed: bool,
}

pub(crate) struct ChildRunRequest {
    pub(crate) prompt: String,
    pub(crate) max_turns: Option<usize>,
    pub(crate) model_override: Option<String>,
    pub(crate) reasoning_override: Option<String>,
}

/// The values a terminal child reports to its stop hooks.
///
/// Named rather than positional: several fields share a type, so a positional
/// payload made a silent swap possible when a caller read it.
pub(crate) struct HookPayload {
    pub(crate) parent_session_id: String,
    pub(crate) child_thread_id: String,
    pub(crate) agent_name: String,
    pub(crate) display_label: String,
    pub(crate) background: bool,
    pub(crate) status: String,
    pub(crate) transcript_path: Option<PathBuf>,
}

// ─── Status Entry Builders ──────────────────────────────────────────────────

pub trait StatusEntryBuilder {
    type Entry;
    fn build_status_entry(&self) -> Self::Entry;
}

impl StatusEntryBuilder for ChildRecord {
    type Entry = SubagentStatusEntry;

    fn build_status_entry(&self) -> SubagentStatusEntry {
        // An active record is often between runs: `apply_result` stores one
        // prompt's outcome and then marks the child `Queued` for the next, so
        // the summary and error describe the run that already finished. A
        // transport shows those fields as the live task card's text, and an
        // active projection would report the previous prompt's failure while
        // the next one is still running. They are kept on the record and
        // reported by the terminal projection, where they are the outcome.
        let terminal = self.status.is_terminal();
        SubagentStatusEntry {
            id: self.id.clone(),
            session_id: self.session_id.clone(),
            parent_thread_id: self.parent_thread_id.clone(),
            agent_name: self.spec.name.clone(),
            display_label: self.display_label.clone(),
            description: self.spec.description.clone(),
            source: self.spec.source.label(),
            colour: self.spec.colour.clone(),
            status: self.status,
            background: self.background,
            depth: self.depth,
            created_at: self.created_at,
            updated_at: self.updated_at,
            completed_at: self.completed_at,
            summary: if terminal { self.summary.clone() } else { None },
            error: if terminal { self.error.clone() } else { None },
            terminal_classification: if terminal { self.terminal_classification } else { None },
            transcript_path: self.transcript_path.clone(),
            nickname: self.spec.nickname_candidates.first().cloned(),
        }
    }
}

impl ChildTerminalClassification {
    pub(crate) fn from_outcome(outcome: &TaskOutcome) -> Option<Self> {
        match outcome {
            TaskOutcome::Success | TaskOutcome::StoppedNoAction => None,
            TaskOutcome::TurnLimitReached { .. } => Some(Self::TurnLimit),
            TaskOutcome::BudgetLimitReached { .. } => Some(Self::BudgetLimit),
            TaskOutcome::ToolLoopLimitReached { .. } => Some(Self::ToolLoopLimit),
            TaskOutcome::LoopDetected => Some(Self::LoopDetected),
            TaskOutcome::Cancelled => Some(Self::Cancelled),
            TaskOutcome::Failed { .. } => Some(Self::Failed),
            TaskOutcome::Unknown | TaskOutcome::HandedOff { .. } | TaskOutcome::Escalated { .. } => Some(Self::Unknown),
        }
    }

    pub(crate) fn from_failure(error: &anyhow::Error) -> Self {
        Self::failure_status(error).0
    }

    /// Classify once so the persisted class and projected message cannot drift.
    fn failure_status(error: &anyhow::Error) -> (Self, &'static str) {
        if let Some(stage) = error.downcast_ref::<super::ChildSetupStage>() {
            return stage.status();
        }
        if let Some(diagnostic) = error.chain().find_map(|cause| cause.downcast_ref::<PlanningDiagnostic>()) {
            let classification = match diagnostic.kind {
                PlanningFailureKind::Empty => Self::PlanningEmpty,
                PlanningFailureKind::Truncated => Self::PlanningTruncated,
                PlanningFailureKind::MalformedJson => Self::PlanningMalformedJson,
                PlanningFailureKind::SchemaMismatch => Self::PlanningSchemaMismatch,
                PlanningFailureKind::ProviderTransport => Self::PlanningProviderTransport,
                PlanningFailureKind::Io => Self::PlanningIo,
            };
            (classification, diagnostic.status_label())
        } else if error.chain().any(|cause| cause.downcast_ref::<LLMError>().is_some()) {
            (Self::ProviderTransport, "child execution failed: provider transport")
        } else {
            (Self::Unknown, "child execution failed")
        }
    }
}

impl ChildRecord {
    pub(crate) fn dequeue_run(&mut self) -> Option<ChildRunRequest> {
        let prompt = self.queued_prompts.pop_front()?;
        self.status = SubagentStatus::Running;
        self.updated_at = Utc::now();
        Some(ChildRunRequest {
            prompt,
            max_turns: self.max_turns,
            model_override: self.model_override.clone(),
            reasoning_override: self.reasoning_override.clone(),
        })
    }

    /// Apply execution result to the record state. Returns whether the child
    /// still has queued work and should continue looping.
    pub(crate) fn apply_result(&mut self, execute: anyhow::Result<ChildRunResult>) -> bool {
        match execute {
            Ok(result) => {
                // A successful task still needs a durable archive to complete the child run.
                self.error = match result.archive_warning {
                    Some(warning) => Some(format!("{}; {warning}", result.outcome.description())),
                    None if result.outcome.is_success() => None,
                    None => Some(result.outcome.description()),
                };
                self.status = if self.error.is_none() {
                    SubagentStatus::Completed
                } else {
                    SubagentStatus::Failed
                };
                self.summary = Some(result.summary);
                self.terminal_classification = ChildTerminalClassification::from_outcome(&result.outcome);
                self.transcript_path = result.transcript_path;
                self.stored_messages = result.messages;
            }
            Err(error) => {
                self.status = SubagentStatus::Failed;
                self.summary = None;
                let (classification, safe_message) = ChildTerminalClassification::failure_status(&error);
                self.terminal_classification = Some(classification);
                let mut message = safe_message.to_string();
                if let Some(warning) = error.downcast_ref::<crate::core::agent::runner::TerminalPersistenceFailure>() {
                    message.push_str(&format!("; {warning}"));
                }
                if let Some(warning) = error.downcast_ref::<ChildArchivePersistenceFailure>() {
                    message.push_str(&format!("; {warning}"));
                }
                self.error = Some(message);
            }
        }
        let has_more_work = !self.queued_prompts.is_empty();
        if has_more_work {
            self.status = SubagentStatus::Queued;
            self.completed_at = None;
        } else if self.status.is_terminal() {
            self.completed_at = Some(Utc::now());
        }
        self.notify.notify_waiters();
        has_more_work
    }

    /// Build the hook payload for a terminal run (no more queued prompts).
    pub(crate) fn build_hook_payload(&self) -> HookPayload {
        HookPayload {
            parent_session_id: self.parent_thread_id.clone(),
            child_thread_id: self.session_id.clone(),
            agent_name: self.spec.name.clone(),
            display_label: self.display_label.clone(),
            background: self.background,
            status: self.status.as_str().to_string(),
            transcript_path: self.transcript_path.clone().or_else(|| self.archive_path.clone()),
        }
    }
}

// ─── Controller State ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct TurnDelegationHints {
    pub(crate) explicit_mentions: Vec<String>,
    pub(crate) explicit_request: bool,
    pub(crate) current_input: String,
}

pub struct ControllerState {
    pub(crate) discovered: DiscoveredSubagents,
    pub(crate) parent_messages: Vec<Message>,
    pub(crate) turn_hints: TurnDelegationHints,
    pub(crate) children: BTreeMap<String, ChildRecord>,
    pub(crate) background_children: BTreeMap<String, BackgroundRecord>,
}

// ─── Child Run Result ───────────────────────────────────────────────────────

pub struct ChildRunResult {
    pub(crate) messages: Vec<Message>,
    pub(crate) summary: String,
    pub(crate) outcome: TaskOutcome,
    pub(crate) transcript_path: Option<PathBuf>,
    pub(in crate::subagents) archive_warning: Option<ChildArchivePersistenceFailure>,
}

// Child status is projected through ACP and persisted. Error chains can contain
// arbitrary provider response bodies, so only allowlisted text crosses it.
