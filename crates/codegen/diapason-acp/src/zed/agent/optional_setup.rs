//! Optional integrations attached to an ACP workspace tool registry.
use diapason_config::DiapasonConfig;
use diapason_core::tools::registry::ToolRegistry as CoreToolRegistry;

mod background_restore;
mod mcp;
mod outcomes;
mod subagents;

pub(super) use mcp::{
    AcpMcpClientAttacher, DefaultAcpMcpClientAttacher, attach_acp_mcp_client, effective_acp_mcp_config,
};
pub(in crate::zed::agent) use outcomes::{
    OptionalSetupFailure, OptionalSetupOutcome, OptionalWorkspaceSetupOutcomes, report_optional_setup_outcome,
    report_optional_workspace_setup_outcomes,
};
pub(in crate::zed::agent) use subagents::{
    AcpSubagentControllerAttacher, AcpSubagentControllerSetup, DefaultAcpSubagentControllerAttacher,
    attach_acp_subagent_controller, effective_acp_subagent_concurrency, migrate_resumed_session_background_owners,
    restore_acp_session_background_subagents, restore_workspace_background_subagents,
};

/// Operation label for every optional-component log event.
const OPTIONAL_SETUP_OPERATION: &str = "optional_component_setup";

pub(super) fn configure_acp_tool_call_limits(registry: &CoreToolRegistry, vt_cfg: Option<&DiapasonConfig>) {
    let Some(harness) = vt_cfg.map(|config| &config.agent.harness) else {
        return;
    };
    let safety_gateway = registry.safety_gateway();
    let max_per_session = harness
        .max_tool_calls_per_session
        .unwrap_or_else(|| safety_gateway.max_per_session());
    safety_gateway.set_limits(harness.max_tool_calls_per_turn, max_per_session);
}

#[cfg(test)]
#[path = "optional_setup/tests.rs"]
mod tests;
