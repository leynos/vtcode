"""Tests for the warm-up of the builds that tests start."""

from __future__ import annotations

import contextlib
import io
import json
import os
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
    """Stand in for ``subprocess.run``, answering ``cargo metadata`` itself."""

    def __init__(self, target: Path, **codes: int) -> None:
        """Report ``target`` as the target directory; ``codes`` fail commands."""
        self.target = target
        self.codes = codes
        self.calls: list[tuple[list[str], dict]] = []

    def __call__(self, command: list[str], **options) -> subprocess.CompletedProcess:
        """Record one call and return its planned result."""
        if command[1:2] == ["metadata"]:
            output = json.dumps({"target_directory": str(self.target)})
            return subprocess.CompletedProcess(command, 0, stdout=output)
        self.calls.append((command, options))
        kind = command[1] if command[0] == "cargo" else "binary"
        return subprocess.CompletedProcess(command, self.codes.get(kind, 0))


class Workspace(unittest.TestCase):
    """Give each test a repository with one built test binary."""

    def setUp(self) -> None:
        """Create the repository, its binary and the nextest env file."""
        for redirect in (contextlib.redirect_stdout, contextlib.redirect_stderr):
            quiet = redirect(io.StringIO())
            quiet.__enter__()
            self.addCleanup(quiet.__exit__, None, None, None)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.target = self.root / "target"
        self.binary = self.root / "compile-1"
        self.binary.write_text("one", encoding="utf-8")
        self.config = self.root / ".config" / "nextest.toml"
        self.config.parent.mkdir()

    def repository(self, **codes: int) -> tuple[warmup.Repository, Runs]:
        """Return the repository and the stand-in that runs its commands."""
        runs = Runs(self.target, **codes)
        return warmup.Repository(root=self.root, run=runs), runs

    def record(self, pid: int = os.getpid()) -> None:
        """Record the binary as listed by the nextest process ``pid``."""
        warmup.record(
            str(self.binary),
            {
                "CARGO_MANIFEST_DIR": "/repo/demo",
                "CARGO_PKG_NAME": "demo",
                "CARGO_BIN_EXE_demo": "/target/demo",
                "TOKEN": "secret",
            },
            self.repository()[0].records({}, pid),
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


class SetupTests(Workspace):
    """The setup script runs what its own nextest process listed."""

    def test_runs_each_recorded_binary_offline_after_fetching(self) -> None:
        """The binary runs in its package, with the run's flags."""
        self.record()
        repository, runs = self.repository()
        nextest_env = self.root / "nextest-env"
        environ = {
            "RUSTFLAGS": "-Dwarnings",
            "NEXTEST_ENV": str(nextest_env),
            "LLVM_PROFILE_FILE": "/coverage/%p.profraw",
        }
        self.assertEqual(warmup.setup(environ, os.getpid(), repository), 0)
        fetch, (command, options) = runs.calls
        self.assertEqual(fetch[0], ["cargo", "fetch", "--locked"])
        self.assertEqual(command[0], str(self.binary))
        self.assertNotIn("--include-ignored", command)
        self.assertEqual(options["cwd"], "/repo/demo")
        environment = options["env"]
        self.assertEqual(environment["RUSTFLAGS"], "-Dwarnings")
        self.assertEqual(environment["CARGO_BIN_EXE_demo"], "/target/demo")
        self.assertEqual(environment["CARGO_NET_OFFLINE"], "true")
        self.assertNotIn("TOKEN", environment)
        self.assertNotIn("/coverage/", environment["LLVM_PROFILE_FILE"])
        self.assertEqual(nextest_env.read_text("utf-8"), "CARGO_NET_OFFLINE=true\n")
        self.assertEqual(list(self.target.rglob("*.json")), [])

    def test_records_of_other_processes_are_not_used(self) -> None:
        """A leftover record, or a concurrent run's, does not count."""
        self.record(pid=os.getppid())
        repository, runs = self.repository()
        self.assertEqual(warmup.setup({}, os.getpid(), repository), 1)
        self.assertEqual(len(runs.calls), 1, "only the fetch may run")
        self.assertEqual(len(list(self.target.rglob("*.json"))), 1)

    def test_a_rebuilt_binary_is_refused(self) -> None:
        """A record of an earlier build does not stand for the new one."""
        self.record()
        self.binary.write_text("rebuilt", encoding="utf-8")
        repository, runs = self.repository()
        self.assertEqual(warmup.setup({}, os.getpid(), repository), 1)
        self.assertEqual(len(runs.calls), 1, "only the fetch may run")

    def test_a_failed_command_fails_the_setup(self) -> None:
        """A failing fetch or binary gives a non-zero exit."""
        for kind in ("fetch", "binary"):
            with self.subTest(kind):
                self.record()
                repository, _ = self.repository(**{kind: 101})
                self.assertNotEqual(warmup.setup({}, os.getpid(), repository), 0)


class WrapperTests(Workspace):
    """The list wrapper leaves the listing as it was."""

    def test_passes_arguments_output_and_status_through(self) -> None:
        """A path with a space runs unchanged, even when recording fails."""
        binary = self.root / "a dir" / "test binary"
        binary.parent.mkdir()
        binary.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$@"\necho note >&2\nexit 7\n',
            encoding="utf-8",
        )
        binary.chmod(0o755)
        script = Path(warmup.__file__)
        listed = subprocess.run(
            [sys.executable, script, "record", binary, "--list", "a b"],
            env={**os.environ, "CARGO": "false"},
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(listed.returncode, 7)
        self.assertEqual(listed.stdout, "--list\na b\n")
        self.assertIn("note", listed.stderr)
        self.assertIn("was not recorded", listed.stderr)


class WarmTests(Workspace):
    """``make test-warmup`` runs the listed tests through nextest."""

    def test_empty_list_runs_nothing(self) -> None:
        """No nextest run is started for an empty list."""
        self.config.write_text(config_text("none()"), encoding="utf-8")
        repository, runs = self.repository()
        self.assertEqual(warmup.warm([], {}, repository), 0)
        self.assertEqual(runs.calls, [])

    def test_runs_the_listed_tests_with_the_given_flags(self) -> None:
        """Flags pass through and a failure is reported."""
        self.config.write_text(config_text(LISTED), encoding="utf-8")
        repository, runs = self.repository(nextest=100)
        self.assertEqual(warmup.warm(["--all-features"], {}, repository), 100)
        self.assertEqual(
            runs.calls[0][0],
            ["cargo", "nextest", "run", "--all-features", "-E", LISTED],
        )


if __name__ == "__main__":
    unittest.main()
