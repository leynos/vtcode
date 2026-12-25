#!/usr/bin/env python3
"""Fail when a Rust test starts a Rust build and its binary is not listed.

A test that uses ``trybuild`` (or a similar harness), or that spawns ``cargo``
or ``rustc`` to build, compiles inside its own run. Its test binary must be in
the nested-build list in ``.config/nextest.toml`` so the build is warmed first.

A spawn is reported unless its surrounding block shows that it only asks a
question (``--version``, ``metadata`` and the like) and names no subcommand
that builds. Spawns outside test code are not reported.
"""

from __future__ import annotations

import os
import re
import sys
import tomllib
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from nested_build_warmup import CONFIG, ROOT, listed_binaries

SKIPPED_DIRECTORIES = {"fixtures", "node_modules", "patches", "target"}
TEST_DIRECTORIES = {"benches", "tests"}
TEST_FILE = re.compile(r"(^|_)tests?\.rs$|^test_(support|utils)\.rs$")
HARNESS = re.compile(
    r"\b(?:trybuild|compiletest_rs|ui_test|macrotest|escargot)::|\bTestCases::new\b"
)
SPAWN = re.compile(
    r"(?:\bCommand::new|\bcmd!|\bcargo_bin)\s*\(\s*&?\s*"
    r'(?:"(?:cargo|rustc)"|(?:env!|(?:std::)?env::var(?:_os)?)\s*\(\s*'
    r'"(?:CARGO|RUSTC)"|(?:cargo|rustc)\b)'
)
# Only files holding one of these need the slower lexical pass.
CANDIDATE = re.compile(
    r"TestCases|(?:trybuild|compiletest_rs|ui_test|macrotest|escargot)::"
    r"|(?:Command::new|cmd!|cargo_bin)\s*\(|\btest\b[^\n]*\]\s*(?:pub\S*\s+)?mod\s+\w+\s*;"
)
TEST_ATTRIBUTE = re.compile(
    r"#\[\s*(?:cfg\s*\((?![^\]]*\bnot\s*\(\s*test\b)[^\]]*\btest\b[^\]]*\)"
    r"|(?:\w+::)?(?:test|rstest)\b[^\]]*)\]"
)
EXTERNAL_MODULE = re.compile(r"\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
# Comments, raw strings, strings and character literals, in that order.
LEXEME = re.compile(
    r"(?P<comment>//[^\n]*|/\*.*?\*/)"
    r'|(?P<string>\bb?r(?P<hashes>#*)".*?"(?P=hashes)|"(?:\\.|[^"\\])*"'
    r"|'(?:\\.[^']*|[^'\\])')",
    re.DOTALL,
)
STRING = re.compile(r'"((?:\\.|[^"\\])*)"')
BUILDING = frozenset(
    "bench build check clippy doc install llvm-cov nextest package publish "
    "run rustc test".split()
)
ASKING = frozenset("--help --print --version -V fetch locate-project metadata".split())


@dataclass(frozen=True)
class Source:
    """A Rust file with comments blanked, and with literals blanked too."""

    code: str
    bare: str

    @classmethod
    def parse(cls, text: str) -> Source:
        """Blank comments and literals without moving any character."""

        def blank(value: str) -> str:
            """Return ``value`` as spaces, keeping its newlines."""
            return re.sub(r"[^\n]", " ", value)

        code = LEXEME.sub(
            lambda m: blank(m[0]) if m["comment"] else m[0],
            text,
        )
        bare = LEXEME.sub(lambda m: blank(m[0]), text)
        return cls(code=code, bare=bare)

    def block_end(self, start: int) -> int:
        """Return where the block holding ``start`` closes."""
        depth = 0
        for index in range(start, len(self.bare)):
            depth += {"{": 1, "}": -1}.get(self.bare[index], 0)
            if depth < 0:
                return index
        return len(self.bare)

    def test_spans(self) -> list[range]:
        """Return the bodies of test functions and ``cfg(test)`` items."""
        spans = []
        for attribute in TEST_ATTRIBUTE.finditer(self.code):
            opening = re.compile(r"[{;]").search(self.bare, attribute.end())
            if opening and opening[0] == "{":
                spans.append(range(opening.end(), self.block_end(opening.end())))
        return spans

    def builds(self, *, whole_file_is_test: bool) -> Iterator[tuple[int, str]]:
        """Yield the offset and reason of each nested build in test code."""
        for match in HARNESS.finditer(self.bare):
            yield match.start(), "uses a compile-test harness"
        for start in self.test_spawns(whole_file_is_test):
            if self.may_build(start):
                yield start, "spawns cargo or rustc"

    def test_spawns(self, whole_file_is_test: bool) -> Iterator[int]:
        """Yield where test code spawns cargo or rustc."""
        spawns = [
            match.start()
            for match in SPAWN.finditer(self.code)
            # A match that is blanked in ``bare`` is the text of a literal.
            if self.bare[match.start()] == self.code[match.start()]
        ]
        spans = self.test_spans() if spawns and not whole_file_is_test else []
        for start in spawns:
            if whole_file_is_test or any(start in span for span in spans):
                yield start

    def may_build(self, start: int) -> bool:
        """Say whether the spawn at ``start`` could compile something."""
        words = set(STRING.findall(self.code[start : self.block_end(start)]))
        return bool(words & BUILDING) or not words & ASKING


def rust_files(root: Path) -> list[Path]:
    """Return the Rust files of the repository, without build output or data."""
    found = []
    for directory, names, files in os.walk(root):
        names[:] = [
            name
            for name in names
            if name not in SKIPPED_DIRECTORIES and not name.startswith(".")
        ]
        found += [Path(directory, name) for name in files if name.endswith(".rs")]
    return sorted(found)


def external_test_modules(path: Path, source: Source) -> Iterator[Path]:
    """Yield the files that ``path`` declares as ``cfg(test)`` modules."""
    stem = path.parent if path.stem in {"lib", "main", "mod"} else path.with_suffix("")
    for attribute in TEST_ATTRIBUTE.finditer(source.code):
        if module := EXTERNAL_MODULE.match(source.bare, attribute.end()):
            yield stem / f"{module[1]}.rs"
            yield stem / module[1] / "mod.rs"


def package_of(path: Path, root: Path) -> tuple[Path, dict] | None:
    """Return the directory and manifest of the package that holds ``path``."""
    for parent in path.parents:
        manifest = parent / "Cargo.toml"
        if parent.is_relative_to(root) and manifest.is_file():
            document = tomllib.loads(manifest.read_text(encoding="utf-8"))
            return (parent, document) if "package" in document else None
    return None


def binary_id(path: Path, root: Path) -> str | None:
    """Return the nextest binary ID that compiles ``path``, if it is evident."""
    if (found := package_of(path, root)) is None:
        return None
    package_root, manifest = found
    package = manifest["package"]["name"]
    relative = path.relative_to(package_root)
    for target in manifest.get("test", []):
        if target.get("path") == relative.as_posix():
            return f"{package}::{target['name']}"
    match relative.parts:
        case ("tests", *rest):
            return _integration_id(package, package_root / "tests", rest)
        case ("src", "bin", name, *_):
            return f"{package}::bin/{Path(name).stem}"
        case ("src", *rest):
            library = (package_root / "src" / "lib.rs").is_file()
            return (
                package
                if library and rest != ["main.rs"]
                else (f"{package}::bin/{package}")
            )
        case _:
            return None


def _integration_id(package: str, tests: Path, parts: list[str]) -> str | None:
    """Return the ID of a file under ``tests/``; shared helpers have none."""
    match parts:
        case [name] if name != "mod.rs":
            return f"{package}::{Path(name).stem}"
        case [name, *_] if (tests / name / "main.rs").is_file():
            return f"{package}::{name}"
        case _:
            return None


def is_test_file(relative: Path) -> bool:
    """Say whether the path alone marks a file as test code."""
    in_test_directory = bool(TEST_DIRECTORIES.intersection(relative.parts[:-1]))
    return in_test_directory or bool(TEST_FILE.search(relative.name))


def candidate_sources(root: Path) -> dict[Path, Source]:
    """Parse the files that could hold a nested build or declare a test module."""
    texts = {
        path: path.read_text(encoding="utf-8", errors="replace")
        for path in rust_files(root)
    }
    return {
        path: Source.parse(text)
        for path, text in texts.items()
        if CANDIDATE.search(text)
    }


def message(where: str, reason: str, owner: str | None) -> str:
    """Describe one unlisted nested build and how to list it."""
    remedy = (
        f"add binary_id({owner}) to the nested-build list in .config/nextest.toml"
        if owner
        else "move it into one test binary and list that binary in .config/nextest.toml"
    )
    return f"{where}: {reason}; {remedy}"


def violations(root: Path, listed: list[str]) -> list[str]:
    """Return a message for each nested build whose binary is not listed."""
    sources = candidate_sources(root)
    test_modules = {
        module
        for path, source in sources.items()
        for module in external_test_modules(path, source)
    }
    found: dict[str, str] = {}  # One message for each offending line.
    for path, source in sources.items():
        relative = path.relative_to(root)
        is_test = path in test_modules or is_test_file(relative)
        for offset, reason in source.builds(whole_file_is_test=is_test):
            owner = binary_id(path, root)
            if owner in listed:
                continue
            where = f"{relative}:{source.code.count(chr(10), 0, offset) + 1}"
            found.setdefault(where, message(where, reason, owner))
    return list(found.values())


def main() -> int:
    """Check this repository."""
    try:
        found = violations(ROOT, listed_binaries(CONFIG))
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    for message in found:
        print(f"error: {message}", file=sys.stderr)
    if found:
        return 1
    print("Every test that starts a Rust build is on the nested-build list.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
