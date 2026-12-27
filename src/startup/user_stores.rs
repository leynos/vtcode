//! User-level storage that the binary resolves once and passes to startup.
//!
//! Command handlers reach it through the startup context, so a test can put
//! every user-level location under a temporary directory.

use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result};
use diapason_auth::AuthStore;
use diapason_config::defaults::{ConfigDefaultsProvider, current_config_defaults};
use diapason_core::utils::dot_config::{DotError, DotManager};

/// The user-level stores of one invocation.
///
/// There is no default: sign-in storage is always supplied, so nothing can fall
/// back to the user's real logins.
#[derive(Clone)]
pub(crate) struct UserStores {
    config: Option<DotManager>,
    /// Names the global configuration file that `diapason mcp` loads and saves.
    config_defaults: Option<Arc<dyn ConfigDefaultsProvider>>,
    auth: AuthStore,
}

impl fmt::Debug for UserStores {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UserStores")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl UserStores {
    /// Resolves the stores of the current user. A resolution failure is not
    /// fatal here: commands that need a store report it when they use it.
    pub(crate) fn resolve() -> Self {
        Self {
            config: DotManager::new().ok(),
            config_defaults: Some(current_config_defaults()),
            auth: AuthStore::system(),
        }
    }

    /// Stores on the given user configuration and sign-in storage, with no
    /// source of global configuration paths.
    #[cfg(test)]
    pub(crate) fn isolated(config: DotManager, auth: AuthStore) -> Self {
        Self { config: Some(config), config_defaults: None, auth }
    }

    /// The sign-in storage.
    pub(crate) fn auth(&self) -> &AuthStore {
        &self.auth
    }

    /// The user configuration store, for a command that cannot run without it.
    pub(crate) fn config(&self) -> Result<&DotManager, DotError> {
        self.config.as_ref().ok_or(DotError::HomeDirNotFound)
    }

    /// The user configuration store, for work that carries on without it.
    pub(crate) fn optional_config(&self) -> Option<&DotManager> {
        self.config.as_ref()
    }

    /// The source of the global configuration paths.
    pub(crate) fn config_defaults(&self) -> Result<&dyn ConfigDefaultsProvider> {
        let provider = self.config_defaults.as_deref();
        provider.context("no global configuration source was supplied")
    }

    /// Saves the preferred model on a best-effort basis, logging a failure.
    pub(crate) async fn save_model_preference(&self, provider: &str, model: &str) {
        if let Some(store) = &self.config
            && let Err(error) = store.update_model_preference(provider, model).await
        {
            tracing::warn!(%error, "failed to save the fallback model as the user preference");
        }
    }

    /// Creates the user configuration folder when `enabled`, on a best-effort
    /// basis.
    pub(crate) async fn initialize_config(&self, enabled: bool) {
        if enabled && let Some(store) = &self.config {
            store.initialize().await.ok();
        }
    }
}
