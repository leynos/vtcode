#!/usr/bin/env python3
"""Behavioural test for the installed, patched cargo-unmaintained.

This runs the scanner that scripts/install_cargo_unmaintained.py installs, so
it needs that scanner and network access.
"""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest


VERUS_VERSION = "0.0.0-2026-09-06-0133"
MANIFEST = f"""\
[package]
name = "prerelease-only-fixture"
version = "0.1.0"
edition = "2024"
publish = false

[dependencies]
verus_prettyplease = "={VERUS_VERSION}"
"""


class PatchedScannerTests(unittest.TestCase):
    """Scan a package whose dependencies have only prerelease versions."""

    def test_scan_reports_prerelease_only_crates_and_continues(self) -> None:
        """Both Verus crates are reported, so the first did not stop the scan."""
        with TemporaryDirectory() as name:
            package = Path(name)
            (package / "src").mkdir()
            (package / "src" / "lib.rs").touch()
            (package / "Cargo.toml").write_text(MANIFEST, encoding="utf-8")

            result = subprocess.run(
                ["cargo", "unmaintained", "--json", "--no-warnings"],
                cwd=package,
                capture_output=True,
                text=True,
                check=False,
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
