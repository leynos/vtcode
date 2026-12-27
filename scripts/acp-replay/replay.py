"""Bounded Linux ACP replay using isolated workspaces and a loopback provider."""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import json
import os
import signal
import tempfile
import time
from pathlib import Path

from provider import Provider, local_provider
from trial import watch


def process_sample(pid: int) -> dict:
    """Report process measurements separately from child and cgroup totals."""
    proc = Path("/proc") / str(pid)
    fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    result = {
        "threads": int(fields[17]),
        "cpu_ticks": int(fields[11]) + int(fields[12]),
        "ticks_per_second": os.sysconf("SC_CLK_TCK"),
        "minor_faults": int(fields[7]),
        "major_faults": int(fields[9]),
    }
    try:
        rollup = (proc / "smaps_rollup").read_text()
    except OSError as error:
        result["smaps_unavailable"] = error.errno
    else:
        for line in rollup.splitlines():
            key, _, value = line.partition(":")
            if key in {"Rss", "Pss", "Private_Clean", "Private_Dirty"}:
                result[key.lower() + "_kib"] = int(value.split()[0])
    return result


def validate_turn(
    updates: list[dict],
    first: bool,
    *,
    permission: str | None = None,
    deny: bool = False,
) -> None:
    """Require the exact fixture transcript regardless of text chunk boundaries."""
    text = []
    tools = []
    for update in updates:
        kind = update["sessionUpdate"]
        if kind == "agent_message_chunk":
            text.append(update["content"]["text"])
        elif kind in {"tool_call", "tool_call_update"}:
            if text:
                raise RuntimeError("tool event after answer")
            tools.append(update)
    if "".join(text) != "Based on the tool results, here is the answer. ":
        raise RuntimeError("missing or corrupted fixture answer")
    if not first and not tools and permission is None:
        return
    if any(frame["sessionUpdate"] != "tool_call_update" for frame in tools[1:]):
        raise RuntimeError("duplicate fixture tool call")
    if not first or not permission or not tools:
        raise RuntimeError("unexpected fixture tool count or missing permission")
    call = tools[0]
    if not (
        call["sessionUpdate"] == "tool_call"
        and call["title"] == "List files"
        and call["rawInput"] == {}
        and all(frame["toolCallId"] == permission for frame in tools)
    ):
        raise RuntimeError("fixture permission does not match the listing")
    if deny:
        if (
            len(tools) != 2
            or tools[-1].get("status") != "failed"
            or tools[-1].get("locations")
            or tools[-1].get("rawOutput")
            != {
                "status": "error",
                "tool": "list_files",
                "message": "Tool execution cancelled: permission denied by the user",
            }
        ):
            raise RuntimeError("invalid fixture denial")
        return
    if len(tools) != 3:
        raise RuntimeError("unexpected fixture tool count")
    _, progress, done = tools
    if not (
        progress["status"] == "in_progress"
        and done["status"] == "completed"
        and done["rawOutput"]["status"] == "success"
        and done["locations"] == [{"path": "fixture.txt"}]
    ):
        raise RuntimeError("invalid fixture listing")


class Client:
    """One outstanding request and a bounded stream of ordered notifications."""

    def __init__(
        self,
        process: asyncio.subprocess.Process,
        output,
        start: int,
        *,
        deny: bool = False,
        reader: asyncio.ReadTransport | None = None,
    ):
        """Track one process, its evidence stream and its request sequence."""
        self.process = process
        self.output = output
        self.start = start
        self.sequence = 0
        self.deny = deny
        self.reader = reader
        self.permission = None
        self.updates = []

    def record(self, kind: str, **values) -> None:
        """Append one timestamped observation to the agent's JSON Lines file."""
        event = {"elapsed_ns": time.monotonic_ns() - self.start, "kind": kind, **values}
        self.output.write(json.dumps(event) + "\n")
        self.output.flush()

    async def send(self, message: dict) -> None:
        """Write and drain a single JSON-RPC frame."""
        data = json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n"
        self.process.stdin.write(data)
        await self.process.stdin.drain()

    async def fixture_permission(self, message: dict, session: str | None) -> None:
        """Select a one-time response only for the expected fixture listing for the active session."""
        params = message.get("params", {})
        tool = params.get("toolCall", {})
        decision = "reject_once" if self.deny else "allow_once"
        options = [
            option["optionId"]
            for option in params.get("options", [])
            if option.get("kind") == decision
        ]
        if not (
            session
            and message["method"] == "session/request_permission"
            and params.get("sessionId") == session
            and tool.get("title") == "List files"
            and tool.get("kind") == "search"
            and tool.get("status") == "pending"
            and tool.get("rawInput") == {}
            and self.permission is None
            and isinstance(tool.get("toolCallId"), str)
            and tool["toolCallId"]
            and len(options) == 1
            and isinstance(options[0], str)
            and options[0]
            and sum(item.get("optionId") == options[0] for item in params["options"])
            == 1
        ):
            raise RuntimeError("unexpected client capability request")
        self.permission = tool["toolCallId"]
        self.record("fixture_listing", call=self.permission, decision=decision)
        await self.send(
            {
                "id": message["id"],
                "result": {"outcome": {"outcome": "selected", "optionId": options[0]}},
            }
        )

    @contextlib.contextmanager
    def pause_reader(self, request: int):
        """Stop OS pipe reads, including asyncio's background buffering."""
        if self.reader is None or not self.reader.is_reading():
            raise RuntimeError("ACP stdout transport unavailable for pause")
        self.reader.pause_reading()
        try:
            self.record("reader_paused", request=request)
            yield
        finally:
            self.reader.resume_reading()
            self.record("reader_resumed", request=request)

    async def call(
        self, method: str, params: dict, *, pause: float = 0, cancel: bool = False
    ) -> dict:
        """Collect notifications until the matching reply or the event limit."""
        self.updates.clear()
        self.permission = None
        self.sequence += 1
        request = self.sequence
        self.record("request", method=method, request=request)
        async with asyncio.timeout(30):
            with self.pause_reader(request) if pause else contextlib.nullcontext():
                await self.send({"id": request, "method": method, "params": params})
                if cancel:
                    # Exercise the control path even when the client is not reading.
                    await asyncio.sleep(0.025)
                    self.record("cancel", request=request)
                    await self.send(
                        {
                            "method": "session/cancel",
                            "params": {"sessionId": params["sessionId"]},
                        }
                    )
                if pause:
                    await asyncio.sleep(pause)
            received = 0
            for _ in range(10000):
                line = await self.process.stdout.readline()
                if not line:
                    raise RuntimeError("ACP stream closed before response")
                received += len(line)
                if received > 16 * 1024 * 1024:
                    raise RuntimeError("ACP response exceeded byte budget")
                message = json.loads(line)
                if message.get("jsonrpc") != "2.0":
                    raise RuntimeError("unexpected output on ACP stdout")
                self.record("received", message=message, size=len(line))
                if "method" in message:
                    if message["method"] == "session/update":
                        update = message["params"]
                        if (
                            "sessionId" in params
                            and update.get("sessionId") != params["sessionId"]
                        ):
                            raise RuntimeError("notification for another session")
                        self.updates.append(update["update"])
                    if "id" in message:
                        if method != "session/prompt":
                            raise RuntimeError("capability request outside a prompt")
                        await self.fixture_permission(message, params.get("sessionId"))
                    continue
                if message.get("id") != request or "error" in message:
                    raise RuntimeError(f"ACP {method} failed or returned the wrong ID")
                return message["result"]
        raise RuntimeError("ACP response exceeded event budget")

    async def exercise(self, workspace: Path, args, previous: str | None) -> str:
        """Run the requested turns with a fresh or restored ACP session."""
        await self.call("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
        params = {"cwd": str(workspace), "mcpServers": []}
        if previous is None:
            response = await self.call("session/new", params)
            session = response.get("sessionId")
            if not isinstance(session, str) or not session:
                raise RuntimeError("missing session identity")
        else:
            session = previous
            await self.call("session/load", {**params, "sessionId": session})
            if any(
                update["sessionUpdate"] in {"tool_call", "tool_call_update"}
                for update in self.updates
            ):
                raise RuntimeError("unexpected tool activity while loading session")
        prompts = ("Reply with a short greeting.", "Repeat the greeting.")
        turns = range(2)
        if args.restart:
            turns = range(1) if previous is None else range(1, 2)
        for turn in turns:
            text = prompts[turn]
            result = await self.call(
                "session/prompt",
                {
                    "sessionId": session,
                    "prompt": [{"type": "text", "text": text}],
                },
                pause=args.pause,
                cancel=args.cancel and turn == 0,
            )
            completed = time.monotonic()
            expected = "cancelled" if args.cancel and turn == 0 else "end_turn"
            if result.get("stopReason") != expected:
                raise RuntimeError("ACP turn did not complete")
            if expected == "end_turn":
                validate_turn(
                    self.updates,
                    first=turn == 0 or args.cancel,
                    permission=self.permission,
                    deny=self.deny,
                )
            for delay in (0, 1, 5, 30, 60) if args.idle and not turn else (0,):
                await asyncio.sleep(max(0, completed + delay - time.monotonic()))
                self.record(
                    "sample", turn=turn, delay=delay, **process_sample(self.process.pid)
                )
        return session


async def run_agent(binary: Path, provider: Provider, output: Path, args):
    """Isolate one agent and reap its process group on failure."""
    with tempfile.TemporaryDirectory() as directory, output.open("x") as evidence:
        root = Path(directory)
        workspace = root / "workspace"
        workspace.mkdir()
        (workspace / "fixture.txt").write_text("Synthetic ACP replay fixture.\n")
        env = {
            "HOME": directory,
            "PATH": os.defpath,
            "OPENAI_API_KEY": "offline-fixture",
            "OPENAI_BASE_URL": provider.base_url,
            "NO_PROXY": "127.0.0.1,localhost",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "HTTP_PROXY": "http://127.0.0.1:1",
            "NO_COLOR": "1",
        }
        if args.workers:
            env["TOKIO_WORKER_THREADS"] = str(args.workers)
        start = time.monotonic_ns()
        session = await run_process(binary, workspace, env, evidence, start, args)
        if args.restart:
            await run_process(binary, workspace, env, evidence, start, args, session)


async def run_process(binary, workspace, env, evidence, start, args, previous=None):
    """Require a clean exit before a replacement process can access this archive."""
    loop = asyncio.get_running_loop()
    transport, protocol = await loop.subprocess_exec(
        lambda: asyncio.subprocess.SubprocessStreamProtocol(
            limit=1024 * 1024, loop=loop
        ),
        str(binary),
        "--provider",
        "openai",
        "--model",
        "gpt-4",
        "-c",
        "acp.enabled=true",
        "-c",
        "acp.zed.enabled=true",
        "acp",
        "standard",
        cwd=workspace,
        env=env,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
        start_new_session=True,
    )
    process = asyncio.subprocess.Process(transport, protocol, loop)
    client = Client(
        process, evidence, start, deny=args.deny, reader=transport.get_pipe_transport(1)
    )
    try:
        session = await client.exercise(workspace, args, previous)
        process.stdin.close()
        async with asyncio.timeout(5):
            if await process.wait() != 0:
                raise RuntimeError("unclean ACP exit")
        client.record("restart" if args.restart and previous is None else "complete")
    finally:
        if process.returncode is None:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            async with asyncio.timeout(5):
                await process.communicate()
    return session


async def main():
    """Launch a bounded group of agents against the local provider."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--agents", type=int, choices=[1, 10, 50], default=1)
    parser.add_argument("--workers", type=int, choices=[1, 2])
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument(
        "--restart",
        action="store_true",
        help="reload the archive in a fresh process before turn two",
    )
    scenario.add_argument("--cancel", action="store_true")
    scenario.add_argument(
        "--deny", action="store_true", help="deny the fixture listing once"
    )
    parser.add_argument("--idle", action="store_true")
    parser.add_argument("--pause", type=float, default=0)
    parser.add_argument(
        "--guarded",
        action="store_true",
        help="enforce the registered Linux scope limits",
    )
    args = parser.parse_args()
    if not 0 <= args.pause <= 10:
        parser.error("reader pause must be between 0 and 10 seconds")
    args.output.mkdir(mode=0o700)
    guard = (
        watch(args.binary, args.output) if args.guarded else contextlib.nullcontext()
    )
    async with guard:
        with local_provider() as provider:
            async with asyncio.TaskGroup() as group:
                for index in range(args.agents):
                    group.create_task(
                        run_agent(
                            args.binary.resolve(strict=True),
                            provider,
                            args.output / f"agent-{index}.jsonl",
                            args,
                        )
                    )


if __name__ == "__main__":
    asyncio.run(main())
