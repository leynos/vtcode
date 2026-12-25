//! Root-level admission faults that are found before any worker starts.
//!
//! Verdicts that need a worker are in `src/fixtures/tests.rs`, where they do not
//! race the production budget.
#![cfg(target_os = "linux")]

use rstest::rstest;
use std::fs;
use std::path::Path;
use std::process::Command;

fn install(root: &Path, name: &str, package: &str) -> std::io::Result<()> {
    let path = root.join(name);
    fs::create_dir(&path)?;
    for file in ["manifest.json", "policy.rego", "case.json", "data.json"] {
        let text = fs::read_to_string(format!("tests/fixtures/advisory/{file}"))?;
        fs::write(path.join(file), text.replace("advisory", package))?;
    }
    Ok(())
}

#[rstest]
#[case::empty("empty", 1, "fault:source")]
#[case::unapproved_replacement("replace", 1, "fault:source")]
#[case::duplicate("duplicate", 1, "fault:source")]
fn complete_directory_verdict(#[case] mode: &str, #[case] code: i32, #[case] message: &str) {
    let root = tempfile::tempdir().expect("root");
    if mode != "empty" {
        install(root.path(), "z", "advisory").expect("first unit");
        install(root.path(), "a", if mode == "duplicate" { "advisory" } else { "second" }).expect("second unit");
    }
    let sibling = root.path().join("a");
    if mode == "replace" {
        let target = diapason_policy::source::Source::load(fs::File::open(root.path().join("z")).expect("unit"))
            .expect("load target");
        let path = sibling.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("manifest")).expect("parse");
        manifest["mode"] = serde_json::json!("replace");
        manifest["replaces"] = serde_json::json!({"unit_id":"user.advisory","digest":target.digest()});
        fs::write(path, manifest.to_string()).expect("replacement");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .arg("--check-root")
        .arg(root.path())
        .output()
        .expect("root checker");
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.stdout, format!("{message}\n").as_bytes());
    assert!(output.stderr.is_empty());
}
