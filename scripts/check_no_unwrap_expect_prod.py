#!/usr/bin/env python3
"""Warn or enforce against unwrap/expect usage in non-test Rust code."""

from __future__ import annotations

import argparse
import functools
import re
import subprocess
import sys
from dataclasses import dataclass
from fnmatch import fnmatch
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
UNWRAP_EXPECT_RE = re.compile(r"\.(unwrap|expect)\s*\(")
CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
CFG_ALL_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*all\s*\(")
PATH_ATTRIBUTE_RE = re.compile(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]')
OUT_OF_LINE_MODULE_RE = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
TEST_ROOT_DIRECTORIES = ("fuzz", "target", "tests")
NESTED_TEST_DIRECTORIES = ("tests", "benches", "examples")
TEST_SOURCE_SUFFIXES = ("_test.rs", "_tests.rs")


def has_required_test_cfg(line: str) -> bool:
    """Recognize cfg(test) or a direct test operand of cfg(all(...))."""
    if CFG_TEST_RE.search(line):
        return True
    for match in CFG_ALL_RE.finditer(line):
        start = match.end()
        depth = 0
        quoted = escaped = found = False
        for index in range(start, len(line)):
            char = line[index]
            if quoted:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == '"':
                    quoted = False
            elif char == '"':
                quoted = True
            elif char == "(":
                depth += 1
            elif char == ")":
                if depth:
                    depth -= 1
                else:
                    found |= line[start:index].strip() == "test"
                    if found and re.match(r"\s*\)\s*\]", line[index + 1 :]):
                        return True
                    break
            elif char == "," and depth == 0:
                found |= line[start:index].strip() == "test"
                start = index + 1
    return False


@dataclass
class AllowRule:
    """One allowlist entry, optionally pinned to a single line number."""

    pattern: str
    line: int | None = None


def parse_args() -> argparse.Namespace:
    """Parse command-line arguments for the unwrap/expect check."""
    parser = argparse.ArgumentParser(
        description="Validate production Rust code does not use unwrap()/expect().",
    )
    parser.add_argument(
        "--mode",
        choices=("warn", "enforce"),
        default="warn",
        help="warn: report only; enforce: fail on findings.",
    )
    parser.add_argument(
        "--allowlist",
        type=Path,
        default=Path("scripts/zen_allowlist.txt"),
        help="Allowlist file with path or path:line patterns (default: scripts/zen_allowlist.txt).",
    )
    parser.add_argument(
        "--max-findings",
        type=int,
        default=200,
        help="Maximum number of findings to print (default: 200).",
    )
    return parser.parse_args()


def list_tracked_rust_files() -> list[Path]:
    """List git-tracked Rust files under the repository root."""
    proc = subprocess.run(
        ["git", "ls-files", "-z", "*.rs"],
        cwd=REPO_ROOT,
        check=True,
        capture_output=True,
    )
    raw = proc.stdout.decode("utf-8", errors="ignore")
    return [REPO_ROOT / Path(rel) for rel in raw.split("\0") if rel]


def _declared_modules(path: Path) -> tuple[set[Path], set[Path]]:
    """Return test-gated and production module targets declared in one file."""
    try:
        lines = path.read_text(encoding="utf-8", errors="ignore").splitlines()
    except OSError:
        return set(), set()

    test_only: set[Path] = set()
    production: set[Path] = set()
    cfg_test_pending = False
    declared_path: str | None = None
    module_dir = (
        path.parent
        if path.name in ("lib.rs", "main.rs", "mod.rs")
        else path.parent / path.stem
    )
    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith(("//", "/*")):
            continue
        cfg_test_pending = cfg_test_pending or has_required_test_cfg(line)
        path_match = PATH_ATTRIBUTE_RE.search(line)
        if path_match:
            declared_path = path_match.group(1)
        module_match = OUT_OF_LINE_MODULE_RE.search(line)
        if module_match:
            if declared_path:
                targets = {(path.parent / declared_path).resolve()}
            else:
                name = module_match.group(1)
                targets = {
                    (module_dir / f"{name}.rs").resolve(),
                    (module_dir / name / "mod.rs").resolve(),
                }
            (test_only if cfg_test_pending else production).update(targets)
            cfg_test_pending = False
            declared_path = None
            continue
        # A line with attributes and an item ends the attribute group.
        # Attribute-only lines keep their state for the next declaration.
        if re.sub(r"^(?:#\s*\[[^]]*\]\s*)+", "", line).strip():
            cfg_test_pending = False
            declared_path = None

    return test_only, production


def _declared_cfg_test_modules(path: Path) -> set[Path]:
    """Return test-gated module targets declared in one file."""
    return _declared_modules(path)[0]


@functools.lru_cache(maxsize=1)
def cfg_test_path_modules() -> frozenset[Path]:
    """Return files declared by an out-of-line `#[cfg(test)]` path module.

    A module such as `#[cfg(test)] #[path = "support.rs"] mod support;` is
    test-only code even though its file name carries no test suffix. Locating
    those declarations lets the scanner skip them without allowlisting each
    helper individually.

    Returns
    -------
    frozenset of pathlib.Path
        Absolute, resolved paths of every tracked Rust file declared by a
        test-only `#[path]` module.
    """
    declared: set[Path] = set()
    production: set[Path] = set()
    for path in list_tracked_rust_files():
        test_targets, production_targets = _declared_modules(path)
        declared.update(test_targets)
        production.update(production_targets)

    return frozenset(declared - production)


def is_test_path(path: Path) -> bool:
    """Return True when a path is a test file or lives in a test tree."""
    rel = path.relative_to(REPO_ROOT).as_posix()
    path_parts = rel.split("/")
    return (
        _is_test_tree_path(path_parts)
        or _is_test_module_path(path_parts)
        or _is_test_source_path(path_parts[-1])
        or path.resolve() in cfg_test_path_modules()
    )


def _is_test_tree_path(path_parts: list[str]) -> bool:
    """Return True when path parts sit under a test directory."""
    has_workspace_test_root = (
        len(path_parts) > 1 and path_parts[0] in TEST_ROOT_DIRECTORIES
    )
    has_nested_test_directory = any(
        directory in NESTED_TEST_DIRECTORIES for directory in path_parts[1:-1]
    )
    return has_workspace_test_root or has_nested_test_directory


def _is_test_module_path(path_parts: list[str]) -> bool:
    """Return True when a parent directory name ends with _tests."""
    return any(part.endswith("_tests") for part in path_parts[:-1])


def _is_test_source_path(filename: str) -> bool:
    """Return True when a filename is a dedicated test source file."""
    return filename == "tests.rs" or filename.endswith(TEST_SOURCE_SUFFIXES)


def parse_allow_rules(path: Path) -> list[AllowRule]:
    """Read allowlist rules from a file; a missing file yields no rules."""
    if not path.is_absolute():
        path = REPO_ROOT / path
    if not path.exists():
        return []

    rules: list[AllowRule] = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue

        token = line.split("|", 1)[0].strip()
        if not token:
            continue

        if ":" in token:
            prefix, _, suffix = token.rpartition(":")
            if suffix.isdigit() and prefix:
                rules.append(AllowRule(pattern=prefix, line=int(suffix)))
                continue

        rules.append(AllowRule(pattern=token, line=None))

    return rules


def is_allowlisted(rel_path: str, line_no: int, rules: list[AllowRule]) -> bool:
    """Return True when a finding matches any allowlist rule."""
    # The allowlist was authored against the pre-restructure short form
    # (e.g. "diapason-core/src/..."); match both it and the current
    # "crates/codegen|common/..." form so entries do not go stale when the
    # workspace layout changes.
    candidates = {rel_path}
    if rel_path.startswith("crates/"):
        parts = rel_path.split("/", 2)
        if len(parts) > 2:
            candidates.add(parts[2])
    for rule in rules:
        for candidate in candidates:
            if not fnmatch(candidate, rule.pattern):
                continue
            if rule.line is None or rule.line == line_no:
                return True
    return False


def scan_file(path: Path, rules: list[AllowRule]) -> list[tuple[str, int, str]]:
    """Return unwrap/expect findings in a file, skipping test code."""
    rel_path = path.relative_to(REPO_ROOT).as_posix()
    findings: list[tuple[str, int, str]] = []

    pending_cfg_test = False

    in_test_fn = False
    test_fn_depth = 0
    pending_test_fn = False

    lines = path.read_text(encoding="utf-8", errors="ignore").splitlines()
    for idx, raw_line in enumerate(lines, start=1):
        line = raw_line

        if has_required_test_cfg(line):
            pending_cfg_test = True

        if pending_cfg_test:
            if re.search(r"\bmod\s+\w+\s*\{", line):
                break
            if re.search(r"\bfn\s+\w+\s*\([^)]*\)\s*\{", line):
                in_test_fn = True
                test_fn_depth = line.count("{") - line.count("}")
                pending_cfg_test = False
                continue
            if not re.search(r"#\s*\[", line):
                # cfg(test) on a non-mod/non-fn item (const, struct, ...);
                # its initializer may still contain unwraps, so just stop
                # treating the following lines as test-gated.
                pending_cfg_test = False

        if re.search(r"\bmod\s+\w*tests\w*\s*\{", line):
            break

        if re.search(r"#\s*\[\s*(?:[a-zA-Z_]\w*(?:::[a-zA-Z_]\w*)*::)?test\s*\]", line):
            pending_test_fn = True

        if pending_test_fn and re.search(r"\bfn\s+\w+\s*\([^)]*\)\s*\{", line):
            in_test_fn = True
            test_fn_depth = line.count("{") - line.count("}")
            pending_test_fn = False
            continue

        if in_test_fn:
            test_fn_depth += line.count("{") - line.count("}")
            if test_fn_depth <= 0:
                in_test_fn = False
            continue

        code_only = line.split("//", 1)[0]
        if not UNWRAP_EXPECT_RE.search(code_only):
            continue

        if is_allowlisted(rel_path, idx, rules):
            continue

        findings.append((rel_path, idx, raw_line.strip()))

    return findings


def main() -> int:
    """Run the unwrap/expect scan and return the process exit code."""
    args = parse_args()
    allow_rules = parse_allow_rules(args.allowlist)

    findings: list[tuple[str, int, str]] = []
    files = list_tracked_rust_files()

    scanned = 0
    for path in files:
        if is_test_path(path):
            continue
        scanned += 1
        findings.extend(scan_file(path, allow_rules))

    print(
        f"unwrap/expect scan summary: scanned_files={scanned}, findings={len(findings)}, mode={args.mode}"
    )

    if findings:
        print("\nFindings (path:line | source):")
        for rel_path, line_no, source in findings[: args.max_findings]:
            print(f"- {rel_path}:{line_no} | {source}")

        if len(findings) > args.max_findings:
            remaining = len(findings) - args.max_findings
            print(f"- ... {remaining} additional finding(s) not shown")

    if args.mode == "enforce" and findings:
        print(
            "\nunwrap/expect enforcement failed.\n\n"
            "Remediation:\n"
            "1. Replace unwrap()/expect() with anyhow::Result + with_context() in production code.\n"
            "2. If an exception is intentional, add a scoped entry to scripts/zen_allowlist.txt with rationale.\n"
            "3. Re-run: python3 scripts/check_no_unwrap_expect_prod.py --mode enforce --allowlist scripts/zen_allowlist.txt",
            file=sys.stderr,
        )
        return 1

    if args.mode == "warn" and findings:
        print(
            "\nWarning mode: findings reported but not blocking. "
            "Promote to --mode enforce after cleanup/allowlisting."
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
