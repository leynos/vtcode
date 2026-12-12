//! Interrupts shared by authentication and interactive session adapters.
//! Only the caller decides how to deliver cancellation or exit.
use monotony::{MonotonicClock, StdMonotonicClock};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CtrlCSignal {
    Cancel,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
enum Phase {
    Idle = 0,
    CancelRequested = 1,
    ExitArmed = 2,
    ExitRequested = 3,
}

const PHASE_BITS: u32 = 2;
const PHASE_MASK: u64 = (1 << PHASE_BITS) - 1;
const DEBOUNCE_MS: u64 = 200;
const WINDOW_MS: u64 = 1000;

impl Phase {
    fn decode(value: u64) -> Self {
        match value & PHASE_MASK {
            0 => Self::Idle,
            1 => Self::CancelRequested,
            2 => Self::ExitArmed,
            _ => Self::ExitRequested,
        }
    }

    fn next(self, elapsed_ms: u64) -> Self {
        match self {
            Self::ExitRequested => Self::ExitRequested,
            Self::ExitArmed if elapsed_ms <= WINDOW_MS => Self::ExitRequested,
            Self::CancelRequested if (DEBOUNCE_MS..=WINDOW_MS).contains(&elapsed_ms) => Self::ExitRequested,
            _ => Self::CancelRequested,
        }
    }
}

/// Store the phase and the last signal's millisecond offset in one word.
/// An acknowledgement racing an exit must never downgrade the exit.
/// Zero elapsed time is a valid signal timestamp, including at creation.
pub(crate) struct CtrlCState<C = StdMonotonicClock> {
    clock: C,
    origin: Instant,
    state: AtomicU64,
}

impl Default for CtrlCState {
    fn default() -> Self {
        Self::new()
    }
}

impl CtrlCState {
    pub(crate) fn new() -> Self {
        Self::with_clock(StdMonotonicClock)
    }
}

impl<C: MonotonicClock> CtrlCState<C> {
    fn with_clock(clock: C) -> Self {
        Self {
            origin: clock.now(),
            clock,
            state: AtomicU64::new(0),
        }
    }

    fn phase(&self) -> Phase {
        Phase::decode(self.state.load(Ordering::SeqCst))
    }

    pub(crate) fn register_signal(&self) -> CtrlCSignal {
        let elapsed = self.clock.now().saturating_duration_since(self.origin);
        let now = u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .min(u64::MAX >> PHASE_BITS);
        let mut old = self.state.load(Ordering::SeqCst);
        loop {
            let last = old >> PHASE_BITS;
            let next = Phase::decode(old).next(now.saturating_sub(last));
            let updated = (now.max(last) << PHASE_BITS) | next as u64;
            match self
                .state
                .compare_exchange_weak(old, updated, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) if next == Phase::ExitRequested => return CtrlCSignal::Exit,
                Ok(_) => return CtrlCSignal::Cancel,
                Err(observed) => old = observed,
            }
        }
    }

    pub(crate) fn reset(&self) {
        self.state.store(0, Ordering::SeqCst);
    }

    pub(crate) fn mark_cancel_handled(&self) {
        let _prior = self.state.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |old| {
            (Phase::decode(old) == Phase::CancelRequested).then_some((old & !PHASE_MASK) | Phase::ExitArmed as u64)
        });
    }

    pub(crate) fn is_cancel_requested(&self) -> bool {
        self.phase() == Phase::CancelRequested
    }

    pub(crate) fn is_exit_requested(&self) -> bool {
        self.phase() == Phase::ExitRequested
    }

    pub(crate) fn check_cancellation(&self) -> anyhow::Result<()> {
        match self.phase() {
            Phase::ExitRequested => anyhow::bail!("Exit requested"),
            Phase::CancelRequested => anyhow::bail!("Operation cancelled"),
            Phase::ExitArmed | Phase::Idle => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monotony::test_util::SharedManualMonotonicClock;
    use rstest::rstest;
    use std::{sync::Arc, thread, time::Duration};

    #[rstest]
    #[case(0, false, CtrlCSignal::Cancel)]
    #[case(0, true, CtrlCSignal::Exit)]
    #[case(199, false, CtrlCSignal::Cancel)]
    #[case(200, false, CtrlCSignal::Exit)]
    #[case(1000, false, CtrlCSignal::Exit)]
    #[case(1001, true, CtrlCSignal::Cancel)]
    fn exact_signal_boundaries(#[case] gap_ms: u64, #[case] handled: bool, #[case] expected: CtrlCSignal) {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());
        assert_eq!(state.register_signal(), CtrlCSignal::Cancel);
        if handled {
            state.mark_cancel_handled();
        }
        clock.advance(Duration::from_millis(gap_ms));
        assert_eq!(state.register_signal(), expected);
    }

    #[rstest]
    fn ctrl_c_state_escalates_to_exit_within_window() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        clock.advance(Duration::from_millis(250));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
    }

    #[rstest]
    fn ctrl_c_state_reset_clears_exit_window() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        state.reset();
        clock.advance(Duration::from_millis(250));

        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        assert!(state.is_cancel_requested());
        assert!(!state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_mark_cancel_handled_keeps_exit_window_armed() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        state.mark_cancel_handled();
        clock.advance(Duration::from_millis(250));

        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_allows_immediate_exit_after_cancel_handled() {
        let state = CtrlCState::new();

        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        state.mark_cancel_handled();

        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_escalation_is_priority_guarantee() {
        // This test verifies the priority guarantee: double Ctrl+C always exits
        // Note: The 200ms debounce window prevents immediate escalation
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // First Ctrl+C - should always cancel
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        assert!(state.is_cancel_requested());
        assert!(!state.is_exit_requested());

        // Second Ctrl+C within 1 second (but after 200ms debounce) - should exit
        clock.advance(Duration::from_millis(250));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(!state.is_cancel_requested());
        assert!(state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_debounce_prevents_accidental_escalation() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // First Ctrl+C
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));

        // Rapid second Ctrl+C (within 200ms debounce window)
        // Should still cancel, not exit
        clock.advance(Duration::from_millis(50));
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        assert!(state.is_cancel_requested());
        assert!(!state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_exit_is_always_processed() {
        // This test verifies that exit signals are always processed
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // Get to exit state
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        clock.advance(Duration::from_millis(250));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));

        // Subsequent Ctrl+C should always return Exit
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_check_cancellation_returns_error_on_exit() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // Get to exit state
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        clock.advance(Duration::from_millis(250));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));

        // check_cancellation should return error
        assert!(state.check_cancellation().is_err());
    }

    #[rstest]
    fn ctrl_c_state_check_cancellation_returns_error_on_cancel() {
        let state = CtrlCState::new();

        // Get to cancel state
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));

        // check_cancellation should return error
        assert!(state.check_cancellation().is_err());
    }

    #[rstest]
    fn ctrl_c_state_check_cancellation_ok_when_idle() {
        let state = CtrlCState::new();

        // check_cancellation should return Ok when idle
        assert!(state.check_cancellation().is_ok());
    }

    #[rstest]
    fn ctrl_c_state_mark_cancel_handled_transitions_to_exit_armed() {
        let state = CtrlCState::new();

        // Get to cancel state
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        assert!(state.is_cancel_requested());

        // Mark cancel handled should transition to ExitArmed
        state.mark_cancel_handled();

        // Should not be cancel requested anymore
        assert!(!state.is_cancel_requested());

        // Should not be exit requested yet
        assert!(!state.is_exit_requested());

        // Next Ctrl+C should exit
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_window_expires_after_one_second() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // First Ctrl+C
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));

        // Wait for window to expire (1.1 seconds)
        clock.advance(Duration::from_millis(1100));

        // Second Ctrl+C should cancel again, not exit
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        assert!(state.is_cancel_requested());
        assert!(!state.is_exit_requested());
    }

    #[rstest]
    fn ctrl_c_state_reset_clears_all_state() {
        let clock = SharedManualMonotonicClock::new(Instant::now());
        let state = CtrlCState::with_clock(clock.clone());

        // Get to exit state
        assert!(matches!(state.register_signal(), CtrlCSignal::Cancel));
        clock.advance(Duration::from_millis(250));
        assert!(matches!(state.register_signal(), CtrlCSignal::Exit));
        assert!(state.is_exit_requested());

        // Reset should clear everything
        state.reset();

        // Should be back to idle
        assert!(!state.is_cancel_requested());
        assert!(!state.is_exit_requested());
        assert!(state.check_cancellation().is_ok());
    }

    #[rstest]
    fn ctrl_c_state_atomic_operations_are_thread_safe() {
        // This test verifies that atomic operations work correctly under concurrency
        let state = Arc::new(CtrlCState::new());
        let mut handles = vec![];

        // Spawn multiple threads that all try to register signals
        for _ in 0..10 {
            let state = Arc::clone(&state);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    let _ = state.register_signal();
                }
            }));
        }

        // Wait for all threads to complete
        for handle in handles {
            handle.join().unwrap();
        }

        // The state should be consistent (either cancel or exit requested)
        // The exact state depends on timing, but it should be valid
        assert!(state.is_cancel_requested() || state.is_exit_requested());
    }
}
