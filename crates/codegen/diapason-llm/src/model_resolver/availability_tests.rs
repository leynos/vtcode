//! Availability-outcome tests for model resolution.
//!
//! `availability_with_key` reports one of five states, and each depends on a
//! different fact: whether the provider runs locally, whether the application
//! manages its auth, whether a credential resolves, whether the key name is
//! usable, or whether nothing supplies a key. Each test isolates one fact.

use super::*;

const ANTHROPIC_MODEL: &str = "claude-sonnet-5";

/// Keep both the current and legacy stores empty, even on developer machines.
struct IsolatedCredentials {
    guard: diapason_commons::env_lock::EnvGuard,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
    directory: tempfile::TempDir,
}

impl Drop for IsolatedCredentials {
    fn drop(&mut self) {
        for (key, value) in &self.previous {
            self.guard.restore_var(key, value.as_ref());
        }
    }
}

fn isolated_credentials() -> IsolatedCredentials {
    let directory = tempfile::tempdir().expect("temporary credential directory");
    let guard = diapason_commons::env_lock::lock();
    let paths = ["HOME", "XDG_CONFIG_HOME", "DIAPASON_HOME", "APPDATA"];
    let keys = [
        "DIAPASON_TEST_AVAILABLE_KEY",
        "DIAPASON_TEST_MISSING_CREDENTIAL_KEY",
        "ANTHROPIC_API_KEY",
    ];
    let previous = paths.into_iter().chain(keys).map(|key| (key, std::env::var_os(key))).collect();
    let isolated = IsolatedCredentials { guard, previous, directory };
    for key in paths {
        isolated.guard.set_var(key, isolated.directory.path());
    }
    for key in keys {
        isolated.guard.remove_var(key);
    }
    isolated
}

/// A local provider whose model needs no remote auth reports `LocalOnly`.
#[test]
fn availability_reports_local_only_for_a_local_model() {
    let _isolated = isolated_credentials();
    let availability =
        ModelResolver::availability_with_key(Provider::Ollama, "llama3.2", None, AuthCredentialsStoreMode::File);

    assert_eq!(availability, ModelAvailability::LocalOnly);
}

/// A provider whose authentication the application manages needs no API key.
#[test]
fn availability_reports_managed_auth_for_a_managed_provider() {
    let _isolated = isolated_credentials();
    let availability =
        ModelResolver::availability_with_key(Provider::Copilot, "gpt-4o", None, AuthCredentialsStoreMode::File);

    assert_eq!(availability, ModelAvailability::ManagedAuthAvailable);
}

/// A resolvable environment credential makes the model available.
#[test]
fn availability_reports_available_for_an_environment_credential() {
    let isolated = isolated_credentials();
    const KEY: &str = "DIAPASON_TEST_AVAILABLE_KEY";
    isolated.guard.set_var(KEY, "test-secret");

    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some(KEY),
        AuthCredentialsStoreMode::File,
    );

    assert_eq!(availability, ModelAvailability::Available);
}

/// With no environment, workspace or stored credential, the key is missing.
#[test]
fn availability_reports_missing_credential_without_any_source() {
    let _isolated = isolated_credentials();
    const KEY: &str = "DIAPASON_TEST_MISSING_CREDENTIAL_KEY";

    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some(KEY),
        AuthCredentialsStoreMode::File,
    );

    assert_eq!(availability, ModelAvailability::MissingCredential);
}

/// A key name that cannot form a credential identity is a configuration fault.
#[test]
fn availability_reports_misconfigured_for_an_unusable_key_name() {
    let _isolated = isolated_credentials();
    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some("NOT-A-VALID-KEY"),
        AuthCredentialsStoreMode::File,
    );

    assert_eq!(availability, ModelAvailability::Misconfigured);
}
