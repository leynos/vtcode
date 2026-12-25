"""Tests for the policy that lists every test which starts a Rust build."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check_nested_build_tests as policy

TRYBUILD = '#[test]\nfn api() { trybuild::TestCases::new().pass("ui/*.rs"); }\n'
CARGO_BUILD = """#[test]
fn builds() {
    let mut command = std::process::Command::new(env!("CARGO"));
    command.args(["build", "--offline"]);
}
"""


class PolicyTests(unittest.TestCase):
    """Check synthetic workspaces."""

    def check(self, files: dict[str, str], listed: tuple[str, ...] = ()) -> list[str]:
        """Return the violations of a package ``demo`` holding ``files``."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest = '[package]\nname = "demo"\n'
            for name, text in {"Cargo.toml": manifest, **files}.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            return policy.violations(root, list(listed))

    def test_unlisted_nested_builds_fail(self) -> None:
        """Each way of starting a build is reported with its binary ID."""
        cases = {
            "trybuild": ({"tests/compile.rs": TRYBUILD}, "demo::compile"),
            "cargo": ({"tests/compile.rs": CARGO_BUILD}, "demo::compile"),
            "rustc": (
                {"tests/compile.rs": 'fn f() { Command::new("rustc").arg("a.rs"); }'},
                "demo::compile",
            ),
            "variable": (
                {"tests/compile.rs": "fn f(c: &str) { Command::new(cargo).arg(c); }"},
                "demo::compile",
            ),
            "unit test": (
                {"src/lib.rs": f"#[cfg(test)]\nmod tests {{\n{CARGO_BUILD}}}\n"},
                "binary_id(demo)",
            ),
            "external test module": (
                {
                    "src/lib.rs": "#[cfg(test)]\nmod harness;\n",
                    "src/harness.rs": 'fn f() { Command::new("cargo").arg("test"); }',
                },
                "binary_id(demo)",
            ),
            "directory binary": (
                {"tests/api/main.rs": "mod case;", "tests/api/case.rs": TRYBUILD},
                "demo::api",
            ),
            "shared helper": ({"tests/support/mod.rs": CARGO_BUILD}, "move it into"),
        }
        for name, (files, expected) in cases.items():
            with self.subTest(name):
                found = self.check(files)
                self.assertEqual(len(found), 1, found)
                self.assertIn(expected, found[0])

    def test_listed_nested_builds_pass(self) -> None:
        """Listing the binary satisfies the policy."""
        files = {"tests/compile.rs": TRYBUILD + CARGO_BUILD}
        self.assertEqual(self.check(files, ("demo::compile",)), [])

    def test_spawns_that_build_nothing_pass(self) -> None:
        """Questions to Cargo, production spawns and prose are not builds."""
        cases = {
            "version probe": (
                "tests/path.rs",
                'fn f() { match Command::new("cargo").arg("--version").output() '
                '{ Ok(_) => println!("cargo"), Err(_) => {} } }',
            ),
            "production installer": (
                "src/lib.rs",
                'fn install() { Command::new("cargo").args(["install", "rg"]); }\n'
                "#[cfg(test)]\nmod tests {}\n",
            ),
            "comment and literal": (
                "tests/text.rs",
                '// trybuild::TestCases::new()\nconst A: &str = "Command::new(cargo)";'
                '\nconst B: &str = r#"trybuild::TestCases"#;\n',
            ),
            "built binary": (
                "tests/cli.rs",
                'fn f() { Command::new(env!("CARGO_BIN_EXE_demo")).arg("run"); }',
            ),
        }
        for name, (path, text) in cases.items():
            with self.subTest(name):
                self.assertEqual(self.check({path: text}), [])

    def test_this_repository_passes(self) -> None:
        """The committed tree satisfies its own policy."""
        self.assertEqual(policy.violations(policy.ROOT, policy.listed_binaries()), [])


if __name__ == "__main__":
    unittest.main()
