//! Offline fixture replay in a worker with no authority to activate policy.
mod profile;
use crate::worker;
use diapason_policy::discovery::Root;
use diapason_policy::generation::Barrier;
use diapason_policy::generation::installation::{Failure, Installed, Trust, Update};
use diapason_policy::manifest::Manifest;
use diapason_policy::source::Source;
use diapason_policy::{Decision, Effect, EffectId, Profiles, UnitResult, reduce_units};
use monotony::{MonotonicClock, StdMonotonicClock};
use regorus::{Engine, Value};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::num::NonZeroU64;
use std::os::fd::AsFd;
use std::process::Stdio;
use std::time::Duration;

/// Milliseconds a fixture worker has for one unit, including process startup.
pub(super) const BUDGET_MS: u64 = 500;

/// Runs one fixture worker mode over its input and returns its exit code.
type Worker = dyn Fn(&str, File) -> Result<u8, &'static str>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    input: serde_json::Value,
    effect_ids: Vec<u32>,
    expected: serde_json::Value,
}

pub(super) fn check(path: &OsStr, whole_root: bool) -> Result<&'static str, &'static str> {
    check_with(path, whole_root, &supervised)
}

// The only worker production uses: a child process under the fixed budget.
fn supervised(mode: &str, input: File) -> Result<u8, &'static str> {
    crate::supervise(mode, input.into(), Stdio::null(), BUDGET_MS)
}

// Tests supply a worker that does not race the budget. Nothing outside this
// module can select one.
fn check_with(path: &OsStr, whole_root: bool, worker: &Worker) -> Result<&'static str, &'static str> {
    let directory = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_error| "fault:source")?;
    if whole_root {
        return check_inventory(directory.as_fd(), worker);
    }
    match worker("--fixture-worker", File::from(directory))? {
        worker::CHECKED => Ok("fixtures_valid"),
        _ => Err("fault:fixtures"),
    }
}

// This barrier lives for one offline check. No host permissions are
// supplied, so the checker cannot authorize a replacement at any timestamp.
fn check_inventory(directory: std::os::fd::BorrowedFd<'_>, worker: &Worker) -> Result<&'static str, &'static str> {
    let sampled = StdMonotonicClock.now();
    let trust = Trust {
        workspace: NonZeroU64::MIN,
        epoch: 0,
        sampled,
        unix_time: Duration::ZERO,
        deadline: sampled + Duration::from_secs(60),
    };
    let barrier = Barrier::<Installed, _>::new(StdMonotonicClock, trust.epoch);
    let roots = [Root::User(NonZeroU64::MIN, directory)];
    barrier
        .install(Update::Required, trust, &roots, |_| None, |source| check_snapshot(source, worker), |_| true)
        .map_err(|error| match error {
            Failure::Validation(fault) => fault,
            Failure::Publication(_) => "fault:deadline",
            Failure::Discovery(_) | Failure::Empty | Failure::Authority(_) => "fault:source",
        })?;
    Ok("root_fixtures_valid")
}

fn check_snapshot(source: &Source, worker: &Worker) -> Result<(), &'static str> {
    let snapshot = sealed_snapshot(source)?;
    if worker("--snapshot-worker", snapshot)? != worker::CHECKED {
        return Err("fault:fixtures");
    }
    Ok(())
}

pub(super) fn run() -> Option<u8> {
    run_unit(std::io::stdin())
}

fn run_unit(directory: impl AsFd) -> Option<u8> {
    let source = Source::load(directory).ok()?;
    evaluate(source.manifest(), source.files())
}

// The worker gets only one retained unit. A changed directory can neither
// substitute new modules after pin resolution nor expose sibling data.
fn sealed_snapshot(source: &Source) -> Result<File, &'static str> {
    let mut file = crate::evidence_file()?;
    let texts = source
        .files()
        .iter()
        .map(|(path, bytes)| std::str::from_utf8(bytes).map(|text| (path, text)))
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(|_error| "fault:source")?;
    serde_json::to_writer(&mut file, &texts).map_err(|_error| "fault:worker")?;
    crate::seal(file)
}

pub(super) fn run_snapshot() -> Option<u8> {
    check_texts(std::io::stdin())
}

fn check_texts(input: impl Read) -> Option<u8> {
    // At most 1 MiB of unit content, with up to six JSON escape bytes
    // per source byte and space for the declared relative paths.
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    let length = input.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if length as u64 > LIMIT {
        return None;
    }
    let texts: BTreeMap<String, String> = serde_json::from_slice(&bytes).ok()?;
    let files = texts
        .into_iter()
        .map(|(name, text)| (name, text.into_bytes()))
        .collect::<BTreeMap<_, _>>();
    let manifest = Manifest::parse(files.get("manifest.json")?).ok()?;
    evaluate(&manifest, &files)
}

fn evaluate(manifest: &Manifest, files: &BTreeMap<String, Vec<u8>>) -> Option<u8> {
    if manifest.fixtures().is_empty() {
        return None;
    }
    let mut engine = Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    engine.set_gather_prints(true);
    for path in manifest.modules() {
        let module = std::str::from_utf8(files.get(path)?).ok()?;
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
        let data = serde_json::from_slice(files.get(path)?).ok()?;
        let _previous = private.insert(path.clone(), data);
    }
    engine.add_data_json(&serde_json::json!({"private":private}).to_string()).ok()?;
    let rule = format!("data.{}.result", manifest.namespace());
    for path in manifest.fixtures() {
        let fixture = serde_json::from_slice(files.get(path)?).ok()?;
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

#[cfg(test)]
mod tests;
