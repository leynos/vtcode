//! Supervised comparisons never print source text or grant execution.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "fixed test corpus and child pipes")]
use rstest::rstest;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn probe(input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .arg("--compare-legacy")
        .env("DIAPASON_COMMANDS_DENY_LIST", "sample")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.stderr.is_empty());
    assert!(!output.status.success());
    output
}

fn compare(input: &[u8]) -> Value {
    let output = probe(input);
    assert_eq!(output.status.code(), Some(2), "{}", String::from_utf8_lossy(&output.stdout));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[rstest]
fn shared_migration_cases() {
    for line in include_str!("fixtures/migration.jsonl").lines() {
        let report = compare(line.as_bytes());
        assert_eq!(report["agrees"], true, "{line}");
        assert_eq!(report["observed"], report["expected"]);
    }
}

#[rstest]
fn source_index_survives_blanks_and_invalid_patterns() {
    let request = json!({
        "schema_version":1,"expected":"forbidden",
        "command":{"family":"inventory","text":"CONTENT_CANARY",
            "config":{"allow_regex":["["]},
            "environment":{"DIAPASON_COMMANDS_ALLOW_LIST":"other, , CONTENT_CANARY"}}
    });
    let report = compare(request.to_string().as_bytes());
    assert!(!report.to_string().contains("CANARY"));
    assert_eq!(report["agrees"], false);
    assert_eq!(report["observed"], "allow");
    assert_eq!(
        report["matched"],
        json!({"origin":"environment","dialect":"text_prefix","index":2,"decision":"allow"})
    );
    assert_eq!(report["malformed"], json!([{"origin":"config","dialect":"regex","index":0,"decision":"allow"}]));
}

#[rstest]
#[case(json!({"schema_version":2,"expected":"allow","command":{"family":"inventory","text":"a","config":{},"environment":{}}}))]
#[case(json!({"schema_version":1,"expected":"allow","command":{"family":"inventory","text":"a","config":{},"environment":{"UNEXPECTED":"a"}}}))]
#[case(json!({"schema_version":1,"expected":"allow","command":{"family":"inventory","text":"a","config":{"allow_list":vec!["a";257]},"environment":{}}}))]
#[case(json!({"schema_version":1,"expected":"allow","command":{"family":"argv","words":["sample"]}}))]
fn bad_requests_return_no_comparison(#[case] request: Value) {
    let output = probe(request.to_string().as_bytes());
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"fault:worker\n");
}
