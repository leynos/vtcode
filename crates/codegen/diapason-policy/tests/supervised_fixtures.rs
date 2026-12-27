//! The offline checker reaches a passing verdict through its real supervisor.
#![cfg(target_os = "linux")]
use rstest::rstest;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Only catches a checker that never reaches a verdict.
const HANG_LIMIT: Duration = Duration::from_secs(60);

fn check(flag: &str, path: &Path) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_diapason-policy")).arg(flag).arg(path).output()
}

/// Asks until the checker gives a verdict other than a timeout.
///
/// The production budget includes the worker's startup, so a busy machine can
/// exceed it and the checker then correctly reports a timeout. That says nothing
/// about the unit. Any other verdict is returned at once, so a wrong one fails.
fn verdict(flag: &str, path: &Path) -> std::io::Result<Output> {
    let started = Instant::now();
    loop {
        let output = check(flag, path)?;
        if output.stdout != b"fault:timeout\n" || started.elapsed() >= HANG_LIMIT {
            return Ok(output);
        }
    }
}

#[rstest]
#[case::unit("--check-unit", "advisory", "fixtures_valid\n")]
#[case::root("--check-root", "", "root_fixtures_valid\n")]
fn supervised_worker_accepts_a_valid_unit(#[case] flag: &str, #[case] checked: &str, #[case] message: &str) {
    let root = tempfile::tempdir().expect("root");
    let unit = root.path().join("advisory");
    fs::create_dir(&unit).expect("unit directory");
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/advisory");
    for file in ["manifest.json", "policy.rego", "case.json", "data.json"] {
        let _bytes = fs::copy(samples.join(file), unit.join(file)).expect("copy the sample unit");
    }

    let output = verdict(flag, &root.path().join(checked)).expect("run the checker");

    assert_eq!(String::from_utf8_lossy(&output.stdout), message);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stderr.is_empty());
}
