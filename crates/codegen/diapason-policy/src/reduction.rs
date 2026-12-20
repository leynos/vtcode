use crate::precedence::{Decision, classify};
use nutype::nutype;
use std::collections::{BTreeMap, BTreeSet};
use the_newtype::Newtype;

/// One reachable action or effect in a host-normalized request.
#[nutype(validate(greater = 0), derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord))]
pub struct EffectId(u32);

#[allow(clippy::expl_impl_clone_on_copy, reason = "newt-hype generates both implementations")]
mod profile_mask {
    newt_hype::base_newtype!(Mask);
}

/// Bit set of concrete host profiles that enforce all required constraints.
/// A bit has meaning only within one request's authenticated catalogue.
pub type Profiles = profile_mask::Mask<u64>;

/// Distinct actions after reachability filtering by the host.
#[derive(Clone, Copy, Debug)]
pub enum Effect {
    /// All relevant effects have been enumerated.
    Known(EffectId),
    /// Incomplete evidence always requires review.
    Opaque(EffectId),
}

/// Host-validated contributions. Module output must never deserialize directly
/// into this type. A grant requires verified delegation for the exact effect.
#[derive(Clone, Copy, Debug)]
pub enum Finding {
    /// A missing unit, invalid contribution or evaluator failure.
    Fault,
    /// Unconditional prohibition of the named effect.
    Deny(EffectId),
    /// Request explicit review of the named effect.
    Review(EffectId),
    /// Cover one effect under a verified delegation.
    Grant(EffectId),
    /// Require a profile in this set for the entire operation.
    Constrain(EffectId, Profiles),
    /// Informational finding without authority.
    Advise(EffectId),
}

/// Canonically ordered effects needing review, prior to any approval binding.
#[derive(Debug, PartialEq, Eq, Newtype)]
pub struct ReviewEffects(pub BTreeSet<EffectId>);

/// Intermediate result with no dispatch authority.
#[derive(Debug, PartialEq, Eq)]
pub struct Reduction {
    /// Strongest applicable outcome.
    pub decision: Decision,
    /// Intersection of the host and policy profile sets.
    pub profiles: Profiles,
    /// Uncovered, opaque or explicitly reviewable effects.
    pub reviews: ReviewEffects,
}

#[derive(Default)]
struct Coverage {
    granted: bool,
    review: bool,
}

impl Finding {
    fn target(self) -> Option<EffectId> {
        match self {
            Self::Fault => None,
            Self::Deny(id) | Self::Review(id) | Self::Grant(id) | Self::Constrain(id, _) | Self::Advise(id) => Some(id),
        }
    }
}

/// Reduce reachable effects for one generation. An empty slice is missing
/// evidence. A separately proven no-effect operation must bypass this path.
#[must_use]
pub fn reduce(effects: &[Effect], findings: &[Finding], mut profiles: Profiles) -> Reduction {
    let mut coverage = BTreeMap::new();
    let mut fault = effects.is_empty() || effects.len() > 10_000;
    let mut denied = false;
    for effect in effects.iter().take(10_000) {
        let (id, review) = match *effect {
            Effect::Known(id) => (id, false),
            Effect::Opaque(id) => (id, true),
        };
        let state = Coverage { granted: false, review };
        fault |= coverage.insert(id, state).is_some();
    }
    for finding in findings {
        let Some(state) = finding.target().and_then(|id| coverage.get_mut(&id)) else {
            fault = true;
            continue;
        };
        match *finding {
            Finding::Deny(_) => denied = true,
            Finding::Review(_) => state.review = true,
            Finding::Grant(_) => state.granted = true,
            Finding::Constrain(_, mask) => profiles.0 &= mask.0,
            Finding::Advise(_) | Finding::Fault => {}
        }
    }
    let reviews = ReviewEffects(
        coverage
            .into_iter()
            .filter_map(|(id, state)| (state.review || !state.granted).then_some(id))
            .collect(),
    );
    Reduction {
        decision: classify(fault, denied, !reviews.0.is_empty(), profiles.0),
        profiles,
        reviews,
    }
}
