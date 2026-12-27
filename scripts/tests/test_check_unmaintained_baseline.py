#!/usr/bin/env python3
"""Behavioural tests for the cargo-unmaintained baseline ratchet."""

from __future__ import annotations

import json
from pathlib import Path
import shutil
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


CHECKER_SOURCE = Path(__file__).resolve().parents[1] / "check_unmaintained_baseline.py"


def finding(
    name: str = "known-package",
    version: str = "1.2.3",
    repo_status: object = "Unassociated",
    outdated_deps: list[dict[str, str]] | None = None,
) -> dict[str, object]:
    """Build a scanner finding record with overridable fields."""
    return {
        "name": name,
        "version": version,
        "repo_status": repo_status,
        "outdated_deps": outdated_deps if outdated_deps is not None else [],
    }


def baseline_entry(
    package: dict[str, object],
    classification: str = "repository-layout",
    rationale: str = "The scanner reports this package because its repository layout is not recognized.",
) -> dict[str, object]:
    """Build a baseline entry for a scanner finding."""
    return {
        **package,
        "classification": classification,
        "rationale": rationale,
        "issue": 108,
    }


def baseline_document(*entries: dict[str, object]) -> dict[str, object]:
    """Build a baseline document that holds the given entries.

    Parameters
    ----------
    *entries
        Baseline entries, in document order.

    Returns
    -------
    dict[str, object]
        A document that matches the checker's baseline schema.
    """
    return {
        "schema_version": 1,
        "repository": "leynos/diapason",
        "entries": list(entries),
    }


class CheckerHarness:
    """Copy the checker into a temporary repository and run its real wrapper."""

    def __init__(
        self, scanner_output: str, scanner_status: int, baseline: object
    ) -> None:
        """Write the scanner output and baseline into a temporary repository."""
        self.scanner_output = scanner_output
        self.scanner_status = scanner_status
        self.baseline = baseline
        self.directory = TemporaryDirectory()
        self.root = Path(self.directory.name)
        scripts = self.root / "scripts"
        scripts.mkdir()
        self.checker = scripts / "check_unmaintained_baseline.py"
        shutil.copy2(CHECKER_SOURCE, self.checker)
        self.checker.chmod(self.checker.stat().st_mode | stat.S_IXUSR)

        baseline_path = scripts / "cargo_unmaintained_baseline.json"
        if isinstance(baseline, str):
            baseline_path.write_text(baseline, encoding="utf-8")
        else:
            baseline_path.write_text(json.dumps(baseline), encoding="utf-8")

    def scanner(self, name: str = "fake-scanner") -> Path:
        """Write an executable fake scanner that emits the configured output."""
        scanner = self.root / name
        payload = repr(self.scanner_output)
        script = (
            "#!/usr/bin/env python3\n"
            "import sys\n"
            f"sys.stdout.write({payload})\n"
            f"raise SystemExit({self.scanner_status})\n"
        )
        scanner.write_text(script, encoding="utf-8")
        scanner.chmod(scanner.stat().st_mode | stat.S_IXUSR)
        return scanner

    def aborting_scanner(self, aborted_scans: int) -> Path:
        """Write a fake scanner that aborts before it emits the configured output.

        Parameters
        ----------
        aborted_scans
            Number of initial runs that exit with status 2 and no output.

        Returns
        -------
        Path
            The executable scanner script.
        """
        scanner = self.scanner("aborting-scanner")
        script = (
            "#!/usr/bin/env python3\n"
            "from pathlib import Path\n"
            "import sys\n"
            f"calls = Path({str(self.calls_path)!r})\n"
            "count = int(calls.read_text()) + 1 if calls.exists() else 1\n"
            "calls.write_text(str(count))\n"
            f"if count <= {aborted_scans}:\n"
            "    sys.stderr.write('Error: [18] Transferred a partial file')\n"
            "    raise SystemExit(2)\n"
            f"sys.stdout.write({self.scanner_output!r})\n"
            f"raise SystemExit({self.scanner_status})\n"
        )
        scanner.write_text(script, encoding="utf-8")
        return scanner

    @property
    def calls_path(self) -> Path:
        """Return the file in which the aborting scanner counts its runs.

        Returns
        -------
        Path
            The counter file, which exists only after the first run.
        """
        return self.root / "scanner-calls"

    def run_aborting(self, aborted_scans: int) -> subprocess.CompletedProcess[str]:
        """Run the checker against a scanner that aborts the given number of times.

        Parameters
        ----------
        aborted_scans
            Number of initial runs that exit with status 2 and no output.

        Returns
        -------
        subprocess.CompletedProcess[str]
            The finished checker process with its captured output.
        """
        return self._check(self.aborting_scanner(aborted_scans))

    def run(
        self, scanner_name: str = "fake-scanner"
    ) -> subprocess.CompletedProcess[str]:
        """Run the checker against a fake scanner and return the result."""
        return self._check(self.scanner(scanner_name))

    def _check(self, scanner: Path) -> subprocess.CompletedProcess[str]:
        """Run the checker with the given scanner executable."""
        return subprocess.run(
            [sys.executable, str(self.checker), "--scanner", str(scanner)],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
        )

    def close(self) -> None:
        """Remove the temporary repository."""
        self.directory.cleanup()

    def __enter__(self) -> "CheckerHarness":
        """Return the harness for use as a context manager."""
        return self

    def __exit__(self, *_args: object) -> None:
        """Remove the temporary repository on exit."""
        self.close()


class CheckUnmaintainedBaselineTests(unittest.TestCase):
    """Exercise the cargo-unmaintained baseline ratchet end to end."""

    def run_checker(
        self,
        scanner_output: object,
        scanner_status: int,
        baseline_entries: list[dict[str, object]] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        """Run the checker with the given scanner output and baseline entries."""
        output = (
            scanner_output
            if isinstance(scanner_output, str)
            else json.dumps(scanner_output)
        )
        baseline = baseline_document(*(baseline_entries or []))
        with CheckerHarness(output, scanner_status, baseline) as harness:
            return harness.run()

    def test_known_finding_is_accepted_and_printed_with_issue_and_classification(
        self,
    ) -> None:
        """Check that a known finding passes and prints its issue and class."""
        package = finding(
            repo_status={"Age": 999},
            outdated_deps=[
                {
                    "name": "dep",
                    "req": "^1.0",
                    "version_used": "1.0.0",
                    "version_latest": "2.0.0",
                }
            ],
        )
        baseline = baseline_entry({**package, "repo_status": {"Age": 377}})
        result = self.run_checker([package], 1, [baseline])

        self.assertEqual(result.returncode, 0)
        self.assertIn("accepted known-package@1.2.3", result.stdout)
        self.assertIn("issue #108", result.stdout)
        self.assertIn("classification: repository-layout", result.stdout)

    def test_age_value_is_not_part_of_finding_identity(self) -> None:
        """Check that a changed age value does not change finding identity."""
        scanner_package = finding(repo_status={"Age": 4})
        baseline_package = finding(repo_status={"Age": 4_000_000})
        result = self.run_checker(
            [scanner_package], 1, [baseline_entry(baseline_package)]
        )

        self.assertEqual(result.returncode, 0)

    def test_new_age_finding_fails_the_ratchet(self) -> None:
        """Check that a newly stale package fails beside an accepted one."""
        known = finding(repo_status={"Age": 400})
        stale = finding(name="newly-stale", repo_status={"Age": 366})

        result = self.run_checker([known, stale], 1, [baseline_entry(known)])

        self.assertEqual(result.returncode, 1)
        self.assertIn("newly-stale@1.2.3", result.stderr)
        self.assertNotIn("known-package", result.stderr)

    def test_new_or_changed_finding_fails_the_ratchet(self) -> None:
        """Check that new or changed findings fail the ratchet with status 1."""
        known = finding()
        cases = {
            "new package": finding(name="new-package"),
            "changed version": finding(version="9.9.9"),
            "changed repository status": finding(repo_status="Archived"),
            "changed dependency requirement": finding(
                outdated_deps=[
                    {
                        "name": "dep",
                        "req": ">=2.0",
                        "version_used": "1.0.0",
                        "version_latest": "2.0.0",
                    }
                ]
            ),
        }
        for label, changed in cases.items():
            with self.subTest(label=label):
                result = self.run_checker([changed], 1, [baseline_entry(known)])
                self.assertEqual(result.returncode, 1)
                self.assertIn("unreviewed or changed finding", result.stderr)

    def test_missing_current_finding_reports_manual_removal_and_passes(self) -> None:
        """Check that a vanished baseline finding passes and is flagged for removal."""
        result = self.run_checker([], 0, [baseline_entry(finding())])

        self.assertEqual(result.returncode, 0)
        self.assertIn("eligible for manual removal", result.stdout)
        self.assertIn("known-package@1.2.3", result.stdout)

    def test_clean_scan_passes(self) -> None:
        """Check that a clean scan with no findings passes silently."""
        result = self.run_checker([], 0)

        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")

    def test_malformed_scanner_json_fails_closed(self) -> None:
        """Check that invalid scanner JSON makes the checker fail closed."""
        result = self.run_checker("{", 0)

        self.assertEqual(result.returncode, 2)
        self.assertIn("invalid JSON", result.stderr)

    def test_scanner_schema_is_exact_and_status_age_is_bounded(self) -> None:
        """Check that scanner output must match the exact schema and age bounds."""
        known = finding()
        malformed = [
            {"name": "wrong-top-level"},
            [{**known, "unexpected": True}],
            [finding(repo_status={"Age": -1})],
            [finding(repo_status={"Age": True})],
            [finding(outdated_deps=[{"name": "dep"}])],
        ]
        for payload in malformed:
            with self.subTest(payload=payload):
                result = self.run_checker(payload, 1, [baseline_entry(known)])
                self.assertEqual(result.returncode, 2)

    def test_duplicate_scanner_identity_fails_even_when_age_differs(self) -> None:
        """Check that duplicate scanner identities fail even with differing ages."""
        payload = [finding(repo_status={"Age": 1}), finding(repo_status={"Age": 2})]
        result = self.run_checker(payload, 1, [baseline_entry(finding())])

        self.assertEqual(result.returncode, 2)
        self.assertIn("duplicate scanner finding identity", result.stderr)

    def test_malformed_or_duplicate_baseline_fails_closed(self) -> None:
        """Check that malformed or duplicate baseline documents fail closed."""
        known = finding()
        baselines = [
            {
                "schema_version": 1,
                "repository": "leynos/diapason",
                "entries": [baseline_entry(known) | {"unknown": True}],
            },
            {
                "schema_version": 1,
                "repository": "leynos/diapason",
                "entries": [baseline_entry(known), baseline_entry(known)],
            },
            {
                "schema_version": 1,
                "repository": "other/project",
                "entries": [],
            },
            "not json",
        ]
        for baseline in baselines:
            with self.subTest(baseline=baseline):
                output = json.dumps([known])
                with CheckerHarness(output, 1, baseline) as harness:
                    result = harness.run()
                self.assertEqual(result.returncode, 2)

    def test_non_integer_control_fields_fail_closed_with_field_diagnostics(
        self,
    ) -> None:
        """Check that non-integer control fields fail with a field diagnostic."""
        known = finding()
        valid_baseline = {
            "schema_version": 1,
            "repository": "leynos/diapason",
            "entries": [baseline_entry(known)],
        }
        cases = [
            (
                "age boolean",
                [finding(repo_status={"Age": True})],
                valid_baseline,
                "scanner.findings[0].repo_status.Age must be a non-negative integer",
            ),
            (
                "age float",
                [finding(repo_status={"Age": 1.5})],
                valid_baseline,
                "scanner.findings[0].repo_status.Age must be a non-negative integer",
            ),
            (
                "schema version boolean",
                [known],
                {**valid_baseline, "schema_version": True},
                "baseline.schema_version must be 1",
            ),
            (
                "schema version float",
                [known],
                {**valid_baseline, "schema_version": 1.0},
                "baseline.schema_version must be 1",
            ),
            (
                "issue boolean",
                [known],
                {
                    **valid_baseline,
                    "entries": [baseline_entry(known) | {"issue": True}],
                },
                "baseline.entries[0].issue must be 108",
            ),
            (
                "issue float",
                [known],
                {
                    **valid_baseline,
                    "entries": [baseline_entry(known) | {"issue": 108.0}],
                },
                "baseline.entries[0].issue must be 108",
            ),
        ]
        for label, scanner_output, baseline, diagnostic in cases:
            with self.subTest(label=label):
                with CheckerHarness(json.dumps(scanner_output), 1, baseline) as harness:
                    result = harness.run()

                self.assertEqual(result.returncode, 2)
                self.assertIn(diagnostic, result.stderr)

    def test_scanner_operational_failure_fails_even_with_plausible_json(self) -> None:
        """Check that failing scanner statuses fail even with plausible JSON."""
        for scanner_status in (2, 7):
            with self.subTest(scanner_status=scanner_status):
                result = self.run_checker(
                    [finding()], scanner_status, [baseline_entry(finding())]
                )

                self.assertEqual(result.returncode, 2)
                self.assertIn(f"unexpected status {scanner_status}", result.stderr)

    def test_aborted_scans_are_retried_until_one_reports(self) -> None:
        """Check that a scan is repeated after an abort, but not after a result."""
        for aborted_scans in (0, 1, 2):
            with (
                self.subTest(aborted_scans=aborted_scans),
                CheckerHarness(
                    json.dumps([finding()]),
                    1,
                    baseline_document(baseline_entry(finding())),
                ) as harness,
            ):
                result = harness.run_aborting(aborted_scans)

                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(harness.calls_path.read_text(), str(aborted_scans + 1))
                self.assertEqual(
                    result.stderr.count("aborted with status 2"), aborted_scans
                )

    def test_persistently_aborted_scans_fail_closed(self) -> None:
        """Check that the retry limit is honoured and the scanner error is kept."""
        with CheckerHarness(
            json.dumps([finding()]), 1, baseline_document(baseline_entry(finding()))
        ) as harness:
            result = harness.run_aborting(3)

            self.assertEqual(result.returncode, 2)
            self.assertEqual(harness.calls_path.read_text(), "3")
            self.assertIn("error: invalid JSON from scanner", result.stderr)
            self.assertIn("Transferred a partial file", result.stderr)

    def test_unreviewed_finding_after_an_aborted_scan_still_fails(self) -> None:
        """Check that a retry does not hide a finding missing from the baseline."""
        with CheckerHarness(
            json.dumps([finding(name="new-package")]),
            1,
            baseline_document(baseline_entry(finding())),
        ) as harness:
            result = harness.run_aborting(1)

            self.assertEqual(result.returncode, 1)
            self.assertIn("unreviewed or changed finding new-package", result.stderr)

    def test_contradictory_scanner_status_and_output_fail_closed(self) -> None:
        """Check that a scanner status contradicting the finding count fails closed."""
        cases = [(1, []), (0, [finding()])]
        for scanner_status, output in cases:
            with self.subTest(scanner_status=scanner_status, output=output):
                result = self.run_checker(
                    output, scanner_status, [baseline_entry(finding())]
                )
                self.assertEqual(result.returncode, 2)
                self.assertIn("contradicts finding count", result.stderr)

    def test_scanner_launch_failure_fails_closed(self) -> None:
        """Check that a scanner that cannot be launched fails closed."""
        baseline = {
            "schema_version": 1,
            "repository": "leynos/diapason",
            "entries": [],
        }
        with CheckerHarness("[]", 0, baseline) as harness:
            result = subprocess.run(
                [
                    sys.executable,
                    str(harness.checker),
                    "--scanner",
                    str(harness.root / "missing-scanner"),
                ],
                cwd=harness.root,
                capture_output=True,
                text=True,
                check=False,
            )

        self.assertEqual(result.returncode, 2)
        self.assertIn("could not launch scanner", result.stderr)

    def test_literal_scanner_path_and_arguments_are_not_shell_interpreted(self) -> None:
        """Check that scanner path and arguments are passed literally, not shelled."""
        marker_name = self._marker_path()
        scanner_name = f"scanner; touch {marker_name}"
        package = finding()
        baseline = baseline_entry(package)
        output = json.dumps([package])
        baseline_document = {
            "schema_version": 1,
            "repository": "leynos/diapason",
            "entries": [baseline],
        }
        with CheckerHarness(output, 1, baseline_document) as harness:
            arguments_path = harness.root / "arguments.json"
            scanner = harness.root / scanner_name
            scanner.write_text(
                "#!/usr/bin/env python3\n"
                "import json\n"
                "import pathlib\n"
                "import sys\n"
                f"pathlib.Path({str(arguments_path)!r}).write_text(json.dumps(sys.argv[1:]))\n"
                f"sys.stdout.write({output!r})\n"
                "raise SystemExit(1)\n",
                encoding="utf-8",
            )
            scanner.chmod(scanner.stat().st_mode | stat.S_IXUSR)
            result = subprocess.run(
                [sys.executable, str(harness.checker), "--scanner", str(scanner)],
                cwd=harness.root,
                capture_output=True,
                text=True,
                check=False,
            )
            arguments = json.loads(arguments_path.read_text(encoding="utf-8"))
            marker = harness.root / marker_name

        self.assertEqual(result.returncode, 0)
        self.assertEqual(arguments, ["unmaintained", "--json", "--no-warnings"])
        self.assertFalse(marker.exists())

    @staticmethod
    def _marker_path() -> str:
        """Return the file name a shell injection would create."""
        return "created-by-shell-interpretation"


if __name__ == "__main__":
    unittest.main()
