//! Application-owned durability phases for a mutating turn.
//!
//! The archive carries staged calls and terminal results. These values govern
//! dispatch and acknowledgement; they are not a second persisted event log.

/// The durable boundary a mutating turn has reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnPhase {
    /// The application has prepared the invocation.
    Prepared,
    /// The archive update contains the pending tool call.
    Staged,
    /// The pending call has been checkpointed.
    ReadyToDispatch,
    /// The adapter may have started the external effect.
    Dispatched,
    /// The adapter returned a result awaiting persistence.
    OutcomeReady,
    /// The terminal result has been checkpointed.
    Committed,
    /// The application stopped before dispatch.
    AbortedBeforeDispatch,
    /// The effect cannot be determined from durable state.
    Uncertain,
}

/// What a restarted application may infer from the last durable boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDisposition {
    /// No call crossed the dispatch boundary.
    NoEffectDispatched,
    /// Do not repeat a possibly dispatched effect.
    UncertainEffect,
    /// Recover the recorded result without another call.
    TerminalOutcome,
}

impl TurnPhase {
    /// Never replay a call whose dispatch may have started.
    #[must_use]
    pub const fn recovery(self) -> RecoveryDisposition {
        match self {
            Self::Prepared | Self::Staged | Self::ReadyToDispatch | Self::AbortedBeforeDispatch => {
                RecoveryDisposition::NoEffectDispatched
            }
            Self::Dispatched | Self::OutcomeReady | Self::Uncertain => RecoveryDisposition::UncertainEffect,
            Self::Committed => RecoveryDisposition::TerminalOutcome,
        }
    }
}

/// A rejected transition is an application bug, not a provider result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTurnTransition;

/// Tracks the required writes around one mutating invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DurableTurn {
    phase: TurnPhase,
}

impl Default for DurableTurn {
    fn default() -> Self {
        Self::new()
    }
}

impl DurableTurn {
    /// Start tracking a newly prepared invocation.
    #[must_use]
    pub const fn new() -> Self {
        Self { phase: TurnPhase::Prepared }
    }

    /// Read the current transition state.
    #[must_use]
    pub const fn phase(self) -> TurnPhase {
        self.phase
    }

    fn transition(&mut self, from: TurnPhase, to: TurnPhase) -> Result<(), InvalidTurnTransition> {
        if self.phase != from {
            return Err(InvalidTurnTransition);
        }
        self.phase = to;
        Ok(())
    }

    /// Stage recoverable call evidence in application history.
    pub fn stage(&mut self) -> Result<(), InvalidTurnTransition> {
        self.transition(TurnPhase::Prepared, TurnPhase::Staged)
    }

    /// A failed required write stops the turn before dispatch.
    pub fn pre_dispatch_checkpoint(&mut self, persisted: bool) -> Result<(), InvalidTurnTransition> {
        self.transition(
            TurnPhase::Staged,
            if persisted {
                TurnPhase::ReadyToDispatch
            } else {
                TurnPhase::AbortedBeforeDispatch
            },
        )
    }

    /// Enter the uncertain-effects interval immediately before invoking a tool.
    pub fn dispatch(&mut self) -> Result<(), InvalidTurnTransition> {
        self.transition(TurnPhase::ReadyToDispatch, TurnPhase::Dispatched)
    }

    /// Terminal tool results are in memory but still require a durable commit.
    pub fn outcome_ready(&mut self) -> Result<(), InvalidTurnTransition> {
        self.transition(TurnPhase::Dispatched, TurnPhase::OutcomeReady)
    }

    /// A failed outcome write leaves effects uncertain to recovery.
    pub fn outcome_checkpoint(&mut self, persisted: bool) -> Result<(), InvalidTurnTransition> {
        self.transition(
            TurnPhase::OutcomeReady,
            if persisted {
                TurnPhase::Committed
            } else {
                TurnPhase::Uncertain
            },
        )
    }

    /// Cancellation or failure after dispatch cannot prove an effect did not happen.
    pub fn interrupted(&mut self) -> Result<(), InvalidTurnTransition> {
        self.transition(TurnPhase::Dispatched, TurnPhase::Uncertain)
    }

    /// Cancellation before dispatch has no external effect from this turn.
    pub fn cancel_before_dispatch(&mut self) -> Result<(), InvalidTurnTransition> {
        match self.phase {
            TurnPhase::Prepared | TurnPhase::Staged | TurnPhase::ReadyToDispatch => {
                self.phase = TurnPhase::AbortedBeforeDispatch;
                Ok(())
            }
            _ => Err(InvalidTurnTransition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_points_never_replay_an_uncertain_effect() {
        let mut before = DurableTurn::new();
        before.stage().unwrap();
        before.pre_dispatch_checkpoint(false).unwrap();
        assert_eq!(before.phase().recovery(), RecoveryDisposition::NoEffectDispatched);

        let mut after_dispatch = DurableTurn::new();
        after_dispatch.stage().unwrap();
        after_dispatch.pre_dispatch_checkpoint(true).unwrap();
        after_dispatch.dispatch().unwrap();
        assert_eq!(after_dispatch.phase().recovery(), RecoveryDisposition::UncertainEffect);
        after_dispatch.outcome_ready().unwrap();
        after_dispatch.outcome_checkpoint(false).unwrap();
        assert_eq!(after_dispatch.phase().recovery(), RecoveryDisposition::UncertainEffect);

        let mut committed = DurableTurn::new();
        committed.stage().unwrap();
        committed.pre_dispatch_checkpoint(true).unwrap();
        committed.dispatch().unwrap();
        committed.outcome_ready().unwrap();
        committed.outcome_checkpoint(true).unwrap();
        assert_eq!(committed.phase().recovery(), RecoveryDisposition::TerminalOutcome);
        assert!(committed.dispatch().is_err(), "terminal calls cannot dispatch twice");
    }

    #[test]
    fn cancellation_before_and_after_dispatch_have_distinct_recovery() {
        let mut before = DurableTurn::new();
        before.stage().unwrap();
        before.cancel_before_dispatch().unwrap();
        assert_eq!(before.phase().recovery(), RecoveryDisposition::NoEffectDispatched);

        let mut after = DurableTurn::new();
        after.stage().unwrap();
        after.pre_dispatch_checkpoint(true).unwrap();
        after.dispatch().unwrap();
        assert!(after.cancel_before_dispatch().is_err());
        after.interrupted().unwrap();
        assert_eq!(after.phase().recovery(), RecoveryDisposition::UncertainEffect);
    }
}
