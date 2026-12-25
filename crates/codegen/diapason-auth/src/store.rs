//! The injected sign-in storage: where credentials live and which keyring holds them.
//!
//! Storage operations are methods on [`AuthStore`], implemented next to the flow
//! they belong to. The public free functions are wrappers over
//! [`AuthStore::system`].

use anyhow::Result;
use diapason_commons::DiapasonPaths;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::credentials::{AuthCredentialsStoreMode, keyring};

/// The operating system keyring, or a substitute for it.
pub trait KeyringBackend: fmt::Debug + Send + Sync {
    /// Open the entry for `service` and `user`.
    ///
    /// # Errors
    /// Returns an error when the keyring cannot be used.
    fn entry(&self, service: &str, user: &str) -> keyring_core::Result<keyring_core::Entry>;

    /// Whether [`AuthCredentialsStoreMode::Auto`] should select the keyring.
    fn is_functional(&self) -> bool;
}

/// The native keyring, subject to the disable rules for debug builds, CI and
/// `DIAPASON_DISABLE_KEYRING`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemKeyring;

impl KeyringBackend for SystemKeyring {
    fn entry(&self, service: &str, user: &str) -> keyring_core::Result<keyring_core::Entry> {
        keyring::entry(service, user)
    }

    fn is_functional(&self) -> bool {
        keyring::is_functional()
    }
}

/// A keyring held in memory and private to this value, for tests.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
pub struct InMemoryKeyring(Arc<keyring_core::mock::Store>);

#[cfg(any(test, feature = "test-support"))]
impl InMemoryKeyring {
    /// Create an empty keyring.
    ///
    /// # Errors
    /// Returns an error when the underlying store cannot be created.
    pub fn new() -> keyring_core::Result<Self> {
        keyring_core::mock::Store::new().map(Self)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KeyringBackend for InMemoryKeyring {
    fn entry(&self, service: &str, user: &str) -> keyring_core::Result<keyring_core::Entry> {
        use keyring_core::api::CredentialStoreApi as _;

        self.0.build(service, user, None)
    }

    fn is_functional(&self) -> bool {
        true
    }
}

/// Where an [`AuthStore`] finds the user directories.
#[derive(Debug, Clone)]
enum PathSource {
    Fixed(Arc<DiapasonPaths>),
    /// Resolved on each file operation, so that an operation which never
    /// touches a file does not require the directories to exist.
    Resolved(fn() -> Result<DiapasonPaths>),
}

/// Sign-in storage rooted in one set of user directories and one keyring.
#[derive(Debug, Clone)]
pub struct AuthStore {
    paths: PathSource,
    keyring: Arc<dyn KeyringBackend>,
    codex_home: Option<PathBuf>,
}

impl AuthStore {
    /// Storage under `paths`, using `keyring` for keyring-mode credentials.
    #[must_use]
    pub fn new(paths: DiapasonPaths, keyring: Arc<dyn KeyringBackend>) -> Self {
        Self::from_source(PathSource::Fixed(Arc::new(paths)), keyring)
    }

    fn from_source(paths: PathSource, keyring: Arc<dyn KeyringBackend>) -> Self {
        Self { paths, keyring, codex_home: None }
    }

    /// The user's real storage: the user directories of the process
    /// environment and the native keyring. The directories are resolved by
    /// each file operation, which reports any failure.
    #[must_use]
    pub fn system() -> Self {
        Self::from_source(PathSource::Resolved(DiapasonPaths::resolve), Arc::new(SystemKeyring))
    }

    /// Read Codex's `auth.json` from `codex_home` instead of `CODEX_HOME` or
    /// `~/.codex`.
    #[must_use]
    pub fn with_codex_home(mut self, codex_home: PathBuf) -> Self {
        self.codex_home = Some(codex_home);
        self
    }

    pub(crate) fn paths(&self) -> Result<DiapasonPaths> {
        match &self.paths {
            PathSource::Fixed(paths) => Ok(DiapasonPaths::clone(paths)),
            PathSource::Resolved(resolve) => resolve(),
        }
    }

    pub(crate) fn keyring(&self) -> &dyn KeyringBackend {
        self.keyring.as_ref()
    }

    pub(crate) fn codex_home(&self) -> Option<&PathBuf> {
        self.codex_home.as_ref()
    }

    /// Resolve `Auto` to a concrete backend. `Keyring` and `File` pass through.
    pub(crate) fn effective_mode(&self, mode: AuthCredentialsStoreMode) -> AuthCredentialsStoreMode {
        match mode {
            AuthCredentialsStoreMode::Auto if self.keyring.is_functional() => AuthCredentialsStoreMode::Keyring,
            AuthCredentialsStoreMode::Auto => {
                tracing::debug!("Keyring not available, falling back to file storage");
                AuthCredentialsStoreMode::File
            }
            mode => mode,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AuthStore {
    /// Storage wholly inside `root`, with an in-memory keyring and an absent
    /// Codex home. Reads no environment variables.
    ///
    /// # Errors
    /// Returns an error when `root` is not an absolute path.
    pub fn in_directory(root: &std::path::Path) -> Result<Self> {
        let directory = |name: &str| root.join(name).to_string_lossy().into_owned();
        let paths = DiapasonPaths::from_environment(&[
            ("HOME", &directory("home")),
            ("XDG_CONFIG_HOME", &directory("config")),
            ("XDG_DATA_HOME", &directory("data")),
            ("XDG_STATE_HOME", &directory("state")),
            ("XDG_CACHE_HOME", &directory("cache")),
        ])?;
        Ok(Self::new(paths, Arc::new(InMemoryKeyring::new()?)).with_codex_home(root.join("codex")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OpenAIAuthConfig, OpenAIChatGptSession, OpenAIPreferredMethod, OpenRouterToken};
    use tempfile::TempDir;

    fn temp_store() -> (TempDir, AuthStore) {
        let root = TempDir::new().expect("create temp root");
        let store = AuthStore::in_directory(root.path()).expect("temporary store");
        (root, store)
    }

    fn session(account_id: &str) -> OpenAIChatGptSession {
        OpenAIChatGptSession {
            openai_api_key: "api-key".to_string(),
            id_token: "id-token".to_string(),
            access_token: "access-token".to_string(),
            refresh_token: "refresh-token".to_string(),
            account_id: Some(account_id.to_string()),
            email: None,
            plan: None,
            obtained_at: 1,
            refreshed_at: 1,
            expires_at: None,
        }
    }

    fn account(store: &AuthStore, mode: AuthCredentialsStoreMode) -> Option<String> {
        store
            .load_openai_chatgpt_session(mode)
            .expect("load session")
            .and_then(|session| session.account_id)
    }

    fn unresolvable_directories() -> Result<DiapasonPaths> {
        Err(anyhow::anyhow!("no home directory"))
    }

    fn store_without_directories() -> AuthStore {
        let keyring = InMemoryKeyring::new().expect("in-memory keyring");
        let paths = PathSource::Resolved(unresolvable_directories);
        AuthStore::from_source(paths, Arc::new(keyring))
    }

    #[test]
    fn keyring_loads_need_no_user_directories() {
        let store = store_without_directories();
        let token = OpenRouterToken {
            api_key: "keyring-token".to_string(),
            obtained_at: 1,
            expires_at: None,
            label: None,
        };
        let api_key = store.custom_api_key("stepfun");

        store
            .save_openrouter_token(&token, AuthCredentialsStoreMode::Keyring)
            .expect("save token");
        api_key
            .store("keyring-key", AuthCredentialsStoreMode::Keyring)
            .expect("store API key");

        assert_eq!(
            store
                .load_openrouter_token(AuthCredentialsStoreMode::Keyring)
                .expect("load token")
                .map(|token| token.api_key)
                .as_deref(),
            Some("keyring-token")
        );
        assert_eq!(
            api_key
                .load(AuthCredentialsStoreMode::Keyring)
                .expect("load API key")
                .as_deref(),
            Some("keyring-key")
        );
    }

    #[test]
    fn file_loads_report_the_resolution_error() {
        let store = store_without_directories();

        let error = store
            .load_openrouter_token(AuthCredentialsStoreMode::File)
            .expect_err("file mode needs the user directories");

        assert_eq!(error.to_string(), "no home directory");
    }

    /// Session lookup precedes the preference, so an explicit API key does not
    /// avoid the resolution error.
    #[test]
    fn openai_auth_with_an_api_key_still_reports_the_resolution_error() {
        let store = store_without_directories();

        for preferred_method in [OpenAIPreferredMethod::Auto, OpenAIPreferredMethod::ApiKey] {
            let config = OpenAIAuthConfig { preferred_method, ..OpenAIAuthConfig::default() };
            for mode in [AuthCredentialsStoreMode::File, AuthCredentialsStoreMode::Keyring] {
                let error = store
                    .resolve_openai_auth(&config, mode, Some("api-key".to_string()))
                    .expect_err("resolution reads the stored session first");

                assert_eq!(error.to_string(), "no home directory");
            }
        }
    }

    #[test]
    fn two_stores_share_no_sessions_and_clear_independently() {
        for mode in [AuthCredentialsStoreMode::File, AuthCredentialsStoreMode::Keyring] {
            let (_first_root, first) = temp_store();
            let (_second_root, second) = temp_store();

            first
                .save_openai_chatgpt_session(&session("first"), mode)
                .expect("save first session");
            assert_eq!(account(&second, mode), None);

            second
                .save_openai_chatgpt_session(&session("second"), mode)
                .expect("save second session");
            first.clear_all_openai_chatgpt_sessions().expect("clear first store");

            assert_eq!(account(&first, mode), None);
            assert_eq!(account(&second, mode).as_deref(), Some("second"));
        }
    }

    #[test]
    fn keyring_mode_is_held_by_the_injected_keyring() {
        let (_root, store) = temp_store();
        let token = OpenRouterToken {
            api_key: "keyring-token".to_string(),
            obtained_at: 1,
            expires_at: None,
            label: None,
        };

        store
            .save_openrouter_token(&token, AuthCredentialsStoreMode::Keyring)
            .expect("save through the keyring");

        assert!(
            store
                .load_openrouter_token(AuthCredentialsStoreMode::File)
                .expect("load file token")
                .is_none()
        );
        assert_eq!(
            store
                .load_openrouter_token(AuthCredentialsStoreMode::Auto)
                .expect("load keyring token")
                .map(|token| token.api_key)
                .as_deref(),
            Some("keyring-token")
        );
    }
}
