"""Focused negative controls for the scoped application ratchet."""

import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from scripts import check_dependency_boundary
from scripts.check_dependency_boundary import graph_errors, import_errors, source_errors


def _write_cargo_packages(
    root: Path, packages: list[tuple[Path, str, str, list[str] | None]]
) -> None:
    """Write local manifests and lock entries for packages in the resolved graph."""
    lockfile = ["version = 4\n"]
    for directory, name, manifest, dependencies in packages:
        (directory / "src").mkdir(parents=True, exist_ok=True)
        (directory / "src/lib.rs").touch()
        (directory / "Cargo.toml").write_text(
            f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2024"\n'
            f"{manifest}\n",
            encoding="utf-8",
        )
        if dependencies is None:
            continue
        entry = f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n'
        if dependencies:
            entries = ", ".join(f'"{dependency}"' for dependency in dependencies)
            entry += f"dependencies = [{entries}]\n"
        lockfile.append(entry)
    (root / "Cargo.lock").write_text("\n".join(lockfile), encoding="utf-8")


class DependencyBoundaryTests(unittest.TestCase):
    """Exercise the graph and source rules independently."""

    def test_dev_dependency(self) -> None:
        """A renamed HTTP client cannot enter through the application tests."""
        self._check_renamed_client("dev-dependencies", "")

    def test_transitive_dev_dependency(self) -> None:
        """Find an adapter reached through an allowed, test-only helper."""
        self._check_renamed_client("dev-dependencies", "", transitive=True)

    def test_disabled_optional_dependency(self) -> None:
        """Resolve an unused dependency with all features enabled."""
        self._check_renamed_client("dependencies", ", optional = true")

    def _check_renamed_client(
        self, section: str, options: str, *, transitive: bool = False
    ) -> None:
        """Resolve local packages with Cargo itself."""
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            packages = [(root / "dep", "reqwest", "", [])]
            if transitive:
                packages.append(
                    (
                        root / "helper",
                        "serde_json",
                        '[dependencies]\nclient = { package = "reqwest", path = "../dep" }',
                        ["reqwest"],
                    )
                )
                application_dependency = (
                    'helper = { package = "serde_json", path = "helper" }'
                )
                dependency_name = "serde_json"
            else:
                application_dependency = (
                    f'client = {{ package = "reqwest", path = "dep"{options} }}'
                )
                dependency_name = "reqwest"
            packages.append(
                (
                    root,
                    "diapason-application",
                    f"[workspace]\n[{section}]\n{application_dependency}",
                    [dependency_name],
                )
            )

            _write_cargo_packages(root, packages)

            with (
                patch.object(check_dependency_boundary, "ROOT", root),
                self.assertRaises(SystemExit) as failure,
            ):
                check_dependency_boundary.main()
            errors = str(failure.exception).splitlines()
            expected = ["diapason-application reaches forbidden package reqwest"]
            if not transitive:
                expected.insert(
                    0, "diapason-application has unapproved direct dependency reqwest"
                )
            self.assertEqual(errors, expected)

    def test_workspace_test_features_enable_reachable_optional_dependency(self) -> None:
        """Reject a normal edge activated by another member's tests."""
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver = "3"\nmembers = ["app", "other"]\n'
                'exclude = ["helper", "client"]\n',
                encoding="utf-8",
            )
            for activate in (False, True):
                with self.subTest(other_tests_enable_transport=activate):
                    feature = ', features = ["transport"]' if activate else ""
                    helper = (
                        'helper = { package = "serde_json", path = "../helper", '
                        "default-features = false"
                    )
                    packages = [
                        (
                            root / "app",
                            "diapason-application",
                            f"[dev-dependencies]\n{helper} }}",
                            ["serde_json"],
                        ),
                        (
                            root / "other",
                            "other",
                            f"[dev-dependencies]\n{helper}{feature} }}",
                            ["serde_json"],
                        ),
                        (
                            root / "helper",
                            "serde_json",
                            (
                                '[features]\ntransport = ["dep:client"]\n'
                                '[dependencies]\nclient = { package = "reqwest", '
                                'path = "../client", optional = true }'
                            ),
                            ["reqwest"] if activate else [],
                        ),
                        (root / "client", "reqwest", "", [] if activate else None),
                    ]
                    _write_cargo_packages(root, packages)
                    with (
                        patch.dict(os.environ, {"CARGO_NET_OFFLINE": "true"}),
                        patch.object(check_dependency_boundary, "ROOT", root),
                    ):
                        if not activate:
                            check_dependency_boundary.main()
                        else:
                            with self.assertRaises(SystemExit) as failure:
                                check_dependency_boundary.main()
                            self.assertEqual(
                                str(failure.exception),
                                "diapason-application reaches forbidden package reqwest",
                            )

    def test_build_cycles_and_dev_only_edges(self) -> None:
        """Ignore a dependency's own tests but follow normal and build edges."""
        edge = {"pkg": "http", "dep_kinds": [{"kind": "dev"}]}
        metadata = {
            "packages": [
                {"id": "app", "name": "diapason-application"},
                {"id": "helper", "name": "serde_json"},
                {"id": "http", "name": "reqwest"},
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "app",
                        "deps": [{"pkg": "helper", "dep_kinds": [{"kind": "dev"}]}],
                    },
                    {"id": "helper", "deps": [edge]},
                    {"id": "http", "deps": [{"pkg": "app", "dep_kinds": []}]},
                ]
            },
        }
        self.assertEqual(graph_errors(metadata), [])
        edge["dep_kinds"].append({"kind": "build"})
        self.assertEqual(
            graph_errors(metadata),
            ["diapason-application reaches forbidden package reqwest"],
        )

    def test_graph_rejects_new_direct_edge_and_transitive_adapter(self) -> None:
        """Recognize a forbidden adapter through a permitted package."""
        metadata = {
            "packages": [
                {"id": "app", "name": "diapason-application"},
                {"id": "serde", "name": "serde_json"},
                {"id": "http", "name": "reqwest"},
            ],
            "resolve": {
                "nodes": [
                    {
                        "id": "app",
                        "deps": [{"pkg": "serde", "dep_kinds": [{"kind": None}]}],
                    },
                    {
                        "id": "serde",
                        "deps": [{"pkg": "http", "dep_kinds": [{"kind": None}]}],
                    },
                    {"id": "http", "deps": []},
                ]
            },
        }
        self.assertEqual(
            graph_errors(metadata),
            ["diapason-application reaches forbidden package reqwest"],
        )
        metadata["resolve"]["nodes"][0]["deps"].append(
            {"pkg": "http", "dep_kinds": [{"kind": None}]}
        )
        self.assertIn(
            "diapason-application has unapproved direct dependency reqwest",
            graph_errors(metadata),
        )

    def test_platform_and_macro_paths(self) -> None:
        """Reject literal outward references even inside macro transcribers."""
        for source in (
            "use std::os::unix::fs::symlink;",
            "use std::os::windows::process::CommandExt;",
            "m!(std::os::unix::fs::symlink);",
            "macro_rules! m { () => { extern crate std as platform; } }",
            "macro_rules! m { ($a:ident) => { use std::{fs as /* comment */ $a}; } }",
            "macro_rules! m { ($($a:ident)*) => { $(use std::{fs as $a};)* } }",
            "macro_rules! m { ($($a:ident)*) => { $(std::fs::read($a);)* } }",
        ):
            with self.subTest(source=source):
                self.assertEqual(
                    import_errors(source, Path("a.rs")),
                    ["a.rs:1: forbidden outward import"],
                )

    def test_macro_data_and_safe_imports(self) -> None:
        """Do not confuse bracket data or safe aliases with redirection."""
        for source in (
            "accept!([path = 1]);",
            "use std::os::unix::io::RawFd;",
            "macro_rules! m { () => { extern crate serde_json as json; } }",
            "macro_rules! m { ($a:ident) => { use std::{fmt as $a}; } }",
            "macro_rules! m { ($($a:ident)*) => { $(let $a = std::fmt::Error;)* } }",
            '#[cfg_attr(any(path = "data"), inline)] fn f() {}',
        ):
            with self.subTest(source=source):
                self.assertEqual(import_errors(source, Path("a.rs")), [])

    def test_macro_redirects(self) -> None:
        """Check literal source redirections in attributes and repetitions."""
        for source in (
            'm!(#[path = "f.rs"] mod f;);',
            'm!(#[cfg_attr(unix, cfg_attr(test, path = "f.rs"))] mod f;);',
            "macro_rules! m { ($($p:expr)*) => { $(include!($p);)* } }",
        ):
            with self.subTest(source=source):
                self.assertEqual(
                    import_errors(source, Path("a.rs")), ["a.rs: source redirection"]
                )

    def test_paths_inside_nested_macro_arguments(self) -> None:
        """Inspect literal Rust paths without treating macro strings as code."""
        path = Path("src/lib.rs")
        source = """
fn sample() {
    let _ = vec![std::fs::read("x")];
    outer!(inner!(::std /* gap */ ::r#process::Command::new("x")));
    outer!(std::fmt::Debug, tokio::fs::read("x"));
    log!("std::fs::read", /* std::net */ std::fmt::Error);
}
macro_rules! read_bytes {
    ($path:expr) => { std::fs::read($path) };
}
"""
        self.assertEqual(
            import_errors(source, path),
            [f"src/lib.rs:{line}: forbidden outward import" for line in (3, 4, 5, 9)],
        )
        for macro in (
            'macro_rules! open { () => { use std::{fs::read}; let _ = read("x"); }; }',
            'macro_rules! open { () => { use std as system; let _ = system::fs::read("x"); }; }',
            "macro_rules! open { () => { use {std::{process::Command}}; }; }",
        ):
            with self.subTest(macro=macro):
                self.assertEqual(
                    import_errors(macro, path),
                    ["src/lib.rs:1: forbidden outward import"],
                )
        self.assertEqual(
            import_errors(
                'macro_rules! ok { () => { log!("std::fs::read", std::fmt::Error); }; }',
                path,
            ),
            [],
        )

    def test_disallow_application_build_scripts(self) -> None:
        """Reject a build target regardless of its custom path."""
        metadata = {
            "packages": [
                {
                    "name": "diapason-application",
                    "id": "app",
                    "targets": [{"kind": ["custom-build"]}],
                }
            ],
            "resolve": {"nodes": [{"id": "app", "deps": []}]},
        }
        self.assertEqual(
            graph_errors(metadata), ["diapason-application cannot run a build script"]
        )

    def test_rust_use_trees_and_qualified_paths(self) -> None:
        """Check grouped imports, aliases and paths without matching prose."""
        path = Path("src/lib.rs")
        for source in (
            "use std::{fs::File, process::Command};",
            "use std::\n    fs::File;",
            "use {std::{fmt, process as proc}, serde_json::Value};",
            "use std as system;",
            "use ::std::*;",
            "use tokio::{io, fs};",
            "fn f() { ::std::/* note */r#fs::read(path); }",
            "use std::{",
        ):
            with self.subTest(source=source):
                self.assertTrue(import_errors(source, path))
        self.assertEqual(
            import_errors(
                'use std::{fmt, io}; /* std::fs */ const S: &str = "std::process";',
                path,
            ),
            [],
        )

    def test_source_rejects_outward_import(self) -> None:
        """Match filesystem imports while ignoring comments."""
        self.assertEqual(
            import_errors("use std::fs::File;", Path("src/lib.rs")),
            ["src/lib.rs:1: forbidden outward import"],
        )
        self.assertEqual(
            import_errors("use std::fs;", Path("src/lib.rs")),
            ["src/lib.rs:1: forbidden outward import"],
        )
        self.assertEqual(import_errors("// use std::fs::File;", Path("src/lib.rs")), [])

    def test_application_target_scope(self) -> None:
        """Custom targets and modules outside src remain covered."""
        with TemporaryDirectory() as directory:
            crate = Path(directory)
            source = crate / "adapter.rs"
            source.write_text("use std::fs;", encoding="utf-8")
            target = {"name": "example", "src_path": str(source)}
            self.assertEqual(
                source_errors(crate, [target]),
                ["adapter.rs:1: forbidden outward import"],
            )
            source.write_text("fn main() {}", encoding="utf-8")
            self.assertEqual(source_errors(crate, [target]), [])
            target["src_path"] = str(crate.parent / "external.rs")
            self.assertEqual(
                source_errors(crate, [target]),
                ["example: target outside checked Rust sources"],
            )

    def test_application_source_symlink(self) -> None:
        """Reject a linked source even if the target has no forbidden import."""
        with TemporaryDirectory() as directory:
            crate = Path(directory)
            source = crate / "lib.rs"
            source.write_text("fn ok() {}", encoding="utf-8")
            (crate / "link.rs").symlink_to(source)
            self.assertEqual(
                source_errors(crate, []), ["link.rs: application source symlink"]
            )

    def test_invalid_source(self) -> None:
        """A parse error must fail the check and identify the affected file."""
        self.assertEqual(
            import_errors("fn broken(", Path("src/lib.rs")),
            ["src/lib.rs: Rust source parse failed"],
        )

    def test_missing_application(self) -> None:
        """An empty graph cannot satisfy the application boundary."""
        self.assertEqual(
            graph_errors({"packages": [], "resolve": {"nodes": []}}),
            ["expected one diapason-application package, found 0"],
        )

    def test_source_redirection(self) -> None:
        """Source selection must stay inside the checked crate."""
        for source in (
            '#[path = "../adapter.rs"] mod adapter;',
            '#[cfg_attr(unix, path = "../adapter.rs")] mod adapter;',
            'include!("../adapter.rs");',
        ):
            with self.subTest(source=source):
                self.assertTrue(import_errors(source, Path("src/lib.rs")))


if __name__ == "__main__":
    unittest.main()
