//! Behaviour at the host reduction boundary.
#![allow(clippy::unwrap_used, reason = "the test uses fixed valid effect IDs")]
use diapason_policy::{Decision, Effect, EffectId, Finding, Profiles, reduce};
use rstest::fixture;
use rstest_bdd_macros::{given, scenario, then, when};

struct Findings(Vec<Finding>);

#[fixture]
fn findings() -> Findings {
    Findings(Vec::new())
}

fn id() -> EffectId {
    EffectId::try_new(1).unwrap()
}

#[given("a reachable effect with a delegated grant")]
fn granted(findings: &mut Findings) {
    findings.0.push(Finding::Grant(id()));
}

#[when("a second unit denies the same effect")]
fn denied(findings: &mut Findings) {
    findings.0.push(Finding::Deny(id()));
}

#[then("the result is denied")]
fn outcome(findings: &Findings) {
    let effect = Effect::Known(id());
    let result = reduce(&[effect], &findings.0, Profiles::new(1));
    googletest::assert_that!(result.decision, googletest::prelude::eq(Decision::Deny));
}

#[scenario(path = "tests/reduction.feature")]
fn denial_dominates(#[from(findings)] _findings: Findings) {}
