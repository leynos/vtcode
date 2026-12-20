//! Exercise byte admission, contention and draining against an independent ledger.
use super::*;
use chrono::Utc;
use diapason_exec_events::{ThreadStartedEvent, projection::EvidenceProvenance};
use proptest::prelude::*;
use rstest::rstest;
use uuid::Uuid;

fn submit(queue: &EventQueue, sequence: u64) {
    let now = Utc::now();
    let event = ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "CANARY".into() });
    queue.observe(&event, ProjectionContext::new(Uuid::new_v4(), sequence, now, now, EvidenceProvenance::Runtime));
}

#[rstest]
fn bounded_and_ordered() -> Result<()> {
    let queue = EventQueue::new(2, 65536, RECORD_BYTES)?;
    let guard = queue.pending.lock();
    submit(&queue, 0);
    drop(guard);
    for n in 1..=3 {
        submit(&queue, n);
    }
    assert_eq!(queue.dropped(), 2);
    let records = queue.batch()?;
    assert_eq!(records.len(), 2);
    for (index, record) in records.iter().enumerate() {
        assert!(!std::str::from_utf8(record)?.contains("CANARY"));
        let value: ThreadEventProjection = serde_json::from_slice(record)?;
        assert_eq!(value.sequence, u64::try_from(index)? + 1);
    }
    submit(&queue, 4);
    assert_eq!(queue.batch()?.len(), 1);
    Ok(())
}

#[rstest]
fn never_queue_partial_json() -> Result<()> {
    let queue = EventQueue::new(1, 16, 16)?;
    submit(&queue, 0);
    assert_eq!(queue.dropped(), 1);
    assert!(queue.batch()?.is_empty());
    Ok(())
}

#[rstest]
#[case(1, 256)]
#[case(16384, 64)]
fn batch_caps(#[case] size: usize, #[case] count: usize) -> Result<()> {
    let queue = EventQueue::new(512, 8 * BATCH_BYTES, RECORD_BYTES)?;
    let data = vec![0; size];
    for _ in 0..=count {
        assert!(queue.enqueue(&data, ByteCount::new(u64::try_from(size)?)));
    }
    assert_eq!(queue.batch()?.len(), count);
    assert_eq!(queue.batch()?.len(), 1);
    Ok(())
}

proptest! {
    #[test]
    fn admission_matches_ledger(actions in prop::collection::vec(0_u16..=1000, 1..200)) {
        let queue = EventQueue::new(6,2048,1000).expect("valid limits");
        let mut ledger = Vec::<usize>::new();
        let data = [0;1000];
        for size in actions {
            if size < 100 {
                let batch = queue.batch().expect("balanced charges");
                prop_assert_eq!(batch.iter().map(|item|item.len()).collect::<Vec<_>>(), &ledger[..]);
                ledger.clear();
            } else {
                let fits = ledger.len()<6 && ledger.iter().sum::<usize>()+usize::from(size)<=2048;
                prop_assert_eq!(queue.enqueue(&data,ByteCount::new(u64::from(size))),fits);
                if fits {ledger.push(usize::from(size));}
            }
            prop_assert_eq!(queue.pending.lock().bytes.used().get(),ledger.iter().sum::<usize>() as u64);
        }
    }
}
