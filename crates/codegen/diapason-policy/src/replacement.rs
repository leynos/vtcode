//! Resolve direct owner permissions against one trusted installation snapshot.
//! No authority record is deserializable from a unit or its input.
use crate::{catalogue::Catalogue, source::Source};
use std::{collections::BTreeMap, num::NonZeroU64};

/// Host principal, including the workspace identity for workspace-owned units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Mandatory administrator control.
    Administrator(NonZeroU64),
    /// Replaceable product defaults only. Runtime invariants stay outside the catalogue.
    Default,
    /// Account in the current installation.
    User(NonZeroU64),
    /// Already trusted workspace.
    Workspace(NonZeroU64),
    /// Session-local additions.
    Session(NonZeroU64),
}

impl Owner {
    fn accepts(self, subject: Self) -> bool {
        match (self, subject) {
            (Self::Default, Self::User(_) | Self::Administrator(_) | Self::Default) => true,
            (Self::Session(_), _) => false,
            _ => self == subject,
        }
    }
}

/// The host supplies a consistent view of the workspace and its trust store.
#[derive(Clone, Copy)]
pub struct Scope {
    /// Current workspace identifier.
    pub workspace: NonZeroU64,
    /// Current revocation epoch.
    pub epoch: u64,
    /// Host time in seconds since the Unix epoch.
    pub now: u64,
}

/// A verified, direct replacement delegation from the target owner.
/// Both digests cover the manifest (including unit ID) and all retained bytes.
#[derive(Clone, Copy)]
pub struct Permission<'a> {
    /// Owner authorizing removal.
    pub issuer: Owner,
    /// Authorized replacement principal.
    pub subject: Owner,
    /// Pinned previous content.
    pub target: &'a str,
    /// Pinned new content.
    pub replacement: &'a str,
    /// Exact workspace.
    pub workspace: NonZeroU64,
    /// Epoch at issuance.
    pub epoch: u64,
    /// Exclusive expiry in Unix seconds.
    pub expires: u64,
}

/// No partial selection is returned on failure.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Missing installation identity or foreign workspace.
    Ownership,
    /// The issuer cannot delegate this replacement to the proposed subject.
    Boundary,
    /// Missing, stale, or mismatched owner permission.
    Permission,
}

/// Select surviving sources in catalogue order. Retain the original catalogue
/// for provenance and pinned dependencies. Compilation, fixture admission and
/// grant checks are independent obligations before publication.
pub fn select<'a, 'p>(
    catalogue: &'a Catalogue,
    scope: Scope,
    mut owner: impl FnMut(&Source) -> Option<Owner>,
    mut permission: impl FnMut(&Source) -> Option<Permission<'p>>,
) -> Result<Vec<&'a Source>, Refusal> {
    let mut active = BTreeMap::new();
    for source in catalogue.sources() {
        let subject = owner(source).ok_or(Refusal::Ownership)?;
        if matches!(subject, Owner::Workspace(id) if id != scope.workspace) {
            return Err(Refusal::Ownership);
        }
        if let Some(target) = source.manifest().target() {
            // Catalogue resolution already checked target ID, digest and order.
            let issuer: Owner = active.remove(target.digest.as_str()).ok_or(Refusal::Ownership)?;
            if !issuer.accepts(subject) {
                return Err(Refusal::Boundary);
            }
            let grant = permission(source).ok_or(Refusal::Permission)?;
            if grant.issuer != issuer
                || grant.subject != subject
                || grant.target != target.digest
                || grant.replacement != source.digest()
                || grant.workspace != scope.workspace
                || grant.epoch != scope.epoch
                || grant.expires <= scope.now
            {
                return Err(Refusal::Permission);
            }
        }
        let _ = active.insert(source.digest(), subject);
    }
    Ok(catalogue.sources().iter().filter(|s| active.contains_key(s.digest())).collect())
}
