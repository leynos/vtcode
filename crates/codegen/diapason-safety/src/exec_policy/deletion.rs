//! Recognition and path assessment for workspace-scoped `rm` deletion.
//!
//! The execution policy layer intentionally keeps *authorization* separate
//! from *recognition*: this module answers only whether a command is one
//! supported `rm` invocation and whether every operand stays inside the
//! workspace. Confirmation, approvals, configured deny rules, and sandbox
//! enforcement remain the responsibility of the caller.
//!
//! Recognition (`recognition`) is deliberately strict and fails closed.
//! Target assessment (`assessment`) reuses the workspace containment helpers.

mod assessment;
mod recognition;

#[cfg(test)]
mod tests;

pub use assessment::{DeletionDecision, assess_deletion_targets_with_home};

/// Compatibility entrypoint; execution callers should supply the home directory.
pub async fn assess_deletion_targets(
    operands: &[String],
    working_dir: &std::path::Path,
    workspace_root: &std::path::Path,
) -> DeletionDecision {
    let home = dirs::home_dir();
    assess_deletion_targets_with_home(operands, working_dir, workspace_root, home.as_deref()).await
}
pub use recognition::{
    DeletionCommandSet, DeletionPlan, DeletionRecognition, classify_deletion_commands, recognize_deletion_command,
};
