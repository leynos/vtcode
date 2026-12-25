//! Pins the credential precedence against injected sources.
//!
//! Each test reads its own temporary sign-in storage, an in-memory keyring and
//! a stand-in environment, so nothing of the developer's can answer a lookup.

use diapason_auth::{AuthStore, OpenAIChatGptSession, OpenRouterToken};
use rstest::rstest;
use tempfile::TempDir;

use super::*;
use crate::auth::AuthCredentialsStoreMode::File;

/// The provider and key name one lookup asks for.
#[derive(Clone, Copy)]
struct Key {
    provider: &'static str,
    name: &'static str,
}

const OPENROUTER: Key = Key { provider: "openrouter", name: "OPENROUTER_API_KEY" };
const OPENROUTER_TEAM: Key = Key {
    provider: "openrouter",
    name: "OPENROUTER_TEAM_KEY",
};
const OPENAI: Key = Key { provider: "openai", name: "OPENAI_API_KEY" };
const MYCORP: Key = Key { provider: "mycorp", name: "MYCORP_API_KEY" };
const MYCORP_BILLING: Key = Key { provider: "mycorp", name: "MYCORP_BILLING_KEY" };

fn empty_environment(_name: &str) -> Option<String> {
    None
}

fn openrouter_environment(name: &str) -> Option<String> {
    (name == "OPENROUTER_API_KEY").then(|| "env-key".to_owned())
}

/// Sign-in storage and a workspace, both inside one temporary directory.
struct Fixture {
    root: TempDir,
    auth: AuthStore,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create temporary directory");
        let auth = AuthStore::in_directory(root.path()).expect("temporary auth store");
        Self { root, auth }
    }

    /// Writes a workspace `.env` that holds `key`.
    fn write_dotenv(&self, key: Key) {
        let line = format!("{}=workspace-key\n", key.name);
        std::fs::write(self.root.path().join(".env"), line).expect("write dotenv");
    }

    /// Signs in to the key's provider through its own OAuth flow.
    fn sign_in(&self, key: Key) {
        match key.provider {
            "openrouter" => {
                let token = OpenRouterToken {
                    api_key: "oauth-token".to_owned(),
                    obtained_at: 1,
                    expires_at: None,
                    label: None,
                };
                self.auth.save_openrouter_token(&token, File).expect("save token");
            }
            "openai" => {
                let session = OpenAIChatGptSession {
                    openai_api_key: "session-api-key".to_owned(),
                    id_token: "id-token".to_owned(),
                    access_token: "access-token".to_owned(),
                    refresh_token: "refresh-token".to_owned(),
                    account_id: None,
                    email: None,
                    plan: None,
                    obtained_at: 1,
                    refreshed_at: 1,
                    expires_at: None,
                };
                self.auth.save_openai_chatgpt_session(&session, File).expect("save session");
            }
            other => panic!("{other} has no OAuth sign-in"),
        }
    }

    fn store_key(&self, key: Key) {
        let identity = CredentialIdentity::new(key.provider, key.name).expect("valid identity");
        let storage = self.auth.custom_api_key_for_identity(identity).expect("scoped storage");
        storage.store("stored-key", File).expect("store key");
    }

    fn resolve(&self, environment: fn(&str) -> Option<String>, key: Key) -> Option<(CredentialSource, Option<String>)> {
        let sources = Sources { environment, auth: &self.auth, mode: File };
        resolve_credential_in(sources, key.provider, key.name, Some(self.root.path()))
            .expect("resolve credential")
            .map(|credential| (credential.source, credential.secret))
    }
}

/// Every source below the expected one also holds a credential.
#[rstest]
#[case::environment_wins(OPENROUTER, openrouter_environment, true, (CredentialSource::Env, Some("env-key")))]
#[case::dotenv_beats_oauth(OPENROUTER, empty_environment, true, (CredentialSource::Workspace, Some("workspace-key")))]
#[case::oauth_token_beats_storage(OPENROUTER, empty_environment, false, (CredentialSource::OAuth, Some("oauth-token")))]
#[case::chatgpt_session_has_no_secret(OPENAI, empty_environment, false, (CredentialSource::OAuth, None))]
fn the_first_source_holding_the_credential_wins(
    #[case] key: Key,
    #[case] environment: fn(&str) -> Option<String>,
    #[case] with_dotenv: bool,
    #[case] expected: (CredentialSource, Option<&str>),
) {
    let fixture = Fixture::new();
    if with_dotenv {
        fixture.write_dotenv(key);
    }
    fixture.sign_in(key);
    fixture.store_key(key);

    let resolved = fixture.resolve(environment, key);

    let (source, secret) = expected;
    assert_eq!(resolved, Some((source, secret.map(str::to_owned))));
}

#[test]
fn dotenv_beats_a_stored_key() {
    let fixture = Fixture::new();
    fixture.write_dotenv(MYCORP);
    fixture.store_key(MYCORP);

    let resolved = fixture.resolve(empty_environment, MYCORP);

    assert_eq!(resolved, Some((CredentialSource::Workspace, Some("workspace-key".to_owned()))));
}

#[test]
fn a_stored_key_is_returned_from_secure_storage() {
    let fixture = Fixture::new();
    fixture.store_key(MYCORP);

    let resolved = fixture.resolve(empty_environment, MYCORP);

    assert_eq!(resolved, Some((CredentialSource::SecureStorage, Some("stored-key".to_owned()))));
}

#[test]
fn oauth_is_ignored_for_a_key_other_than_the_default() {
    let fixture = Fixture::new();
    fixture.sign_in(OPENROUTER);

    assert_eq!(fixture.resolve(empty_environment, OPENROUTER_TEAM), None);
}

#[rstest]
#[case::default_key(MYCORP, Some("legacy-key"))]
#[case::another_key(MYCORP_BILLING, None)]
fn only_the_default_key_reuses_the_legacy_entry(#[case] key: Key, #[case] secret: Option<&str>) {
    let fixture = Fixture::new();
    let legacy = fixture.auth.custom_api_key(key.provider);
    legacy.store("legacy-key", File).expect("seed legacy entry");

    let resolved = fixture.resolve(empty_environment, key);

    assert_eq!(resolved, secret.map(|secret| (CredentialSource::SecureStorage, Some(secret.to_owned()))));
}
