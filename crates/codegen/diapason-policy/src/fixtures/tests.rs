//! Root admission and verdicts, with the workers run in process.
//!
//! A spawned worker has [`BUDGET_MS`] including its startup, which a busy
//! machine can exceed. These tests check outcomes, so they supply a worker that
//! evaluates directly. The supervisor's tests cover the budget.
use super::*;
use rstest::rstest;
use std::fs;
use std::path::Path;

fn in_process(mode: &str, input: File) -> Result<u8, &'static str> {
    let code = match mode {
        "--fixture-worker" => run_unit(input),
        "--snapshot-worker" => check_texts(input),
        _ => None,
    };
    Ok(code.unwrap_or(worker::FAULT))
}

fn overrun(_mode: &str, _input: File) -> Result<u8, &'static str> {
    Err("fault:timeout")
}

fn install(root: &Path, name: &str, package: &str) -> std::io::Result<()> {
    let path = root.join(name);
    fs::create_dir(&path)?;
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/advisory");
    for file in ["manifest.json", "policy.rego", "case.json", "data.json"] {
        let text = fs::read_to_string(samples.join(file))?;
        fs::write(path.join(file), text.replace("advisory", package))?;
    }
    Ok(())
}

fn two_units() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("root");
    install(root.path(), "z", "advisory").expect("first unit");
    install(root.path(), "a", "second").expect("second unit");
    root
}

/// What is wrong, or merely different, in the second unit.
enum Sibling {
    WrongFixture,
    InvalidModule,
    PrivateData,
}

#[rstest]
#[case::wrong_expected(Sibling::WrongFixture, Err("fault:fixtures"))]
#[case::compilation(Sibling::InvalidModule, Err("fault:fixtures"))]
#[case::private(Sibling::PrivateData, Ok("root_fixtures_valid"))]
fn every_unit_must_replay(#[case] change: Sibling, #[case] verdict: Result<&str, &str>) {
    let root = two_units();
    let sibling = root.path().join("a");
    match change {
        Sibling::WrongFixture => fs::write(sibling.join("case.json"), "{}").expect("wrong fixture"),
        Sibling::InvalidModule => fs::write(sibling.join("policy.rego"), "private marker").expect("invalid module"),
        Sibling::PrivateData => {
            for name in ["data.json", "case.json"] {
                let path = sibling.join(name);
                let text = fs::read_to_string(&path).expect("read");
                fs::write(path, text.replace(r#""kind": "review""#, r#""kind": "deny""#))
                    .expect("distinct private data");
            }
        }
    }
    assert_eq!(check_with(root.path().as_os_str(), true, &in_process), verdict);
}

#[rstest]
#[case::unit(false)]
#[case::root(true)]
fn a_worker_that_overruns_is_reported_as_a_timeout(#[case] whole_root: bool) {
    let root = two_units();
    let path = if whole_root {
        root.path().to_path_buf()
    } else {
        root.path().join("a")
    };
    assert_eq!(check_with(path.as_os_str(), whole_root, &overrun), Err("fault:timeout"));
}
