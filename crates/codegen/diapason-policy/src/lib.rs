//! Host reduction of validated policy findings.

mod precedence;
mod reduction;

pub use precedence::Decision;
pub use reduction::{Effect, EffectId, Finding, Profiles, Reduction, ReviewEffects, reduce};

#[cfg(test)]
mod tests;
