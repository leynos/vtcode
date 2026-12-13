//! Defines subagent run state, outcomes, and the data shared by controller
//! components.
//!
//! The module is split by contract: `status` holds the projections adapters
//! and provider tools consume, `snapshot` the session-scoped views that carry
//! live thread data, `ledger_view` the background record and its projections,
//! and `foreground` the controller's own run state. Every existing path keeps
//! resolving through the re-exports below.
mod foreground;
mod ledger_view;
mod snapshot {
    //! Session-scoped subagent projections that carry live thread data.
    //!
    //! An invocation context travels with one parent turn, and a thread snapshot
    //! carries the child's live runtime view, so neither belongs with the plain
    //! wire DTOs.
    use chrono::{DateTime, Utc};
    use std::path::PathBuf;

    use super::status::SubagentStatus;
    use crate::config::DiapasonConfig;
    use crate::core::threads::ThreadSnapshot;
    use crate::exec::events::ThreadEvent;
    use crate::llm::provider::Message;

    /// Session-specific parent data for one model tool-execution task.
    ///
    /// Host sessions can share a subagent controller, so this snapshot must travel
    /// with the invocation rather than being stored as mutable controller state.
    #[derive(Clone)]
    pub struct SubagentInvocationContext {
        pub(crate) parent_session_id: String,
        pub(crate) parent_messages: Vec<Message>,
        pub(crate) current_input: String,
    }

    impl SubagentInvocationContext {
        /// Creates an invocation context captured from one parent session turn.
        #[must_use]
        pub fn new(parent_session_id: String, parent_messages: Vec<Message>, current_input: String) -> Self {
            Self { parent_session_id, parent_messages, current_input }
        }
    }

    #[derive(Debug, Clone)]
    pub struct SubagentThreadSnapshot {
        pub id: String,
        pub session_id: String,
        pub parent_thread_id: String,
        pub agent_name: String,
        pub display_label: String,
        pub status: SubagentStatus,
        pub background: bool,
        pub created_at: DateTime<Utc>,
        pub updated_at: DateTime<Utc>,
        pub archive_path: Option<PathBuf>,
        pub transcript_path: Option<PathBuf>,
        pub effective_config: DiapasonConfig,
        pub snapshot: ThreadSnapshot,
        pub recent_events: Vec<ThreadEvent>,
    }
}
mod status;

pub use self::foreground::{ChildRecord, ChildRunResult, ControllerState, StatusEntryBuilder, TurnDelegationHints};
pub(crate) use self::foreground::{ChildRunRequest, HookPayload};
pub use self::ledger_view::{
    BackgroundLiveness, BackgroundLivenessEntry, BackgroundRecord, BackgroundSubprocessSnapshot,
};
pub use self::snapshot::{SubagentInvocationContext, SubagentThreadSnapshot};
pub use self::status::{
    BackgroundSubprocessEntry, BackgroundSubprocessStatus, ChildTerminalClassification, SendInputRequest,
    SpawnAgentRequest, SpawnBackgroundSubprocessRequest, SubagentInputItem, SubagentProgressObserver, SubagentStatus,
    SubagentStatusEntry,
};

/// Safe stage marker retained alongside the original setup error.
#[derive(Debug, Clone, Copy)]
pub(super) enum ChildSetupStage {
    Isolation,
    Runtime,
    Runner,
    Tools,
    Memory,
}

impl std::fmt::Display for ChildSetupStage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.status().1)
    }
}

impl ChildSetupStage {
    fn status(self) -> (ChildTerminalClassification, &'static str) {
        match self {
            Self::Isolation => (
                ChildTerminalClassification::IsolationSetup,
                "child setup failed: required isolation worktree unavailable",
            ),
            Self::Runtime => (ChildTerminalClassification::RuntimeSetup, "child setup failed: runtime resolution"),
            Self::Runner => (ChildTerminalClassification::RunnerSetup, "child setup failed: runner construction"),
            Self::Tools => (ChildTerminalClassification::ToolSetup, "child setup failed: tool catalogue"),
            Self::Memory => (ChildTerminalClassification::MemorySetup, "child setup failed: memory loading"),
        }
    }
}

/// Safe status warning for a child archive write failure.
#[derive(Debug, thiserror::Error)]
#[error("child archive may be incomplete: terminal persistence failed")]
pub(super) struct ChildArchivePersistenceFailure;
