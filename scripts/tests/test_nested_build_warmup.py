"""Tests for the warm-up of the builds that tests start."""

from __future__ import annotations

import contextlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import nested_build_warmup as warmup

LISTED = "binary_id(demo::compile)"


def config_text(expression: str) -> str:
    """Return a nextest configuration holding the list ``expression``."""
    return (
        "[[profile.default.scripts]]\n"
        f"filter = '{expression}'\n"
        f'list-wrapper = "{warmup.LIST_WRAPPER}"\n'
        f'setup = "{warmup.SETUP_SCRIPT}"\n'
    )


class Runs:
    """Stand in for ``subprocess.run``, keeping what it was asked to run."""

    def __init__(self, *codes: int) -> None:
        """Answer the calls with ``codes`` in turn, then with success."""
        self.codes = list(codes)
        self.calls: list[tuple[list[str], dict]] = []

    def __call__(self, command: list[str], **options) -> subprocess.CompletedProcess:
        """Record one call and return its planned exit code."""
        self.calls.append((command, options))
        code = self.codes.pop(0) if self.codes else 0
        return subprocess.CompletedProcess(command, code)


class Workspace(unittest.TestCase):
    """Give each test a temporary directory."""

    def setUp(self) -> None:
        """Create the directory and the paths used inside it."""
        for redirect in (contextlib.redirect_stdout, contextlib.redirect_stderr):
            quiet = redirect(io.StringIO())
            quiet.__enter__()
            self.addCleanup(quiet.__exit__, None, None, None)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.records = self.root / "records"
        self.config = self.root / ".config" / "nextest.toml"
        self.config.parent.mkdir()

    def repository(self, runs: Runs) -> warmup.Repository:
        """Return the temporary repository, running commands through ``runs``."""
        return warmup.Repository(root=self.root, run=runs)

    def record(self) -> None:
        """Record one listed binary."""
        warmup.record(
            ["/target/compile-1", "--list"],
            {
                "CARGO_MANIFEST_DIR": "/repo/demo",
                "CARGO_PKG_NAME": "demo",
                "TOKEN": "s",
            },
            self.records,
            "/repo/demo",
        )


class ListTests(Workspace):
    """The one list is read from the nextest configuration."""

    def test_reads_entries_and_the_empty_list(self) -> None:
        """Both accepted shapes are read."""
        cases = {
            "none()": [],
            "binary_id(a::b) | binary_id(c) | binary_id(d::bin/e)": [
                "a::b",
                "c",
                "d::bin/e",
            ],
        }
        for expression, expected in cases.items():
            with self.subTest(expression):
                self.config.write_text(config_text(expression), encoding="utf-8")
                self.assertEqual(warmup.listed_binaries(self.config), expected)

    def test_rejects_a_filter_it_cannot_read(self) -> None:
        """A wider filterset is refused rather than half understood."""
        self.config.write_text(config_text("package(demo)"), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "nested-build filter"):
            warmup.listed_binaries(self.config)

    def test_repository_configuration_is_readable(self) -> None:
        """The committed configuration keeps the shape the scripts read."""
        warmup.listed_binaries()


class RecordTests(Workspace):
    """The list wrapper keeps the binary and its package variables only."""

    def test_keeps_no_other_environment(self) -> None:
        """Variables outside the package set are not written to disk."""
        self.record()
        entry = json.loads((self.records / "compile-1.json").read_text("utf-8"))
        self.assertEqual(entry["binary"], "/target/compile-1")
        self.assertEqual(sorted(entry["env"]), ["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME"])


class SetupTests(Workspace):
    """The setup script runs what was recorded, unless it is guarded."""

    def test_runs_each_recorded_binary_offline_after_fetching(self) -> None:
        """The binary runs with the run's flags and its package variables."""
        self.record()
        runs = Runs()
        nextest_env = self.root / "nextest-env"
        environ = {
            "CARGO": "cargo",
            "RUSTFLAGS": "-Dwarnings",
            "NEXTEST_ENV": str(nextest_env),
        }
        self.assertEqual(warmup.setup(environ, self.records, self.repository(runs)), 0)
        fetch, binary = runs.calls
        self.assertEqual(fetch[0], ["cargo", "fetch", "--locked"])
        self.assertEqual(binary[0][0], "/target/compile-1")
        self.assertEqual(binary[1]["cwd"], "/repo/demo")
        self.assertEqual(binary[1]["env"]["RUSTFLAGS"], "-Dwarnings")
        self.assertEqual(binary[1]["env"]["CARGO_MANIFEST_DIR"], "/repo/demo")
        self.assertEqual(binary[1]["env"]["CARGO_NET_OFFLINE"], "true")
        self.assertEqual(nextest_env.read_text("utf-8"), "CARGO_NET_OFFLINE=true\n")
        self.assertFalse(self.records.exists())

    def test_guard_stops_the_warm_up_starting_itself(self) -> None:
        """Under the guard variable nothing is run."""
        self.record()
        runs = Runs()
        self.assertEqual(
            warmup.setup({warmup.GUARD: "1"}, self.records, self.repository(runs)), 0
        )
        self.assertEqual(runs.calls, [])

    def test_a_failed_build_fails_the_setup(self) -> None:
        """A failing fetch or binary gives a non-zero exit."""
        for name, codes in {"fetch": (101,), "binary": (0, 101)}.items():
            with self.subTest(name):
                self.record()
                status = warmup.setup({}, self.records, self.repository(Runs(*codes)))
                self.assertNotEqual(status, 0)

    def test_fails_when_nothing_was_recorded(self) -> None:
        """A selected listed test without a record is an error, not a skip."""
        self.assertEqual(warmup.setup({}, self.records, self.repository(Runs())), 1)


class WarmTests(Workspace):
    """``make test-warmup`` runs the list under the guard."""

    def test_empty_list_only_fetches(self) -> None:
        """No nextest run is started for an empty list."""
        self.config.write_text(config_text("none()"), encoding="utf-8")
        runs = Runs()
        self.assertEqual(warmup.warm([], {}, self.repository(runs)), 0)
        self.assertEqual(
            [call[0] for call in runs.calls], [["cargo", "fetch", "--locked"]]
        )

    def test_runs_the_listed_tests_with_the_given_flags(self) -> None:
        """Flags pass through, the guard is set and failure is reported."""
        self.config.write_text(config_text(LISTED), encoding="utf-8")
        runs = Runs(0, 100)
        status = warmup.warm(["--all-features"], {}, self.repository(runs))
        self.assertEqual(status, 100)
        command, options = runs.calls[1]
        self.assertEqual(
            command, ["cargo", "nextest", "run", "--all-features", "-E", LISTED]
        )
        self.assertEqual(options["env"][warmup.GUARD], "1")


if __name__ == "__main__":
    unittest.main()
