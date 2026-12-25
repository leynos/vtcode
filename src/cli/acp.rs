//! Agent Legibility: ACP dispatch
//! Entrypoint: handle_acp_command
//! Common changes: Pass the session configuration to the selected adapter.
//! Constraints: Keep protocol stdout free of terminal output.
//! Verify: cargo nextest run --locked -p diapason --bin diapason dispatch::commands::

//! Validates ACP command configuration and launches the selected protocol adapter.
use anyhow::{Result, bail};
use diapason::acp::{StandardAcpAdapter, ZedAcpAdapter};
use diapason_core::cli::args::AgentClientProtocolTarget;
use diapason_core::config::AgentClientProtocolTransport;
use diapason_core::core::interfaces::acp::{AcpClientAdapter, AcpLaunchParams};

use crate::startup::StartupContext;

pub async fn handle_acp_command(startup: &StartupContext, target: AgentClientProtocolTarget) -> Result<()> {
    handle_acp_command_with_adapters(startup, target, &ZedAcpAdapter, &StandardAcpAdapter).await
}

pub(super) async fn handle_acp_command_with_adapters(
    startup: &StartupContext,
    target: AgentClientProtocolTarget,
    zed: &dyn AcpClientAdapter,
    standard: &dyn AcpClientAdapter,
) -> Result<()> {
    let vt_cfg = &startup.config;
    let params = AcpLaunchParams::new(&startup.agent_config, vt_cfg, startup.stores.optional_config())
        .with_skip_confirmations(startup.skip_confirmations);

    if !vt_cfg.acp.enabled {
        bail!(
            "Agent Client Protocol integration is disabled. Enable it via [acp] in config.toml or set DIAPASON_ACP_ENABLED=1."
        );
    }

    match target {
        AgentClientProtocolTarget::Zed => {
            if !vt_cfg.acp.zed.enabled {
                bail!(
                    "Zed integration is disabled. Enable it via [acp.zed] in config.toml or set DIAPASON_ACP_ZED_ENABLED=1."
                );
            }

            if vt_cfg.acp.zed.transport != AgentClientProtocolTransport::Stdio {
                bail!("Only the stdio transport is currently supported for Zed ACP integration.");
            }

            zed.serve(params).await?
        }
        AgentClientProtocolTarget::Standard => standard.serve(params).await?,
    }

    Ok(())
}
