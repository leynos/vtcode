//! Offline structural validation of policy unit declarations.
use diapason_policy::manifest::{MAX_MANIFEST_BYTES, Manifest, ManifestError};
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("fixtures/manifest.json");

fn parse_changed(key: &str, value: Value) -> Result<Manifest, ManifestError> {
    let mut candidate: Value = serde_json::from_str(EXAMPLE).map_err(|_error| ManifestError::Shape)?;
    let _previous = candidate
        .as_object_mut()
        .ok_or(ManifestError::Shape)?
        .insert(key.to_owned(), value);
    Manifest::parse(candidate.to_string().as_bytes())
}

#[rstest]
fn inspect_a_pinned_request_without_installing_it() {
    let unit = Manifest::parse(EXAMPLE.as_bytes()).expect("example");
    assert_eq!(unit.revision(), "2");
    assert_eq!(unit.namespace(), "diapason.units.user_git_publish_v2");
    assert!(unit.dependencies().is_empty());
    assert_ne!(unit.id(), &unit.target().expect("replacement").id);
    pretty_assertions::assert_eq!(
        unit.files().collect::<Vec<_>>(),
        ["policy.rego", "data.json", "tests/push-internal.json"]
    );
}

#[rstest]
#[case("../policy.rego")]
#[case("dir/../policy.rego")]
#[case("/policy.rego")]
#[case("dir//policy.rego")]
#[case("dir\\policy.rego")]
#[case("dir/./policy.rego")]
#[case("c:/policy.rego")]
#[case("NUL.rego")]
#[case("con.rego")]
#[case("policy.json")]
#[case("hidden\0.rego")]
fn rejects_unsafe_module_names(#[case] path: &str) {
    assert_eq!(parse_changed("modules", json!([path])).unwrap_err(), ManifestError::Files);
}

#[rstest]
#[case("schema_version",json!(2))]
#[case("input_version",json!(0))]
#[case("authority",json!("administrator"))]
#[case("unit_id",json!("user..publish"))]
#[case("namespace",json!("outside.unit"))]
#[case("entrypoint",json!("data.other.unit.result"))]
#[case("modules",json!([]))]
#[case("modules",json!(["a.rego","a.rego"]))]
#[case("fixtures",json!(["policy.rego/input.json"]))]
#[case("fixtures",json!(["data.json"]))]
#[case("data_files",json!(["manifest.json"]))]
#[case("dependency_digests",json!({"other":"sha256:a"}))]
#[case("mode",json!("add"))]
#[case("replaces", Value::Null)]
#[case("replaces",json!({"unit_id":"defaults.git_publish","digest":"sha256:123"}))]
#[case("replaces",json!({"unit_id":"user.git_publish","digest":format!("sha256:{}","a".repeat(64))}))]
fn rejects_inconsistent_or_authority_bearing_input(#[case] key: &str, #[case] value: Value) {
    assert!(parse_changed(key, value).is_err());
}

#[rstest]
fn add_requires_no_target() {
    let mut candidate: Value = serde_json::from_str(EXAMPLE).expect("fixture");
    candidate["mode"] = json!("add");
    let _target = candidate.as_object_mut().unwrap().remove("replaces").unwrap();
    let manifest = Manifest::parse(candidate.to_string().as_bytes()).expect("add");
    assert!(manifest.target().is_none());
}

#[rstest]
fn rejects_duplicate_keys_and_trailing_input() {
    let root = EXAMPLE.replacen('{', r#"{"schema_version":1,"#, 1);
    let target = EXAMPLE.replace(r#""replaces": {"#, r#""replaces": {"unit_id":"defaults.git_publish","#);
    let pin = format!("sha256:{}", "b".repeat(64));
    let pins = EXAMPLE.replace("{}", &format!(r#"{{"lib":"{pin}","lib":"{pin}"}}"#));
    for malformed in [root, target, pins, format!("{EXAMPLE}null")] {
        assert!(Manifest::parse(malformed.as_bytes()).is_err());
    }
}

#[rstest]
fn check_byte_and_file_limits() {
    let mut bytes = EXAMPLE.as_bytes().to_vec();
    bytes.resize(MAX_MANIFEST_BYTES, b' ');
    assert!(Manifest::parse(&bytes).is_ok());
    bytes.push(b' ');
    assert_eq!(Manifest::parse(&bytes).unwrap_err(), ManifestError::Limit);
    let mut modules: Vec<_> = (0..126).map(|i| format!("file{i}.rego")).collect();
    assert!(parse_changed("modules", json!(modules)).is_ok());
    modules.push("last.rego".to_owned());
    assert_eq!(parse_changed("modules", json!(modules)).unwrap_err(), ManifestError::Limit);
}

proptest! {
    #[test]
    fn paths_never_admit_an_embedded_parent(dir in "[a-z]{1,12}", name in "[a-z]{1,12}") {
        let path = format!("{dir}/../{name}.rego");
        prop_assert!(parse_changed("modules",json!([path])).is_err());
    }
}
