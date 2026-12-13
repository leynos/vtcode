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

mod publication {
    use super::*;
    use diapason_policy::generation::installation::{Failure, Installed, Trust, Update};
    use diapason_policy::generation::{Barrier, Blocked};
    use diapason_policy::replacement::{Permission, Refusal};
    use monotony::MonotonicClock;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    struct Clock(Instant, std::sync::Arc<AtomicU64>);

    impl MonotonicClock for Clock {
        fn now(&self) -> Instant {
            self.0 + Duration::from_millis(self.1.load(Ordering::SeqCst))
        }
    }

    fn trust(sampled: Instant) -> Trust {
        Trust {
            workspace: NonZeroU64::MIN,
            epoch: 7,
            sampled,
            unix_time: Duration::from_millis(10_750),
            deadline: sampled + Duration::from_secs(60),
        }
    }

    #[rstest]
    #[case::optional(Update::Optional, true)]
    #[case::required(Update::Required, false)]
    fn failed_last_unit_preserves_the_complete_baseline(#[case] update: Update, #[case] live: bool) {
        let (root, dir) = fixture();
        let roots = [Root::User(NonZeroU64::MIN, dir.as_fd())];
        let old = add(&root, "first", "a");
        let now = Instant::now();
        let barrier = Barrier::<Installed, _>::new(Clock(now, Default::default()), 7);
        barrier
            .install(Update::Required, trust(now), &roots, |_| None, |_| Ok::<_, ()>(()), |_| true)
            .expect("baseline");
        let prior = barrier.pin().expect("live");
        let _ = add(&root, "second", "b");
        let calls = Cell::new(0);
        let mut reviewed = false;
        let result = barrier.install(
            update,
            trust(now),
            &roots,
            |_| None,
            |source| {
                calls.set(calls.get() + 1);
                if source.digest() == old { Ok(()) } else { Err("second") }
            },
            |_| {
                reviewed = true;
                false
            },
        );
        assert_eq!(result, Err(Failure::Validation("second")));
        assert_eq!(calls.get(), 2);
        assert!(!reviewed);
        let pin = barrier.baseline().expect("retained");
        let active = pin
            .retained()
            .expect("inventory")
            .active()
            .map(Source::digest)
            .collect::<Vec<_>>();
        assert_eq!(active, [old.as_str()]);
        assert_eq!(barrier.pin().is_ok(), live);
        assert_eq!(barrier.commit(prior, || true).is_ok(), live);
    }

    #[rstest]
    fn optional_refresh_cannot_revive_revoked_authority() {
        let (root, dir) = fixture();
        let _ = add(&root, "first", "a");
        let roots = [Root::User(NonZeroU64::MIN, dir.as_fd())];
        let now = Instant::now();
        let barrier = Barrier::<Installed, _>::new(Clock(now, Default::default()), 7);
        let verify = |_: &Source| Ok::<_, ()>(());
        barrier
            .install(Update::Required, trust(now), &roots, |_| None, verify, |_| true)
            .expect("baseline");
        let prior = barrier.pin().expect("live");
        let current = || Trust { epoch: 8, ..trust(now) };
        assert_eq!(
            barrier.install(Update::Optional, current(), &roots, |_| None, verify, |_| true),
            Err(Failure::Publication(Blocked::Changed))
        );
        assert_eq!(barrier.commit(prior, || true), Err(Blocked::Changed));
        assert_eq!(
            barrier.install(Update::Optional, current(), &roots, |_| None, verify, |_| true),
            Err(Failure::Publication(Blocked::Frozen))
        );
        barrier
            .install(Update::Required, current(), &roots, |_| None, verify, |_| true)
            .expect("revalidated");
        assert_eq!(
            barrier.install(Update::Required, trust(now), &roots, |_| None, verify, |_| true),
            Err(Failure::Publication(Blocked::Changed))
        );
        assert_eq!(barrier.pin().expect("new generation").epoch(), 8);
    }

    #[rstest]
    fn pinned_defaults_and_administrator_controls_have_separate_owners() {
        let (root, dir) = fixture();
        let digest = add(&root, "base", "default");
        let pins = BTreeSet::from([digest.clone()]);
        let now = Instant::now();
        let barrier = Barrier::<Installed, _>::new(Clock(now, Default::default()), 7);
        let verify = |_: &Source| Ok::<_, ()>(());
        let admin = NonZeroU64::MIN;
        let original = [Root::Administrator(admin, dir.as_fd(), &pins)];
        barrier
            .install(Update::Required, trust(now), &original, |_| None, verify, |_| true)
            .expect("baseline");
        let pinned = barrier.pin().expect("pinned");
        let defaults = [Root::Defaults(dir.as_fd(), &pins)];
        let result = barrier.install(
            Update::Optional,
            trust(now),
            &defaults,
            |_| None,
            verify,
            |changes| {
                assert_eq!(changes.len(), 1);
                let change = changes.values().next().expect("ownership change");
                let before = change.before.as_ref().expect("old principal");
                let after = change.after.as_ref().expect("new principal");
                assert_eq!(before.digest, after.digest);
                assert_eq!(before.owner, Owner::Administrator(admin));
                assert_eq!(after.owner, Owner::Default);
                false
            },
        );
        assert_eq!(result, Err(Failure::Publication(Blocked::Refused)));
        assert_eq!(barrier.commit(pinned, || true), Ok(()));
        let wrong = BTreeSet::from(["unrecognized".to_owned()]);
        assert_eq!(
            barrier.install(
                Update::Optional,
                trust(now),
                &[Root::Defaults(dir.as_fd(), &wrong)],
                |_| None,
                verify,
                |_| true
            ),
            Err(Failure::Discovery(DiscoveryError::Inventory))
        );
    }

    fn replacement(root: &TempDir, original: &str) -> Source {
        let _ = add(root, "second", "a");
        let path = root.path().join("second/manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("manifest")).expect("parse");
        let fields = manifest.as_object_mut().expect("manifest object");
        let _ = fields.insert("mode".into(), json!("replace"));
        let _ = fields.insert("replaces".into(), json!({"unit_id":"z","digest":original}));
        fs::write(path, manifest.to_string()).expect("replacement");
        Source::load(File::open(root.path().join("second")).expect("unit")).expect("source")
    }

    #[rstest]
    fn replacement_expiry_limits_the_entire_inventory() {
        let (root, dir) = fixture();
        let roots = [Root::User(NonZeroU64::MIN, dir.as_fd())];
        let original = add(&root, "first", "z");
        let next = replacement(&root, &original);
        let now = Instant::now();
        let elapsed = std::sync::Arc::new(AtomicU64::new(0));
        let barrier = Barrier::<Installed, _>::new(Clock(now, elapsed.clone()), 7);
        let owner = Owner::User(NonZeroU64::MIN);
        let grant = Permission {
            issuer: owner,
            subject: owner,
            target: &original,
            replacement: next.digest(),
            workspace: NonZeroU64::MIN,
            epoch: 7,
            expires: 11,
        };
        let verify = |_: &Source| Ok::<_, ()>(());
        assert_eq!(
            barrier.install(Update::Required, trust(now), &roots, |_| None, verify, |_| true),
            Err(Failure::Authority(Refusal::Permission))
        );
        barrier
            .install(
                Update::Required,
                trust(now),
                &roots,
                |_| Some(grant),
                verify,
                |changes| {
                    let edge = changes
                        .values()
                        .filter_map(|change| change.after.as_ref()?.replaces)
                        .next()
                        .expect("approval");
                    assert_eq!(edge.issuer, owner);
                    assert_eq!(edge.target, original);
                    assert_eq!(edge.expires, 11);
                    true
                },
            )
            .expect("replace");
        elapsed.store(249, Ordering::SeqCst);
        let pin = barrier.pin().expect("before expiry");
        let installed = pin.retained().expect("inventory");
        assert_eq!(installed.inventory().catalogue().sources().len(), 2);
        assert_eq!(installed.active().map(Source::digest).collect::<Vec<_>>(), [next.digest()]);
        elapsed.store(250, Ordering::SeqCst);
        assert_eq!(barrier.commit(pin, || true), Err(Blocked::Expired));
    }
    #[rstest]
    #[case::mandate_first(11, 30, true)]
    #[case::approval_first(30, 11, true)]
    #[case::expired_mandate(10, 11, false)]
    #[case::expired_approval(11, 10, false)]
    fn delegated_default_uses_both_deadlines(
        #[case] mandate_expires: u64,
        #[case] approval_expires: u64,
        #[case] valid: bool,
    ) {
        use diapason_policy::replacement::{Authority, Delegation, Mandate};
        let (defaults, default_dir) = fixture();
        let (user, user_dir) = fixture();
        let target = add(&defaults, "first", "z");
        let pins = BTreeSet::from([target.clone()]);
        let next = replacement(&user, &target);
        let id = NonZeroU64::MIN;
        let admin = NonZeroU64::new(2).expect("administrator");
        let roots = [
            Root::Defaults(default_dir.as_fd(), &pins),
            Root::User(id, user_dir.as_fd()),
        ];
        let now = Instant::now();
        let elapsed = std::sync::Arc::new(AtomicU64::new(0));
        let barrier = Barrier::<Installed, _>::new(Clock(now, elapsed.clone()), 7);
        let mandate = Mandate {
            administrator: admin,
            user: id,
            target: &target,
            replacement: next.digest(),
            workspace: id,
            epoch: 7,
            expires: mandate_expires,
        };
        let approval = Permission {
            issuer: Owner::Administrator(admin),
            subject: Owner::User(id),
            target: &target,
            replacement: next.digest(),
            workspace: id,
            epoch: 7,
            expires: approval_expires,
        };
        let result = barrier.install_with_authority(
            Update::Required,
            trust(now),
            &roots,
            |_| Some(Authority::Delegated { mandate, approval }),
            |_| Ok::<_, ()>(()),
            |changes| {
                assert!(valid);
                let edge = changes
                    .values()
                    .filter_map(|change| change.after.as_ref()?.replaces)
                    .next()
                    .expect("authority");
                assert_eq!(edge.issuer, Owner::Default);
                assert_eq!(
                    edge.delegation,
                    Some(Delegation {
                        administrator: admin,
                        mandate_expires,
                        approval_expires
                    })
                );
                assert_eq!(edge.expires, 11);
                true
            },
        );
        if !valid {
            assert_eq!(result, Err(Failure::Authority(Refusal::Permission)));
            assert!(barrier.pin().is_err());
            return;
        }
        result.expect("install");
        let pin = barrier.pin().expect("live");
        elapsed.store(250, Ordering::SeqCst);
        assert_eq!(barrier.commit(pin, || true), Err(Blocked::Expired));
    }
}
