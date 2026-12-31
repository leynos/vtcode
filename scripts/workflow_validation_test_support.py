"""Small parsed-YAML and controlled-process helpers for workflow validation."""

from __future__ import annotations

import os
import re
import subprocess
import sys
from collections.abc import Mapping
from pathlib import Path

import yaml

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
WORKFLOW_DIRECTORY = REPOSITORY_ROOT / ".github" / "workflows"
CI_WORKFLOW_PATH = WORKFLOW_DIRECTORY / "ci.yml"
MAKEFILE_PATH = REPOSITORY_ROOT / "Makefile"


class WorkflowLoader(yaml.SafeLoader):
    """Resolve booleans using YAML 1.2 semantics for GitHub's ``on`` key."""


WorkflowLoader.yaml_implicit_resolvers = {
    initial: [
        (tag, expression)
        for tag, expression in resolvers
        if tag != "tag:yaml.org,2002:bool"
    ]
    for initial, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
}
WorkflowLoader.add_implicit_resolver(
    "tag:yaml.org,2002:bool",
    re.compile(r"^(?:true|True|TRUE|false|False|FALSE)$"),
    list("tTfF"),
)


def load_workflow(path: Path) -> dict[str, object]:
    """Parse one workflow and require a string-keyed mapping root."""
    loader = WorkflowLoader(path.read_text(encoding="utf-8"))
    try:
        document = loader.get_single_data()
    finally:
        loader.dispose()
    match document:
        case dict() as mapping:
            if not all(isinstance(key, str) for key in mapping):
                raise AssertionError(f"{path} must use string keys")
            return mapping
        case _:
            raise AssertionError(f"{path} must parse to a mapping")


def run_process(
    arguments: list[str],
    *,
    cwd: Path = REPOSITORY_ROOT,
    environment: Mapping[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run a controlled subprocess and capture its diagnostics."""
    return subprocess.run(
        arguments,
        check=False,
        capture_output=True,
        cwd=cwd,
        env=os.environ | dict(environment or {}),
        text=True,
    )


def _write_executable(path: Path, lines: list[str]) -> None:
    """Write an executable script with a first-byte shebang."""
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    path.chmod(0o755)


def write_fake_linter(directory: Path, name: str) -> Path:
    """Write a linter fixture that logs its name and returns a selected status."""
    executable = directory / name
    argument_key = f"FAKE_{name.upper()}_ARGS"
    status_key = f"FAKE_{name.upper()}_STATUS"
    _write_executable(
        executable,
        [
            f"#!{sys.executable}",
            "import json",
            "import os",
            "from pathlib import Path",
            "import sys",
            "",
            f"expected = json.loads(os.environ[{argument_key!r}])",
            "if sys.argv[1:] != expected:",
            "    print(",
            f"        {('unexpected ' + name + ' arguments: ')!r} + repr(sys.argv[1:]),",
            "        file=sys.stderr,",
            "    )",
            "    raise SystemExit(64)",
            'with Path(os.environ["FAKE_LINTER_CALL_LOG"]).open("a", encoding="utf-8") as log:',
            f"    print({name!r}, file=log)",
            f"raise SystemExit(int(os.environ[{status_key!r}]))",
        ],
    )
    return executable


def read_call_log(path: Path) -> list[str]:
    """Read fixture invocation names in order."""
    if not path.exists():
        return []
    return path.read_text(encoding="utf-8").splitlines()
