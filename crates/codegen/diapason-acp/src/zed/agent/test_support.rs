//! Shared support for ACP tests that would otherwise touch process-global
//! history state or the user's real configuration.
//!
//! Session history persistence is configured through a process-global
//! `OnceLock`, so every test that reads or writes it must hold the same lock.
//! Handler tests and session-state tests run in one test binary; a second lock
//! would let them race.
use crate::workspace::{WorkspaceTrustSyncOutcome, WorkspaceTrustSynchronizer};
use crate::zed::agent::{AcpSubagentControllerSetup, ZedAgent};
use diapason_config::codex::HistoryPersistence;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::MutexGuard;

/// Accepts every trust request without recording it, so tests leave the user's
/// real `config.toml` unchanged.
pub(crate) struct NoOpWorkspaceTrustSynchronizer;

#[async_trait::async_trait]
impl WorkspaceTrustSynchronizer for NoOpWorkspaceTrustSynchronizer {
    async fn synchronize(
        &self,
        _workspace: &Path,
        desired_level: diapason_core::config::WorkspaceTrustLevel,
    ) -> anyhow::Result<WorkspaceTrustSyncOutcome> {
        Ok(WorkspaceTrustSyncOutcome::AlreadyMatches(desired_level))
    }
}

/// Setup that attaches a launch-scope sub-agent controller to `agent`: no
/// owning session, no workspace gating and no hook approvals.
pub(in crate::zed::agent) fn launch_controller_setup<'a>(
    agent: &'a ZedAgent,
    vt_config: &'a diapason_config::DiapasonConfig,
) -> AcpSubagentControllerSetup<'a> {
    AcpSubagentControllerSetup {
        registry: &agent.local_tool_registry,
        agent_config: &agent.config,
        custom_providers: &[],
        vt_config: Some(vt_config),
        owner_session_id: None,
        workspace_gated: false,
        user_store: None,
        defer_background_restore: false,
        owner_migration_failed: false,
    }
}

pub(crate) static SESSION_HISTORY_TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Serializes tests that depend on the process-global history settings.
pub(crate) async fn lock_history_test_guard() -> MutexGuard<'static, ()> {
    SESSION_HISTORY_TEST_LOCK.lock().await
}

/// Sets the process-global history settings for the guard's lifetime.
///
/// Hold [`lock_history_test_guard`] for as long as this guard lives.
pub(crate) struct HistorySettingsGuard;

impl HistorySettingsGuard {
    /// Applies the requested history settings for the guard's lifetime.
    pub(crate) fn set(persistence: HistoryPersistence, max_bytes: Option<usize>) -> Self {
        let mut config = diapason_core::config::DiapasonConfig::default();
        config.history.persistence = persistence;
        config.history.max_bytes = max_bytes;
        diapason_core::utils::session_archive::apply_session_history_config_from_diapason(&config);
        Self
    }
}

impl Drop for HistorySettingsGuard {
    /// Restores the default history settings when the guard drops.
    fn drop(&mut self) {
        diapason_core::utils::session_archive::apply_session_history_config_from_diapason(
            &diapason_core::config::DiapasonConfig::default(),
        );
    }
}

/// How long a test waits before it decides that the code under test hangs.
///
/// Only for guards against a hang. A test about timing keeps its own limit.
/// The value is far above what a loaded machine needs, so that reaching it
/// means a real hang.
pub(crate) const TEST_HANG_LIMIT: Duration = Duration::from_secs(60);

/// Runs `future` under [`TEST_HANG_LIMIT`].
pub(crate) fn hang_guard<F: IntoFuture>(future: F) -> tokio::time::Timeout<F::IntoFuture> {
    tokio::time::timeout(TEST_HANG_LIMIT, future)
}

/// Polls `condition` until it holds or [`TEST_HANG_LIMIT`] passes.
///
/// The caller asserts the condition afterwards, so that the failure names what
/// did not happen.
pub(crate) async fn wait_until(mut condition: impl FnMut() -> bool) {
    let _expired = hang_guard(async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
}
