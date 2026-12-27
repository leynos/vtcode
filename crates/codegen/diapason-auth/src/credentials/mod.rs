//! Credential storage — keyring and encrypted-file backends.
//!
//! # Module Structure
//!
//! | Submodule | Responsibility |
//! |---|---|
//! | mode | Backend selection enum (`Keyring` / `File` / `Auto`) |
//! | keyring | OS keyring creation, liveness, disable detection |
//! | encryption | AES-256-GCM encrypt/decrypt (pure, no IO) |
//! | storage | `CredentialStorage` — orchestrates backends |
//! | legacy | Legacy `auth.json` migration |

pub(crate) mod encryption;
pub(crate) mod keyring;
pub(crate) mod legacy;
pub(crate) mod mode;
pub(crate) mod storage;

pub use mode::AuthCredentialsStoreMode;
pub use storage::CredentialStorage;

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use crate::AuthStore;

/// Validated identity for a stored provider credential.
///
/// Provider names are normalized to lowercase and environment-variable names
/// are normalized to uppercase. Keeping both dimensions in a value object
/// prevents a credential for one provider profile from being reused for
/// another profile that happens to share the provider name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialIdentity {
    provider: String,
    key_name: String,
}

impl CredentialIdentity {
    /// Create a credential identity from a provider name and environment
    /// variable-style key name.
    pub fn new(provider: &str, key_name: &str) -> Result<Self> {
        let provider = provider.trim().to_ascii_lowercase();
        if provider.is_empty() || !provider.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_') {
            bail!("credential provider must contain only letters, digits, '-' or '_'");
        }

        let key_name = key_name.trim().to_ascii_uppercase();
        let mut chars = key_name.chars();
        let valid_start = chars.next().is_some_and(|ch| ch.is_ascii_uppercase() || ch == '_');
        if !valid_start || !chars.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_') {
            bail!("credential key name must be a valid environment variable name");
        }

        Ok(Self { provider, key_name })
    }

    /// Normalized provider name.
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Normalized credential key name.
    pub fn key_name(&self) -> &str {
        &self.key_name
    }

    /// Whether this identity uses the provider's default key name.
    pub fn uses_default_key_name(&self, default_key_name: &str) -> bool {
        self.key_name.eq_ignore_ascii_case(default_key_name.trim())
    }
}

/// Custom API Key storage for provider-specific keys.
///
/// Provides secure storage and retrieval of API keys for custom providers
/// using the OS keyring or encrypted file storage.
pub struct CustomApiKeyStorage {
    provider: String,
    identity: Option<CredentialIdentity>,
    storage: CredentialStorage,
}

impl CustomApiKeyStorage {
    /// Create a provider-only legacy storage handle.
    ///
    /// New callers should use [`Self::for_provider_key`]. This constructor is
    /// retained so older integrations can still read and clear the legacy
    /// `api_key_<provider>` entry.
    pub fn new(provider: &str) -> Self {
        let normalized_provider = provider.trim().to_lowercase();
        Self {
            provider: normalized_provider.clone(),
            identity: None,
            storage: CredentialStorage::new("diapason", format!("api_key_{normalized_provider}")),
        }
    }

    /// Create storage scoped to a provider and credential key name.
    pub fn for_provider_key(provider: &str, key_name: &str) -> Result<Self> {
        Self::for_identity(CredentialIdentity::new(provider, key_name)?)
    }

    /// Create storage scoped to a validated credential identity.
    pub fn for_identity(identity: CredentialIdentity) -> Result<Self> {
        let provider = identity.provider().to_owned();
        let user = format!("api_key_{}_{}", identity.provider(), identity.key_name());
        Ok(Self {
            provider,
            identity: Some(identity),
            storage: CredentialStorage::new("diapason", user),
        })
    }

    /// Keep this handle's credential in `store`.
    fn bound_to(mut self, store: AuthStore) -> Self {
        self.storage = self.storage.bound_to(store);
        self
    }

    /// A provider-only handle on the same store as this one.
    fn provider_only(&self) -> Self {
        Self::new(&self.provider).bound_to(self.storage.auth_store().clone())
    }

    /// Return the identity for a key-scoped handle, or `None` for a legacy
    /// provider-only handle.
    pub fn identity(&self) -> Option<&CredentialIdentity> {
        self.identity.as_ref()
    }

    /// Store an API key securely.
    pub fn store(&self, api_key: &str, mode: AuthCredentialsStoreMode) -> Result<()> {
        let api_key = api_key.trim();
        if api_key.is_empty() {
            bail!("API key cannot be empty");
        }
        self.store_value(api_key, mode)?;
        Ok(())
    }

    /// Retrieve a stored API key.
    pub fn load(&self, mode: AuthCredentialsStoreMode) -> Result<Option<String>> {
        if let Some(key) = self.storage.load_with_mode(mode)? {
            let key = key.trim();
            return Ok((!key.is_empty()).then(|| key.to_owned()));
        }

        if self.identity.is_none() {
            self.load_legacy_auth_json(mode)
        } else {
            Ok(None)
        }
    }

    /// Load a key-scoped credential and, when explicitly allowed, lazily
    /// migrate the provider-only legacy entry into this identity.
    pub fn load_with_legacy_fallback(
        &self,
        mode: AuthCredentialsStoreMode,
        allow_legacy: bool,
    ) -> Result<Option<String>> {
        if let Some(key) = self.load(mode)? {
            return Ok(Some(key));
        }
        if !allow_legacy || self.identity.is_none() {
            return Ok(None);
        }

        let legacy_storage = self.provider_only();
        let Some(key) = legacy_storage.load(mode)? else {
            return Ok(None);
        };

        self.store_value(&key, mode)
            .context("failed to migrate provider-only credential to key-scoped storage")?;
        // This is the obsolete provider-only secure-storage entry, not the
        // rollback-safe plaintext file under the legacy directory. Remove the
        // former after the key-scoped copy succeeds, but preserve the latter.
        legacy_storage
            .storage
            .clear_with_mode(mode)
            .context("failed to remove provider-only credential after migration")?;
        self.load(mode)
    }

    /// Clear (delete) a stored API key.
    pub fn clear(&self, mode: AuthCredentialsStoreMode) -> Result<()> {
        self.storage.clear_with_mode(mode)?;
        if self.identity.is_none() {
            legacy::clear_for_provider(self.storage.auth_store(), &self.provider)
                .context("failed to remove legacy plaintext credential")?;
        }
        Ok(())
    }

    /// Clear this key-scoped credential and optionally its provider-only
    /// legacy fallback.
    pub fn clear_with_legacy_fallback(&self, mode: AuthCredentialsStoreMode, clear_legacy: bool) -> Result<()> {
        self.clear(mode)?;
        if clear_legacy && self.identity.is_some() {
            self.provider_only().clear(mode)?;
        }
        Ok(())
    }

    fn store_value(&self, api_key: &str, mode: AuthCredentialsStoreMode) -> Result<()> {
        self.storage.store_with_mode(api_key, mode)?;
        let persisted = self
            .storage
            .load_with_mode(mode)
            .context("failed to verify persisted API key")?;
        if persisted.as_deref().map(str::trim) != Some(api_key) {
            bail!("secure storage did not return the API key after saving");
        }
        Ok(())
    }

    fn load_legacy_auth_json(&self, mode: AuthCredentialsStoreMode) -> Result<Option<String>> {
        let Some(legacy_entry) = legacy::load_for_provider(self.storage.auth_store(), &self.provider)? else {
            return Ok(None);
        };

        if let Err(err) = self.store(&legacy_entry.credentials.api_key, mode) {
            tracing::warn!(
                "Failed to migrate legacy plaintext auth.json entry for provider '{}' into secure storage: {}",
                self.provider,
                err
            );
            return Err(err).context("failed to migrate legacy API key into secure storage");
        }

        tracing::warn!(self.provider);
        self.load(mode)
    }
}

/// Migrate plain-text API keys from a config map into secure storage.
///
/// Returns a map of provider → success/failure.
pub fn migrate_custom_api_keys(
    custom_api_keys: &BTreeMap<String, String>,
    mode: AuthCredentialsStoreMode,
) -> Result<BTreeMap<String, bool>> {
    migrate_with(custom_api_keys, mode, CustomApiKeyStorage::new)
}

/// Load all custom API keys from secure storage.
///
/// Returns a map of provider → API key for those that have stored keys.
pub fn load_custom_api_keys(providers: &[String], mode: AuthCredentialsStoreMode) -> Result<BTreeMap<String, String>> {
    load_with(providers, mode, CustomApiKeyStorage::new)
}

/// Clear all custom API keys from secure storage.
pub fn clear_custom_api_keys(providers: &[String], mode: AuthCredentialsStoreMode) -> Result<()> {
    clear_with(providers, mode, CustomApiKeyStorage::new)
}

impl AuthStore {
    /// Provider-only legacy key storage in this store. See
    /// [`CustomApiKeyStorage::new`].
    #[must_use]
    pub fn custom_api_key(&self, provider: &str) -> CustomApiKeyStorage {
        CustomApiKeyStorage::new(provider).bound_to(self.clone())
    }

    /// Key-scoped storage in this store.
    ///
    /// # Errors
    /// Returns an error when the provider or key name is invalid.
    pub fn custom_api_key_for_identity(&self, identity: CredentialIdentity) -> Result<CustomApiKeyStorage> {
        Ok(CustomApiKeyStorage::for_identity(identity)?.bound_to(self.clone()))
    }

    /// [`migrate_custom_api_keys`] into this store.
    pub fn migrate_custom_api_keys(
        &self,
        custom_api_keys: &BTreeMap<String, String>,
        mode: AuthCredentialsStoreMode,
    ) -> Result<BTreeMap<String, bool>> {
        migrate_with(custom_api_keys, mode, |provider| self.custom_api_key(provider))
    }

    /// [`load_custom_api_keys`] from this store.
    pub fn load_custom_api_keys(
        &self,
        providers: &[String],
        mode: AuthCredentialsStoreMode,
    ) -> Result<BTreeMap<String, String>> {
        load_with(providers, mode, |provider| self.custom_api_key(provider))
    }

    /// [`clear_custom_api_keys`] in this store.
    pub fn clear_custom_api_keys(&self, providers: &[String], mode: AuthCredentialsStoreMode) -> Result<()> {
        clear_with(providers, mode, |provider| self.custom_api_key(provider))
    }
}

fn migrate_with(
    custom_api_keys: &BTreeMap<String, String>,
    mode: AuthCredentialsStoreMode,
    storage_for: impl Fn(&str) -> CustomApiKeyStorage,
) -> Result<BTreeMap<String, bool>> {
    let mut results = BTreeMap::new();

    for (provider, api_key) in custom_api_keys {
        let storage = storage_for(provider);
        match storage.store(api_key, mode) {
            Ok(()) => {
                tracing::info!("Migrated API key for provider '{provider}' to secure storage");
                let _ignored = results.insert(provider.clone(), true);
            }
            Err(e) => {
                tracing::warn!("Failed to migrate API key for provider '{provider}': {e}");
                let _ignored = results.insert(provider.clone(), false);
            }
        }
    }

    Ok(results)
}

fn load_with(
    providers: &[String],
    mode: AuthCredentialsStoreMode,
    storage_for: impl Fn(&str) -> CustomApiKeyStorage,
) -> Result<BTreeMap<String, String>> {
    let mut api_keys = BTreeMap::new();

    for provider in providers {
        let storage = storage_for(provider);
        if let Some(key) = storage.load(mode)? {
            drop(api_keys.insert(provider.clone(), key));
        }
    }

    Ok(api_keys)
}

fn clear_with(
    providers: &[String],
    mode: AuthCredentialsStoreMode,
    storage_for: impl Fn(&str) -> CustomApiKeyStorage,
) -> Result<()> {
    for provider in providers {
        let storage = storage_for(provider);
        if let Err(e) = storage.clear(mode) {
            tracing::warn!("Failed to clear API key for provider '{provider}': {e}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A store on its own temporary directory, removed on drop.
    struct TestStore {
        root: TempDir,
        store: AuthStore,
    }

    impl TestStore {
        fn new() -> Self {
            let root = TempDir::new().expect("create temp root");
            let store = AuthStore::in_directory(root.path()).expect("temporary store");
            Self { root, store }
        }

        fn scoped(&self, provider: &str, key_name: &str) -> CustomApiKeyStorage {
            let identity = CredentialIdentity::new(provider, key_name).expect("valid identity");
            self.store.custom_api_key_for_identity(identity).expect("scoped storage")
        }
    }

    #[test]
    fn credential_identity_normalizes_provider_and_key_name() {
        let identity = CredentialIdentity::new(" MiMo ", "mimo_token_plan_key").expect("valid identity");

        assert_eq!(identity.provider(), "mimo");
        assert_eq!(identity.key_name(), "MIMO_TOKEN_PLAN_KEY");
        assert!(identity.uses_default_key_name("MIMO_TOKEN_PLAN_KEY"));
        assert!(!identity.uses_default_key_name("MIMO_API_KEY"));
    }

    #[test]
    fn credential_identity_rejects_invalid_names() {
        assert!(CredentialIdentity::new("my corp", "MYCORP_API_KEY").is_err());
        assert!(CredentialIdentity::new("mycorp", "MY-CORP-API-KEY").is_err());
        assert!(CredentialIdentity::new("mycorp", "1MYCORP_API_KEY").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn file_api_key_storage_round_trips_with_private_permissions() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let guard = TestStore::new();
        let storage = guard.store.custom_api_key("stepfun");
        storage
            .store("test-stepfun-key", AuthCredentialsStoreMode::File)
            .expect("store API key");
        assert_eq!(
            storage.load(AuthCredentialsStoreMode::File).expect("load API key").as_deref(),
            Some("test-stepfun-key")
        );

        let auth_dir = &guard.root.path().join("config/diapason/auth");
        assert_eq!(fs::metadata(auth_dir).expect("auth dir metadata").permissions().mode() & 0o777, 0o700);
        let credential_file = fs::read_dir(auth_dir)
            .expect("read auth dir")
            .map(|entry| entry.expect("credential entry").path())
            .find(|path| path.extension().and_then(|extension| extension.to_str()) == Some("json"))
            .expect("credential file");
        assert_eq!(fs::metadata(credential_file).expect("credential metadata").permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn keyring_mode_round_trips_through_the_in_memory_keyring() {
        let guard = TestStore::new();
        let storage = guard.store.custom_api_key("stepfun");

        storage
            .store("test-stepfun-key", AuthCredentialsStoreMode::Keyring)
            .expect("store through the keyring");
        assert_eq!(
            storage
                .load(AuthCredentialsStoreMode::Keyring)
                .expect("load API key")
                .as_deref(),
            Some("test-stepfun-key")
        );
    }

    #[test]
    fn key_scoped_storage_keeps_provider_profiles_isolated() {
        let guard = TestStore::new();
        let payg = guard.scoped(" MiMo ", "mimo_api_key");
        let token_plan = guard.scoped("mimo", "MIMO_TOKEN_PLAN_KEY");

        payg.store("sk-payg", AuthCredentialsStoreMode::File).expect("store payg");
        token_plan
            .store("tp-token-plan", AuthCredentialsStoreMode::File)
            .expect("store token plan");

        assert_eq!(payg.load(AuthCredentialsStoreMode::File).expect("load payg").as_deref(), Some("sk-payg"));
        assert_eq!(
            token_plan
                .load(AuthCredentialsStoreMode::File)
                .expect("load token plan")
                .as_deref(),
            Some("tp-token-plan")
        );
    }

    #[test]
    fn default_identity_lazily_migrates_provider_only_storage() {
        let guard = TestStore::new();
        let legacy = guard.store.custom_api_key("mimo");
        let target = guard.scoped("mimo", "MIMO_API_KEY");

        legacy
            .store("legacy-key", AuthCredentialsStoreMode::File)
            .expect("store legacy key");
        assert_eq!(
            target
                .load_with_legacy_fallback(AuthCredentialsStoreMode::File, true)
                .expect("migrate legacy key")
                .as_deref(),
            Some("legacy-key")
        );
        assert_eq!(legacy.load(AuthCredentialsStoreMode::File).expect("legacy should be cleared"), None);
        assert_eq!(
            target
                .load(AuthCredentialsStoreMode::File)
                .expect("load migrated key")
                .as_deref(),
            Some("legacy-key")
        );
    }

    #[test]
    fn non_default_identity_does_not_reuse_provider_only_storage() {
        let guard = TestStore::new();
        let legacy = guard.store.custom_api_key("mimo");
        let token_plan = guard.scoped("mimo", "MIMO_TOKEN_PLAN_KEY");

        legacy
            .store("legacy-payg", AuthCredentialsStoreMode::File)
            .expect("store legacy key");
        assert_eq!(
            token_plan
                .load_with_legacy_fallback(AuthCredentialsStoreMode::File, false)
                .expect("load token-plan key"),
            None
        );
        assert_eq!(
            legacy.load(AuthCredentialsStoreMode::File).expect("legacy remains"),
            Some("legacy-payg".to_string())
        );
    }

    #[test]
    fn clearing_one_identity_does_not_clear_another() {
        let guard = TestStore::new();
        let payg = guard.scoped("mimo", "MIMO_API_KEY");
        let token_plan = guard.scoped("mimo", "MIMO_TOKEN_PLAN_KEY");

        payg.store("sk-payg", AuthCredentialsStoreMode::File).expect("store payg");
        token_plan
            .store("tp-token-plan", AuthCredentialsStoreMode::File)
            .expect("store token plan");
        payg.clear_with_legacy_fallback(AuthCredentialsStoreMode::File, true)
            .expect("clear payg");

        assert_eq!(payg.load(AuthCredentialsStoreMode::File).expect("payg cleared"), None);
        assert_eq!(
            token_plan
                .load(AuthCredentialsStoreMode::File)
                .expect("token plan remains")
                .as_deref(),
            Some("tp-token-plan")
        );
    }

    #[test]
    fn keyring_mode_falls_back_to_encrypted_file_when_keyring_is_unavailable() {
        let root = TempDir::new().expect("create temp root");
        let paths = AuthStore::in_directory(root.path())
            .expect("temporary store")
            .paths()
            .expect("temporary paths");
        let store = AuthStore::new(paths, std::sync::Arc::new(UnavailableKeyring));
        let storage = store.custom_api_key("stepfun");

        storage
            .store("test-stepfun-key", AuthCredentialsStoreMode::Keyring)
            .expect("keyring mode should fall back to encrypted file storage");
        assert_eq!(
            storage
                .load(AuthCredentialsStoreMode::Keyring)
                .expect("load API key")
                .as_deref(),
            Some("test-stepfun-key")
        );
    }

    #[derive(Debug)]
    struct UnavailableKeyring;

    impl crate::KeyringBackend for UnavailableKeyring {
        fn entry(&self, _service: &str, _user: &str) -> keyring_core::Result<keyring_core::Entry> {
            Err(keyring_core::Error::NotSupportedByStore("unavailable".to_string()))
        }

        fn is_functional(&self) -> bool {
            false
        }
    }
}
