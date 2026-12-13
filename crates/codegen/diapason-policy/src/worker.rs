//! Fixed, non-authorizing feasibility workers. Source never enters Rego.
use brush_parser::{Parser, ParserOptions};
use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use regorus::{Engine, Value};
use std::io::{self, Read};

pub(super) const PARSED: u8 = 10;
pub(super) const REVIEW: u8 = 11;
pub(super) const SOURCE: u8 = 12;
pub(super) const PARSE: u8 = 13;
pub(super) const FAULT: u8 = 14;

#[cfg(target_os = "linux")]
fn restrict() -> bool {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    [(Resource::Core, 0), (Resource::As, 128 * 1024 * 1024)]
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

fn analyse(reader: impl Read) -> u8 {
    const MAX_BYTES: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    if !matches!(reader.take(MAX_BYTES + 1).read_to_end(&mut bytes), Ok(n) if n as u64 <= MAX_BYTES)
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return SOURCE;
    }
    // A successful parse represents a single opaque effect for this probe.
    let mut parser = Parser::new(bytes.as_slice(), &ParserOptions::default());
    match parser.parse_program() {
        Ok(_) => PARSED,
        Err(_) => PARSE,
    }
}

fn evaluate(module: &str) -> Option<Value> {
    let mut engine = Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    let _package = engine.add_policy("uncertainty.rego".into(), module.into()).ok()?;
    engine.set_input_json(r#"{"graph":{"opaque":true}}"#).ok()?;
    engine.eval_rule("data.diapason.units.uncertainty.result".into()).ok()
}

fn validated_review(output: &Value) -> bool {
    let Ok(id) = EffectId::try_new(1) else { return false };
    let bytes = output.to_string();
    let unit = UnitResult {
        grants: &std::collections::BTreeSet::new(),
        output: Some(bytes.as_bytes()),
    };
    reduce_units(&[Effect::Opaque(id)], &[unit], Profiles::new(1)).decision == Decision::Review
}

fn policy() -> u8 {
    let expected = Value::from_json_str(
        r#"{"schema_version":1,"findings":[{
        "rule_id":"opaque","kind":"review","node_ids":[1],"reason_code":"incomplete_analysis"
    }]}"#,
    );
    match (evaluate(include_str!("uncertainty.rego")), expected) {
        (Some(actual), Ok(required)) if actual == required && validated_review(&actual) => REVIEW,
        _ => FAULT,
    }
}

pub(super) fn run(mode: &str) -> u8 {
    if !restrict() {
        return FAULT;
    }
    match mode {
        "--parse" => analyse(io::stdin().lock()),
        "--evaluate" => policy(),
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
            prop_assert_eq!(analyse(format!("{prefix}\0{suffix}").as_bytes()), SOURCE);
        }
    }

    #[test]
    fn no_ambient_clock() {
        assert!(evaluate("package diapason.units.uncertainty\nresult := time.now_ns()").is_none());
    }

    #[test]
    fn review_contract() {
        let result = evaluate(include_str!("uncertainty.rego")).unwrap();
        insta::assert_snapshot!(result.to_string(), @r#"{"findings":[{"kind":"review","node_ids":[1],"reason_code":"incomplete_analysis","rule_id":"opaque"}],"schema_version":1}"#);
    }
}
