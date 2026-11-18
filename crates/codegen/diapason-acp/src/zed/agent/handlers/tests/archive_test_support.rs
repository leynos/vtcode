//! Isolates ACP tests that persist session archives from the user's session directory.
use std::ffi::OsString;
use std::path::Path;

pub(super) use crate::zed::agent::test_support::lock_history_test_guard;

pub(super) const SESSION_DIR_ENV: &str = diapason_core::utils::session_archive::SESSION_DIR_ENV;

/// Restores every variable it sets when the guard is dropped.
///
/// The process-wide environment mutex is not reentrant, so a test that needs
/// more than one variable must pass them together: taking a second guard while
/// the first is alive would deadlock against the lock the first already holds.
pub(super) struct EnvGuard {
    previous: Vec<(&'static str, Option<OsString>)>,
    environment_lock: diapason_commons::env_lock::EnvGuard,
}

impl EnvGuard {
    pub(super) fn set(key: &'static str, value: &Path) -> Self {
        Self::set_vars([(key, value.as_os_str().to_os_string())])
    }

    /// Set several variables under one acquisition of the environment lock.
    ///
    /// Providers read base URLs and API keys as strings, so a fixture that
    /// redirects one at a mock origin needs the same isolation the path-valued
    /// setter gives the session directory, without a competing lock attempt.
    pub(super) fn set_vars(vars: impl IntoIterator<Item = (&'static str, OsString)>) -> Self {
        let environment_lock = diapason_commons::env_lock::lock();
        let mut previous = Vec::new();
        for (key, value) in vars {
            previous.push((key, std::env::var_os(key)));
            environment_lock.set_var(key, value);
        }
        Self { previous, environment_lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, previous) in &self.previous {
            self.environment_lock.restore_var(key, previous.as_ref());
        }
    }
}
