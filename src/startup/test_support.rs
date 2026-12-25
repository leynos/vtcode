//! Shared isolation for tests that start Diapason or save user preferences.
//!
//! Startup and workspace trust write through the process-wide dot-config manager
//! in `diapason-core`. It resolves the user directories on first use and then
//! keeps them. [`IsolatedUserDirs`] redirects those directories to a temporary
//! root, checks that the manager uses that root, and restores the environment
//! when it is dropped. The caller holds the shared environment lock throughout.
//!
//! The startup, workspace-trust and command-dispatch tests in this crate use it.
//! Tests that run the `diapason` binary set the same variables on the child
//! process instead.
//!
//! This is a stopgap, because redirecting the environment is itself a change to
//! global state. Issue #411 replaces it with an injected configuration store.
use anyhow::{Context, Result, anyhow, ensure};
use diapason_commons::env_lock::EnvGuard;
use diapason_core::utils::dot_config::get_dot_manager;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Environment variables that locate user data, with the directory each uses.
const USER_DIRECTORIES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
];

/// Points the user directories at a temporary root for the guard's lifetime.
///
/// Startup saves model, theme and trust preferences through the process-wide
/// dot-config manager. Without this guard, a test that starts Diapason
/// overwrites the developer's own `config.toml`.
pub(crate) struct IsolatedUserDirs<'env> {
    environment: &'env EnvGuard,
    previous: Vec<(&'static str, Option<OsString>)>,
    config_path: PathBuf,
    root: TempDir,
}

impl<'env> IsolatedUserDirs<'env> {
    /// Redirects the user directories while the caller holds the environment lock.
    ///
    /// # Errors
    ///
    /// Returns an error if the temporary directories cannot be created, or if
    /// the dot-config manager was already created with other paths, because the
    /// test would then write outside the temporary root.
    pub(crate) fn redirect(environment: &'env EnvGuard) -> Result<Self> {
        let root = TempDir::new().context("create temporary user directories")?;
        let previous = USER_DIRECTORIES
            .iter()
            .map(|(variable, directory)| {
                let value = env::var_os(variable);
                environment.set_var(variable, root.path().join(directory));
                (*variable, value)
            })
            .collect();
        let mut isolated = Self {
            environment,
            previous,
            config_path: PathBuf::new(),
            root,
        };
        isolated.config_path = get_dot_manager()
            .context("look up the dot-config manager")?
            .lock()
            .map_err(|error| anyhow!("lock the dot-config manager: {error}"))?
            .config_path()
            .to_path_buf();
        ensure!(
            isolated.config_path.starts_with(isolated.root.path()),
            "user configuration escaped the test directory: {}",
            isolated.config_path.display()
        );
        let config_dir = isolated
            .config_path
            .parent()
            .context("find the directory of the user configuration file")?;
        std::fs::create_dir_all(config_dir).context("create the temporary user configuration directory")?;
        Ok(isolated)
    }

    /// Path of the temporary user configuration file.
    pub(crate) fn config_path(&self) -> &Path {
        &self.config_path
    }
}

impl Drop for IsolatedUserDirs<'_> {
    /// Restores the previous user directories.
    fn drop(&mut self) {
        for (variable, previous) in &self.previous {
            self.environment.restore_var(variable, previous.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diapason_commons::env_lock;

    #[test]
    fn redirect_rejects_a_manager_bound_to_other_directories() -> Result<()> {
        let environment = env_lock::lock();
        let original = env::var_os("XDG_CONFIG_HOME");
        let other_root = TempDir::new().context("create the earlier user directory")?;
        environment.set_var("XDG_CONFIG_HOME", other_root.path());
        // The process-wide manager keeps the paths it resolves on first use.
        let _manager = get_dot_manager().context("bind the dot-config manager early")?;

        let outcome = IsolatedUserDirs::redirect(&environment).map(|_| ());
        let after_failure = env::var_os("XDG_CONFIG_HOME");
        environment.restore_var("XDG_CONFIG_HOME", original);

        let message = outcome.err().context("a manager bound elsewhere must be rejected")?.to_string();
        ensure!(message.contains("escaped the test directory"), "unexpected error: {message}");
        ensure!(
            after_failure.as_deref() == Some(other_root.path().as_os_str()),
            "a failed redirect must restore the previous directory"
        );
        Ok(())
    }
}
