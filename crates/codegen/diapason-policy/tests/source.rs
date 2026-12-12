//! Descriptor-relative source and policy digest regression tests.
#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "Temporary fixture setup must succeed before exercising admission."
)]

use diapason_policy::source::{Source, SourceError};
use rstest::rstest;
use rustix::fs::{Mode, mkfifoat};
use serde_json::json;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::Path;
use tempfile::TempDir;

fn manifest(modules: Vec<String>, data_files: Vec<String>, fixtures: Vec<String>) -> Vec<u8> {
    json!({
        "schema_version": 1,
        "input_version": 1,
        "unit_id": "user.example",
        "revision": "1",
        "namespace": "diapason.units.example",
        "entrypoint": "data.diapason.units.example.result",
        "modules": modules,
        "data_files": data_files,
        "fixtures": fixtures,
        "dependency_digests": {},
        "mode": "add"
    })
    .to_string()
    .into_bytes()
}

fn unit() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("manifest.json"), manifest(vec!["policy.rego".into()], vec![], vec![]))
        .expect("manifest");
    fs::write(dir.path().join("policy.rego"), b"package diapason.units.example\n").expect("module");
    dir
}

fn load(path: &Path) -> Result<Source, SourceError> {
    Source::load(File::open(path).expect("unit directory"))
}

#[rstest]
fn retains_bytes_after_source_file_is_removed() {
    let dir = unit();
    let source = load(dir.path()).expect("load");
    fs::remove_file(dir.path().join("policy.rego")).expect("remove");
    assert_eq!(
        source.files().get("policy.rego").map(Vec::as_slice),
        Some(b"package diapason.units.example\n".as_slice())
    );
    assert_eq!(source.manifest().modules(), &["policy.rego"]);
    assert!(source.digest().starts_with("sha256:"));
}

#[rstest]
#[case("undeclared.txt")]
#[case("other.rego")]
fn rejects_undeclared_file(#[case] name: &str) {
    let dir = unit();
    fs::write(dir.path().join(name), b"extra").expect("extra");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Entries);
}

#[rstest]
fn rejects_undeclared_subdirectory_even_when_empty() {
    let dir = unit();
    fs::create_dir(dir.path().join("extra")).expect("extra");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Entries);
}

#[rstest]
#[case(true)]
#[case(false)]
fn rejects_symlinks(#[case] declared: bool) {
    let dir = unit();
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("target");
    fs::write(&target, b"content").expect("target");
    let name = if declared { "policy.rego" } else { "other.rego" };
    if declared {
        fs::remove_file(dir.path().join(name)).expect("remove");
    }
    symlink(&target, dir.path().join(name)).expect("symlink");
    assert!(load(dir.path()).is_err());
}

#[rstest]
fn rejects_hardlinked_file() {
    let dir = unit();
    let outside = tempfile::tempdir().expect("outside");
    fs::hard_link(dir.path().join("policy.rego"), outside.path().join("copy.rego")).expect("hardlink");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Entries);
}

#[rstest]
fn fifo_does_not_block() {
    let dir = unit();
    fs::remove_file(dir.path().join("policy.rego")).expect("remove");
    let root = File::open(dir.path()).expect("root");
    mkfifoat(&root, "policy.rego", Mode::RWXU).expect("fifo");
    assert_eq!(Source::load(root).unwrap_err(), SourceError::Entries);
}

#[rstest]
fn rejects_oversized_module() {
    let dir = unit();
    fs::write(dir.path().join("policy.rego"), vec![b'x'; 256 * 1024 + 1]).expect("write");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Limit);
}

#[rstest]
fn rejects_aggregate_over_one_mebibyte() {
    let dir = unit();
    let data_files: Vec<String> = (0..3).map(|i| format!("data{i}.json")).collect();
    fs::write(dir.path().join("manifest.json"), manifest(vec!["policy.rego".into()], data_files.clone(), vec![]))
        .expect("manifest");
    fs::write(dir.path().join("policy.rego"), vec![b'x'; 256 * 1024]).expect("module");
    for path in data_files {
        let mut json = b"{}".to_vec();
        json.resize(256 * 1024, b' ');
        fs::write(dir.path().join(path), json).expect("data");
    }
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Limit);
}

#[rstest]
fn rejects_invalid_module_utf8() {
    let dir = unit();
    fs::write(dir.path().join("policy.rego"), [0xff]).expect("write");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Entries);
}

#[rstest]
#[case("data.json", br#"{"a":1,"a":2}"#.as_slice())]
#[case("data.json", br#"[1,2]"#.as_slice())]
#[case("tests/case.json", br#"{"a":1,"a":2}"#.as_slice())]
fn rejects_invalid_json(#[case] path: &str, #[case] data: &[u8]) {
    let dir = unit();
    let (data_files, fixtures) = if path == "data.json" {
        (vec![path.into()], vec![])
    } else {
        (vec![], vec![path.into()])
    };
    fs::write(dir.path().join("manifest.json"), manifest(vec!["policy.rego".into()], data_files, fixtures))
        .expect("manifest");
    if let Some(parent) = dir.path().join(path).parent() {
        fs::create_dir_all(parent).expect("fixture directory");
    }
    fs::write(dir.path().join(path), data).expect("json");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Json);
}

#[rstest]
fn accepts_nested_fixture() {
    let dir = unit();
    fs::write(
        dir.path().join("manifest.json"),
        manifest(vec!["policy.rego".into()], vec![], vec!["tests/case.json".into()]),
    )
    .expect("manifest");
    fs::create_dir(dir.path().join("tests")).expect("directory");
    fs::write(dir.path().join("tests/case.json"), b"{}").expect("fixture");
    let source = load(dir.path()).expect("load");
    assert_eq!(source.files().get("tests/case.json").map(Vec::as_slice), Some(b"{}".as_slice()));
    assert!(source.files().contains_key("manifest.json"));
}

#[rstest]
fn digest_changes_with_content_and_is_independent_of_creation_order() {
    let first = unit();
    let second = tempfile::tempdir().expect("second");
    fs::write(second.path().join("policy.rego"), b"package diapason.units.example\n").expect("module");
    fs::write(second.path().join("manifest.json"), fs::read(first.path().join("manifest.json")).expect("read"))
        .expect("manifest");
    let baseline = load(first.path()).expect("first").digest().to_owned();
    assert_eq!(baseline, load(second.path()).expect("second").digest());
    fs::write(second.path().join("policy.rego"), b"package diapason.units.changed\n").expect("change");
    assert_ne!(baseline, load(second.path()).expect("changed").digest());
}

#[rstest]
fn rejects_excessive_directory_depth() {
    let dir = unit();
    fs::remove_file(dir.path().join("policy.rego")).expect("remove");
    let path = format!("{}policy.rego", "a/".repeat(33));
    fs::create_dir_all(dir.path().join(path.strip_suffix("/policy.rego").unwrap_or(""))).expect("dirs");
    fs::write(dir.path().join(&path), b"package diapason.units.example\n").expect("module");
    fs::write(dir.path().join("manifest.json"), manifest(vec![path], vec![], vec![])).expect("manifest");
    assert_eq!(load(dir.path()).unwrap_err(), SourceError::Limit);
}
