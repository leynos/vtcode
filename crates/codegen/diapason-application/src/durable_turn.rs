//! Application-owned durability phases for a mutating turn.
//!
//! The archive carries staged calls and terminal results. These values govern
//! dispatch and acknowledgement; they are not a second persisted event log.

use std::future::Future;

/// The live boundary a mutating turn has reached. This phase is process-local.
/// After restart, a staged call without a durable terminal result is uncertain
/// even if this process was last ready to dispatch it.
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

/// A rejected transition is an application bug, not a provider result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTurnTransition;

/// Transcript and executor operations for a durable tool round.
pub trait DurableTurnPort {
    /// The request and placeholder data supplied by the adapter.
    type Request;
    /// Tool results held until the terminal checkpoint succeeds.
    type Outcome;
    /// Adapter failure preserved for the caller's error projection.
    type Error;

    /// Stage the request and recoverable placeholders in live history.
    fn stage(&mut self, request: Self::Request);
    /// Commit and verify the write-ahead evidence.
    fn checkpoint_staged(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
    /// Run the adapter's admitted tool batch.
    fn dispatch(&mut self) -> impl Future<Output = Result<Self::Outcome, Self::Error>> + Send;
    /// Keep interruption evidence on a best-effort basis without replaying.
    fn checkpoint_interrupted(&mut self, error: &Self::Error) -> impl Future<Output = ()> + Send;
    /// Install the terminal results in place of their placeholders.
    fn replace_results(&mut self, outcome: &Self::Outcome);
    /// Commit and verify every terminal result before acknowledgement.
    fn checkpoint_outcome(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// A required step failed or a caller attempted to reuse a live turn.
#[derive(Debug)]
pub enum DurableTurnError<E> {
    /// Preserve the adapter error without attempting another dispatch.
    Adapter(E),
    /// The current phase does not allow the requested operation.
    InvalidTransition,
}

impl<E> From<InvalidTurnTransition> for DurableTurnError<E> {
    fn from(_: InvalidTurnTransition) -> Self {
        Self::InvalidTransition
    }
}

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

    /// Stage, dispatch and commit one round. The returned results are eligible
    /// for acknowledgement only after the required outcome checkpoint succeeds.
    pub async fn execute<P: DurableTurnPort>(
        &mut self,
        port: &mut P,
        request: P::Request,
    ) -> Result<P::Outcome, DurableTurnError<P::Error>> {
        self.stage()?;
        port.stage(request);
        let staged = port.checkpoint_staged().await;
        self.pre_dispatch_checkpoint(staged.is_ok())?;
        staged.map_err(DurableTurnError::Adapter)?;

        self.dispatch()?;
        let outcome = match port.dispatch().await {
            Ok(outcome) => outcome,
            Err(error) => {
                self.interrupted()?;
                port.checkpoint_interrupted(&error).await;
                return Err(DurableTurnError::Adapter(error));
            }
        };

        port.replace_results(&outcome);
        self.outcome_ready()?;
        let committed = port.checkpoint_outcome().await;
        self.outcome_checkpoint(committed.is_ok())?;
        committed.map_err(DurableTurnError::Adapter)?;
        Ok(outcome)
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

/// Run a batch serially, requiring each non-final result to be installed and
/// checkpointed before the next call can have effects. The enclosing durable
/// turn still commits the final result before acknowledging any of the batch.
pub async fn dispatch_durable_batch<'a, Call, Outcome, Error, Dispatch, Checkpoint>(
    calls: &'a [Call],
    mut dispatch: impl FnMut(&'a Call) -> Dispatch,
    mut replace_result: impl FnMut(&Outcome) -> Result<(), Error>,
    mut checkpoint: impl FnMut() -> Checkpoint,
) -> Result<Vec<Outcome>, Error>
where
    Dispatch: Future<Output = Result<Outcome, Error>>,
    Checkpoint: Future<Output = Result<(), Error>>,
{
    let mut outcomes = Vec::with_capacity(calls.len());
    let mut calls = calls.iter().peekable();
    while let Some(call) = calls.next() {
        let outcome = dispatch(call).await?;
        if calls.peek().is_some() {
            replace_result(&outcome)?;
            checkpoint().await?;
        }
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Step {
        Stage,
        WriteAhead,
        Dispatch(u8),
        ReplaceIntermediate(u8),
        CommitIntermediate,
        CheckpointInterrupted,
        ReplaceTerminal,
        CommitTerminal,
    }

    #[derive(Default)]
    struct FakePort {
        fail_at: Option<Step>,
        trace: std::sync::Mutex<Vec<Step>>,
    }

    impl FakePort {
        fn record(&self, step: Step) -> Result<(), Step> {
            self.trace.lock().unwrap().push(step);
            if self.fail_at == Some(step) { Err(step) } else { Ok(()) }
        }
    }

    impl DurableTurnPort for FakePort {
        type Request = ();
        type Outcome = Vec<u8>;
        type Error = Step;

        fn stage(&mut self, (): ()) {
            self.record(Step::Stage).unwrap();
        }

        async fn checkpoint_staged(&mut self) -> Result<(), Step> {
            self.record(Step::WriteAhead)
        }

        async fn dispatch(&mut self) -> Result<Vec<u8>, Step> {
            let fake = &*self;
            dispatch_durable_batch(
                &[1, 2],
                |&call| async move {
                    fake.record(Step::Dispatch(call))?;
                    Ok(call)
                },
                |&result| fake.record(Step::ReplaceIntermediate(result)),
                || async { fake.record(Step::CommitIntermediate) },
            )
            .await
        }

        async fn checkpoint_interrupted(&mut self, _: &Step) {
            self.record(Step::CheckpointInterrupted).unwrap();
        }

        fn replace_results(&mut self, outcome: &Vec<u8>) {
            assert_eq!(outcome.as_slice(), [1, 2]);
            self.record(Step::ReplaceTerminal).unwrap();
        }

        async fn checkpoint_outcome(&mut self) -> Result<(), Step> {
            self.record(Step::CommitTerminal)
        }
    }

    fn complete_in_memory<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => panic!("the in-memory durability fake should complete without external I/O"),
        }
    }

    #[test]
    fn required_writes_gate_dispatch_later_effects_and_acknowledgement() {
        use Step::*;

        let complete = [
            Stage,
            WriteAhead,
            Dispatch(1),
            ReplaceIntermediate(1),
            CommitIntermediate,
            Dispatch(2),
            ReplaceTerminal,
            CommitTerminal,
        ];
        for (failure, phase, prefix_len, interrupted) in [
            (WriteAhead, TurnPhase::AbortedBeforeDispatch, 2, false),
            (CommitIntermediate, TurnPhase::Uncertain, 5, true),
            (Dispatch(2), TurnPhase::Uncertain, 6, true),
            (CommitTerminal, TurnPhase::Uncertain, complete.len(), false),
        ] {
            let mut fake = FakePort { fail_at: Some(failure), ..FakePort::default() };
            let mut turn = DurableTurn::new();
            assert!(matches!(
                complete_in_memory(turn.execute(&mut fake, ())),
                Err(DurableTurnError::Adapter(step)) if step == failure
            ));
            assert_eq!(turn.phase(), phase);
            let mut expected = complete[..prefix_len].to_vec();
            if interrupted {
                expected.push(CheckpointInterrupted);
            }
            assert_eq!(*fake.trace.lock().unwrap(), expected);
        }

        let mut fake = FakePort::default();
        let mut turn = DurableTurn::new();
        assert_eq!(complete_in_memory(turn.execute(&mut fake, ())).unwrap(), [1, 2]);
        assert_eq!(turn.phase(), TurnPhase::Committed);
        assert!(matches!(complete_in_memory(turn.execute(&mut fake, ())), Err(DurableTurnError::InvalidTransition)));
        assert_eq!(fake.trace.into_inner().unwrap(), complete);
    }

    #[test]
    fn live_phase_distinguishes_the_required_checkpoint_boundaries() {
        let mut before = DurableTurn::new();
        before.stage().unwrap();
        before.pre_dispatch_checkpoint(false).unwrap();
        assert_eq!(before.phase(), TurnPhase::AbortedBeforeDispatch);

        let mut after_dispatch = DurableTurn::new();
        after_dispatch.stage().unwrap();
        after_dispatch.pre_dispatch_checkpoint(true).unwrap();
        assert_eq!(after_dispatch.phase(), TurnPhase::ReadyToDispatch);
        after_dispatch.dispatch().unwrap();
        assert_eq!(after_dispatch.phase(), TurnPhase::Dispatched);
        after_dispatch.outcome_ready().unwrap();
        after_dispatch.outcome_checkpoint(false).unwrap();
        assert_eq!(after_dispatch.phase(), TurnPhase::Uncertain);

        let mut committed = DurableTurn::new();
        committed.stage().unwrap();
        committed.pre_dispatch_checkpoint(true).unwrap();
        committed.dispatch().unwrap();
        committed.outcome_ready().unwrap();
        committed.outcome_checkpoint(true).unwrap();
        assert_eq!(committed.phase(), TurnPhase::Committed);
        assert!(committed.dispatch().is_err(), "terminal calls cannot dispatch twice");
    }

    #[test]
    fn cancellation_before_and_after_dispatch_have_distinct_live_phases() {
        let mut before = DurableTurn::new();
        before.stage().unwrap();
        before.cancel_before_dispatch().unwrap();
        assert_eq!(before.phase(), TurnPhase::AbortedBeforeDispatch);

        let mut after = DurableTurn::new();
        after.stage().unwrap();
        after.pre_dispatch_checkpoint(true).unwrap();
        after.dispatch().unwrap();
        assert!(after.cancel_before_dispatch().is_err());
        after.interrupted().unwrap();
        assert_eq!(after.phase(), TurnPhase::Uncertain);
    }
}
