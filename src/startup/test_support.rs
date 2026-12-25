//! Shared fixtures for tests that start Diapason or save user preferences.
//!
//! Each test builds its own user configuration store and passes it in, so
//! startup never touches the developer's `config.toml`.
use std::path::Path;

use diapason_commons::DiapasonPaths;
use diapason_core::utils::dot_config::DotManager;
use tempfile::TempDir;

/// Environment variables that locate user data, with the directory each uses.
pub(crate) const USER_DIRECTORIES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
];

/// A user configuration store rooted at a fresh temporary directory, which
/// lives as long as the returned guard.
pub(crate) fn temp_user_store() -> (TempDir, DotManager) {
    let root = TempDir::new().expect("create temporary user directories");
    let store = user_store_at(root.path());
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
