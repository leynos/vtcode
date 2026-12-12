//! Host reduction of validated policy findings.

#[cfg(target_os = "linux")]
pub mod catalogue;
#[cfg(target_os = "linux")]
pub mod discovery;
pub mod generation;
pub mod manifest;
mod precedence;
mod reduction;
#[cfg(target_os = "linux")]
pub mod replacement;
#[cfg(target_os = "linux")]
pub mod source;
#[cfg(target_os = "linux")]
mod strict_json;
mod units;
#[cfg(target_os = "linux")]
pub mod worktree;
pub use units::{UnitResult, reduce_units};

pub use precedence::Decision;
pub use reduction::{Effect, EffectId, Finding, Profiles, Reduction, ReviewEffects, reduce};

#[cfg(test)]
mod tests;
