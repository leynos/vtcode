#!/usr/bin/env python3
"""Check cargo-unmaintained output against the reviewed repository baseline.

The scanner's repository-status age is deliberately excluded from the identity
used by the ratchet.  Age changes on every scan and does not identify a new
maintenance finding.

With --capture-json PATH, save the scanner's exact stdout bytes before parsing
or validation. The destination's parent must exist; a write failure exits two.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import NoReturn, cast

REPO_ROOT = Path(__file__).resolve().parent.parent
BASELINE_PATH = REPO_ROOT / "scripts" / "cargo_unmaintained_baseline.json"

SCANNER_KEYS = frozenset({"name", "version", "repo_status", "outdated_deps"})
DEPENDENCY_KEYS = frozenset({"name", "req", "version_used", "version_latest"})
BASELINE_KEYS = frozenset({"schema_version", "repository", "entries"})
BASELINE_ENTRY_KEYS = SCANNER_KEYS | {"classification", "rationale", "issue"}
REPOSITORY = "leynos/diapason"
SCHEMA_VERSION = 1
ISSUE_NUMBER = 108
REPOSITORY_STATUSES = frozenset(
    {"Uncloneable", "Unnamed", "Unassociated", "Nonexistent", "Archived"}
)
DependencyIdentity = tuple[str, str, str, str]
FindingIdentity = tuple[str, str, str, tuple[DependencyIdentity, ...]]


@dataclass(frozen=True)
class Arguments:
    """Scanner invocation and optional raw-output destination.

    Attributes
    ----------
    scanner : str
        Executable invoked with the unmaintained dependency scan arguments.
    capture_json : Path or None
        Destination for the exact scanner output before parsing, or None
        when capture is disabled.
    """

    scanner: str
    capture_json: Path | None


class ValidationError(ValueError):
    """Raised when scanner or baseline data violates its exact schema."""


def _invalid_json_constant(value: str) -> NoReturn:
    """Reject non-finite constants while decoding scanner and baseline JSON."""
    raise ValidationError(f"invalid JSON constant {value!r}")


def _load_json(text: str, source: str) -> object:
    """Parse JSON text and label parse failures with the source name."""
    try:
        return json.loads(text, parse_constant=_invalid_json_constant)
    except (json.JSONDecodeError, ValidationError) as error:
        raise ValidationError(f"invalid JSON from {source}: {error}") from error


def _require_string(value: object, field: str) -> str:
    """Return a non-empty string or raise a labelled validation error."""
    if not isinstance(value, str) or not value.strip():
        raise ValidationError(f"{field} must be a non-empty string")
    return value


def _require_exact_keys(
    value: object, keys: frozenset[str], label: str
) -> dict[str, object]:
    """Validate an object has exactly the expected keys and return it."""
    if not isinstance(value, dict):
        raise ValidationError(f"{label} must be an object")
    if frozenset(value) != keys:
        actual = sorted(value)
        expected = sorted(keys)
        raise ValidationError(f"{label} keys {actual!r} do not equal {expected!r}")
    return value


def _repo_status_identity(value: object, label: str) -> str:
    """Return the repository status kind without its changing age."""
    if isinstance(value, str):
        if value not in REPOSITORY_STATUSES:
            raise ValidationError(f"{label} has unknown repository status {value!r}")
        return value

    status = _require_exact_keys(value, frozenset({"Age"}), label)
    age = status["Age"]
    if type(age) is not int or age < 0:
        raise ValidationError(f"{label}.Age must be a non-negative integer")
    return "Age"


def _finding_identity(value: object, label: str) -> FindingIdentity:
    """Build a stable identity, sorting dependencies and excluding Age values."""
    finding = _require_exact_keys(value, SCANNER_KEYS, label)
    name = _require_string(finding["name"], f"{label}.name")
    version = _require_string(finding["version"], f"{label}.version")
    status = _repo_status_identity(finding["repo_status"], f"{label}.repo_status")

    dependencies = finding["outdated_deps"]
    if not isinstance(dependencies, list):
        raise ValidationError(f"{label}.outdated_deps must be a list")

    dependency_identities: list[DependencyIdentity] = []
    for index, dependency in enumerate(dependencies):
        dependency_label = f"{label}.outdated_deps[{index}]"
        dependency_object = _require_exact_keys(
            dependency, DEPENDENCY_KEYS, dependency_label
        )
        dependency_identities.append(
            (
                _require_string(dependency_object["name"], f"{dependency_label}.name"),
                _require_string(dependency_object["req"], f"{dependency_label}.req"),
                _require_string(
                    dependency_object["version_used"],
                    f"{dependency_label}.version_used",
                ),
                _require_string(
                    dependency_object["version_latest"],
                    f"{dependency_label}.version_latest",
                ),
            )
        )

    return (name, version, status, tuple(sorted(dependency_identities)))


def _read_baseline_document() -> dict[str, object]:
    """Read the reviewed baseline as a JSON object."""
    try:
        text = BASELINE_PATH.read_text(encoding="utf-8")
    except (OSError, UnicodeError) as error:
        raise ValidationError(
            f"cannot read baseline {BASELINE_PATH}: {error}"
        ) from error

    return _require_exact_keys(
        _load_json(text, str(BASELINE_PATH)), BASELINE_KEYS, "baseline"
    )


def _validate_baseline_metadata(baseline: dict[str, object]) -> None:
    """Check the schema version and repository identity before comparing entries."""
    schema_version = baseline["schema_version"]
    if type(schema_version) is not int or schema_version != SCHEMA_VERSION:
        raise ValidationError(f"baseline.schema_version must be {SCHEMA_VERSION}")
    if baseline["repository"] != REPOSITORY:
        raise ValidationError(f"baseline.repository must be {REPOSITORY!r}")


def _baseline_entries(baseline: dict[str, object]) -> list[object]:
    """Require an array of reviewed findings."""
    entries = baseline["entries"]
    if not isinstance(entries, list):
        raise ValidationError("baseline.entries must be a list")
    return entries


def _parse_baseline_entry(
    entry: object, index: int
) -> tuple[FindingIdentity, dict[str, object]]:
    """Validate one reviewed finding and its issue reference."""
    label = f"baseline.entries[{index}]"
    entry_object = _require_exact_keys(entry, BASELINE_ENTRY_KEYS, label)
    classification = _require_string(
        entry_object["classification"], f"{label}.classification"
    )
    rationale = _require_string(entry_object["rationale"], f"{label}.rationale")
    issue = entry_object["issue"]
    if type(issue) is not int or issue != ISSUE_NUMBER:
        raise ValidationError(f"{label}.issue must be {ISSUE_NUMBER}")

    finding_fields = {key: entry_object[key] for key in SCANNER_KEYS}
    identity = _finding_identity(finding_fields, label)
    metadata = {
        "name": entry_object["name"],
        "version": entry_object["version"],
        "classification": classification,
        "rationale": rationale,
        "issue": issue,
    }
    return identity, metadata


def _index_baseline_entries(
    entries: list[object],
) -> dict[FindingIdentity, dict[str, object]]:
    """Index findings by stable identity and reject duplicate reviews."""
    by_identity: dict[FindingIdentity, dict[str, object]] = {}
    for index, entry in enumerate(entries):
        identity, metadata = _parse_baseline_entry(entry, index)
        if identity in by_identity:
            raise ValidationError(
                f"duplicate baseline finding identity at baseline.entries[{index}]"
            )
        by_identity[identity] = metadata
    return by_identity


def _load_baseline() -> dict[FindingIdentity, dict[str, object]]:
    """Load and index the reviewed findings for this repository."""
    baseline = _read_baseline_document()
    _validate_baseline_metadata(baseline)
    return _index_baseline_entries(_baseline_entries(baseline))


def _run_scanner(scanner: str) -> subprocess.CompletedProcess[bytes]:
    """Invoke the scanner once and optionally preserve its original stdout."""
    command = [scanner, "unmaintained", "--json", "--no-warnings"]
    try:
        return subprocess.run(
            command,
            cwd=REPO_ROOT,
            capture_output=True,
            check=False,
        )
    except (OSError, UnicodeError) as error:
        raise ValidationError(f"could not launch scanner: {error}") from error


def _parse_scanner_output(
    completed: subprocess.CompletedProcess[bytes], scanner: str
) -> list[object]:
    """Decode scanner output as UTF-8 and parse stdout as a JSON list.

    When stdout is invalid JSON, include non-empty stderr in the diagnostic.
    """
    try:
        stdout = completed.stdout.decode("utf-8")
        stderr = completed.stderr.decode("utf-8").strip()
    except UnicodeError as error:
        raise ValidationError(f"could not decode scanner output: {error}") from error

    try:
        output = _load_json(stdout, f"scanner {scanner!r}")
    except ValidationError as error:
        detail = f" ({stderr})" if stderr else ""
        raise ValidationError(f"{error}{detail}") from error

    if not isinstance(output, list):
        raise ValidationError("scanner JSON top level must be a list")
    return output


def _validate_scanner_status(status: int, output: list[object]) -> None:
    """Check that the exit status agrees with the reported findings."""
    if status not in (0, 1):
        raise ValidationError(f"scanner exited with unexpected status {status}")
    if (status == 0) != (not output):
        raise ValidationError(
            f"scanner status {status} contradicts finding count {len(output)}"
        )


def _capture_scanner_output(stdout: bytes, capture_json: Path | None) -> None:
    """Retain the one scanner invocation's bytes, including invalid JSON."""
    if capture_json is None:
        return
    try:
        capture_json.write_bytes(stdout)
    except OSError as error:
        raise ValidationError(
            f"cannot capture scanner stdout to {capture_json}: {error}"
        ) from error


def _load_scanner_output(
    scanner: str, capture_json: Path | None
) -> tuple[int, list[object]]:
    """Decode the captured scanner output and verify its schema."""
    completed = _run_scanner(scanner)
    _capture_scanner_output(completed.stdout, capture_json)
    output = _parse_scanner_output(completed, scanner)
    _validate_scanner_status(completed.returncode, output)
    return completed.returncode, output


def _validate_findings(
    findings: object,
) -> list[tuple[FindingIdentity, dict[str, object]]]:
    """Validate a finding list, rejecting duplicate identities while preserving order."""
    if not isinstance(findings, list):
        raise ValidationError("scanner output must be a list")

    validated: list[tuple[FindingIdentity, dict[str, object]]] = []
    seen: set[FindingIdentity] = set()
    for index, finding in enumerate(findings):
        label = f"scanner.findings[{index}]"
        identity = _finding_identity(finding, label)
        if identity in seen:
            raise ValidationError(f"duplicate scanner finding identity at {label}")
        seen.add(identity)
        validated.append((identity, cast("dict[str, object]", finding)))
    return validated


def _parse_arguments(argv: list[str] | None) -> Arguments | None:
    """Parse scanner, baseline and optional capture paths."""
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--scanner", default="cargo")
    parser.add_argument("--capture-json", type=Path)
    try:
        arguments = parser.parse_args(argv)
    except SystemExit:
        return None
    return Arguments(arguments.scanner, arguments.capture_json)


def _load_current_state(
    arguments: Arguments,
) -> tuple[
    list[tuple[FindingIdentity, dict[str, object]]],
    dict[FindingIdentity, dict[str, object]],
]:
    """Load the scan and its corresponding reviewed baseline."""
    _scanner_status, raw_findings = _load_scanner_output(
        arguments.scanner, arguments.capture_json
    )
    return _validate_findings(raw_findings), _load_baseline()


def _identity_json(identity: FindingIdentity) -> str:
    """Render every ratcheted field in deterministic dependency order."""
    name, version, status, dependencies = identity
    document = {
        "name": name,
        "version": version,
        "repo_status": status,
        "outdated_deps": [
            dict(zip(("name", "req", "version_used", "version_latest"), dependency))
            for dependency in dependencies
        ],
    }
    return json.dumps(document, sort_keys=True)


def _report_dependency_field_differences(
    label: str,
    current_deps: list[DependencyIdentity],
    reviewed_deps: list[DependencyIdentity],
) -> None:
    """Report changed field values without pairing same-name records."""
    for index, field in enumerate(("req", "version_used", "version_latest"), 1):
        current_values = sorted(dep[index] for dep in current_deps)
        reviewed_values = sorted(dep[index] for dep in reviewed_deps)
        if current_values != reviewed_values:
            print(
                f"    {label}.{field}: reviewed {json.dumps(reviewed_values)} "
                f"-> current {json.dumps(current_values)}",
                file=sys.stderr,
            )


def _report_dependency_differences(
    current: tuple[DependencyIdentity, ...],
    reviewed: tuple[DependencyIdentity, ...],
) -> None:
    """Compare fields by name without pairing ambiguous dependency records."""
    dependency_names = sorted({dep[0] for dep in (*current, *reviewed)})
    for name in dependency_names:
        current_deps = [dep for dep in current if dep[0] == name]
        reviewed_deps = [dep for dep in reviewed if dep[0] == name]
        if current_deps == reviewed_deps:
            continue
        label = f"outdated_deps[{json.dumps(name)}]"
        print(
            f"    {label} records: reviewed {json.dumps(reviewed_deps)} "
            f"-> current {json.dumps(current_deps)} "
            "(record fields: name, req, version_used, version_latest)",
            file=sys.stderr,
        )
        _report_dependency_field_differences(label, current_deps, reviewed_deps)


def _report_reviewed_differences(
    identity: FindingIdentity, baseline: dict[FindingIdentity, dict[str, object]]
) -> None:
    """Compare all same-package/version identities without choosing a match."""
    candidates = sorted(
        reviewed for reviewed in baseline if reviewed[:2] == identity[:2]
    )
    print(f"  current identity: {_identity_json(identity)}", file=sys.stderr)
    if not candidates:
        print("  new package/version: no reviewed baseline identity", file=sys.stderr)
        return
    for index, reviewed in enumerate(candidates, 1):
        print(
            f"  reviewed identity {index}/{len(candidates)}: {_identity_json(reviewed)}",
            file=sys.stderr,
        )
        if identity[2] != reviewed[2]:
            print(
                f"    repo_status: reviewed {json.dumps(reviewed[2])} "
                f"-> current {json.dumps(identity[2])}",
                file=sys.stderr,
            )
        _report_dependency_differences(identity[3], reviewed[3])


def _report_unexpected_findings(
    findings: list[tuple[FindingIdentity, dict[str, object]]],
    baseline: dict[FindingIdentity, dict[str, object]],
) -> bool:
    """Explain changes to unreviewed packages and their dependencies."""
    unexpected = sorted(
        identity for identity, _finding in findings if identity not in baseline
    )
    if not unexpected:
        return False

    for identity in unexpected:
        name, version, status, dependencies = identity
        print(
            f"error: unreviewed or changed finding {name}@{version} "
            f"(repository status {status}, {len(dependencies)} outdated dependencies)",
            file=sys.stderr,
        )
        _report_reviewed_differences(identity, baseline)
    return True


def _report_accepted_findings(
    findings: list[tuple[FindingIdentity, dict[str, object]]],
    baseline: dict[FindingIdentity, dict[str, object]],
) -> None:
    """Print the classification and issue associated with each accepted finding."""
    for identity, finding in findings:
        metadata = baseline[identity]
        print(
            f"accepted {finding['name']}@{finding['version']} "
            f"(issue #{metadata['issue']}, "
            f"classification: {metadata['classification']})"
        )


def _report_removable_baseline_entries(
    findings: list[tuple[FindingIdentity, dict[str, object]]],
    baseline: dict[FindingIdentity, dict[str, object]],
) -> None:
    """Identify entries that need manual review after a finding disappears."""
    current_identities = {identity for identity, _finding in findings}
    for identity, metadata in baseline.items():
        if identity not in current_identities:
            print(
                f"baseline entry eligible for manual removal: {metadata['name']}@{metadata['version']} "
                f"(issue #{ISSUE_NUMBER})"
            )


def main(argv: list[str] | None = None) -> int:
    """Run the baseline ratchet for an optional scanner executable.

    Parameters
    ----------
    argv
        Optional command-line arguments; `None` reads the process arguments.

    Returns
    -------
    int
        Zero for an accepted baseline, one for unexpected findings, or two for
        invalid input or scanner failures.
    """
    arguments = _parse_arguments(argv)
    if arguments is None:
        print(
            "usage: check_unmaintained_baseline.py [--scanner PATH] [--capture-json PATH]",
            file=sys.stderr,
        )
        return 2

    try:
        findings, baseline = _load_current_state(arguments)
    except ValidationError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    if _report_unexpected_findings(findings, baseline):
        return 1

    _report_accepted_findings(findings, baseline)
    _report_removable_baseline_entries(findings, baseline)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
