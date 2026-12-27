#!/usr/bin/env python3
"""Behavioural test for the installed, patched cargo-unmaintained.

Install the scanner with scripts/install_cargo_unmaintained.py, then fetch the
fixture's crates with `cargo fetch --locked` before running this. Cargo runs
offline here. The scanner itself still looks up versions and repositories.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest


FIXTURE = Path(__file__).resolve().parent / "fixtures" / "prerelease-only"
VERUS_VERSION = "0.0.0-2026-09-06-0133"


class PatchedScannerTests(unittest.TestCase):
    """Scan a package whose dependencies have only prerelease versions."""

    def test_scan_reports_prerelease_only_crates_and_continues(self) -> None:
        """Both Verus crates are reported, so the first did not stop the scan."""
        with TemporaryDirectory() as name:
            package = Path(name) / "package"
            shutil.copytree(FIXTURE, package)

            result = subprocess.run(
                ["cargo", "unmaintained", "--json", "--no-warnings"],
                cwd=package,
                capture_output=True,
                text=True,
                check=False,
                env={**os.environ, "CARGO_NET_OFFLINE": "true"},
            )

        self.assertEqual(result.returncode, 1, result.stderr)
        findings = {
            (finding["name"], finding["version"], finding["repo_status"])
            for finding in json.loads(result.stdout)
            if finding["name"].startswith("verus_")
        }
        self.assertEqual(
            findings,
            {
                ("verus_prettyplease", VERUS_VERSION, "Unassociated"),
                ("verus_syn", VERUS_VERSION, "Unassociated"),
            },
        )


if __name__ == "__main__":
    unittest.main()
