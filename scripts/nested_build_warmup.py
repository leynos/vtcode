#!/usr/bin/env python3
"""Warm the Cargo builds that some tests start, before the timed tests run.

A ``trybuild`` test, or one that runs Cargo itself, compiles outside the build
that nextest waits for. The test binaries that do so are listed once, as the
filter of the script rule in ``.config/nextest.toml``. Three subcommands read
or serve that list:

``record``
    Nextest list wrapper. Nextest does not tell a setup script which features,
    profile or target directory the run uses, so this notes where each listed
    test binary is, then becomes that binary's listing.
``setup``
    Nextest setup script. Runs each binary noted by the same nextest process
    once, with the run's own environment, so its nested build matches the one
    the timed tests start.
``warm``
    ``make test-warmup``. Runs only the listed tests, through nextest, so the
    setup script warms their builds first.

The records live under the target directory, one directory for each nextest
process, so runs that share a target directory do not read each other's.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SETUP_SCRIPT = "warm-nested-builds"
LIST_WRAPPER = "record-nested-build-binary"
EMPTY_LIST = "none()"
_ENTRY = re.compile(r"binary_id\(([\w:/-]+)\)")
# What nextest and Cargo add to a test's environment. Nothing else is written
# to disk: the rest is inherited by the setup script and may hold secrets.
_TEST_VARIABLES = re.compile(
    r"CARGO_MANIFEST_(DIR|PATH)|CARGO_PKG_\w+|(CARGO|NEXTEST)_BIN_EXE_.+"
    r"|OUT_DIR|NEXTEST_EXECUTION_MODE|LD_LIBRARY_PATH|DYLD_(FALLBACK_)?LIBRARY_PATH"
)

Runner = Callable[..., "subprocess.CompletedProcess[str]"]


@dataclass(frozen=True)
class Repository:
    """Where the list is read and how commands are run."""

    root: Path = ROOT
    run: Runner = subprocess.run

    def cargo(
        self, environ: Mapping[str, str], *arguments: str, **options
    ) -> subprocess.CompletedProcess[str]:
        """Run the run's own Cargo in the repository root."""
        command = [environ.get("CARGO", "cargo"), *arguments]
        return self.run(command, cwd=self.root, check=False, **options)

    def records(self, environ: Mapping[str, str], pid: int) -> Path:
        """Return where the nextest process ``pid`` keeps its records."""
        metadata = self.cargo(
            environ,
            *("metadata", "--no-deps", "--offline", "--format-version=1"),
            capture_output=True,
            text=True,
        )
        if metadata.returncode != 0:
            raise OSError(f"cargo metadata failed: {metadata.stderr}")
        target = Path(json.loads(metadata.stdout)["target_directory"])
        return target / "nested-build-warmup" / _process_key(pid)


def _process_key(pid: int) -> str:
    """Name one process; its start time tells a reused PID from the first."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except OSError:
        command = ["ps", "-o", "lstart=", "-p", str(pid)]
        started = subprocess.run(command, capture_output=True, text=True, check=False)
        return f"{pid}-{re.sub(r'\W+', '', started.stdout)}"
    # Fields follow the parenthesized command name; the start time is field 22.
    return f"{pid}-{stat.rpartition(')')[2].split()[19]}"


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


def listed_binaries(config: Path = ROOT / ".config" / "nextest.toml") -> list[str]:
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


def _identity(binary: str) -> list[int]:
    """Return what changes when a binary is built again."""
    status = os.stat(binary)
    return [status.st_size, status.st_mtime_ns]


def record(binary: str, environ: Mapping[str, str], records: Path, cwd: str) -> None:
    """Note the listed test ``binary`` and the variables a test of it is given."""
    entry = {
        "binary": binary,
        "identity": _identity(binary),
        "cwd": cwd,
        "env": {
            name: value
            for name, value in environ.items()
            if _TEST_VARIABLES.fullmatch(name)
        },
    }
    records.mkdir(parents=True, exist_ok=True)
    # Binaries of different packages may share a file name, never a path.
    digest = hashlib.sha256(binary.encode()).hexdigest()[:12]
    name = f"{Path(binary).name}-{digest}"
    partial = records / f"{name}.{os.getpid()}.tmp"
    partial.write_text(json.dumps(entry), encoding="utf-8")
    partial.replace(records / f"{name}.json")


def _take_records(records: Path) -> list[dict]:
    """Read and remove this run's records, refusing any that are unusable."""
    entries = [
        json.loads(path.read_text(encoding="utf-8"))
        for path in sorted(records.glob("*.json"))
    ]
    shutil.rmtree(records, ignore_errors=True)
    if not entries:
        raise ValueError(f"the list wrapper recorded no test binary in {records}")
    for entry in entries:
        if _identity(entry["binary"]) != entry["identity"]:
            raise ValueError(f"{entry['binary']} changed after it was listed")
    return entries


def _warm_binary(
    entry: Mapping, environ: Mapping[str, str], repository: Repository
) -> int:
    """Run one recorded binary as nextest would, keeping its coverage apart."""
    environment = {**environ, **entry["env"], "CARGO_NET_OFFLINE": "true"}
    with tempfile.TemporaryDirectory() as discarded:
        # A coverage run must count the timed tests only.
        if "LLVM_PROFILE_FILE" in environment:
            environment["LLVM_PROFILE_FILE"] = f"{discarded}/warmup-%p-%m.profraw"
        # Ignored tests stay excluded, as they are from a nextest run.
        return repository.run(
            [entry["binary"], "--nocapture", "--test-threads=1"],
            cwd=entry["cwd"],
            env=environment,
            check=False,
        ).returncode


def setup(environ: Mapping[str, str], pid: int, repository: Repository) -> int:
    """Run each recorded binary once so that its nested build is in place."""
    # Nextest passes this to the listed tests only: their builds run offline.
    if nextest_env := environ.get("NEXTEST_ENV"):
        with open(nextest_env, "a", encoding="utf-8") as handle:
            handle.write("CARGO_NET_OFFLINE=true\n")
    if status := repository.cargo(environ, "fetch", "--locked").returncode:
        return status
    try:
        entries = _take_records(repository.records(environ, pid))
    except (OSError, ValueError) as error:
        print(
            f"error: cannot warm the nested builds: {error}.\n"
            "Run the same `cargo nextest run` command again. If this repeats, "
            "check the list-wrapper rule in .config/nextest.toml.",
            file=sys.stderr,
        )
        return 1
    for entry in entries:
        print(f"Warming the nested builds of {entry['binary']}", flush=True)
        if _warm_binary(entry, environ, repository):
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
    """Run only the listed tests; their setup script builds what they need."""
    listed = listed_binaries(repository.root / ".config" / "nextest.toml")
    if not listed:
        print("No test starts a nested Rust build; nothing to warm.")
        return 0
    expression = " | ".join(f"binary_id({binary})" for binary in listed)
    return repository.cargo(
        environ, "nextest", "run", *nextest_args, "-E", expression
    ).returncode


def _list_wrapper(command: Sequence[str]) -> None:
    """Record the binary, then become the listing nextest asked for."""
    repository = Repository()
    try:
        records = repository.records(os.environ, os.getppid())
        record(command[0], os.environ, records, os.getcwd())
    except OSError as error:
        # The listing is unchanged; the setup script reports the missing record.
        print(f"warning: {command[0]} was not recorded: {error}", file=sys.stderr)
    sys.stderr.flush()
    os.execv(command[0], list(command))


def main(argv: Sequence[str]) -> int:
    """Dispatch a subcommand."""
    match list(argv):
        case ["record", *command] if command:
            _list_wrapper(command)
        case ["setup"]:
            return setup(os.environ, os.getppid(), Repository())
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
