//! The fixture worker reports only a verdict and never activates the candidate.
#![cfg(target_os = "linux")]
use rstest::rstest;
use std::fs;
use std::process::Command;

/// The exit code of a worker whose unit replayed every fixture.
const CHECKED: i32 = 18;
/// The exit code of a worker that rejected its unit.
const FAULT: i32 = 14;

#[rstest]
#[case::valid("unchanged", "", CHECKED)]
#[case::namespace("units.advisory", "units.other", FAULT)]
#[case::quoted("diapason.units.advisory", r#"diapason["units.advisory"]"#, FAULT)]
#[case::undefined("input.schema_version == 1", "input.schema_version == 2", FAULT)]
#[case::wrong_output("manual_review", "other", FAULT)]
#[case::private_data("data.json", "other.json", FAULT)]
#[case::clock("input.schema_version == 1", "time.now_ns() > 0", FAULT)]
#[case::builtin("input.schema_version == 1", r#"to_number("invalid") == 1"#, FAULT)]
#[case::print("input.schema_version == 1", r#"print("private marker")"#, FAULT)]
#[case::unused_helper("import rego.v1", "import rego.v1\nhelper(x) := x", FAULT)]
#[case::unused_else(
    "import rego.v1",
    "import rego.v1\nother := 1 if { true } else := upper(\"x\")",
    FAULT
)]
#[case::invalid_min("input.schema_version == 1", "min(true) == 1", FAULT)]
#[case::unused("import rego.v1", "import rego.v1\nunused := upper(\"hidden\")", FAULT)]
#[case::nested(
    "import rego.v1",
    "import rego.v1\nunused := [x | x := count([upper(\"x\")])]",
    FAULT
)]
#[case::substitute(
    "input.schema_version == 1",
    "input.schema_version == 1 with input.schema_version as 1",
    FAULT
)]
#[case::allowed(
    "input.schema_version == 1",
    "is_array(input.ids); min(input.ids) == count(input.ids)",
    CHECKED
)]
#[case::string("input.schema_version == 1", r#"count(["upper(x)"]) == 1"#, CHECKED)]
#[case::invalid_result("manual_review", "", FAULT)]
#[case::unknown_effect("[1]", "[2]", FAULT)]
#[case::undelegated("review", "grant", FAULT)]
fn check_unit(#[case] from: &str, #[case] to: &str, #[case] code: i32) {
    let dir = tempfile::tempdir().expect("tempdir");
    for file in ["manifest.json", "policy.rego", "case.json", "data.json"] {
        let text = fs::read_to_string(format!("tests/fixtures/advisory/{file}")).expect("sample");
        let text = match (from, file) {
            ("[1]", "case.json") => text.replace("\"effect_ids\": [1]", "\"effect_ids\": [2]"),
            ("review", "case.json" | "data.json") => text.replace("\"kind\": \"review\"", "\"kind\": \"grant\""),
            ("manual_review", "case.json") if to.is_empty() => text.replace(from, to),
            ("review", _) => text,
            (_, "policy.rego") => text.replace(from, to),
            _ => text,
        };
        fs::write(dir.path().join(file), text).expect("write");
    }
    // The worker is started directly, as the supervisor starts it, so the
    // verdict does not race the supervisor's budget.
    let result = Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .arg("--fixture-worker")
        .env_clear()
        .stdin(fs::File::open(dir.path()).expect("unit directory"))
        .output()
        .expect("run");
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    assert!(result.stdout.is_empty());
    assert!(result.stderr.is_empty());
}
