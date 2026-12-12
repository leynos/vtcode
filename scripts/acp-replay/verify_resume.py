"""Exercise two independent exec processes against one local session."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

from provider import local_provider

FIRST = "Hello. The task is complete."
SECOND = "The requested update is finished. The task is complete."


def invoke(
    binary: Path,
    root: Path,
    url: str,
    args: list[str],
    *,
    workspace: Path | None = None,
) -> subprocess.CompletedProcess:
    """Start a fresh CLI with the disposable workspace and no inherited credentials."""
    return subprocess.run(
        [
            binary,
            "--provider",
            "openai",
            "--model",
            "gpt-5.6-sol",
            "-c",
            str(root / "config.toml"),
            "exec",
            "--json",
            *args,
        ],
        input=b"",
        capture_output=True,
        timeout=30,
        check=False,
        cwd=workspace or root,
        env={
            "HOME": str(root),
            "USER": "fixture",
            "PATH": os.defpath,
            "OPENAI_BASE_URL": url,
            "OPENAI_API_KEY": "offline-fixture",
            "NO_PROXY": "127.0.0.1,localhost",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "HTTP_PROXY": "http://127.0.0.1:1",
            "DIAPASON_TRUST_WORKSPACE": "full-auto",
            "TOKIO_WORKER_THREADS": "1",
        },
    )


def completed(result: subprocess.CompletedProcess, expected: str) -> list[dict]:
    """Require terminal success as well as a clean process exit."""
    result.check_returncode()
    events = [json.loads(line) for line in result.stdout.decode().splitlines()]
    timeline = [e["type"] for e in events if e["type"].startswith(("turn.", "thread."))]
    if timeline != [
        "thread.started",
        "turn.started",
        "turn.completed",
        "thread.completed",
    ]:
        raise RuntimeError(f"unexpected lifecycle {timeline!r}")
    if events[-1].get("outcome_code") != "success":
        raise RuntimeError("exec did not complete successfully")
    if not any(
        e["type"] == "item.completed" and e["item"].get("text") == expected
        for e in events
    ):
        raise RuntimeError("missing response for this process")
    return events


def replay(binary: Path, last: bool) -> None:
    """Compare the persisted sequence with the two independent stdout streams."""
    fixture = Path(__file__).resolve().with_name("webmcp")
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "config.toml").write_text(
            '[agent.harness]\norchestration_mode="single"\ncontinuation_policy="off"\n'
            '[automation.full_auto]\nenabled=true\nallowed_tools=["list_files"]\n'
        )
        with local_provider(config_dir=fixture) as first:
            before = completed(
                invoke(binary, root, first.base_url, ["Give a short greeting."]), FIRST
            )
        session = before[-1]["session_id"]
        # Duplicate replies should still trip the loop guard. Vary the reply
        # and response identity while keeping the same streaming lifecycle.
        providers = root / "second" / "providers"
        providers.mkdir(parents=True)
        template = (fixture / "providers/exec.yaml").read_text()
        (providers / "exec.yaml").write_text(
            template.replace(FIRST, SECOND).replace("resp_fixture", "resp_next")
        )
        with local_provider(config_dir=providers.parent) as second:
            missing = invoke(
                binary, root, second.base_url, ["resume", "missing-id", "No fallback."]
            )
            if (
                missing.returncode == 0
                or missing.stdout
                or b"No archived exec session" not in missing.stderr
            ):
                raise RuntimeError("missing identifier did not fail before the turn")
            other = root / "other"
            other.mkdir()
            unrelated = invoke(
                binary,
                root,
                second.base_url,
                ["resume", "--last", "Stay local."],
                workspace=other,
            )
            if (
                unrelated.returncode == 0
                or unrelated.stdout
                or b"No archived exec sessions were found" not in unrelated.stderr
            ):
                raise RuntimeError(
                    "workspace-scoped resume crossed a workspace boundary"
                )
            selector = "--last" if last else session
            after = completed(
                invoke(
                    binary,
                    root,
                    second.base_url,
                    ["resume", selector, "Second prompt."],
                ),
                SECOND,
            )
        if (
            after[-1]["session_id"] != session
            or after[0]["thread_id"] != before[0]["thread_id"]
        ):
            raise RuntimeError("exec resume changed the session or thread")
        state = root / ".local/state/diapason/workspaces"
        (path,) = state.glob("*/sessions/*/events.jsonl")
        stored = [json.loads(line)["event"] for line in path.read_bytes().splitlines()]
        if stored != before + after:
            raise RuntimeError("resume changed prior events or failed to append")
        print(f"exec resume {'--last' if last else 'by ID'} passed")


def main() -> None:
    """Check explicit and workspace-scoped selection independently."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    for last in (False, True):
        replay(binary, last)


if __name__ == "__main__":
    main()
