#!/usr/bin/env python3
"""Warm the Cargo builds that some tests start, before the timed tests run.

A ``trybuild`` test, or one that runs Cargo itself, compiles outside the build
that nextest waits for. The test binaries that do so are listed once, as the
filter of the script rule in ``.config/nextest.toml``. Three subcommands read
or serve that list:

``record``
    Nextest list wrapper. Nextest does not tell a setup script which features,
    profile or target directory the run uses, so this records where each listed
    test binary is, then runs the listing as asked.
``setup``
    Nextest setup script. Runs each recorded binary once, with the run's own
    environment, so its nested build matches the one the timed tests start.
    The guard variable ``DIAPASON_NESTED_WARMUP`` makes it skip the run.
``warm``
    ``make test-warmup``. Fetches the locked dependencies, then runs the listed
    tests with ``cargo nextest run`` under the guard variable.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CONFIG = ROOT / ".config" / "nextest.toml"
RECORDS = ROOT / "target" / "nested-build-warmup"
GUARD = "DIAPASON_NESTED_WARMUP"
SETUP_SCRIPT = "warm-nested-builds"
LIST_WRAPPER = "record-nested-build-binary"
EMPTY_LIST = "none()"
_ENTRY = re.compile(r"binary_id\(([\w:/-]+)\)")

Runner = Callable[..., "subprocess.CompletedProcess[bytes]"]


@dataclass(frozen=True)
class Repository:
    """Where the list is read and how commands are run."""

    root: Path = ROOT
    run: Runner = subprocess.run

    def fetch(self, cargo: str) -> int:
        """Fetch the locked dependencies, the one step that may use the network."""
        command = [cargo, "fetch", "--locked"]
        return self.run(command, cwd=self.root, check=False).returncode


def _list_expression(config: Path) -> str:
    """Return the filter of the one rule that warms the nested builds."""
    document = tomllib.loads(config.read_text(encoding="utf-8"))
    rules = [
        rule
        for rule in document.get("profile", {}).get("default", {}).get("scripts", [])
        if rule.get("setup") == SETUP_SCRIPT
    ]
    if len(rules) != 1 or rules[0].get("list-wrapper") != LIST_WRAPPER:
        raise ValueError(
            f"{config}: expected one [[profile.default.scripts]] rule with "
            f'setup = "{SETUP_SCRIPT}" and list-wrapper = "{LIST_WRAPPER}"'
        )
    return str(rules[0].get("filter", "")).strip()


def listed_binaries(config: Path = CONFIG) -> list[str]:
    """Return the binary IDs of the nested-build list, rejecting other shapes."""
    expression = _list_expression(config)
    if expression == EMPTY_LIST:
        return []
    entries = [_ENTRY.fullmatch(part.strip()) for part in expression.split("|")]
    if not all(entries):
        raise ValueError(
            f"{config}: the nested-build filter must be {EMPTY_LIST} or "
            f"binary_id(...) terms joined with |, not {expression!r}"
        )
    return [entry.group(1) for entry in entries if entry]


def _run_key(pid: int) -> str:
    """Name one nextest process; its start time guards against a reused PID."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except OSError:
        return str(pid)
    # Fields follow the parenthesized command name; the start time is field 22.
    return f"{pid}-{stat.rpartition(')')[2].split()[19]}"


def record(
    command: Sequence[str],
    environ: Mapping[str, str],
    directory: Path,
    cwd: str,
) -> None:
    """Record the listed test binary that ``command`` is about to list.

    Only the package variables Cargo gives a test are kept: the setup script
    inherits everything else, and the rest of the environment may hold secrets.
    """
    binary = command[0]
    package = {
        name: value
        for name, value in environ.items()
        if name == "CARGO_MANIFEST_DIR" or name.startswith("CARGO_PKG_")
    }
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / f"{Path(binary).name}.json"
    partial = target.with_suffix(f".{os.getpid()}.tmp")
    partial.write_text(
        json.dumps({"binary": binary, "cwd": cwd, "env": package}), encoding="utf-8"
    )
    partial.replace(target)


def setup(
    environ: Mapping[str, str],
    directory: Path,
    repository: Repository,
) -> int:
    """Run each recorded binary once so that its nested build is in place."""
    records = [
        json.loads(path.read_text(encoding="utf-8"))
        for path in sorted(directory.glob("*.json"))
    ]
    shutil.rmtree(directory, ignore_errors=True)
    # Nextest passes this to the listed tests only: their builds run offline.
    if nextest_env := environ.get("NEXTEST_ENV"):
        with open(nextest_env, "a", encoding="utf-8") as handle:
            handle.write("CARGO_NET_OFFLINE=true\n")
    if environ.get(GUARD):
        print(f"{GUARD} is set: this run is the warm-up itself", flush=True)
        return 0
    if not records:
        print(
            "error: a listed test is selected, but the list wrapper recorded "
            "no binary; see .config/nextest.toml",
            file=sys.stderr,
        )
        return 1
    cargo = environ.get("CARGO", "cargo")
    if status := repository.fetch(cargo):
        return status
    for entry in records:
        print(f"Warming the nested builds of {entry['binary']}", flush=True)
        warmed = repository.run(
            [entry["binary"], "--nocapture", "--test-threads=1"],
            cwd=entry["cwd"],
            env={**environ, **entry["env"], "CARGO_NET_OFFLINE": "true"},
            check=False,
        )
        if warmed.returncode != 0:
            print(
                f"error: the warm-up of {entry['binary']} failed; its output is above",
                file=sys.stderr,
            )
            return 1
    return 0


def warm(
    nextest_args: Sequence[str],
    environ: Mapping[str, str],
    repository: Repository,
) -> int:
    """Fetch, then run the listed tests once with the given nextest flags."""
    cargo = environ.get("CARGO", "cargo")
    if status := repository.fetch(cargo):
        return status
    listed = listed_binaries(repository.root / ".config" / "nextest.toml")
    if not listed:
        print("No test starts a nested Rust build; nothing to warm.")
        return 0
    expression = " | ".join(f"binary_id({binary})" for binary in listed)
    return repository.run(
        [cargo, "nextest", "run", *nextest_args, "-E", expression],
        cwd=repository.root,
        env={**environ, GUARD: "1", "CARGO_NET_OFFLINE": "true"},
        check=False,
    ).returncode


def main(argv: Sequence[str]) -> int:
    """Dispatch a subcommand."""
    match list(argv):
        case ["record", *command] if command:
            directory = RECORDS / _run_key(os.getppid())
            record(command, os.environ, directory, os.getcwd())
            sys.stdout.flush()
            os.execv(command[0], command)
        case ["setup"]:
            records = RECORDS / _run_key(os.getppid())
            return setup(os.environ, records, Repository())
        case ["warm", "--", *nextest_args]:
            return warm(nextest_args, os.environ, Repository())
        case _:
            print(
                "usage: nested_build_warmup.py record BINARY ARGS... | setup | "
                "warm -- NEXTEST_ARGS...",
                file=sys.stderr,
            )
            return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
