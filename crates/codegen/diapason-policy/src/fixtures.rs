//! Offline fixture replay in a worker with no authority to activate policy.
mod profile;
use crate::worker;
use diapason_policy::source::Source;
use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use regorus::{Engine, Value};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use serde::Deserialize;
use std::ffi::OsStr;
use std::process::Stdio;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    input: serde_json::Value,
    effect_ids: Vec<u32>,
    expected: serde_json::Value,
}

pub(super) fn check(path: &OsStr) -> Result<&'static str, &'static str> {
    let directory = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_error| "fault:source")?;
    match crate::supervise("--fixture-worker", directory.into(), Stdio::null(), 500)? {
        worker::CHECKED => Ok("fixtures_valid"),
        _ => Err("fault:fixtures"),
    }
}

pub(super) fn run() -> Option<u8> {
    let source = Source::load(std::io::stdin()).ok()?;
    let manifest = source.manifest();
    if manifest.fixtures().is_empty() {
        return None;
    }
    let mut engine = Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    engine.set_gather_prints(true);
    for path in manifest.modules() {
        let module = std::str::from_utf8(source.files().get(path)?).ok()?;
        let _package = engine.add_policy(path.clone(), module.to_owned()).ok()?;
    }
    if !engine.get_modules().iter().all(|module| profile::accepts(module)) {
        return None;
    }
    // Semantic components distinguish a single quoted name containing dots.
    for package in engine.get_policy_package_components().ok()? {
        if !package
            .components
            .iter()
            .map(String::as_str)
            .eq(manifest.namespace().split('.'))
        {
            return None;
        }
    }
    let mut private = serde_json::Map::new();
    for path in manifest.data_files() {
        let data = serde_json::from_slice(source.files().get(path)?).ok()?;
        let _previous = private.insert(path.clone(), data);
    }
    engine.add_data_json(&serde_json::json!({"private":private}).to_string()).ok()?;
    let rule = format!("data.{}.result", manifest.namespace());
    for path in manifest.fixtures() {
        let fixture = serde_json::from_slice(source.files().get(path)?).ok()?;
        replay(&mut engine, &rule, fixture)?;
    }
    Some(worker::CHECKED)
}

fn replay(engine: &mut Engine, rule: &str, fixture: Fixture) -> Option<()> {
    if fixture.input.get("schema_version")?.as_u64()? != 1 || fixture.effect_ids.is_empty() {
        return None;
    }
    let effects = fixture
        .effect_ids
        .into_iter()
        .map(|id| EffectId::try_new(id).ok().map(Effect::Known))
        .collect::<Option<Vec<_>>>()?;
    engine.set_input_json(&fixture.input.to_string()).ok()?;
    let actual = engine.eval_rule(rule.to_owned()).ok()?;
    if !engine.take_prints().ok()?.is_empty() || actual != Value::from_json_str(&fixture.expected.to_string()).ok()? {
        return None;
    }
    let result = actual.to_string();
    let unit = UnitResult {
        grants: &std::collections::BTreeSet::new(),
        output: Some(result.as_bytes()),
    };
    (reduce_units(&effects, &[unit], Profiles::new(1)).decision != Decision::Fault).then_some(())
}
