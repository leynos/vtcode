"""Keep the product and application renderer exclusions in one catalogue."""

from __future__ import annotations

import re
import sys

# Cargo package names use hyphens where Rust imports use underscores.
_NAMES = ("diapason-ui", "ratatui", "crossterm", "ansi-to-tui", "arboard", "termion")
_CRATES = "|".join(name.replace("-", "_") for name in _NAMES)
_IMPORT = re.compile(rf"\b(?:{_CRATES}|ratatui_\w+)\b")


def is_renderer(name: str) -> bool:
    """Match a resolved Cargo package, including the Ratatui family."""
    return name in _NAMES or name.startswith("ratatui-")


def imports_renderer(line: str) -> bool:
    """Identify renderer crate names in a non-comment Rust source line."""
    return _IMPORT.search(line) is not None


if __name__ == "__main__":
    for row in sys.stdin:
        if is_renderer(row.partition(" ")[0]):
            raise SystemExit(f"Retired presentation dependency: {row.strip()}")
