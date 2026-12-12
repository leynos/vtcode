//! Invalid evaluator output cannot authorize an operation.
use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use proptest::prelude::*;
use rstest::rstest;
use std::collections::BTreeSet;

const GRANT: &[u8] =
    br#"{"schema_version":1,"findings":[{"rule_id":"a","kind":"grant","node_ids":[1],"reason_code":"trusted"}]}"#;

fn decision(output: Option<&[u8]>, delegated: bool) -> Decision {
    let Ok(id) = EffectId::try_new(1) else {
        return Decision::Fault;
    };
    let grants = if delegated {
        BTreeSet::from([id])
    } else {
        BTreeSet::new()
    };
    let units = [UnitResult { grants: &grants, output }];
    reduce_units(&[Effect::Known(id)], &units, Profiles::new(1)).decision
}

#[rstest]
#[case(None)]
#[case(Some::<&[u8]>(b"{}"))]
#[case(Some::<&[u8]>(br#"{"schema_version":2,"findings":[]}"#))]
#[case(Some::<&[u8]>(br#"{"schema_version":1,"findings":[]}{}"#))]
#[case(Some::<&[u8]>(br#"{"schema_version":1,"findings":[],"authority":"system"}"#))]
#[case(Some::<&[u8]>(
    br#"{"schema_version":1,"findings":[{"rule_id":"a","kind":"review","node_ids":[2],"reason_code":"unknown"}]}"#
))]
#[case(Some::<&[u8]>(br#"{"schema_version":1,"findings":[{"rule_id":"a","kind":"grant","node_ids":[1],"reason_code":"x","profile_mask":null}]}"#))]
#[case(Some::<&[u8]>(br#"{"schema_version":1,"findings":[{"rule_id":"a","kind":"constrain","node_ids":[1],"reason_code":"x","profile_mask":2}]}"#))]
fn invalid_result_faults(#[case] bytes: Option<&[u8]>) {
    assert_eq!(decision(bytes, true), Decision::Fault);
}

#[rstest]
fn authority_belongs_to_the_host() {
    assert_eq!(decision(Some(GRANT), true), Decision::Eligible);
    assert_eq!(decision(Some(GRANT), false), Decision::Fault);
    assert_eq!(decision(Some(br#"{"schema_version":1,"findings":[]}"#), false), Decision::Review);
    let id = EffectId::try_new(1).unwrap();
    let grants = BTreeSet::from([id]);
    let units = [
        UnitResult { grants: &grants, output: Some(GRANT) },
        UnitResult { grants: &grants, output: None },
    ];
    assert_eq!(reduce_units(&[Effect::Known(id)], &units, Profiles::new(1)).decision, Decision::Fault);
    assert_eq!(reduce_units(&[Effect::Known(id)], &[], Profiles::new(1)).decision, Decision::Fault);
}

proptest! {
    #[test]
    fn partial_grant_never_passes(prefix in 0..GRANT.len()) {
        prop_assert_eq!(decision(GRANT.get(..prefix),true),Decision::Fault);
    }
}
