//! Checks that the `diapason` binary dispatches the `pods` subcommands.
//!
//! The binary runs with temporary user directories, so it cannot read or change
//! the developer's own configuration.
#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, test, or API-shape suppression."
)]
use predicates::str::contains;
use tempfile::tempdir;

#[test]
fn pods_list_dispatches_through_the_binary() {
    let home = tempdir().expect("create temp home");

    let _assertion = assert_cmd::cargo::cargo_bin_cmd!("diapason")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("XDG_STATE_HOME", home.path().join(".state"))
        .env("XDG_DATA_HOME", home.path().join(".data"))
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .args(["pods", "list"])
        .assert()
        .failure()
        .stderr(contains("no active pod configured"));
}
