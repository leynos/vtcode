//! End-to-end checks of the supervised feasibility probe.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "test fixtures must succeed")]

use rstest::rstest;
use std::io::Write;
use std::process::{Command, Stdio};

fn probe(source: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(source).unwrap();
    child.wait_with_output().unwrap()
}

#[rstest]
#[case("echo hello", "review")]
#[case("echo 'PRIVATE_CANARY", "fault:parse")]
#[case("echo \0", "fault:source")]
fn result_is_bounded_and_content_free(#[case] source: &str, #[case] expected: &str) {
    let output = probe(source.as_bytes());
    pretty_assertions::assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
    assert!(output.stderr.is_empty());
    assert!(!output.status.success());
}

#[test]
fn over_budget_input_blocks() {
    let output = probe(&vec![b'a'; 256 * 1024 + 1]);
    assert_eq!(output.stdout, b"fault:source\n");
    assert!(!output.status.success());
}

#[rstest]
#[case(16, 2, "review")]
#[case(17, 1, "fault:worker")]
fn supervisor_requires_complete_nested_evidence(#[case] depth: usize, #[case] code: i32, #[case] message: &str) {
    let source = format!("{}echo PRIVATE_CANARY{}", "{ ".repeat(depth), "; }".repeat(depth));
    let output = probe(source.as_bytes());
    pretty_assertions::assert_eq!(output.status.code(), Some(code));
    pretty_assertions::assert_eq!(output.stdout, format!("{message}\n").as_bytes());
    assert!(output.stderr.is_empty());
}
