//! Host reduction of validated policy findings.

pub mod manifest;
mod precedence;
mod reduction;
mod units;
pub use units::{UnitResult, reduce_units};

pub use precedence::Decision;
pub use reduction::{Effect, EffectId, Finding, Profiles, Reduction, ReviewEffects, reduce};

#[cfg(test)]
mod tests;
