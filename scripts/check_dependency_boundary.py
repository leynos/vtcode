"""Check scoped inward dependencies and Rust imports against the resolved graph.

The same graph walker can be used by RFC 0003's executable-root check when that
RFC is implemented. Cargo.lock alone includes inactive packages and is not a
dependency-closure proof. The locked, workspace-wide all-features graph is
a conservative check. Features requested by another member can activate a
normal dependency edge in a package the application uses. The checker follows
that edge even when an isolated application test would leave it disabled.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from collections.abc import Iterator
from pathlib import Path

if __package__:
    from .rust_imports import rust_paths
else:
    from rust_imports import rust_paths

ROOT = Path(__file__).resolve().parents[1]
APPLICATION = "diapason-application"
ALLOWED_DIRECT = {"serde_json"}
# One shared catalogue for scoped application checks and the future RFC 0003
# executable-root check. PTY execution and ANSI sanitization are not renderers.
FORBIDDEN = {
    "diapason-core",
    "diapason-ui",
    "diapason-acp",
    "diapason-mcp",
    "diapason-webmcp",
    "diapason-llm",
    "diapason-bash-runner",
    "agent-client-protocol",
    "rmcp",
    "reqwest",
    "hyper",
    "axum",
    "ratatui",
    "ratatui-cheese",
    "crossterm",
    "termion",
    "arboard",
    "async-process",
    "portable-pty",
    "tokio-process",
}
FORBIDDEN_IMPORT = re.compile(
    r"\b(?:diapason_core|diapason_ui|diapason_acp|diapason_mcp|"
    r"diapason_webmcp|diapason_llm|diapason_bash_runner|"
    r"agent_client_protocol|rmcp|reqwest|hyper|axum|ratatui|ratatui_cheese|"
    r"crossterm|termion|arboard|async_process|portable_pty|tokio_process)\b"
    r"|\bstd::os::\w+::(?:fs|process)\b"
    r"|\b(?:std|tokio)\s*::\s*(?:fs|process)\b"
)


def _active_children(node: dict, *, include_dev: bool) -> Iterator[str]:
    """Follow dev-only edges only for the application whose tests are built."""
    for edge in node["deps"]:
        kinds = edge["dep_kinds"]
        if include_dev or not kinds or any(kind["kind"] != "dev" for kind in kinds):
            yield edge["pkg"]


def _reachable_packages(root: str, nodes: dict) -> Iterator[str]:
    """Visit each reachable package once, even when the graph has cycles."""
    seen = set()
    pending = [root]
    while pending:
        package_id = pending.pop()
        if package_id in seen:
            continue
        seen.add(package_id)
        yield package_id
        pending.extend(
            _active_children(nodes[package_id], include_dev=package_id == root)
        )


def graph_errors(metadata: dict) -> list[str]:
    """Walk active production and application-test edges from the package ID."""
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    roots = [
        package["id"] for package in packages.values() if package["name"] == APPLICATION
    ]
    if len(roots) != 1:
        return [f"expected one {APPLICATION} package, found {len(roots)}"]
    if any(
        "custom-build" in target["kind"]
        for target in packages[roots[0]].get("targets", [])
    ):
        return [f"{APPLICATION} cannot run a build script"]
    return _check_dependencies(roots[0], packages, nodes)


def _check_dependencies(root: str, packages: dict, nodes: dict) -> list[str]:
    """Compare direct and transitive dependencies against separate policies."""
    direct = {
        packages[key]["name"] for key in _active_children(nodes[root], include_dev=True)
    }
    reachable = {packages[key]["name"] for key in _reachable_packages(root, nodes)}
    errors = [
        f"{APPLICATION} has unapproved direct dependency {name}"
        for name in direct - ALLOWED_DIRECT
    ]
    errors.extend(
        f"{APPLICATION} reaches forbidden package {name}"
        for name in (reachable - {APPLICATION}) & FORBIDDEN
    )
    return sorted(errors)


def import_errors(source: str, path: Path) -> list[str]:
    """Check implementation imports; comments are not dependency edges."""
    try:
        lines = {
            number
            for number, name in rust_paths(source, reject_redirects=True)
            if FORBIDDEN_IMPORT.search(name)
            or name in {"std", "std::*", "tokio", "tokio::*"}
        }
    except ValueError as error:
        return [f"{path}: {error}"]
    return [f"{path}:{number}: forbidden outward import" for number in sorted(lines)]


def source_errors(crate: Path, targets: list[dict]) -> list[str]:
    """Check all Rust files in the application crate, including custom targets."""
    errors = []
    sources = set()
    for path in sorted(crate.rglob("*")):
        relative = path.relative_to(crate)
        if path.is_symlink():
            errors.append(f"{relative}: application source symlink")
        elif path.is_file() and path.suffix == ".rs":
            sources.add(path.resolve())
            errors.extend(import_errors(path.read_text(encoding="utf-8"), relative))
    for target in targets:
        if Path(target["src_path"]).resolve() not in sources:
            errors.append(f"{target['name']}: target outside checked Rust sources")
    return errors


def main() -> None:
    """Validate application imports and the locked dependency graph."""
    metadata = json.loads(
        subprocess.check_output(
            [
                os.environ.get("CARGO", "cargo"),
                "metadata",
                "--locked",
                "--all-features",
                "--format-version=1",
            ],
            cwd=ROOT,
        )
    )
    errors = graph_errors(metadata)
    for package in metadata["packages"]:
        if package["name"] == APPLICATION:
            crate = Path(package["manifest_path"]).parent
            errors.extend(source_errors(crate, package["targets"]))
    if errors:
        raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    main()
