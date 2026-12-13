//! Terminal monetary evidence for one logical inference, including retries.
//! The owner supplies whole-operation totals. Token subsets are never charges.
use opentelemetry::{KeyValue, trace::Span};
use uuid::Uuid;

/// Three uppercase ASCII letters. Callers must verify the source currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Currency([u8; 3]);

impl Currency {
    /// The sole currency exported by the USD metric.
    pub const USD: Self = Self(*b"USD");

    /// Reject missing or malformed units without guessing a default.
    pub fn parse(code: &str) -> Option<Self> {
        let bytes: [u8; 3] = code.as_bytes().try_into().ok()?;
        bytes.iter().all(u8::is_ascii_uppercase).then_some(Self(bytes))
    }
}

/// A verified subtotal in billionths of a currency unit. Opaque identifiers
/// refer to records held by the caller, never raw account or deployment names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Charge {
    /// Non-negative fixed-point subtotal, including all known attempts.
    pub nanos: u64,
    /// Unit declared by the billing source.
    pub currency: Currency,
    /// True only if the amount covers the entire operation.
    pub complete: bool,
    /// Reference to the supporting evidence set.
    pub evidence_id: Uuid,
    /// Reference to the billing model.
    pub pricing_model_id: Uuid,
    /// Price table used for an estimate, or a provider-supplied revision.
    pub revision: Option<Uuid>,
}

/// Overlapping whole-operation sources, never independent contributions.
#[derive(Default, Debug, Clone, Copy)]
pub struct CostEvidence {
    /// Prefer the provider even for non-USD charges or incomplete coverage.
    pub reported: Option<Charge>,
    /// Estimates require an identifiable pricing-table revision.
    pub estimated: Option<Charge>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Selected {
    pub(crate) basis: &'static str,
    pub(crate) charge: Charge,
}

impl CostEvidence {
    pub(crate) fn select(self) -> Option<Selected> {
        if let Some(charge) = self.reported {
            return Some(Selected { basis: "provider_reported", charge });
        }
        let charge = self.estimated?;
        let _revision = charge.revision?;
        Some(Selected { basis: "estimated", charge })
    }
}

pub(crate) fn annotate(span: &mut impl Span, selected: Option<Selected>) {
    let Some(Selected { basis, charge }) = selected else {
        span.set_attribute(KeyValue::new("diapason.cost.completeness", "unknown"));
        return;
    };
    let currency = String::from_utf8_lossy(&charge.currency.0).into_owned();
    for attribute in [
        KeyValue::new("diapason.cost.completeness", if charge.complete { "complete" } else { "partial" }),
        KeyValue::new("diapason.cost.basis", basis),
        KeyValue::new("diapason.cost.currency", currency),
        KeyValue::new("diapason.cost.nanos", charge.nanos.to_string()),
        KeyValue::new("diapason.cost.evidence_id", charge.evidence_id.to_string()),
        KeyValue::new("diapason.cost.pricing_model_id", charge.pricing_model_id.to_string()),
    ] {
        span.set_attribute(attribute);
    }
    if let Some(revision) = charge.revision {
        span.set_attribute(KeyValue::new("diapason.cost.revision", revision.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn selection_never_sums_or_converts_amounts(reported in any::<u64>(), estimate in any::<u64>()) {
            let charge = Charge {
                nanos: reported,
                currency: Currency::USD,
                complete: true,
                evidence_id: Uuid::from_u128(1),
                pricing_model_id: Uuid::from_u128(2),
                revision: None,
            };
            let mut evidence = CostEvidence {reported: None, estimated:Some(Charge { nanos: estimate, ..charge })};
            prop_assert!(evidence.select().is_none());
            evidence.reported = Some(charge);
            prop_assert_eq!(evidence.select().unwrap().charge,charge);
            evidence.estimated.as_mut().unwrap().revision = Some(Uuid::from_u128(3));
            prop_assert_eq!(evidence.select().unwrap().charge,charge);
            evidence.reported = None;
            prop_assert_eq!(evidence.select().unwrap().charge.nanos,estimate);
        }
    }
}
