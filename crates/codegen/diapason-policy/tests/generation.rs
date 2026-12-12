//! Deterministic publication and commitment ordering.
#![expect(clippy::expect_used, reason = "Fixtures require a healthy publication lock.")]

use diapason_policy::generation::{Barrier, Blocked};
use monotony::MonotonicClock;
use rstest::{fixture, rstest};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Clock(Instant, Arc<AtomicBool>);

impl MonotonicClock for Clock {
    fn now(&self) -> Instant {
        self.0 + Duration::from_secs(u64::from(self.1.load(Ordering::SeqCst)))
    }
}

struct Fixture {
    barrier: Barrier<u8, Clock>,
    end: Instant,
    elapsed: Arc<AtomicBool>,
}

#[fixture]
fn installed() -> Fixture {
    let elapsed = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let end = start + Duration::from_secs(1);
    let barrier = Barrier::new(Clock(start, elapsed.clone()), 7);
    assert_eq!(barrier.pin().err(), Some(Blocked::Frozen));
    barrier
        .publish(barrier.baseline().expect("baseline"), 42, end)
        .expect("install");
    Fixture { barrier, end, elapsed }
}

#[rstest]
fn stale_analysis_cannot_consume_approval(installed: Fixture, #[values(true, false)] freeze: bool) {
    let Fixture { barrier, end, .. } = installed;
    let stale = barrier.pin().expect("analysis");
    let writer = barrier.baseline().expect("stage");
    if freeze {
        barrier.freeze(9).expect("freeze");
        barrier.freeze(8).expect("repeat");
        assert_eq!(barrier.pin().err(), Some(Blocked::Frozen));
        let diagnostic = barrier.baseline().expect("inspect");
        assert_eq!(diagnostic.epoch(), 9);
        assert_eq!(diagnostic.retained(), Some(&42));
    } else {
        barrier
            .publish(barrier.baseline().expect("concurrent update"), 42, end)
            .expect("same bytes");
    }
    assert_eq!(barrier.publish(writer, 1, end), Err(Blocked::Changed));
    assert_eq!(barrier.commit(stale, || panic!("stale reservation")), Err(Blocked::Changed));
}

#[rstest]
fn expired_or_rejected_updates_preserve_previous_generation(installed: Fixture) {
    let Fixture { barrier, end, elapsed } = installed;
    let analysis = barrier.pin().expect("pin");
    assert_eq!(
        barrier.publish(
            barrier.baseline().expect("stage"),
            0,
            end.checked_sub(Duration::from_secs(1)).expect("fixture start")
        ),
        Err(Blocked::Expired)
    );
    assert_eq!(barrier.commit(analysis, || false), Err(Blocked::Refused));
    let pending = barrier.pin().expect("pin");
    elapsed.store(true, Ordering::SeqCst);
    assert_eq!(barrier.commit(pending, || panic!("expired reservation")), Err(Blocked::Expired));
    assert_eq!(barrier.pin().err(), Some(Blocked::Expired));
}

#[rstest]
fn publication_waits_for_the_commit_point(installed: Fixture) {
    let Fixture { barrier, end, .. } = installed;
    let analysis = barrier.pin().expect("pin");
    let writer = barrier.baseline().expect("stage");
    let started = std::sync::Barrier::new(2);
    let committed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _publisher = scope.spawn(|| {
            let _ = started.wait();
            barrier.publish(writer, 43, end).expect("publication");
            assert!(committed.load(Ordering::SeqCst));
        });
        barrier
            .commit(analysis, || {
                let _ = started.wait();
                committed.store(true, Ordering::SeqCst);
                true
            })
            .expect("commit");
    });
    assert_eq!(barrier.pin().expect("published").retained(), Some(&43));
}
