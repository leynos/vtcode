//! Launch options for the ACP agent, and the workspace trust that a launch records.
//!
//! The caller supplies the trust synchronizer with [`AcpLaunchOptions`].
//! [`AcpLaunchOptions::recording_user_trust`] is the only place that selects the
//! one that writes the user's configuration. The parent module uses the
//! synchronizer for the launch workspace here, then passes it to the agent for
//! each session workspace.

use crate::workspace::{
    DefaultWorkspaceTrustSynchronizer, SharedWorkspaceTrustSynchronizer, WorkspaceTrustSyncOutcome,
};
use crate::zed::AcpWorkspacePolicy;
use crate::zed::constants::{
    WORKSPACE_TRUST_ALREADY_SATISFIED_LOG, WORKSPACE_TRUST_DOWNGRADE_SKIPPED_LOG, WORKSPACE_TRUST_UPGRADE_LOG,
};
use anyhow::{Context, Result};
use diapason_core::config::DiapasonConfig;
use diapason_core::config::types::AgentConfig as CoreAgentConfig;
use diapason_core::utils::dot_config::DotManager;
use std::sync::Arc;
use tracing::info;

/// Launch choices that come from the caller rather than from configuration.
pub(in crate::zed) struct AcpLaunchOptions {
    pub(in crate::zed) title: Option<String>,
    pub(in crate::zed) skip_confirmations: bool,
    /// Records trust for the launch workspace and for each session workspace.
    pub(in crate::zed) workspace_trust_synchronizer: SharedWorkspaceTrustSynchronizer,
    /// Store from which the agent restores lifecycle-hook approvals. `None`
    /// restores no approval, so workspace hooks stay gated.
    pub(in crate::zed) user_store: Option<DotManager>,
}

impl AcpLaunchOptions {
    /// Options for a real launch, which saves trust in the store's `config.toml`.
    pub(in crate::zed) fn recording_user_trust(
        store: DotManager,
        title: Option<String>,
        skip_confirmations: bool,
    ) -> Self {
        Self {
            title,
            skip_confirmations,
            workspace_trust_synchronizer: Arc::new(DefaultWorkspaceTrustSynchronizer::new(store.clone())),
            user_store: Some(store),
        }
    }
}

/// Applies the configured trust level to the launch workspace.
pub(super) async fn synchronize_acp_workspace_trust(
    config: &CoreAgentConfig,
    vt_cfg: &DiapasonConfig,
    trust_synchronizer: &SharedWorkspaceTrustSynchronizer,
) -> Result<()> {
    let zed_config = &vt_cfg.acp.zed;
    let workspace_policy = AcpWorkspacePolicy::new(&config.workspace, &zed_config.allowed_workspace_roots).await?;
    let desired_trust_level = zed_config.workspace_trust.to_workspace_trust_level();
    match trust_synchronizer
        .synchronize(workspace_policy.launch_context(), desired_trust_level)
        .await
        .context("Failed to synchronize workspace trust for ACP bridge")?
    {
        WorkspaceTrustSyncOutcome::Upgraded { previous, new } => {
            info!(previous = ?previous, new = ?new, "{}", WORKSPACE_TRUST_UPGRADE_LOG);
        }
        WorkspaceTrustSyncOutcome::AlreadyMatches(level) => {
            info!(level = ?level, "{}", WORKSPACE_TRUST_ALREADY_SATISFIED_LOG);
        }
        WorkspaceTrustSyncOutcome::SkippedDowngrade(current) => {
            info!(
                current = ?current,
                requested = ?zed_config.workspace_trust,
                "{}",
                WORKSPACE_TRUST_DOWNGRADE_SKIPPED_LOG
            );
        }
    }

    Ok(())
}
