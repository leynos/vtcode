#!/usr/bin/env python3
"""Tests for the pinned and patched cargo-unmaintained installer."""

from __future__ import annotations

import hashlib
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import install_cargo_unmaintained as installer


class InstallerTests(unittest.TestCase):
    """Check the installer's trust boundary and its pinned inputs."""

    def test_reviewed_archive_is_accepted(self) -> None:
        """An archive with the expected digest passes."""
        with TemporaryDirectory() as directory:
            archive = Path(directory) / "crate"
            archive.write_bytes(b"reviewed")
            installer.verify_checksum(archive, hashlib.sha256(b"reviewed").hexdigest())

    def test_changed_archive_is_rejected(self) -> None:
        """An archive that differs from the reviewed release is refused."""
        with TemporaryDirectory() as directory:
            archive = Path(directory) / "crate"
            archive.write_bytes(b"changed")
            with self.assertRaisesRegex(installer.InstallError, "checksum mismatch"):
                installer.verify_checksum(archive)

    def test_patch_exists_for_the_pinned_version(self) -> None:
        """The pinned version has a patch that touches only the scanner source."""
        patch = installer.PATCH_PATH.read_text(encoding="utf-8")
        targets = [line for line in patch.splitlines() if line.startswith("+++ ")]
        self.assertEqual(targets, ["+++ b/src/lib.rs"])

    def test_workspace_compiler_flags_do_not_reach_the_scanner(self) -> None:
        """Only RUSTFLAGS is removed from the build environment."""
        environment = {"RUSTFLAGS": "-D warnings", "PATH": "/bin"}

        self.assertEqual(installer.build_environment(environment), {"PATH": "/bin"})

    def test_patch_must_apply_exactly(self) -> None:
        """A source tree that the patch does not match stops the install."""
        with TemporaryDirectory() as name:
            directory = Path(name)
            source = directory / f"cargo-unmaintained-{installer.VERSION}"
            (source / "src").mkdir(parents=True)
            (source / "src" / "lib.rs").write_text("fn other() {}\n", encoding="utf-8")
            archive = directory / "crate"
            subprocess.run(
                ["tar", "-czf", str(archive), "-C", str(directory), source.name],
                check=True,
            )
            with self.assertRaises(subprocess.CalledProcessError):
                installer.prepare_source(archive, directory / "unpacked")


if __name__ == "__main__":
    unittest.main()
