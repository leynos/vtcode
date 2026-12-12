# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets==15.0.1"]
# ///
"""Pair over loopback and compare a browser turn to the real exec event stream."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import tempfile
from pathlib import Path

from provider import local_provider
from websockets.asyncio.client import connect

ORIGIN = "http://localhost:5173"


def prepare(home: Path) -> Path:
    """Create a private test workspace and an explicit exec configuration."""
    workspace = home / "workspace"
    workspace.mkdir()
    (workspace / "exec.toml").write_text(f"""
[webmcp]
enabled = true
port = 0
allowed_origins = ["{ORIGIN}"]
pairing_ttl_secs = 20

[agent.harness]
orchestration_mode = "single"
continuation_policy = "off"

[automation.full_auto]
enabled = true
allowed_tools = ["list_files"]
""")
    return workspace


def grant_fixture_trust(home: Path, workspace: Path) -> None:
    """Record consent only for the temporary test workspace."""
    user = home / ".config" / "diapason"
    user.mkdir(parents=True, mode=0o700, exist_ok=True)
    record = user / "config.toml"
    record.write_text(f"""
version = "0.156.1"
last_updated = 1
[preferences]
default_model = "gpt-5.6-sol"
default_provider = "openai"
auto_save = true
theme = "default"
keybindings = {{}}
[providers]
[cache]
enabled = true
max_size_mb = 100
ttl_days = 30
prompt_cache_enabled = true
context_cache_enabled = true
[ui]
show_timestamps = true
max_output_lines = 1000
syntax_highlighting = true
auto_complete = true
history_size = 1000
[workspace_trust.entries.{json.dumps(str(workspace.resolve()))}]
level = "full_auto"
trusted_at = 1
""")
    record.chmod(0o600)


async def pairing_details(stderr: asyncio.StreamReader) -> tuple[str, str]:
    """Read the temporary code without exposing it in test output."""
    address = None
    async for raw in stderr:
        line = raw.decode().strip()
        if line.startswith("WebMCP exec endpoint: "):
            address = line.split(": ", 1)[1]
        elif address and line.startswith("WebMCP exec pairing code: "):
            return address, line.split(": ", 1)[1]
    raise RuntimeError("exec ended before pairing")


async def browser_turn(stderr: asyncio.StreamReader) -> list[dict]:
    """Consume a single-use code and require an accepted, completed turn."""
    address, code = await pairing_details(stderr)
    async with connect(address, origin=ORIGIN, proxy=None, close_timeout=1) as ws:
        await ws.send(json.dumps({"type": "pair", "request_id": "pair", "code": code}))
        paired = json.loads(await ws.recv())
        if not paired.get("ok") or paired.get("request_id") != "pair":
            raise RuntimeError("pairing failed")
        await ws.send(
            json.dumps(
                {
                    "type": "turn.request",
                    "request_id": "turn",
                    "token": paired["payload"]["token"],
                    "prompt": "Give a short greeting.",
                }
            )
        )
        accepted = False
        observed = []
        for _ in range(1024):
            frame = json.loads(await ws.recv())
            if frame.get("request_id") == "turn":
                accepted = frame["ok"] and frame["payload"]["accepted"]
            elif frame["type"] == "event":
                if frame["sequence"] != len(observed) + 1:
                    raise RuntimeError("event sequence gap")
                observed.append(frame["event"]["event"])
            if accepted and observed and observed[-1]["type"] == "thread.completed":
                return observed
        raise RuntimeError("missing completion within the event budget")


async def verify(binary: Path, home: Path, endpoint: str) -> None:
    """Prove the trust gate, then compare the authenticated event payloads."""
    workspace = prepare(home)
    env = {
        "HOME": str(home),
        "USER": "fixture",
        "PATH": os.defpath,
        "OPENAI_API_KEY": "offline-fixture",
        "OPENAI_BASE_URL": endpoint,
        "NO_PROXY": "127.0.0.1,localhost",
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "NO_COLOR": "1",
        "TOKIO_WORKER_THREADS": "2",
    }
    for trusted in (False, True):
        if trusted:
            grant_fixture_trust(home, workspace)
        child = await asyncio.create_subprocess_exec(
            binary,
            "--provider",
            "openai",
            "--model",
            "gpt-5.6-sol",
            "-c",
            "exec.toml",
            "exec",
            "--json",
            "--webmcp-origin",
            ORIGIN,
            cwd=workspace,
            env=env,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        try:
            async with asyncio.timeout(45):
                if not trusted:
                    stdout, stderr = await child.communicate()
                    if (
                        child.returncode == 0
                        or stdout
                        or b"existing full-auto workspace trust" not in stderr
                        or b"WebMCP exec endpoint" in stderr
                    ):
                        raise RuntimeError("untrusted session did not fail closed")
                    continue
                observed = await browser_turn(child.stderr)
                stdout, _ = await child.communicate()
                events = [json.loads(line) for line in stdout.splitlines()]
                if child.returncode or events != observed:
                    raise RuntimeError("browser and exec event streams differ")
                if "turn.completed" not in [event["type"] for event in events]:
                    raise RuntimeError("no successful turn")
                if not any(
                    event["type"] == "item.completed"
                    and event["item"]["type"] == "agent_message"
                    and event["item"]["text"] == "Hello. The task is complete."
                    for event in events
                ):
                    raise RuntimeError("missing VidaiMock greeting")
                print(f"WebMCP exec passed ({len(events)} matching events)")
        finally:
            if child.returncode is None:
                child.kill()
                await child.communicate()


def main() -> None:
    """Run the offline pairing fixture with an explicitly supplied binary."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with (
        tempfile.TemporaryDirectory() as directory,
        local_provider(config_dir=Path(__file__).with_name("webmcp")) as provider,
    ):
        asyncio.run(
            verify(args.binary.resolve(strict=True), Path(directory), provider.base_url)
        )


if __name__ == "__main__":
    main()
