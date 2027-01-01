"""Exercise GitHub Actions linting through parsed YAML and fake linters."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml
from workflow_validation_test_support import (
    CI_WORKFLOW_PATH,
    MAKEFILE_PATH,
    WORKFLOW_DIRECTORY,
    load_workflow,
    read_call_log,
    run_process,
    write_fake_linter,
)


class WorkflowPolicyTests(unittest.TestCase):
    """Keep the repository YAML policy and workflow documents aligned."""

    def test_every_workflow_starts_and_parses_as_a_mapping(self) -> None:
        """Check each workflow declares one document start and parses.

        Each file must stay within 120 columns and keep ``on`` as a string key.
        """
        workflow_paths = sorted(
            {*WORKFLOW_DIRECTORY.glob("*.yml"), *WORKFLOW_DIRECTORY.glob("*.yaml")}
        )
        self.assertTrue(workflow_paths)
        for path in workflow_paths:
            with self.subTest(path=path.name):
                source = path.read_text(encoding="utf-8")
                self.assertTrue(source.startswith("---\n"))
                self.assertEqual(source.count("\n---\n") + 1, 1)
                self.assertFalse(source.endswith("\n...\n"))
                self.assertTrue(
                    all(len(line) <= 120 for line in source.splitlines()),
                    "yamllint line-length policy requires every workflow line to fit 120 columns",
                )
                workflow = load_workflow(path)
                self.assertIn("on", workflow)
                self.assertNotIn(True, workflow)

    def test_makefile_changes_trigger_push_and_pull_request(self) -> None:
        """Run workflow validation when its Makefile integration changes."""
        workflow = load_workflow(CI_WORKFLOW_PATH)
        triggers = workflow.get("on")
        self.assertIsInstance(triggers, dict)
        assert isinstance(triggers, dict)
        for event in ("push", "pull_request"):
            with self.subTest(event=event):
                filter_mapping = triggers.get(event)
                self.assertIsInstance(filter_mapping, dict)
                assert isinstance(filter_mapping, dict)
                self.assertEqual(filter_mapping.get("branches"), ["main"])
                paths = filter_mapping.get("paths")
                self.assertIsInstance(paths, list)
                assert isinstance(paths, list)
                self.assertIn("Makefile", paths)

    def test_makefile_wires_policy_before_actionlint(self) -> None:
        """Check lint depends on the target that runs yamllint first."""
        makefile = MAKEFILE_PATH.read_text(encoding="utf-8")
        self.assertIn(
            "lint: lint-shell lint-policies spelling github-actions-lint lint-clippy lint-docs",
            makefile,
        )
        target = "github-actions-lint: yamllint\n"
        start = makefile.index(target) + len(target)
        recipe = makefile[start:].split("\n\n", 1)[0].splitlines()
        self.assertEqual(
            recipe,
            [
                "\t$(ACTIONLINT)",
            ],
        )


def tracked_yaml() -> list[str]:
    """List the files the ``yamllint`` target hands to the linter."""
    listing = run_process(["git", "ls-files", "-z", "*.yml", "*.yaml"])
    return listing.stdout.split("\0")[:-1]


class MakefileProcessTests(unittest.TestCase):
    """Verify the policy-first Make target without invoking third-party linters."""

    def setUp(self) -> None:
        """Create a temporary directory holding the fake lint executables."""
        self.temporary_directory = tempfile.TemporaryDirectory()
        self.directory = Path(self.temporary_directory.name)
        self.call_log = self.directory / "calls.log"
        self.yamllint = write_fake_linter(self.directory, "yamllint")
        self.actionlint = write_fake_linter(self.directory, "actionlint")

    def tearDown(self) -> None:
        """Remove the temporary directory and its fixtures."""
        self.temporary_directory.cleanup()

    def run_target(
        self, yamllint_status: int, actionlint_status: int
    ) -> subprocess.CompletedProcess[str]:
        """Run the target with the given fake linter exit statuses."""
        self.call_log.unlink(missing_ok=True)
        environment = {
            "FAKE_LINTER_CALL_LOG": str(self.call_log),
            "FAKE_YAMLLINT_ARGS": json.dumps(["--strict", "--", *tracked_yaml()]),
            "FAKE_ACTIONLINT_ARGS": "[]",
            "FAKE_YAMLLINT_STATUS": str(yamllint_status),
            "FAKE_ACTIONLINT_STATUS": str(actionlint_status),
            "PATH": f"{self.directory}{os.pathsep}{os.environ['PATH']}",
        }
        return run_process(
            [
                "make",
                "--no-print-directory",
                "github-actions-lint",
                f"YAMLLINT={self.yamllint}",
                f"ACTIONLINT={self.actionlint}",
            ],
            environment=environment,
        )

    def test_success_runs_linters_in_policy_first_order(self) -> None:
        """Check a clean run exits zero, logging yamllint first."""
        result = self.run_target(0, 0)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(read_call_log(self.call_log), ["yamllint", "actionlint"])

    def test_every_yamllint_exit_status_stops_actionlint(self) -> None:
        """Check a non-zero yamllint status aborts before actionlint runs.

        The zero-status case still reaches actionlint, so both branches are
        covered.
        """
        for status in range(256):
            with self.subTest(status=status):
                result = self.run_target(status, 0)
                expected = 0 if status == 0 else 2
                self.assertEqual(result.returncode, expected, result.stderr)
                expected_calls = ["yamllint"]
                if status == 0:
                    expected_calls.append("actionlint")
                self.assertEqual(read_call_log(self.call_log), expected_calls)

    def test_every_actionlint_exit_status_propagates_after_yamllint(self) -> None:
        """Check every actionlint status propagates once yamllint succeeds.

        A non-zero status fails the target after both linters have run.
        """
        for status in range(256):
            with self.subTest(status=status):
                result = self.run_target(0, status)
                expected = 0 if status == 0 else 2
                self.assertEqual(result.returncode, expected, result.stderr)
                self.assertEqual(read_call_log(self.call_log), ["yamllint", "actionlint"])


if __name__ == "__main__":
    unittest.main()
