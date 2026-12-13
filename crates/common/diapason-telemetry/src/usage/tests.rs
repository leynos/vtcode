//! Reference ledger sums independently generated disjoint contributions.
use super::*;
use UsageFrame::{Final, Increment, Snapshot, UncachedInput};
use proptest::prelude::*;
use rstest::rstest;

fn totals(input: u64, output: u64) -> Tokens {
    Tokens {
        input: Some(input),
        output: Some(output),
        ..Tokens::default()
    }
}

#[rstest]
fn retry_with_partial_first_attempt_preserves_known_consumption() {
    let mut ledger = Ledger::default();
    ledger.start();
    ledger.observe(Snapshot(Tokens { input: Some(100), ..Tokens::default() }));
    ledger.start();
    let second = Tokens {
        cache_read: Some(300),
        reasoning: Some(50),
        ..totals(1000, 200)
    };
    for _ in 0..2 {
        ledger.observe(Final(second));
    }
    let result = ledger.finish();
    assert_eq!(result.status(), "partial");
    assert_eq!(result.counts, Tokens { input: Some(1100), ..second });
}

#[rstest]
#[case(Snapshot(totals(2, 0)), Snapshot(totals(1, 1)))]
#[case(Snapshot(totals(2, 0)), Increment(totals(1, 1)))]
#[case(Final(totals(2, 0)), Final(totals(2, 1)))]
#[case(Snapshot(totals(2,0)),Snapshot(Tokens {reasoning:Some(2),..totals(2,1)}))]
#[case(Snapshot(totals(2,0)),Snapshot(Tokens {cache_read:Some(2),cache_write:Some(1),..totals(2,0)}))]
#[case(Increment(totals(2, 0)), Increment(totals(u64::MAX, 0)))]
#[case(UncachedInput(totals(2,0)),UncachedInput(Tokens {cache_read:Some(u64::MAX),..Tokens::default()}))]
fn invalid_attempt_cannot_corrupt_valid_prior_totals(#[case] first: UsageFrame, #[case] last: UsageFrame) {
    let mut ledger = Ledger::default();
    ledger.observe(Final(totals(5, 7)));
    ledger.start();
    ledger.observe(first);
    ledger.observe(last);
    let result = ledger.finish();
    assert_eq!(result.status(), "invalid");
    assert_eq!(result.counts, totals(5, 7));
}

#[rstest]
fn missing_and_zero_are_distinct() {
    let mut ledger = Ledger::default();
    ledger.start();
    assert_eq!(ledger.finish().status(), "unknown");
    let mut ledger = Ledger::default();
    ledger.observe(Final(totals(0, 0)));
    assert_eq!(ledger.finish().status(), "complete");
}

proptest! {
    #[test]
    fn frame_sequences_match_independent_ledger(
        attempts in prop::collection::vec((0_u8..3,prop::collection::vec((0_u64..1000,0_u64..250,0_u64..500,0_u64..100,0_u64..100),1..15)),1..8)
    ) {
        let mut ledger=Ledger::default();
        let mut input=0;
        let mut output=0;
        let mut reads=0;
        let mut writes=0;
        let mut reasoning=0;
        for (mode,frames) in attempts {
            ledger.start();
            let mut prompt=0;
            let mut cached=0;
            let mut created=0;
            let mut generated=0;
            let mut thoughts=0;
            for (uncached,read,visible,write,hidden) in frames {
                prompt+=uncached;
                cached+=read;
                created+=write;
                generated+=visible;
                thoughts+=hidden;
                input+=uncached+read+write;
                output+=visible+hidden;
                reads+=read;
                writes+=write;
                reasoning+=hidden;
                let cumulative=Tokens {cache_read:Some(cached),cache_write:Some(created),reasoning:Some(thoughts),..totals(prompt+cached+created,generated+thoughts)};
                ledger.observe(match mode {
                    0=>Snapshot(cumulative),
                    1=>UncachedInput(Tokens{input:Some(prompt),..cumulative}),
                    _=>Increment(Tokens {cache_read:Some(read),cache_write:Some(write),reasoning:Some(hidden),..totals(uncached+read+write,visible+hidden)}),
                });
            }
            let terminal=Tokens{cache_read:Some(cached),cache_write:Some(created),reasoning:Some(thoughts),..totals(prompt+cached+created,generated+thoughts)};
            for _ in 0..2 {ledger.observe(Final(terminal));}
        }
        let result=ledger.finish();
        prop_assert_eq!(result.status(),"complete");
        prop_assert_eq!(result.counts,Tokens{cache_read:Some(reads),cache_write:Some(writes),reasoning:Some(reasoning),..totals(input,output)});
    }
}
