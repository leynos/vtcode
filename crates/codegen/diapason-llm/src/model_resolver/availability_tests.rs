//! Availability-outcome tests for model resolution.
//!
//! `availability_with_key` reports one of five states, and each depends on a
//! different fact: whether the provider runs locally, whether the application
//! manages its auth, whether a credential resolves, whether the key name is
//! usable, or whether nothing supplies a key. Each test isolates one fact.

use super::*;

const ANTHROPIC_MODEL: &str = "claude-sonnet-5";

/// A local provider whose model needs no remote auth reports `LocalOnly`.
#[test]
fn availability_reports_local_only_for_a_local_model() {
    let availability =
        ModelResolver::availability_with_key(Provider::Ollama, "llama3.2", None, AuthCredentialsStoreMode::File);

    assert_eq!(availability, ModelAvailability::LocalOnly);
}

/// A provider whose authentication the application manages needs no API key.
#[test]
fn availability_reports_managed_auth_for_a_managed_provider() {
    let availability =
        ModelResolver::availability_with_key(Provider::Copilot, "gpt-4o", None, AuthCredentialsStoreMode::File);

    assert_eq!(availability, ModelAvailability::ManagedAuthAvailable);
}

/// A resolvable environment credential makes the model available.
#[test]
fn availability_reports_available_for_an_environment_credential() {
    const KEY: &str = "DIAPASON_TEST_AVAILABLE_KEY";
    let guard = diapason_commons::env_lock::lock();
    let previous = std::env::var_os(KEY);
    guard.set_var(KEY, "test-secret");

    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some(KEY),
        AuthCredentialsStoreMode::File,
    );

    guard.restore_var(KEY, previous.as_ref());
    assert_eq!(availability, ModelAvailability::Available);
}

/// With no environment, workspace or stored credential, the key is missing.
#[test]
fn availability_reports_missing_credential_without_any_source() {
    const KEY: &str = "DIAPASON_TEST_MISSING_CREDENTIAL_KEY";
    let guard = diapason_commons::env_lock::lock();
    let previous = std::env::var_os(KEY);
    guard.remove_var(KEY);

    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some(KEY),
        AuthCredentialsStoreMode::File,
    );

    guard.restore_var(KEY, previous.as_ref());
    assert_eq!(availability, ModelAvailability::MissingCredential);
}

/// A key name that cannot form a credential identity is a configuration fault.
#[test]
fn availability_reports_misconfigured_for_an_unusable_key_name() {
    let availability = ModelResolver::availability_with_key(
        Provider::Anthropic,
        ANTHROPIC_MODEL,
        Some("NOT-A-VALID-KEY"),
        AuthCredentialsStoreMode::File,
    );

    assert_eq!(availability, ModelAvailability::Misconfigured);
}
