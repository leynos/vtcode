//! Resolve owner permissions against one trusted installation snapshot.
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

/// Authenticated instruction from the product default owner to one
/// administrator. Distinct from a direct permission to replace a unit.
/// Neither the instruction nor the administrator's decision suffices alone.
#[derive(Clone, Copy)]
pub struct Mandate<'a> {
    /// Administrator authorized to approve this exact change.
    pub administrator: NonZeroU64,
    /// Account permitted to supply the replacement.
    pub user: NonZeroU64,
    /// Digest of the pinned product default.
    pub target: &'a str,
    /// Digest of the proposed user unit.
    pub replacement: &'a str,
    /// Checkout covered by the instruction.
    pub workspace: NonZeroU64,
    /// Host epoch at issuance.
    pub epoch: u64,
    /// Exclusive expiry in Unix seconds.
    pub expires: u64,
}

/// Host-authenticated replacement records. The shape bounds delegation
/// depth to two and excludes cycles by construction. No recursive lookup
/// or implicit right to delegate follows from a direct permission.
#[derive(Clone, Copy)]
pub enum Authority<'a> {
    /// Existing owner-controlled replacement.
    Direct(Permission<'a>),
    /// Product default owner to administrator to user.
    Delegated {
        /// Host trust-store instruction from the product owner.
        mandate: Mandate<'a>,
        /// Independent decision from the named administrator.
        approval: Permission<'a>,
    },
}

/// Both original deadlines remain visible even when the earlier one wins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Delegation {
    /// Principal that exercised the mandate.
    pub administrator: NonZeroU64,
    /// Exclusive Unix deadline of the product owner's instruction.
    pub mandate_expires: u64,
    /// Exclusive Unix deadline of the administrator's decision.
    pub approval_expires: u64,
}

impl<'a> Authority<'a> {
    /// Check the join before selection checks the owner, recipient, digests,
    /// workspace, epoch and effective expiry against live host evidence.
    pub(crate) fn resolve(self) -> Option<(Permission<'a>, Option<Delegation>)> {
        match self {
            Self::Direct(permission) => Some((permission, None)),
            Self::Delegated { mandate, approval } => {
                if approval.issuer != Owner::Administrator(mandate.administrator)
                    || approval.subject != Owner::User(mandate.user)
                    || approval.target != mandate.target
                    || approval.replacement != mandate.replacement
                    || approval.workspace != mandate.workspace
                    || approval.epoch != mandate.epoch
                {
                    return None;
                }
                Some((
                    Permission {
                        issuer: Owner::Default,
                        expires: mandate.expires.min(approval.expires),
                        ..approval
                    },
                    Some(Delegation {
                        administrator: mandate.administrator,
                        mandate_expires: mandate.expires,
                        approval_expires: approval.expires,
                    }),
                ))
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn changing_one_approval_field_breaks_the_chain(
            other in 2u64..=u64::MAX,
            replacement in "[a-z]{1,16}",
        ) {
            let id = NonZeroU64::MIN;
            let foreign = NonZeroU64::new(other).unwrap();
            let mandate = Mandate {
                administrator: id, user: id, workspace: id, epoch: 1,
                target: "old", replacement: &replacement, expires: 12,
            };
            let valid = Permission {
                issuer: Owner::Administrator(id), subject: Owner::User(id),
                workspace: id, epoch: 1, target: "old", replacement: &replacement, expires: 18,
            };
            let accepted = |approval| Authority::Delegated { mandate, approval }.resolve().is_some();
            prop_assert!(accepted(valid));
            for changed in [
                Permission { issuer: Owner::User(id), ..valid },
                Permission { issuer: Owner::Administrator(foreign), ..valid },
                Permission { subject: Owner::Administrator(id), ..valid },
                Permission { subject: Owner::User(foreign), ..valid },
                Permission { workspace: foreign, ..valid },
                Permission { epoch: other, ..valid },
                Permission { target: "different", ..valid },
                Permission { replacement: "", ..valid },
            ] {
                prop_assert!(!accepted(changed));
            }
        }
    }
}
