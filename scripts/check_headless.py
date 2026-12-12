"""Check renderer imports and the product package selection separately from Cargo.lock."""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

if __package__:
    from .renderer_boundary import imports_renderer
else:
    from renderer_boundary import imports_renderer

ROOT = Path(__file__).resolve().parents[1]
RENDERER = re.compile(
    r"\b(?:EnterAlternateScreen|LeaveAlternateScreen|enable_raw_mode)\b"
    r'|\bfeature\s*=\s*"tui"|\bmod\s+tui\b'
    r"|\b(?:crate|diapason_core)\s*::\s*ui\s*::"
    r"|\bui\s*::\s*(?:theme|tui|slash|diff_renderer|user_confirmation)\b"
)


def check_source(path: Path) -> list[str]:
    """Reject renderer imports, invocation and gated implementations in Rust sources."""
    return [
        f"{path}:{number} references a retired terminal interface"
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
        if not line.lstrip().startswith("//")
        and (imports_renderer(line) or RENDERER.search(line))
    ]


def check_packages(metadata: dict) -> list[str]:
    """Reject dormant UI switches and accidental standalone WebMCP default builds."""
    errors = []
    defaults = set(metadata["workspace_default_members"])
    for package in metadata["packages"]:
        name = package["name"]
        if name == "diapason-ui" or "tui" in package["features"]:
            errors.append(f"{name} includes a retired renderer or tui feature")
        if name == "diapason-webmcp" and package["id"] in defaults:
            errors.append("WebMCP must require an explicit package or feature")
    return errors


def main() -> None:
    """Apply the workspace checks to tracked and newly added Rust code."""
    metadata = subprocess.check_output(
        [
            os.environ.get("CARGO", "cargo"),
            "metadata",
            "--locked",
            "--format-version=1",
            "--no-deps",
        ],
        cwd=ROOT,
    )
    errors = check_packages(json.loads(metadata))
    paths = subprocess.check_output(
        [
            "git",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.rs",
        ],
        cwd=ROOT,
    )
    for entry in paths.split(b"\0"):
        if entry and (path := ROOT / os.fsdecode(entry)).is_file():
            errors.extend(check_source(path))
    if errors:
        raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    main()
