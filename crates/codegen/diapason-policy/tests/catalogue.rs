//! Candidate ordering and exact pin checks.
#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "Temporary fixture setup must succeed before exercising admission."
)]

use diapason_policy::catalogue::{Catalogue, CatalogueError};
use diapason_policy::source::Source;
use rstest::rstest;
use serde_json::json;
use std::fs::{self, File};

fn unit(id: &str, namespace: &str, pin: Option<&str>, replace: bool) -> Source {
    let dir = tempfile::tempdir().expect("directory");
    let mut manifest = json!({
        "schema_version":1,"input_version":1,"unit_id":id,"revision":"1",
        "namespace":format!("diapason.units.{namespace}"),
        "entrypoint":format!("data.diapason.units.{namespace}.result"),
        "modules":["unit.rego"],"fixtures":[],"data_files":[],"dependency_digests":{},"mode":"add"
    });
    if let Some(digest) = pin {
        let fields = manifest.as_object_mut().expect("object fixture");
        if replace {
            let _ = fields.insert("mode".into(), json!("replace"));
            let _ = fields.insert("replaces".into(), json!({"unit_id":"z","digest":digest}));
        } else {
            let _ = fields.insert("dependency_digests".into(), json!({"z":digest}));
        }
    }
    fs::write(dir.path().join("manifest.json"), manifest.to_string()).expect("manifest");
    fs::write(dir.path().join("unit.rego"), format!("package diapason.units.{namespace}\n")).expect("module");
    Source::load(File::open(dir.path()).expect("open")).expect("snapshot")
}

#[rstest]
fn duplicate_id_and_namespace_are_independent() {
    let a = unit("a", "a", None, false);
    let b = unit("a", "b", None, false);
    assert_eq!(Catalogue::resolve([a, b]).err(), Some(CatalogueError::DuplicateId));
    let a = unit("a", "a", None, false);
    let b = unit("b", "a", None, false);
    assert_eq!(Catalogue::resolve([a, b]).err(), Some(CatalogueError::Namespace));
}

#[rstest]
fn exact_target_cannot_have_two_replacements() {
    let z = unit("z", "z", None, false);
    let a = unit("a", "a", Some(z.digest()), true);
    let b = unit("b", "b", Some(z.digest()), true);
    assert_eq!(Catalogue::resolve([b, z, a]).err(), Some(CatalogueError::Ambiguous));
}

#[rstest]
fn pin_requires_present_matching_source(#[values(false, true)] replace: bool) {
    let stale = format!("sha256:{}", "0".repeat(64));
    let a = || unit("a", "a", Some(&stale), replace);
    assert_eq!(Catalogue::resolve([a()]).err(), Some(CatalogueError::Missing));
    assert_eq!(Catalogue::resolve([a(), unit("z", "z", None, false)]).err(), Some(CatalogueError::Stale));
}

#[rstest]
fn retains_targets_in_stable_order(#[values(false, true)] reverse: bool) {
    let z = unit("z", "z", None, false);
    let a = unit("a", "a", Some(z.digest()), true);
    let b = unit("b", "b", Some(z.digest()), false);
    let mut input = [b, z, a];
    if reverse {
        input.reverse();
    }
    let catalogue = Catalogue::resolve(input).expect("resolved");
    let ids = catalogue
        .sources()
        .iter()
        .map(|s| s.manifest().id().clone().into_inner())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["z", "a", "b"]);
}

mod replacement {
    use super::*;
    use diapason_policy::replacement::{Owner, Permission, Refusal, Scope, select};
    use std::num::NonZeroU64;

    const ID: NonZeroU64 = NonZeroU64::MIN;
    const SCOPE: Scope = Scope { workspace: ID, epoch: 2, now: 100 };

    #[rstest]
    #[case(Owner::Default, Owner::User(ID), None)]
    #[case(Owner::User(ID), Owner::User(ID), None)]
    #[case(Owner::Administrator(ID), Owner::User(ID), Some(Refusal::Boundary))]
    #[case(Owner::User(ID), Owner::Workspace(ID), Some(Refusal::Boundary))]
    #[case(Owner::Workspace(ID), Owner::Workspace(ID), None)]
    #[case(Owner::Default, Owner::Session(ID), Some(Refusal::Boundary))]
    fn exact_owner_permission(#[case] issuer: Owner, #[case] subject: Owner, #[case] expected: Option<Refusal>) {
        let z = unit("z", "z", None, false);
        let a = unit("a", "a", Some(z.digest()), true);
        let b = unit("b", "b", Some(z.digest()), false);
        let catalogue = Catalogue::resolve([b, a, z]).expect("resolved");
        let [old, new, dependent] = catalogue.sources() else {
            panic!("missing snapshot")
        };
        let owner = |s: &Source| Some(if s.digest() == old.digest() { issuer } else { subject });
        let grant = Permission {
            issuer,
            subject,
            target: old.digest(),
            replacement: new.digest(),
            workspace: ID,
            epoch: SCOPE.epoch,
            expires: 101,
        };
        let outcome = select(&catalogue, SCOPE, owner, |_| Some(grant));
        if let Some(reason) = expected {
            assert_eq!(outcome.err(), Some(reason));
            return;
        }
        let survivors = outcome.expect("authorized");
        assert_eq!(survivors.iter().map(|s| s.digest()).collect::<Vec<_>>(), [new.digest(), dependent.digest()]);
        assert_eq!(select(&catalogue, SCOPE, owner, |_| None).err(), Some(Refusal::Permission));
        assert_eq!(select(&catalogue, SCOPE, |_| None, |_| Some(grant)).err(), Some(Refusal::Ownership));
        for invalid in [
            Permission { epoch: 1, ..grant },
            Permission { expires: 100, ..grant },
            Permission { workspace: NonZeroU64::MAX, ..grant },
            Permission { target: new.digest(), ..grant },
            Permission { replacement: dependent.digest(), ..grant },
            Permission { issuer: Owner::Session(ID), ..grant },
            Permission { subject: Owner::Session(ID), ..grant },
        ] {
            assert_eq!(select(&catalogue, SCOPE, owner, |_| Some(invalid)).err(), Some(Refusal::Permission));
        }
    }
}
