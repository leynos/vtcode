//! Closed decision algebra shared with the bounded verifier.

/// Result before approval, budget reservation and one-use dispatch binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// A required result was absent or invalid.
    Fault,
    /// A reachable denial or incompatible sandbox blocks the action.
    Deny,
    /// At least one named obligation remains unresolved.
    Review,
    /// All covered effects may proceed to the final dispatch checks.
    Eligible,
}

pub(crate) const fn classify(fault: bool, denied: bool, review: bool, profiles: u64) -> Decision {
    if fault {
        Decision::Fault
    } else if denied || profiles == 0 {
        Decision::Deny
    } else if review {
        Decision::Review
    } else {
        Decision::Eligible
    }
}

#[cfg(kani)]
#[kani::proof]
fn appending_a_restriction_cannot_create_eligibility() {
    let fault = kani::any();
    let denied = kani::any();
    let review = kani::any();
    let profiles: u64 = kani::any();
    let original = classify(fault, denied, review, profiles);
    let after =
        classify(fault, denied || kani::any::<bool>(), review || kani::any::<bool>(), profiles & kani::any::<u64>());
    if matches!(after, Decision::Eligible) {
        assert!(matches!(original, Decision::Eligible));
        assert!(!fault && !denied && !review && profiles != 0);
    }
    if fault {
        assert!(matches!(after, Decision::Fault));
    }
    if denied && !fault {
        assert!(matches!(after, Decision::Deny));
    }
}
