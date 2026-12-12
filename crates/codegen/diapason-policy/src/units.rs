//! Validate a complete set of unit results against host-owned delegations.
//! No output strings or evaluator error messages cross the diagnostic boundary.

use crate::{Effect, EffectId, Finding, Profiles, Reduction, reduce};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_RESULT_BYTES: usize = 256 * 1024;
const MAX_CONTRIBUTIONS: usize = 10_000;

/// The trusted loader supplies exactly one entry per active unit. A missing
/// result represents an evaluator error, timeout or undefined result.
pub struct UnitResult<'a> {
    /// Effect IDs delegated specifically to this unit for this request.
    pub grants: &'a BTreeSet<EffectId>,
    /// A single JSON document, without a transport wrapper.
    pub output: Option<&'a [u8]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema_version: u32,
    findings: Vec<Contribution>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Advise,
    Constrain,
    Deny,
    Grant,
    Review,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contribution {
    kind: Kind,
    rule_id: String,
    reason_code: String,
    node_ids: Vec<u32>,
    #[serde(default, deserialize_with = "require_mask")]
    profile_mask: Option<u64>,
}

fn require_mask<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(de).map(Some)
}

fn identifier(code: &str) -> bool {
    (1..=64).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

impl Contribution {
    fn validate(&self, id: EffectId, unit: &UnitResult<'_>, catalogue: &Profiles) -> Option<Finding> {
        match (self.kind, self.profile_mask) {
            (Kind::Advise, None) => Some(Finding::Advise(id)),
            (Kind::Deny, None) => Some(Finding::Deny(id)),
            (Kind::Review, None) => Some(Finding::Review(id)),
            (Kind::Grant, None) if unit.grants.contains(&id) => Some(Finding::Grant(id)),
            (Kind::Constrain, Some(mask)) if mask != 0 && mask & !catalogue.0 == 0 => {
                Some(Finding::Constrain(id, Profiles::new(mask)))
            }
            _ => None,
        }
    }
}

fn validate_units(units: &[UnitResult<'_>], catalogue: &Profiles) -> Option<Vec<Finding>> {
    if units.is_empty() {
        return None;
    }
    let mut remaining = MAX_RESULT_BYTES;
    let mut contributions = MAX_CONTRIBUTIONS;
    let mut ordered = BTreeMap::new();
    for (index, unit) in units.iter().enumerate() {
        let bytes = unit.output?;
        remaining = remaining.checked_sub(bytes.len())?;
        let mut parser = serde_json::Deserializer::from_slice(bytes);
        let envelope: Envelope = serde_path_to_error::deserialize(&mut parser).ok()?;
        parser.end().ok()?;
        if envelope.schema_version != 1 {
            return None;
        }
        for entry in envelope.findings {
            if !identifier(&entry.rule_id) || !identifier(&entry.reason_code) || entry.node_ids.is_empty() {
                return None;
            }
            contributions = contributions.checked_sub(entry.node_ids.len())?;
            for &node in &entry.node_ids {
                let id = EffectId::try_new(node).ok()?;
                let finding = entry.validate(id, unit, catalogue)?;
                let key = (index, entry.kind, id, entry.profile_mask);
                let _retained = ordered.entry(key).or_insert(finding);
            }
        }
    }
    Some(ordered.into_values().collect())
}

/// Reduce one host-selected generation. Any invalid result invalidates the
/// entire generation for this evaluation. Eligibility never authorizes dispatch.
#[must_use]
pub fn reduce_units(effects: &[Effect], units: &[UnitResult<'_>], catalogue: Profiles) -> Reduction {
    match validate_units(units, &catalogue) {
        Some(findings) => reduce(effects, &findings, catalogue),
        None => reduce(effects, &[Finding::Fault], catalogue),
    }
}
