//! Descriptor-relative discovery and host inventory regressions.
#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "Temporary fixture setup must succeed before discovery."
)]

use diapason_policy::catalogue::{CatalogueError, MAX_UNITS};
use diapason_policy::discovery::{Candidates, DiscoveryError, PolicyDirectory, Root};
use diapason_policy::replacement::Owner;
use diapason_policy::source::Source;
use rstest::rstest;
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::num::NonZeroU64;
use std::os::fd::AsFd;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

fn fixture() -> (TempDir, File) {
    let dir = tempfile::tempdir().expect("root");
    let file = File::open(dir.path()).expect("root descriptor");
    (dir, file)
}

fn add(root: &TempDir, name: &str, id: &str) -> String {
    let path = root.path().join(name);
    fs::create_dir(&path).expect("unit directory");
    let manifest = json!({
        "schema_version":1,"input_version":1,"unit_id":id,"revision":"1",
        "namespace":format!("diapason.units.{id}"),
        "entrypoint":format!("data.diapason.units.{id}.result"),
        "modules":["unit.rego"],"fixtures":[],"data_files":[],"dependency_digests":{},"mode":"add"
    });
    fs::write(path.join("manifest.json"), manifest.to_string()).expect("manifest");
    fs::write(path.join("unit.rego"), format!("package diapason.units.{id}\n")).expect("module");
    Source::load(File::open(path).expect("unit"))
        .expect("snapshot")
        .digest()
        .to_owned()
}

#[rstest]
fn repeated_scans_keep_owner_and_order_independent_of_directory_names() {
    let (user, account) = fixture();
    let (workspace, checkout) = fixture();
    let z = add(&user, "a", "z");
    let a = add(&workspace, "z", "a");
    let id = NonZeroU64::MIN;
    let user_root = Root::User(id, account.as_fd());
    let local = Candidates::discover(std::slice::from_ref(&user_root)).expect("workspace omitted");
    assert_eq!(local.catalogue().sources().len(), 1);
    let mut roots = [user_root, Root::TrustedWorkspace(id, checkout.as_fd())];
    for _ in 0..2 {
        let set = Candidates::discover(&roots).expect("combined");
        let actual: Vec<_> = set.catalogue().sources().iter().map(|s| (s.digest(), set.owner(s))).collect();
        assert_eq!(
            actual,
            [
                (a.as_str(), Some(Owner::Workspace(id))),
                (z.as_str(), Some(Owner::User(id)))
            ]
        );
        roots.reverse();
    }
}

#[rstest]
fn managed_inventory_requires_exact_bytes_and_membership() {
    let (root, fd) = fixture();
    let pin = add(&root, "control", "control");
    let discover =
        |pins: &BTreeSet<String>| Candidates::discover(&[Root::Administrator(NonZeroU64::MIN, fd.as_fd(), pins)]);
    assert_eq!(discover(&BTreeSet::new()).err(), Some(DiscoveryError::Inventory));
    let pins = BTreeSet::from([pin]);
    let retained = discover(&pins).expect("exact inventory");
    fs::write(root.path().join("control/unit.rego"), "package changed\n").expect("change");
    assert_eq!(discover(&pins).err(), Some(DiscoveryError::Inventory));
    assert!(retained.catalogue().sources().iter().all(|s| pins.contains(s.digest())));
    let _extra = add(&root, "extra", "extra");
    assert_eq!(discover(&pins).err(), Some(DiscoveryError::Inventory));
}

#[rstest]
fn workspace_cannot_shadow_a_user_unit() {
    let (user, account) = fixture();
    let (workspace, checkout) = fixture();
    let _first = add(&user, "a", "control");
    let _second = add(&workspace, "b", "control");
    let id = NonZeroU64::MIN;
    let result = Candidates::discover(&[
        Root::User(id, account.as_fd()),
        Root::TrustedWorkspace(id, checkout.as_fd()),
    ]);
    assert_eq!(result.err(), Some(DiscoveryError::Catalogue(CatalogueError::DuplicateId)));
}

#[rstest]
fn link_out_of_root_rejects_entire_set() {
    let (user, account) = fixture();
    let (other, _fd) = fixture();
    let _first = add(&user, "a", "first");
    let _second = add(&other, "b", "second");
    symlink(other.path().join("b"), user.path().join("b")).expect("link");
    let result = Candidates::discover(&[Root::User(NonZeroU64::MIN, account.as_fd())]);
    assert!(matches!(result, Err(DiscoveryError::Source(_))));
}

#[rstest]
fn directory_count_is_bounded_before_loading_any_unit() {
    let (user, account) = fixture();
    for n in 0..=MAX_UNITS {
        fs::create_dir(user.path().join(n.to_string())).expect("empty directory");
    }
    let result = Candidates::discover(&[Root::User(NonZeroU64::MIN, account.as_fd())]);
    assert_eq!(result.err(), Some(DiscoveryError::Limit));
}

#[rstest]
fn host_layout_pins_both_directories_before_a_checkout_swap() {
    let (parent, fd) = fixture();
    let id = NonZeroU64::MIN;
    let workspace = parent.path().join(".vtcode");
    fs::create_dir_all(workspace.join("policies.d")).expect("workspace layout");
    fs::create_dir(parent.path().join("policies.d")).expect("account layout");
    let local = add(&parent, "policies.d/local", "local");
    let project = add(&parent, ".vtcode/policies.d/project", "project");
    let user = PolicyDirectory::user(id, &fd).expect("account");
    let trusted = PolicyDirectory::trusted_workspace(id, &fd).expect("checkout");
    fs::rename(&workspace, parent.path().join("original")).expect("move");
    symlink(parent.path(), &workspace).expect("replacement");
    let set = Candidates::discover(&[user.root(), trusted.root()]).expect("pinned directories");
    let owners: Vec<_> = set
        .catalogue()
        .sources()
        .iter()
        .map(|source| (source.digest(), set.owner(source)))
        .collect();
    assert_eq!(
        owners,
        [
            (local.as_str(), Some(Owner::User(id))),
            (project.as_str(), Some(Owner::Workspace(id)))
        ]
    );
    assert!(PolicyDirectory::trusted_workspace(id, &fd).is_err());
}

#[rstest]
#[case("policies.d")]
#[case(".vtcode")]
#[case(".vtcode/policies.d")]
fn host_layout_rejects_missing_and_linked_components(#[case] component: &str) {
    let (parent, fd) = fixture();
    let (other, _) = fixture();
    fs::create_dir(other.path().join("policies.d")).expect("target layout");
    let select = || {
        if component == "policies.d" {
            PolicyDirectory::user(NonZeroU64::MIN, &fd)
        } else {
            PolicyDirectory::trusted_workspace(NonZeroU64::MIN, &fd)
        }
    };
    assert!(select().is_err());
    if component.contains('/') {
        fs::create_dir(parent.path().join(".vtcode")).expect("parent");
    }
    symlink(other.path(), parent.path().join(component)).expect("link");
    assert!(select().is_err());
}
