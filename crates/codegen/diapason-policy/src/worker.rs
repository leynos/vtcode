//! Fixed, non-authorizing feasibility workers. Only syntax metadata enters Rego.
use crate::graph::{Graph, MAX_BYTES as MAX_GRAPH_BYTES};
use brush_parser::{Parser, ParserOptions};
use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use regorus::{Engine, Value};
use std::io::{self, Read};

pub(super) const PARSED: u8 = 10;
pub(super) const REVIEW: u8 = 11;
pub(super) const SOURCE: u8 = 12;
pub(super) const PARSE: u8 = 13;
pub(super) const FAULT: u8 = 14;
pub(super) const REPORT: u8 = 15;
pub(super) const DECLARED: u8 = 16;
pub(super) const INVALID: u8 = 17;
#[cfg(target_os = "linux")]
pub(super) const CHECKED: u8 = 18;

fn check_manifest(reader: impl Read) -> u8 {
    use diapason_policy::manifest::{MAX_MANIFEST_BYTES, Manifest};
    let mut bytes = Vec::new();
    let Ok(limit) = u64::try_from(MAX_MANIFEST_BYTES.saturating_add(1)) else {
        return FAULT;
    };
    if reader.take(limit).read_to_end(&mut bytes).is_err() {
        return SOURCE;
    }
    if Manifest::parse(&bytes).is_ok() {
        DECLARED
    } else {
        INVALID
    }
}

#[cfg(target_os = "linux")]
fn restrict() -> bool {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    [
        (Resource::Core, 0),
        (Resource::Fsize, MAX_GRAPH_BYTES),
        (Resource::As, 128 * 1024 * 1024),
    ]
    .into_iter()
    .all(|(resource, ceiling)| {
        let inherited = getrlimit(resource);
        let limit = Some(inherited.current.unwrap_or(ceiling).min(ceiling));
        setrlimit(resource, Rlimit { current: limit, maximum: limit }).is_ok()
    })
}

#[cfg(not(target_os = "linux"))]
fn restrict() -> bool {
    false
}

fn analyse(reader: impl Read, writer: impl io::Write) -> u8 {
    const MAX_BYTES: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    if !matches!(reader.take(MAX_BYTES + 1).read_to_end(&mut bytes), Ok(n) if n as u64 <= MAX_BYTES)
        || bytes.contains(&0)
    {
        return SOURCE;
    }
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return SOURCE;
    };
    let mut parser = Parser::new(bytes.as_slice(), &ParserOptions::default());
    let Ok(program) = parser.parse_program() else {
        return PARSE;
    };
    let Some(graph) = Graph::from_program(&program, source) else {
        return FAULT;
    };
    if serde_json::to_writer(writer, &graph).is_ok() {
        PARSED
    } else {
        FAULT
    }
}

fn evaluate(module: &str, input: &str) -> Option<Value> {
    let mut engine = Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    let _package = engine.add_policy("uncertainty.rego".into(), module.into()).ok()?;
    engine.set_input_json(input).ok()?;
    engine.eval_rule("data.diapason.units.uncertainty.result".into()).ok()
}

fn policy(reader: impl Read) -> Option<u8> {
    let mut bytes = Vec::new();
    if reader.take(MAX_GRAPH_BYTES + 1).read_to_end(&mut bytes).ok()? as u64 > MAX_GRAPH_BYTES {
        return None;
    }
    let graph: Graph = serde_json::from_slice(&bytes).ok()?;
    let ids = graph.ids()?;
    let effects = ids
        .iter()
        .map(|&id| EffectId::try_new(id).ok().map(Effect::Opaque))
        .collect::<Option<Vec<_>>>()?;
    let input = serde_json::json!({"graph": graph, "opaque_ids":ids});
    let actual = evaluate(include_str!("uncertainty.rego"), &input.to_string())?;
    let expected = serde_json::json!({"schema_version":1,"findings":[{
        "rule_id":"opaque","kind":"review","node_ids":ids,"reason_code":"incomplete_analysis"
    }]});
    if actual != Value::from_json_str(&expected.to_string()).ok()? {
        return None;
    }
    let result = actual.to_string();
    let unit = UnitResult {
        grants: &std::collections::BTreeSet::new(),
        output: Some(result.as_bytes()),
    };
    let reduction = reduce_units(&effects, &[unit], Profiles::new(1));
    (reduction.decision == Decision::Review && reduction.reviews.0.len() == ids.len()).then_some(REVIEW)
}

pub(super) fn run(mode: &str) -> u8 {
    if !restrict() {
        return FAULT;
    }
    match mode {
        #[cfg(target_os = "linux")]
        "--fixture-worker" => crate::fixtures::run().unwrap_or(FAULT),
        #[cfg(target_os = "linux")]
        "--snapshot-worker" => crate::fixtures::run_snapshot().unwrap_or(FAULT),
        "--manifest-worker" => check_manifest(io::stdin().lock()),
        "--legacy-worker" => crate::legacy::compare(io::stdin().lock(), io::stdout().lock()).map_or(FAULT, |()| REPORT),
        "--parse" => analyse(io::stdin().lock(), io::stdout().lock()),
        "--evaluate" => policy(io::stdin().lock()).unwrap_or(FAULT),
        _ => FAULT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn nul_never_becomes_an_empty_program(prefix in "[a-z]{0,32}", suffix in "[a-z]{0,32}") {
            prop_assert_eq!(analyse(format!("{prefix}\0{suffix}").as_bytes(), io::sink()), SOURCE);
        }
    }

    #[test]
    fn no_ambient_clock() {
        assert!(evaluate("package diapason.units.uncertainty\nresult := time.now_ns()", "{}").is_none());
    }

    #[test]
    fn review_contract() {
        let result =
            evaluate(include_str!("uncertainty.rego"), r#"{"graph":{"schema_version":2},"opaque_ids":[1]}"#).unwrap();
        insta::assert_snapshot!(result.to_string(), @r#"{"findings":[{"kind":"review","node_ids":[1],"reason_code":"incomplete_analysis","rule_id":"opaque"}],"schema_version":1}"#);
    }
}

#[cfg(test)]
mod graph_tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("echo PRIVATE_CANARY | cat && printf x || false; true", 5)]
    #[case("echo $(printf PRIVATE_CANARY)", 1)]
    #[case("if true; then echo PRIVATE_CANARY; fi", 3)]
    #[case("if a; then b; elif c; then d; else e; fi", 6)]
    #[case("f() { while a; do (b | c); done; }; f", 7)]
    #[case("for x in a b; do c; done", 2)]
    #[case("case x in a) b;; c) d;; esac", 3)]
    #[case("until a; do b; done", 3)]
    #[case("# PRIVATE_CANARY", 1)]
    fn complete_review_coverage(#[case] source: &str, #[case] count: usize) {
        let mut bytes = vec![];
        assert_eq!(analyse(source.as_bytes(), &mut bytes), PARSED);
        assert!(!String::from_utf8_lossy(&bytes).contains("PRIVATE_CANARY"));
        let graph: Graph = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(graph.ids().unwrap().len(), count);
        assert_eq!(policy(bytes.as_slice()), Some(REVIEW));
    }

    #[rstest]
    fn span_offsets_count_utf8_bytes() {
        let mut bytes = vec![];
        assert_eq!(analyse("echo café; true".as_bytes(), &mut bytes), PARSED);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["nodes"][0]["span"]["end"], 10);
        assert_eq!(value["nodes"][1]["span"]["start"], 12);
    }

    #[rstest]
    #[case("id", 0)]
    #[case("id", 2)]
    #[case("unknown", 1)]
    fn malformed_graph_faults(#[case] field: &str, #[case] value: u32) {
        let mut bytes = vec![];
        assert_eq!(analyse("true".as_bytes(), &mut bytes), PARSED);
        let mut graph: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        graph["nodes"][0][field] = value.into();
        assert_eq!(policy(graph.to_string().as_bytes()), None);
    }

    #[rstest]
    fn nested_commands_have_stable_parent_links() {
        let mut bytes = vec![];
        assert_eq!(analyse("f() { (a && b) | c; }; d".as_bytes(), &mut bytes), PARSED);
        let mut graph: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let links: Vec<_> = nodes
            .iter()
            .map(|node| (node["parent"].as_u64(), node["incoming"].as_str()))
            .collect();
        pretty_assertions::assert_eq!(
            links,
            vec![
                (None, None),
                (Some(1), Some("contains")),
                (Some(2), Some("contains")),
                (Some(2), Some("and")),
                (Some(1), Some("pipe")),
                (None, Some("sequence"))
            ]
        );
        for (index, parent) in [(2, 3), (3, 3), (4, 6), (5, 2)] {
            let mut bad = graph.clone();
            bad["nodes"][index]["parent"] = parent.into();
            assert_eq!(policy(bad.to_string().as_bytes()), None);
        }
        graph["nodes"][2]["incoming"] = "pipe".into();
        assert_eq!(policy(graph.to_string().as_bytes()), None);
    }

    #[rstest]
    #[case(16, PARSED)]
    #[case(17, FAULT)]
    fn nested_depth_limit(#[case] depth: usize, #[case] expected: u8) {
        let source = format!("{}true{}", "{ ".repeat(depth), "; }".repeat(depth));
        let mut bytes = vec![];
        assert_eq!(analyse(source.as_bytes(), &mut bytes), expected);
        if expected == FAULT {
            assert!(bytes.is_empty());
        } else {
            assert_eq!(policy(bytes.as_slice()), Some(REVIEW));
        }
    }
}
