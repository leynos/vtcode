//! Stage one complete Linux policy inventory before publishing any of it.
//! The host supplies trusted directory handles, authority records and the
//! isolated compiler. Units cannot assert any of those properties themselves.

pub mod review;
use super::{Barrier, Blocked};
use crate::discovery::{Candidates, DiscoveryError, Root};
use crate::replacement::{Authority, Permission, Refusal, Scope, select};
use crate::source::Source;
use monotony::MonotonicClock;
use review::{Authorization, Changes};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

/// The complete source inventory and the surviving unit digests.
pub struct Installed {
    inventory: Candidates,
    active: BTreeSet<String>,
    permissions: BTreeMap<String, Authorization>,
}

impl Installed {
    /// Include superseded sources for provenance and dependency inspection.
    pub fn inventory(&self) -> &Candidates {
        &self.inventory
    }

    /// Iterate in catalogue order, excluding authorized replacement targets.
    pub fn active(&self) -> impl Iterator<Item = &Source> {
        self.inventory
            .catalogue()
            .sources()
            .iter()
            .filter(|source| self.active.contains(source.digest()))
    }
}

/// The host decides how to handle a failed update before staging begins.
#[derive(Clone, Copy)]
pub enum Update {
    /// The previous installation remains authoritative if staging fails.
    Optional,
    /// Revocation or mandatory-source failures block all new reservations.
    Required,
}

/// One host trust snapshot. Capture the monotonic instant immediately before
/// sampling Unix time. Include all non-replacement expiries in the deadline.
pub struct Trust {
    /// Host identity of the checkout being evaluated.
    pub workspace: NonZeroU64,
    /// Revocation epoch from the same trust store as the permissions.
    pub epoch: u64,
    /// Start of the host time sample, measured by the barrier clock.
    pub sampled: Instant,
    /// Time elapsed since the Unix epoch, including fractional seconds.
    pub unix_time: Duration,
    /// Exclusive deadline for all other host authority.
    pub deadline: Instant,
}

/// A failure at any stage discards the whole candidate.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    /// The source inventory could not be loaded or resolved.
    Discovery(DiscoveryError),
    /// No units were present in the supplied roots.
    Empty,
    /// The host could not authorize the proposed selection.
    Authority(Refusal),
    /// The isolated verifier rejected at least one retained source.
    Validation(E),
    /// The barrier rejected the generation or its time sample.
    Publication(Blocked),
}

impl<C: MonotonicClock> Barrier<Installed, C> {
    /// Stage a complete inventory, including every required administrator
    /// root. The verifier must compile and replay the supplied retained bytes
    /// in isolation and validate any additional host requirements.
    pub fn install<'p, E>(
        &self,
        update: Update,
        trust: Trust,
        roots: &[Root<'_>],
        mut permission: impl FnMut(&Source) -> Option<Permission<'p>>,
        verify: impl FnMut(&Source) -> Result<(), E>,
        review: impl FnOnce(&Changes<'_>) -> bool,
    ) -> Result<(), Failure<E>> {
        self.install_with_authority(
            update,
            trust,
            roots,
            |source| permission(source).map(Authority::Direct),
            verify,
            review,
        )
    }

    /// Stage the same complete inventory as [Self::install] with direct or
    /// delegated replacement authority. Supply authenticated records from
    /// the same host trust snapshot, never values supplied by a policy unit.
    pub fn install_with_authority<'p, E>(
        &self,
        update: Update,
        trust: Trust,
        roots: &[Root<'_>],
        permission: impl FnMut(&Source) -> Option<Authority<'p>>,
        verify: impl FnMut(&Source) -> Result<(), E>,
        review: impl FnOnce(&Changes<'_>) -> bool,
    ) -> Result<(), Failure<E>> {
        let baseline = self.baseline().map_err(Failure::Publication)?;
        if trust.epoch > baseline.epoch() {
            self.freeze(trust.epoch).map_err(Failure::Publication)?;
            return Err(Failure::Publication(Blocked::Changed));
        }
        if trust.epoch < baseline.epoch() {
            return Err(Failure::Publication(Blocked::Changed));
        }
        if matches!(update, Update::Optional) {
            self.live(&baseline).map_err(Failure::Publication)?;
        }
        let result = (|| {
            if trust.sampled > self.clock.now() {
                return Err(Failure::Publication(Blocked::Changed));
            }
            let (generation, deadline) = stage(&trust, roots, permission, verify)?;
            if !review(&generation.changes(baseline.retained()).map_err(Failure::Authority)?) {
                return Err(Failure::Publication(Blocked::Refused));
            }
            self.publish(baseline, generation, deadline).map_err(Failure::Publication)
        })();
        if result.is_err() && matches!(update, Update::Required) {
            self.freeze(trust.epoch).map_err(Failure::Publication)?;
        }
        result
    }
}

fn stage<'p, E>(
    trust: &Trust,
    roots: &[Root<'_>],
    mut permission: impl FnMut(&Source) -> Option<Authority<'p>>,
    mut verify: impl FnMut(&Source) -> Result<(), E>,
) -> Result<(Installed, Instant), Failure<E>> {
    let inventory = Candidates::discover(roots).map_err(Failure::Discovery)?;
    let catalogue = inventory.catalogue();
    if catalogue.sources().is_empty() {
        return Err(Failure::Empty);
    }
    let scope = Scope {
        workspace: trust.workspace,
        epoch: trust.epoch,
        now: trust.unix_time.as_secs(),
    };
    let mut deadline = trust.deadline;
    let mut permissions = BTreeMap::new();
    let selected = select(
        catalogue,
        scope,
        |source| inventory.owner(source),
        |source| {
            let (record, delegation) = permission(source)?.resolve()?;
            let remaining = Duration::from_secs(record.expires).checked_sub(trust.unix_time)?;
            deadline = deadline.min(trust.sampled.checked_add(remaining)?);
            let _ = permissions.insert(
                source.digest().to_owned(),
                Authorization {
                    delegation,
                    issuer: record.issuer,
                    target: record.target.to_owned(),
                    workspace: record.workspace,
                    epoch: record.epoch,
                    expires: record.expires,
                },
            );
            Some(record)
        },
    )
    .map_err(Failure::Authority)?;
    let active = selected.iter().map(|source| source.digest().to_owned()).collect();
    for source in catalogue.sources() {
        verify(source).map_err(Failure::Validation)?;
    }
    Ok((Installed { inventory, active, permissions }, deadline))
}
