//! Check the documentation example against synthetic inputs and read-only Linux observations.

use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use regorus::Engine;
use rstest::rstest;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn evaluate(graph: Value) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let mut engine = Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    let _package = engine
        .add_policy("worktree_delete.rego".into(), include_str!("../examples/worktree_delete/policy.rego").into())?;
    engine.set_input_json(&json!({"graph":graph}).to_string())?;
    let output = engine.eval_rule("data.diapason.units.worktree_delete.result".into())?;
    Ok(serde_json::from_str(&output.to_string())?)
}

#[rstest]
#[case(Some(json!(true)), Decision::Review)]
#[case(Some(json!(false)), Decision::Deny)]
#[case(None, Decision::Deny)]
#[case(Some(Value::Null), Decision::Deny)]
#[case(Some(json!("true")), Decision::Deny)]
fn only_a_proven_target_set_avoids_denial(#[case] proof: Option<Value>, #[case] expected: Decision) {
    assert_decision(proof, expected);
}

#[cfg(test)]
fn assert_decision(proof: Option<Value>, expected: Decision) {
    let mut node = json!({"id":1, "operation":"delete", "recursive":true, "force":true});
    if let Some(proof) = proof {
        node["all_targets_inside_assigned_worktree"] = proof;
    }
    let result = evaluate(json!({"schema_version":2,"nodes":[node]})).expect("defined unit envelope");
    let output = serde_json::to_vec(&result).expect("serialize envelope");
    let effect = Effect::Known(EffectId::try_new(1).expect("nonzero ID"));
    let unit = UnitResult { grants: &BTreeSet::new(), output: Some(&output) };
    let reduction = reduce_units(&[effect], &[unit], Profiles::new(1));
    pretty_assertions::assert_eq!(reduction.decision, expected);
}

#[rstest]
fn denial_names_only_the_matching_effect() {
    let output = evaluate(json!({"schema_version":2,"nodes":[
        {"id":1,"operation":"delete","recursive":true,"force":false},
        {"id":2,"operation":"delete","recursive":false,"force":true},
        {"id":3,"operation":"delete","recursive":true,"force":true,"all_targets_inside_assigned_worktree":false},
        {"id":4,"operation":"read","recursive":true,"force":true},
        {"id":5,"operation":"delete","recursive":true,"force":true,"all_targets_inside_assigned_worktree":true}
    ]}))
    .expect("defined unit envelope");
    pretty_assertions::assert_eq!(
        output,
        json!({"schema_version":1,"findings":[{
            "kind":"deny","rule_id":"recursive-delete-worktree","node_ids":[3],
            "reason_code":"worktree_containment_unproven"
        }]})
    );
}

#[rstest]
fn guide_inputs_match_the_comparison_and_worktree_examples() {
    let guide = include_str!("../../../../docs/guides/shell-policy-examples.md");
    let mut samples = guide.split("```json\n").skip(1).map(|sample| {
        let (input, _) = sample.split_once("\n```").expect("closed JSON fence");
        serde_json::from_str::<Value>(input).expect("valid example")
    });
    let fixture = include_str!("fixtures/migration.jsonl")
        .lines()
        .nth(3)
        .expect("fourth comparison case");
    pretty_assertions::assert_eq!(samples.next(), Some(serde_json::from_str(fixture).expect("valid case")));
    let input = samples.next().expect("worktree example");
    let outside: Value =
        serde_json::from_str(include_str!("../examples/worktree_delete/outside.json")).expect("fixture");
    pretty_assertions::assert_eq!(input, outside["input"]);
    let result = evaluate(input["graph"].clone()).expect("defined worktree policy");
    assert_eq!(result["findings"][0]["kind"], "deny");
    assert_eq!(result["findings"][0]["node_ids"], json!([3]));
}

#[cfg(target_os = "linux")]
#[rstest]
fn fixture_worker_accepts_the_documented_unit() {
    // Started directly, so the verdict does not race the supervisor's budget.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_diapason-policy"))
        .arg("--fixture-worker")
        .env_clear()
        .stdin(std::fs::File::open("examples/worktree_delete").expect("example unit"))
        .output()
        .expect("run the fixture worker");
    assert_eq!(output.status.code(), Some(18), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[cfg(target_os = "linux")]
#[rstest]
#[case(&["build", "build/cache/item"], true)]
#[case(&[], false)]
#[case(&["."], false)]
#[case(&["build/.."], false)]
#[case(&["build", "../peer"], false)]
#[case(&["build", "missing"], false)]
#[case(&["linked/item"], false)]
#[case(&["nested"], false)]
#[case(&["/"], false)]
fn observed_targets_feed_the_example(#[case] targets: &[&str], #[case] inside: bool) {
    use std::fs;
    use std::os::fd::AsFd;
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let peer = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("build/cache")).unwrap();
    fs::write(root.path().join("build/cache/item"), b"fixture").unwrap();
    fs::write(peer.path().join("item"), b"peer").unwrap();
    fs::create_dir(root.path().join("nested")).unwrap();
    symlink(peer.path(), root.path().join("linked")).unwrap();
    symlink(peer.path().join("item"), root.path().join("nested/link")).unwrap();
    let directory = fs::File::open(root.path()).unwrap();
    let observed = diapason_policy::worktree::observed_inside(directory.as_fd(), targets);
    assert_eq!(observed, inside);
    assert_decision(Some(json!(observed)), if inside { Decision::Review } else { Decision::Deny });
}

#[cfg(target_os = "linux")]
#[rstest]
fn target_observation_expires_on_replacement_and_rejects_excess_work() {
    use diapason_policy::worktree::observed_inside;
    use std::os::fd::AsFd;
    let root = tempfile::tempdir().unwrap();
    let directory = std::fs::File::open(root.path()).unwrap();
    let file = root.path().join("target");
    std::fs::write(&file, b"fixture").unwrap();
    assert!(observed_inside(directory.as_fd(), &["target"]));
    assert!(!observed_inside(directory.as_fd(), &["target"; 1025]));
    std::fs::rename(&file, root.path().join("before")).unwrap();
    std::os::unix::fs::symlink("before", &file).unwrap();
    assert!(!observed_inside(directory.as_fd(), &["target"]));
}

#[cfg(target_os = "linux")]
#[rstest]
#[case(".", ".", "pkg/build", true)]
#[case("pkg", "pkg", "build", true)]
#[case("pkg", ".", "build", false)]
#[case("pkg", "pkg", "../pkg/build", false)]
#[case("alias", "pkg", "build", false)]
#[case("../peer", "../peer", "build", false)]
#[case("pkg", "../peer", "build", false)]
#[case("pkg", "pkg", "missing", false)]
fn working_directory_is_bound_to_the_assigned_tree(
    #[case] claim: &str,
    #[case] actual: &str,
    #[case] target: &str,
    #[case] inside: bool,
) {
    use std::{fs, os::fd::AsFd};
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("assigned");
    fs::create_dir_all(root.join("pkg/build")).unwrap();
    fs::create_dir_all(parent.path().join("peer/build")).unwrap();
    std::os::unix::fs::symlink("pkg", root.join("alias")).unwrap();
    let cwd = fs::File::open(root.join(actual)).unwrap();
    let assigned = fs::File::open(root).unwrap();
    let observed = diapason_policy::worktree::observed_from(assigned.as_fd(), cwd.as_fd(), claim, &[target]);
    assert_eq!(observed, inside);
    assert_decision(Some(json!(observed)), if inside { Decision::Review } else { Decision::Deny });
}

#[cfg(target_os = "linux")]
#[rstest]
fn replaced_working_directory_is_not_the_original_descriptor() {
    use diapason_policy::worktree::observed_from;
    use std::{fs, os::fd::AsFd};
    let root = tempfile::tempdir().unwrap();
    let assigned = fs::File::open(root.path()).unwrap();
    let package = root.path().join("pkg");
    fs::create_dir_all(package.join("build")).unwrap();
    let cwd = fs::File::open(&package).unwrap();
    let observe = || observed_from(assigned.as_fd(), cwd.as_fd(), "pkg", &["build"]);
    assert!(observe());
    fs::rename(&package, root.path().join("old")).unwrap();
    fs::create_dir_all(package.join("build")).unwrap();
    assert!(!observe());
}
