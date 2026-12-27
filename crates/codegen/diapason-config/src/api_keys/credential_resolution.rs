//! Credential resolution for a provider/key identity.
//!
//! This module owns the source precedence and secure-storage boundary. The
//! parent `api_keys` module re-exports this API as the stable public facade;
//! callers must not depend on this implementation module directly.

use anyhow::{Context, Result};
use diapason_auth::AuthStore;
use std::path::Path;
use std::str::FromStr;

use crate::auth::{CredentialIdentity, CustomApiKeyStorage};
use crate::models::Provider;

use super::{ApiKeySources, alternate_env_var, api_key_env_var, credential_identity, read_env_var};

/// A resolved credential and the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCredential {
    /// Provider/key identity used for this lookup.
    pub identity: CredentialIdentity,
    /// Resolution source.
    pub source: CredentialSource,
    /// Secret material. OAuth sessions that do not expose an API key have no
    /// secret here but still report their source.
    pub secret: Option<String>,
    /// Environment variable name when the source is environment-backed.
    pub env_var: Option<String>,
}

/// Where a provider's credential was discovered.
///
/// Used by the first-run wizard and model picker to show why a provider is
/// ready without re-prompting for a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSource {
    /// Process environment variable — covers shell exports (e.g. `~/.zshrc`)
    /// and values loaded from a workspace `.env` by `load_dotenv()`.
    Env,
    /// Workspace `.env` file.
    Workspace,
    /// OS keyring / encrypted file storage (`CustomApiKeyStorage`).
    SecureStorage,
    /// Active OAuth session (OpenRouter or OpenAI ChatGPT).
    OAuth,
    /// Auth is managed by an external CLI (e.g. GitHub Copilot via `copilot`).
    ManagedAuth,
    /// Local server — no key required (Ollama, LM Studio, llama.cpp).
    Local,
}

impl CredentialSource {
    /// One-line, user-facing description of where the credential came from.
    pub fn describe(self, provider: Provider) -> &'static str {
        match self {
            Self::Env => "found in environment",
            Self::Workspace => "found in workspace .env",
            Self::SecureStorage => "stored in secure storage",
            Self::OAuth => "OAuth session active",
            Self::ManagedAuth => "managed by external CLI",
            Self::Local => {
                if provider.is_local() {
                    "local — no key required"
                } else {
                    "ready"
                }
            }
        }
    }
}

/// Get an API key for a provider using the platform-default storage backend.
pub fn get_api_key(provider: &str, sources: &ApiKeySources) -> Result<String> {
    get_api_key_with_mode(provider, sources, crate::auth::AuthCredentialsStoreMode::default())
}

/// Get an API key using the configured secure-storage backend.
///
/// Environment variables remain the highest-priority source. Secure storage
/// is read with `storage_mode` so a key written to an explicitly configured
/// backend is resolved from that same backend on every startup.
pub fn get_api_key_with_mode(
    provider: &str,
    _sources: &ApiKeySources,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<String> {
    get_api_key_from_store(&AuthStore::system(), provider, storage_mode)
}

/// [`get_api_key_with_mode`] reading secure storage through `auth`.
pub fn get_api_key_from_store(
    auth: &AuthStore,
    provider: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<String> {
    let normalized_provider = provider.trim().to_lowercase();
    let inferred_env = api_key_env_var(&normalized_provider);

    // Local providers intentionally accept an empty key. Managed-auth
    // providers have their own login flows and must not be treated as API-key
    // providers.
    match normalized_provider.as_str() {
        "ollama" | "lmstudio" | "llamacpp" | "llama.cpp" | "llama-cpp" => {
            return Ok(read_env_var(&inferred_env)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_default());
        }
        "copilot" => {
            return Err(anyhow::anyhow!(
                "GitHub Copilot authentication is managed by the official `copilot` CLI. Run `diapason login copilot`."
            ));
        }
        "codex" => {
            return Err(anyhow::anyhow!(
                "Codex authentication is managed by the official `codex app-server`. Run `diapason login codex`."
            ));
        }
        _ => {}
    }

    if let Some(resolved) = resolve_credential_in(
        Sources::with_process_environment(auth, storage_mode),
        &normalized_provider,
        &inferred_env,
        None,
    )? {
        if let Some(secret) = resolved.secret {
            return Ok(secret);
        }

        // A ChatGPT OAuth session is a valid OpenAI credential, but it does
        // not provide an API key to callers that explicitly request API-key
        // authentication. Continue to the independent key-scoped API-key
        // entry instead of treating the OAuth marker as missing.
        if resolved.source == CredentialSource::OAuth
            && let Some(secret) = load_stored_credential_in(
                auth,
                &normalized_provider,
                &api_key_env_var(&normalized_provider),
                storage_mode,
            )?
        {
            return Ok(secret);
        }
    }

    let message = match normalized_provider.as_str() {
        "gemini" => "GEMINI_API_KEY or GOOGLE_API_KEY not set".to_owned(),
        "qwen" => "QWEN_API_KEY or DASHSCOPE_API_KEY not set".to_owned(),
        "meta" => "META_API_KEY or MODEL_API_KEY not set".to_owned(),
        _ => format!(
            "{normalized_provider} API key not found. Export {inferred_env} in your shell, or store it with `diapason secret add {normalized_provider}` (it is kept in secure storage, not a workspace .env).",
        ),
    };
    Err(anyhow::anyhow!(message))
}

/// Store a provider/key credential in the configured secure-storage backend.
pub fn store_credential_with_mode(
    provider: &str,
    key_name: &str,
    secret: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<CredentialIdentity>> {
    let Some(identity) = credential_identity(provider, key_name)? else {
        return Ok(None);
    };
    CustomApiKeyStorage::for_identity(identity.clone())?
        .store(secret, storage_mode)
        .with_context(|| {
            format!(
                "failed to persist credential for provider '{}' and key '{}' securely",
                identity.provider(),
                identity.key_name()
            )
        })?;
    Ok(Some(identity))
}

/// Clear a provider/key credential from secure storage.
///
/// Legacy provider-only storage is cleared only for the provider's default
/// key name. Non-default identities must never delete or reuse that legacy
/// entry because its profile is ambiguous.
pub fn clear_credential_with_mode(
    provider: &str,
    key_name: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<CredentialIdentity>> {
    let Some(identity) = credential_identity(provider, key_name)? else {
        return Ok(None);
    };
    let default_key_name = api_key_env_var(provider);
    let clear_legacy = identity.uses_default_key_name(&default_key_name);
    CustomApiKeyStorage::for_identity(identity.clone())?
        .clear_with_legacy_fallback(storage_mode, clear_legacy)
        .with_context(|| {
            format!(
                "failed to clear credential for provider '{}' and key '{}' securely",
                identity.provider(),
                identity.key_name()
            )
        })?;
    Ok(Some(identity))
}

/// Resolve a credential using the platform-default secure-storage backend.
pub fn resolve_credential(
    provider: &str,
    key_name: &str,
    workspace: Option<&Path>,
) -> Result<Option<ResolvedCredential>> {
    resolve_credential_with_mode(provider, key_name, workspace, crate::auth::AuthCredentialsStoreMode::default())
}

/// Resolve a provider/key credential with explicit storage mode.
///
/// Precedence is process environment, workspace `.env`, provider OAuth, and
/// key-scoped secure storage. Provider-only storage is considered only when
/// `key_name` is equivalent to the provider's default environment variable;
/// such an entry is migrated lazily into the key-scoped namespace.
pub fn resolve_credential_with_mode(
    provider: &str,
    key_name: &str,
    workspace: Option<&Path>,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<ResolvedCredential>> {
    let auth = AuthStore::system();
    resolve_credential_in(Sources::with_process_environment(&auth, storage_mode), provider, key_name, workspace)
}

/// Where one lookup reads from: the environment, and which store and backend
/// hold sign-ins and saved keys.
#[derive(Clone, Copy)]
struct Sources<'a> {
    environment: fn(&str) -> Option<String>,
    auth: &'a AuthStore,
    mode: crate::auth::AuthCredentialsStoreMode,
}

impl<'a> Sources<'a> {
    /// The process environment with the given secure storage.
    fn with_process_environment(auth: &'a AuthStore, mode: crate::auth::AuthCredentialsStoreMode) -> Self {
        Self { environment: read_env_var, auth, mode }
    }
}

/// Looks up `provider`'s `key_name`.
///
/// The order of the sources below is the credential precedence. The first one
/// that holds the credential reports it, and no later source is read.
fn resolve_credential_in(
    sources: Sources<'_>,
    provider: &str,
    key_name: &str,
    workspace: Option<&Path>,
) -> Result<Option<ResolvedCredential>> {
    let Some(request) = CredentialRequest::new(provider, key_name)? else {
        return Ok(None);
    };
    if let Some(found) = request.find_in_environment(sources) {
        return Ok(Some(found));
    }
    if let Some(found) = request.find_in_workspace(workspace)? {
        return Ok(Some(found));
    }
    if let Some(found) = request.find_in_oauth(sources)? {
        return Ok(Some(found));
    }
    request.find_in_secure_storage(sources)
}

/// The key identities one lookup accepts.
struct CredentialRequest {
    /// The provider name, trimmed and in lower case.
    provider: String,
    identity: CredentialIdentity,
    /// The provider's alternate environment variable, accepted only when
    /// `identity` names the default one.
    alternate: Option<CredentialIdentity>,
    uses_default_key: bool,
}

impl CredentialRequest {
    /// Returns `None` when no key is named and the provider has no default.
    fn new(provider: &str, key_name: &str) -> Result<Option<Self>> {
        let provider = provider.trim().to_ascii_lowercase();
        let default_key_name = api_key_env_var(&provider);
        let key_name = match key_name.trim() {
            "" => default_key_name.as_str(),
            named => named,
        };
        if key_name.is_empty() {
            return Ok(None);
        }

        let identity = CredentialIdentity::new(&provider, key_name)?;
        let uses_default_key = identity.uses_default_key_name(&default_key_name);
        let alternate = if uses_default_key {
            alternate_identity(&provider, &identity)?
        } else {
            None
        };
        Ok(Some(Self { provider, identity, alternate, uses_default_key }))
    }

    /// The requested identity, then the alternate.
    fn candidates(&self) -> impl Iterator<Item = &CredentialIdentity> {
        std::iter::once(&self.identity).chain(&self.alternate)
    }

    fn find_in_environment(&self, sources: Sources<'_>) -> Option<ResolvedCredential> {
        self.candidates().find_map(|identity| {
            let secret = (sources.environment)(identity.key_name()).filter(|value| !value.trim().is_empty())?;
            Some(named_variable(identity, CredentialSource::Env, &secret))
        })
    }

    fn find_in_workspace(&self, workspace: Option<&Path>) -> Result<Option<ResolvedCredential>> {
        let Some(workspace) = workspace else {
            return Ok(None);
        };
        for identity in self.candidates() {
            let value = crate::workspace_env::read_workspace_env_value(workspace, identity.key_name())?;
            if let Some(secret) = value.filter(|value| !value.trim().is_empty()) {
                return Ok(Some(named_variable(identity, CredentialSource::Workspace, &secret)));
            }
        }
        Ok(None)
    }

    /// A provider's own sign-in stands in only for its default key.
    fn find_in_oauth(&self, sources: Sources<'_>) -> Result<Option<ResolvedCredential>> {
        if !self.uses_default_key {
            return Ok(None);
        }
        // A ChatGPT session is reported without a secret.
        let secret = match self.provider.as_str() {
            "openrouter" => sources
                .auth
                .load_openrouter_token(sources.mode)?
                .map(|token| Some(token.api_key)),
            "openai" => sources.auth.load_openai_chatgpt_session(sources.mode)?.map(|_session| None),
            _ => None,
        };
        Ok(secret.map(|secret| self.stored(CredentialSource::OAuth, secret)))
    }

    fn find_in_secure_storage(&self, sources: Sources<'_>) -> Result<Option<ResolvedCredential>> {
        // Tests explicitly override an environment variable to model an unset
        // variable. Do not let host credentials make those tests depend on the
        // developer's keyring or home directory.
        #[cfg(test)]
        if self
            .candidates()
            .any(|identity| super::test_storage_lookup_is_overridden(identity.key_name()))
        {
            return Ok(None);
        }

        let storage = sources.auth.custom_api_key_for_identity(self.identity.clone())?;
        let secret = storage.load_with_legacy_fallback(sources.mode, self.uses_default_key)?;
        Ok(secret.map(|secret| self.stored(CredentialSource::SecureStorage, Some(secret))))
    }

    /// A credential held for the requested identity, not in a variable.
    fn stored(&self, source: CredentialSource, secret: Option<String>) -> ResolvedCredential {
        ResolvedCredential {
            identity: self.identity.clone(),
            source,
            secret,
            env_var: None,
        }
    }
}

/// The identity of `provider`'s alternate environment variable, if it has one
/// that differs from `identity`.
fn alternate_identity(provider: &str, identity: &CredentialIdentity) -> Result<Option<CredentialIdentity>> {
    let alternate = Provider::from_str(provider)
        .ok()
        .and_then(alternate_env_var)
        .filter(|alternate| !alternate.eq_ignore_ascii_case(identity.key_name()));
    alternate.map(|name| CredentialIdentity::new(provider, name)).transpose()
}

/// A credential read from the environment variable that `identity` names.
fn named_variable(identity: &CredentialIdentity, source: CredentialSource, secret: &str) -> ResolvedCredential {
    ResolvedCredential {
        identity: identity.clone(),
        source,
        secret: Some(secret.trim().to_owned()),
        env_var: Some(identity.key_name().to_owned()),
    }
}

/// Resolve the API-key input for OpenAI account authentication.
pub fn resolve_openai_api_key_for_auth(
    storage_mode: crate::auth::AuthCredentialsStoreMode,
    allow_chatgpt_fallback: bool,
) -> Result<Option<String>> {
    match get_api_key_with_mode("openai", &ApiKeySources::default(), storage_mode) {
        Ok(api_key) => Ok(Some(api_key)),
        Err(_err)
            if allow_chatgpt_fallback
                && crate::auth::load_openai_chatgpt_session_with_mode(storage_mode)?.is_some() =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Load a provider's default API key from secure storage only.
pub fn load_stored_api_key_with_mode(
    provider: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<String>> {
    let key_name = api_key_env_var(provider);
    load_stored_credential_with_mode(provider, &key_name, storage_mode)
}

/// Load only the secure-storage value for a provider/key identity.
pub fn load_stored_credential_with_mode(
    provider: &str,
    key_name: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<String>> {
    load_stored_credential_in(&AuthStore::system(), provider, key_name, storage_mode)
}

fn load_stored_credential_in(
    auth: &AuthStore,
    provider: &str,
    key_name: &str,
    storage_mode: crate::auth::AuthCredentialsStoreMode,
) -> Result<Option<String>> {
    let Some(identity) = credential_identity(provider, key_name)? else {
        return Ok(None);
    };
    let default_key_name = api_key_env_var(provider);
    let allow_legacy = identity.uses_default_key_name(&default_key_name);
    let storage = auth.custom_api_key_for_identity(identity)?;
    // The auth layer handles keyring-to-file fallback internally when the
    // configured mode permits it. Provider-only storage is a legacy fallback
    // only for the provider's default key identity.
    storage
        .load_with_legacy_fallback(storage_mode, allow_legacy)
        .map(|value| value.filter(|key| !key.trim().is_empty()))
}

#[cfg(test)]
#[path = "credential_precedence_tests.rs"]
mod precedence_tests;
