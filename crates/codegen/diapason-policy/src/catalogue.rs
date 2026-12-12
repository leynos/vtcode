//! Resolve pinned references before compilation. This step grants no authority.

use crate::source::Source;
use std::collections::{BTreeMap, BTreeSet};

/// Cap aggregate source bytes at 64 times the single-source budget.
pub const MAX_UNITS: usize = 64;

/// Structural reasons for refusing a candidate set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueError {
    /// Too many inputs, including repeated units.
    Limit,
    /// Two snapshots claim the same logical ID.
    DuplicateId,
    /// Two units share a Rego namespace.
    Namespace,
    /// A dependency or replacement has no matching source.
    Missing,
    /// A dependency or replacement names stale content.
    Stale,
    /// Multiple units request replacement of the same target.
    Ambiguous,
    /// The reference graph cannot be ordered.
    Cycle,
}

/// All candidate snapshots in dependency-first order, including replacement targets.
/// The host must separately verify ownership and delegation before activation.
#[derive(Debug)]
pub struct Catalogue(Vec<Source>);

impl Catalogue {
    /// Validate the complete candidate set independent of discovery order.
    pub fn resolve(sources: impl IntoIterator<Item = Source>) -> Result<Self, CatalogueError> {
        let mut units = BTreeMap::new();
        let mut namespaces = BTreeSet::new();
        for source in sources {
            if units.len() == MAX_UNITS {
                return Err(CatalogueError::Limit);
            }
            let manifest = source.manifest();
            let id = manifest.id().clone().into_inner();
            if units.contains_key(&id) {
                return Err(CatalogueError::DuplicateId);
            }
            if !namespaces.insert(manifest.namespace().to_owned()) {
                return Err(CatalogueError::Namespace);
            }
            let _ = units.insert(id, source);
        }
        let mut targets = BTreeSet::new();
        let mut edges = BTreeMap::new();
        for (id, source) in &units {
            let manifest = source.manifest();
            let mut references = BTreeSet::new();
            for (name, pin) in manifest.dependencies() {
                check_pin(&units, name, pin)?;
                let _ = references.insert(name.clone());
            }
            if let Some(target) = manifest.target() {
                let name = target.id.clone().into_inner();
                check_pin(&units, &name, &target.digest)?;
                if !targets.insert(name.clone()) {
                    return Err(CatalogueError::Ambiguous);
                }
                let _ = references.insert(name);
            }
            let _ = edges.insert(id.clone(), references);
        }
        let mut ordered = Vec::with_capacity(units.len());
        while !edges.is_empty() {
            let next = take_ready(&mut edges)?;
            ordered.push(units.remove(&next).ok_or(CatalogueError::Missing)?);
        }
        Ok(Self(ordered))
    }

    /// Inspect the retained sources without reopening any paths.
    pub fn sources(&self) -> &[Source] {
        &self.0
    }
}

fn check_pin(units: &BTreeMap<String, Source>, name: &str, pin: &str) -> Result<(), CatalogueError> {
    let source = units.get(name).ok_or(CatalogueError::Missing)?;
    if source.digest() != pin {
        return Err(CatalogueError::Stale);
    }
    Ok(())
}

// At most MAX_UNITS squared visits. Lexical order breaks ties between ready units.
fn take_ready(edges: &mut BTreeMap<String, BTreeSet<String>>) -> Result<String, CatalogueError> {
    let next = edges
        .iter()
        .find(|(_, refs)| refs.is_empty())
        .map(|(id, _)| id.clone())
        .ok_or(CatalogueError::Cycle)?;
    let _ = edges.remove(&next);
    for refs in edges.values_mut() {
        let _ = refs.remove(&next);
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    fn rejects_cycle_even_if_content_pins_were_valid() {
        let mut edges = BTreeMap::from([
            ("a".into(), BTreeSet::from(["b".into()])),
            ("b".into(), BTreeSet::from(["a".into()])),
        ]);
        assert_eq!(take_ready(&mut edges), Err(CatalogueError::Cycle));
    }
}
