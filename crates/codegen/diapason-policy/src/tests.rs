//! Reduction tests for host-validated effect sets.
use super::*;
use proptest::prelude::*;
use rstest::rstest;

fn id(value: u32) -> EffectId {
    EffectId::try_new(value).unwrap()
}

#[rstest]
#[case(vec![], Decision::Review)]
#[case(vec![Finding::Advise(id(1))], Decision::Review)]
#[case(vec![Finding::Grant(id(1))], Decision::Eligible)]
#[case(vec![Finding::Grant(id(1)), Finding::Review(id(1))], Decision::Review)]
#[case(vec![Finding::Deny(id(1)), Finding::Review(id(1))], Decision::Deny)]
#[case(vec![Finding::Grant(id(2))], Decision::Fault)]
#[case(vec![Finding::Fault, Finding::Deny(id(1))], Decision::Fault)]
fn precedence(#[case] findings: Vec<Finding>, #[case] expected: Decision) {
    let result = reduce(&[Effect::Known(id(1))], &findings, Profiles::new(3));
    pretty_assertions::assert_eq!(result.decision, expected);
}

#[test]
fn missing_evidence_cannot_be_vacuously_covered() {
    for effects in [vec![], vec![Effect::Known(id(1)); 2]] {
        assert_eq!(reduce(&effects, &[], Profiles::new(1)).decision, Decision::Fault);
    }
    let result = reduce(&[Effect::Opaque(id(1))], &[Finding::Grant(id(1))], Profiles::new(1));
    assert_eq!(result.decision, Decision::Review);
}

#[test]
fn constraints_on_distinct_effects_must_share_a_profile() {
    let result = reduce(
        &[Effect::Known(id(1)), Effect::Known(id(2))],
        &[
            Finding::Constrain(id(1), Profiles::new(1)),
            Finding::Constrain(id(2), Profiles::new(2)),
        ],
        Profiles::new(3),
    );
    assert_eq!(result.decision, Decision::Deny);
}

proptest! {
    #[test]
    fn intersection_is_order_independent(host: u64, a: u64, b: u64) {
        let effects = [Effect::Known(id(1))];
        let mut findings = [
            Finding::Grant(id(1)),
            Finding::Constrain(id(1), Profiles::new(a)),
            Finding::Constrain(id(1), Profiles::new(b)),
        ];
        let result = reduce(&effects, &findings, Profiles::new(host));
        findings.reverse();
        prop_assert_eq!(result.profiles, Profiles::new(host & a & b));
        prop_assert_eq!(result, reduce(&effects, &findings, Profiles::new(host)));
    }
}
