//! Shared fixtures for tests that start Diapason or save user preferences.
//!
//! Each test builds its own user configuration store and passes it in, so
//! startup never touches the developer's `config.toml`.
use std::future::Future;
use std::path::Path;

use diapason_auth::AuthStore;
use diapason_commons::DiapasonPaths;
use diapason_core::utils::dot_config::DotManager;
use tempfile::TempDir;

use super::UserStores;

/// Environment variables that locate user data, with the directory each uses.
pub(crate) const USER_DIRECTORIES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
];

/// Runs `body` on a current-thread runtime with the user directories that are
/// read from the environment redirected to a temporary root, restoring them
/// when it returns or panics. The caller holds the environment lock throughout.
///
/// This is not for the configuration store, which every test injects. It covers
/// what still resolves those directories itself: loading the configuration
/// layers and the user instruction and agent files (issue #413), and auth
/// storage (issue #414). Remove it once those take injected paths.
pub(crate) fn block_on_with_env_user_dirs_redirected<F: Future>(body: F) -> F::Output {
    let root = TempDir::new().expect("create temporary user directories");
    let variables = USER_DIRECTORIES.map(|(variable, name)| (variable, Some(root.path().join(name))));
    temp_env::with_vars(variables, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build the test runtime")
            .block_on(body)
    })
}

/// A user configuration store rooted at a fresh temporary directory, which
/// lives as long as the returned guard.
pub(crate) fn temp_user_store() -> (TempDir, DotManager) {
    let root = TempDir::new().expect("create temporary user directories");
    let store = user_store_at(root.path());
    (root, store)
}

/// User configuration and sign-in storage in one fresh temporary directory,
/// which lives as long as the returned guard.
pub(crate) fn temp_user_stores() -> (TempDir, UserStores) {
    let (root, config) = temp_user_store();
    let auth = AuthStore::in_directory(root.path()).expect("create a temporary auth store");
    (root, UserStores::isolated(config, auth))
}

/// Sign-in storage rooted at a fresh temporary directory, which lives as long
/// as the returned guard.
pub(crate) fn temp_auth_store() -> (TempDir, AuthStore) {
    let root = TempDir::new().expect("create temporary auth directories");
    let store = AuthStore::in_directory(root.path()).expect("create a temporary auth store");
    (root, store)
}

fn user_store_at(root: &Path) -> DotManager {
    let directory = |name: &str| root.join(name).to_string_lossy().into_owned();
    let home = directory("home");
    let [config, data, state, cache] = USER_DIRECTORIES.map(|(_, name)| directory(name));
    let paths = DiapasonPaths::from_environment(&[
        ("HOME", &home),
        ("XDG_CONFIG_HOME", &config),
        ("XDG_DATA_HOME", &data),
        ("XDG_STATE_HOME", &state),
        ("XDG_CACHE_HOME", &cache),
    ])
    .expect("resolve temporary user directories");
    DotManager::from_paths(&paths).expect("create a temporary user store")
}
