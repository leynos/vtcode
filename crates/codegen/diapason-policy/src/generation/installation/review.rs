//! Compare authorized inventories without exposing module or data contents.

use super::Installed;
use crate::manifest::UnitId;
use crate::replacement::{Delegation, Owner, Refusal};
use std::collections::BTreeMap;
use std::num::NonZeroU64;

/// A verified replacement edge. The source digest identifies its subject unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authorization {
    /// Intermediate decision and original deadlines for a delegated change.
    pub delegation: Option<Delegation>,
    /// Principal that permitted removal of the target.
    pub issuer: Owner,
    /// Pinned digest of the unit being superseded.
    pub target: String,
    /// Workspace to which the permission applies.
    pub workspace: NonZeroU64,
    /// Host revocation epoch at issuance.
    pub epoch: u64,
    /// Exclusive Unix expiry in seconds.
    pub expires: u64,
}

/// One source, including any authority used to supersede another source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Exact bytes the host verified.
    pub digest: &'a str,
    /// Installation principal responsible for the source.
    pub owner: Owner,
    /// False when another unit supersedes this source.
    pub active: bool,
    /// Present only for a verified replacement.
    pub replaces: Option<&'a Authorization>,
}

/// The absence of a side denotes addition or removal.
#[derive(Debug, PartialEq, Eq)]
pub struct Change<'a> {
    /// State retained by the baseline.
    pub before: Option<Entry<'a>>,
    /// State that will become effective on successful publication.
    pub after: Option<Entry<'a>>,
}

/// Changed units in stable logical ID order. A grant renewal is a change
/// even when the source bytes and the target digest are unchanged.
pub type Changes<'a> = BTreeMap<&'a UnitId, Change<'a>>;

impl Installed {
    fn entries(&self) -> Result<BTreeMap<&UnitId, Entry<'_>>, Refusal> {
        self.inventory
            .catalogue()
            .sources()
            .iter()
            .map(|source| {
                let digest = source.digest();
                let entry = Entry {
                    digest,
                    owner: self.inventory.owner(source).ok_or(Refusal::Ownership)?,
                    active: self.active.contains(digest),
                    replaces: self.permissions.get(digest),
                };
                Ok((source.manifest().id(), entry))
            })
            .collect()
    }

    pub(super) fn changes<'a>(&'a self, baseline: Option<&'a Self>) -> Result<Changes<'a>, Refusal> {
        let mut changes: Changes<'a> = baseline
            .map(Self::entries)
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|(id, entry)| (id, Change { before: Some(entry), after: None }))
            .collect();
        for (id, entry) in self.entries()? {
            changes.entry(id).or_insert(Change { before: None, after: None }).after = Some(entry);
        }
        changes.retain(|_, change| change.before != change.after);
        Ok(changes)
    }
}
