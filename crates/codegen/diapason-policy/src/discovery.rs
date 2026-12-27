//! Discover offline candidates beneath host-supplied, already trusted Linux
//! directory descriptors. No ambient configuration or working directory is read.

use crate::catalogue::{Catalogue, CatalogueError, MAX_UNITS};
use crate::replacement::Owner;
use crate::source::{Source, SourceError, open};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{Dir, OFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

/// The host chooses which roots to open. Omit an untrusted workspace entirely.
/// Administrator roots must match a non-empty, host-pinned inventory exactly.
pub enum Root<'a> {
    /// Host-pinned product defaults eligible for explicit replacement.
    Defaults(BorrowedFd<'a>, &'a BTreeSet<String>),
    /// Managed installation, directory and expected source digests.
    Administrator(NonZeroU64, BorrowedFd<'a>, &'a BTreeSet<String>),
    /// Account and its policies.d directory.
    User(NonZeroU64, BorrowedFd<'a>),
    /// Explicitly opted-in workspace and its policies.d directory.
    TrustedWorkspace(NonZeroU64, BorrowedFd<'a>),
}

/// A policy directory pinned relative to a host-selected parent. A caller
/// must explicitly select a workspace before any workspace files are read.
pub struct PolicyDirectory {
    principal: NonZeroU64,
    directory: OwnedFd,
    kind: DirectoryKind,
}

enum DirectoryKind {
    User,
    Workspace,
}

impl PolicyDirectory {
    /// Open an explicitly configured account's required policies.d directory.
    pub fn user(principal: NonZeroU64, config: impl AsFd) -> Result<Self, DiscoveryError> {
        Ok(Self {
            principal,
            directory: open(config, "policies.d", OFlags::RDONLY | OFlags::DIRECTORY)?,
            kind: DirectoryKind::User,
        })
    }

    /// Open a trusted checkout's required policy directory using the migration layout.
    pub fn trusted_workspace(principal: NonZeroU64, checkout: impl AsFd) -> Result<Self, DiscoveryError> {
        Ok(Self {
            principal,
            directory: open(checkout, ".vtcode/policies.d", OFlags::RDONLY | OFlags::DIRECTORY)?,
            kind: DirectoryKind::Workspace,
        })
    }

    /// Retain the source class and principal selected at open time.
    pub fn root(&self) -> Root<'_> {
        match self.kind {
            DirectoryKind::User => Root::User(self.principal, self.directory.as_fd()),
            DirectoryKind::Workspace => Root::TrustedWorkspace(self.principal, self.directory.as_fd()),
        }
    }
}

/// A discovery failure rejects the whole candidate set without exposing paths.
#[derive(Debug, PartialEq, Eq)]
pub enum DiscoveryError {
    /// Too many roots or units.
    Limit,
    /// A directory or unit could not be admitted.
    Source(SourceError),
    /// Managed inventory is empty, missing, modified or extended.
    Inventory,
    /// The combined set failed reference or identity checks.
    Catalogue(CatalogueError),
}

impl From<SourceError> for DiscoveryError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

/// Immutable ownership evidence for one set of retained bytes. Discovery
/// alone cannot authorize replacement, activation or command execution.
#[derive(Debug)]
pub struct Candidates {
    catalogue: Catalogue,
    owners: BTreeMap<String, Owner>,
}

impl Candidates {
    /// Load immediate children in lexical order, then resolve dependencies
    /// across all roots. Never allow a later root to shadow an earlier unit.
    pub fn discover(roots: &[Root<'_>]) -> Result<Self, DiscoveryError> {
        if roots.len() > MAX_UNITS {
            return Err(DiscoveryError::Limit);
        }
        let mut sources = Vec::new();
        let mut owners = BTreeMap::new();
        for root in roots {
            let (owner, directory, pins) = match *root {
                Root::Defaults(fd, inventory) => (Owner::Default, fd, Some(inventory)),
                Root::Administrator(id, fd, inventory) => (Owner::Administrator(id), fd, Some(inventory)),
                Root::User(id, fd) => (Owner::User(id), fd, None),
                Root::TrustedWorkspace(id, fd) => (Owner::Workspace(id), fd, None),
            };
            let names = children(directory, MAX_UNITS - sources.len())?;
            if pins.is_some_and(|inventory| inventory.is_empty() || inventory.len() != names.len()) {
                return Err(DiscoveryError::Inventory);
            }
            for name in names {
                let source = Source::load(open(directory, &name, OFlags::RDONLY | OFlags::DIRECTORY)?)?;
                if pins.is_some_and(|inventory| !inventory.contains(source.digest())) {
                    return Err(DiscoveryError::Inventory);
                }
                if owners.insert(source.digest().to_owned(), owner).is_some() {
                    return Err(DiscoveryError::Catalogue(CatalogueError::DuplicateId));
                }
                sources.push(source);
            }
        }
        let catalogue = Catalogue::resolve(sources).map_err(DiscoveryError::Catalogue)?;
        Ok(Self { catalogue, owners })
    }

    /// Dependency-first candidates, including replacement targets.
    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// Resolve the principal bound to these exact bytes for replacement checks.
    pub fn owner(&self, source: &Source) -> Option<Owner> {
        self.owners.get(source.digest()).copied()
    }
}

fn children(root: BorrowedFd<'_>, remaining: usize) -> Result<BTreeSet<String>, DiscoveryError> {
    // Open a fresh file description so repeated scans never share a directory offset.
    let fd = open(root, ".", OFlags::RDONLY | OFlags::DIRECTORY)?;
    let mut directory = Dir::new(fd).map_err(|_error| SourceError::Io)?;
    let mut names = BTreeSet::new();
    for entry in &mut directory {
        let entry = entry.map_err(|_error| SourceError::Io)?;
        let name = entry.file_name().to_str().map_err(|_error| SourceError::Entries)?;
        if matches!(name, "." | "..") {
            continue;
        }
        if names.len() == remaining {
            return Err(DiscoveryError::Limit);
        }
        if !names.insert(name.to_owned()) {
            return Err(SourceError::Entries.into());
        }
    }
    Ok(names)
}
