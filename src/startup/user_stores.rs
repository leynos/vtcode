//! User-level storage that the binary resolves once and passes to startup.
//!
//! Command handlers reach it through the startup context, so a test can put
//! every user-level location under a temporary directory.

use diapason_core::utils::dot_config::{DotError, DotManager};

/// The user-level stores of one invocation.
///
/// The default holds no store, as when the user directories cannot be resolved.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserStores {
    config: Option<DotManager>,
}

impl UserStores {
    /// Resolves the stores of the current user. A resolution failure is not
    /// fatal here: commands that need a store report it when they ask for it.
    pub(crate) fn resolve() -> Self {
        Self { config: DotManager::new().ok() }
    }

    /// Stores that use `store` for user configuration.
    #[cfg(test)]
    pub(crate) fn with_config(store: DotManager) -> Self {
        Self { config: Some(store) }
    }

    /// The user configuration store, for a command that cannot run without it.
    pub(crate) fn config(&self) -> Result<&DotManager, DotError> {
        self.config.as_ref().ok_or(DotError::HomeDirNotFound)
    }

    /// The user configuration store, for work that carries on without it.
    pub(crate) fn optional_config(&self) -> Option<&DotManager> {
        self.config.as_ref()
    }

    /// Creates the user configuration folder when `enabled`, on a best-effort
    /// basis.
    pub(crate) async fn initialize_config(&self, enabled: bool) {
        if enabled && let Some(store) = &self.config {
            store.initialize().await.ok();
        }
    }
}
