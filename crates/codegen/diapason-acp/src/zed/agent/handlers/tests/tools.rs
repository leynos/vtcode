//! ACP tool execution, authorization, and output projection tests.
use super::*;

/// The wire fixtures answer a named safety review with an explicit one-call
/// grant. Returning this option exercises the same ACP decision as a client.
pub(super) fn allow_once_review(request: acp::RequestPermissionRequest) -> acp::RequestPermissionResponse {
    assert_eq!(request.options.len(), 4, "named review must offer the normal ACP decisions");
    acp::RequestPermissionResponse::new(acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
        crate::reports::TOOL_PERMISSION_ALLOW_OPTION_ID,
    )))
}

mod apply_patch;
mod baseten_usage;
mod buffered_usage;
mod command_arguments;
mod exec_command_wire;
mod observability;
mod read_file_certification;
mod read_file_version;
mod streamed_audit;
mod task_plan;
mod terminal_create_wire;
mod write_ahead_checkpoint;
