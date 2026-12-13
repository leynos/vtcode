//! The checker reports only a verdict and never activates the candidate.
#![cfg(target_os = "linux")]
use rstest::rstest;
use std::fs;
use std::process::Command;

#[rstest]
#[case::valid("unchanged", "", 2)]
#[case::namespace("units.advisory", "units.other", 1)]
#[case::quoted("diapason.units.advisory", r#"diapason["units.advisory"]"#, 1)]
#[case::undefined("input.schema_version == 1", "input.schema_version == 2", 1)]
#[case::wrong_output("manual_review", "other", 1)]
#[case::private_data("data.json", "other.json", 1)]
#[case::clock("input.schema_version == 1", "time.now_ns() > 0", 1)]
#[case::builtin("input.schema_version == 1", r#"to_number("invalid") == 1"#, 1)]
#[case::print("input.schema_version == 1", r#"print("private marker")"#, 1)]
#[case::unused_helper("import rego.v1", "import rego.v1\nhelper(x) := x", 1)]
#[case::unused_else("import rego.v1", "import rego.v1\nother := 1 if { true } else := upper(\"x\")", 1)]
#[case::invalid_min("input.schema_version == 1", "min(true) == 1", 1)]
#[case::unused("import rego.v1", "import rego.v1\nunused := upper(\"hidden\")", 1)]
#[case::nested("import rego.v1", "import rego.v1\nunused := [x | x := count([upper(\"x\")])]", 1)]
#[case::substitute(
    "input.schema_version == 1",
    "input.schema_version == 1 with input.schema_version as 1",
    1
)]
#[case::allowed(
    "input.schema_version == 1",
    "is_array(input.ids); min(input.ids) == count(input.ids)",
    2
)]
#[case::string("input.schema_version == 1", r#"count(["upper(x)"]) == 1"#, 2)]
#[case::invalid_result("manual_review", "", 1)]
#[case::unknown_effect("[1]", "[2]", 1)]
#[case::undelegated("review", "grant", 1)]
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
    let result = Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .arg("--check-unit")
        .arg(dir.path())
        .output()
        .expect("run");
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    let message = if code == 2 {
        "fixtures_valid\n"
    } else {
        "fault:fixtures\n"
    };
    assert_eq!(result.stdout, message.as_bytes());
    assert!(result.stderr.is_empty());
}
