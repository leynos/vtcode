"""Exercise source and graph guardrails against seeded regressions."""

from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from check_headless import ROOT, check_packages, check_source


class HeadlessChecks(unittest.TestCase):
    """Cover the two independent ways a renderer can return."""

    def test_rust_source(self) -> None:
        """Catch dormant imports and feature gates without matching prose or PTY tools."""
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "lib.rs"
            path.write_text(
                "// historical ratatui::Frame\n"
                "use portable_pty::PtySize;\n"
                "use diapason_core::{ui::theme::DEFAULT_THEME_ID};\n"
                '#[cfg(feature = "tui")]\n'
                "use ratatui as renderer;\n"
                "use ratatui_core::layout;\n",
                encoding="utf-8",
            )
            self.assertEqual(len(check_source(path)), 4)

    def test_workspace_defaults(self) -> None:
        """Catch separately selected WebMCP even if the CLI closure is clean."""
        bridge = {"id": "bridge", "name": "diapason-webmcp", "features": {}}
        metadata = {"workspace_default_members": ["cli"], "packages": [bridge]}
        self.assertEqual(check_packages(metadata), [])
        metadata["workspace_default_members"].append("bridge")
        self.assertTrue(check_packages(metadata))

    def test_resolved_dependencies(self) -> None:
        """Prove that an indirect renderer or unexpected bridge fails the real check."""
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "cargo"
            cargo.write_text(
                "#!/bin/sh\n"
                'if [ "$1" = metadata ]; then\n'
                '  echo \'{"workspace_default_members":["cli"],"packages":[]}\'\n'
                "  exit 0\n"
                "fi\n"
                "echo 'portable-pty v0.9.0'\n"
                'case "$*" in *--all-features*|*--features\\ webmcp*) echo "diapason-webmcp v0.1.0";; esac\n'
                'echo "$EXTRA_DEPENDENCY"\n',
                encoding="utf-8",
            )
            cargo.chmod(0o700)
            for extra in (
                "",
                "ratatui-core v0.1.0",
                "diapason-webmcp v0.1.0",
                "notify-rust v4.0.0",
            ):
                with self.subTest(extra=extra):
                    result = subprocess.run(
                        ["./scripts/check-webmcp-features.sh"],
                        cwd=ROOT,
                        env={
                            **os.environ,
                            "CARGO": str(cargo),
                            "EXTRA_DEPENDENCY": extra,
                        },
                        check=False,
                        text=True,
                        capture_output=True,
                    )
                    self.assertEqual(result.returncode, int(bool(extra)), result.stderr)
