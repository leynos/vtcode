"""Exercise byte framing, unsolicited notifications and terminal failures."""

import asyncio
import io
import json
import os
import time
import unittest
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock

from replay import Client, process_sample, validate_turn


class ClientTests(unittest.IsolatedAsyncioTestCase):
    """Exercise bounded replies, approval scope and cancellation."""

    def setUp(self):
        """Prepare an isolated in-memory client for each protocol case."""
        self.stream = asyncio.StreamReader()
        self.stdin = SimpleNamespace(write=Mock(), drain=AsyncMock())
        self.log = io.StringIO()
        self.client = Client(
            SimpleNamespace(stdout=self.stream, stdin=self.stdin),
            self.log,
            time.monotonic_ns(),
        )

    def emit(self, **fields):
        """Queue a fixture response for the client reader."""
        data = json.dumps({"jsonrpc": "2.0", **fields}).encode() + b"\n"
        self.stream.feed_data(data)

    async def test_records_notifications_before_completion(self):
        """Check records notifications before completion."""
        self.emit(method="session/update", params={"update": {"content": "hi"}})
        self.emit(id=1, result={"stopReason": "end_turn"})
        result = await self.client.call("session/prompt", {})
        self.assertEqual(result["stopReason"], "end_turn")
        request, update, done = map(json.loads, self.log.getvalue().splitlines())
        self.assertEqual(request["request"], done["message"]["id"])
        self.assertEqual(update["message"]["method"], "session/update")
        self.assertLessEqual(update["elapsed_ns"], done["elapsed_ns"])

    async def test_cancel_first_turn_without_waiting_for_output(self):
        """Check cancel first turn without waiting for output."""
        self.emit(id=1, result={"stopReason": "cancelled"})
        await self.client.call("session/prompt", {"sessionId": "one"}, cancel=True)
        request, notification = [
            json.loads(call.args[0]) for call in self.stdin.write.call_args_list
        ]
        self.assertEqual(request["id"], 1)
        self.assertEqual(
            notification,
            {
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": "one"},
            },
        )

    async def test_cancel_writes_while_pipe_reads_are_stopped(self):
        """Send both messages before resuming a real pipe transport."""
        read_fd, write_fd = os.pipe()
        loop = asyncio.get_running_loop()
        transport, _ = await loop.connect_read_pipe(
            lambda: asyncio.StreamReaderProtocol(self.stream),
            os.fdopen(read_fd, "rb"),
        )
        self.client.reader = transport
        try:

            def on_write(payload):
                """Reply to the cancellation while the transport is paused."""
                self.assertFalse(transport.is_reading())
                if json.loads(payload)["method"] == "session/cancel":
                    os.write(
                        write_fd,
                        b'{"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}}\n',
                    )

            self.stdin.write.side_effect = on_write
            result = await self.client.call(
                "session/prompt", {"sessionId": "one"}, pause=0.001, cancel=True
            )
            self.assertEqual(result["stopReason"], "cancelled")
            self.assertTrue(transport.is_reading())
            self.assertEqual(
                [json.loads(row)["kind"] for row in self.log.getvalue().splitlines()],
                ["request", "reader_paused", "cancel", "reader_resumed", "received"],
            )
        finally:
            transport.close()
            os.close(write_fd)

    async def test_failed_write_resumes_reader(self):
        """Allow cleanup to drain the pipe after a failed prompt."""
        reader = self.client.reader = Mock()
        self.stdin.drain.side_effect = BrokenPipeError
        with self.assertRaises(BrokenPipeError):
            await self.client.call("session/prompt", {}, pause=1)
        reader.resume_reading.assert_called_once_with()

    async def test_fixture_permission_is_scoped_to_empty_listing(self):
        """Check fixture permission is scoped to empty listing."""
        params = {
            "sessionId": "test",
            "toolCall": {
                "title": "List files",
                "kind": "search",
                "rawInput": {},
                "status": "pending",
                "toolCallId": "a",
            },
            "options": [{"kind": "allow_once", "optionId": "only-this-time"}],
        }
        self.emit(id="permission", method="session/request_permission", params=params)
        self.emit(id=1, result={"stopReason": "end_turn"})
        await self.client.call("session/prompt", {"sessionId": "test"})
        response = json.loads(self.stdin.write.call_args.args[0])
        self.assertEqual(
            response["result"]["outcome"],
            {"outcome": "selected", "optionId": "only-this-time"},
        )
        params["options"].append({"kind": "reject_once", "optionId": "only-this-time"})
        self.emit(id="ambiguous", method="session/request_permission", params=params)
        with self.assertRaisesRegex(RuntimeError, "capability"):
            await self.client.call("session/prompt", {"sessionId": "test"})
        params["options"].pop()
        params["toolCall"]["rawInput"] = {"path": ".."}
        self.emit(id="another", method="session/request_permission", params=params)
        with self.assertRaisesRegex(RuntimeError, "capability"):
            await self.client.call("session/prompt", {"sessionId": "test"})

    async def test_no_permissions_during_load(self):
        """Refuse capability requests before the resumed prompt."""
        self.emit(id="early", method="session/request_permission", params={})
        with self.assertRaisesRegex(RuntimeError, "outside a prompt"):
            await self.client.call("session/load", {"sessionId": "saved"})
        self.stdin.write.assert_called_once()

    async def test_failed_load_never_starts_a_fresh_session(self):
        """A failed archive restore must stop before the second prompt."""
        self.emit(id=1, result={})
        self.emit(id=2, error={"code": -32603})
        with self.assertRaisesRegex(RuntimeError, "session/load failed"):
            await self.client.exercise(
                "/fixture", SimpleNamespace(restart=True), "saved"
            )
        requests = [
            json.loads(call.args[0]) for call in self.stdin.write.call_args_list
        ]
        self.assertEqual(
            [request["method"] for request in requests], ["initialize", "session/load"]
        )
        self.assertEqual(requests[1]["params"]["sessionId"], "saved")
        self.assertEqual(requests[1]["params"]["cwd"], "/fixture")

    async def test_no_implicit_permission_response(self):
        """Check no implicit permission response."""
        self.emit(id=1, method="session/request_permission", params={})
        with self.assertRaisesRegex(RuntimeError, "capability"):
            await self.client.call("session/prompt", {})
        self.stdin.write.assert_called_once()

    async def test_rejects_partial_success(self):
        """Check rejects partial success."""
        self.emit(method="session/update", params={"update": {}})
        self.stream.feed_eof()
        with self.assertRaisesRegex(RuntimeError, "closed"):
            await self.client.call("session/prompt", {})

    async def test_rejects_wrong_response(self):
        """Check rejects wrong response."""
        self.emit(id=2, result={})
        with self.assertRaisesRegex(RuntimeError, "wrong ID"):
            await self.client.call("initialize", {})

    def test_separate_process_samples(self):
        """Check separate process samples."""
        sample = process_sample(os.getpid())
        self.assertGreaterEqual(sample["threads"], 1)
        self.assertGreater(sample["ticks_per_second"], 0)
        if "smaps_unavailable" not in sample:
            self.assertGreater(sample["rss_kib"], 0)
            self.assertGreater(sample["pss_kib"], 0)


class TranscriptTests(unittest.TestCase):
    """Check semantic equality independently of chunk boundaries."""

    def test_rechunked_answer_and_truncation(self):
        """Check rechunked answer and truncation."""
        frames = [
            {"sessionUpdate": "agent_message_chunk", "content": {"text": part}}
            for part in ("Based on the tool ", "results, here is the answer. ")
        ]
        validate_turn(frames, first=False)
        with self.assertRaisesRegex(RuntimeError, "fixture answer"):
            validate_turn(frames[:1], first=False)
        with self.assertRaisesRegex(RuntimeError, "tool count"):
            validate_turn(frames, first=True)

    def test_denied_listing_requires_one_correlated_failure(self):
        """Reject execution, unapproved listings and unrelated errors."""
        call = {
            "sessionUpdate": "tool_call",
            "title": "List files",
            "rawInput": {},
            "toolCallId": "a",
        }
        failure = {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "a",
            "status": "failed",
            "rawOutput": {
                "status": "error",
                "tool": "list_files",
                "message": "Tool execution cancelled: permission denied by the user",
            },
        }
        answer = {
            "sessionUpdate": "agent_message_chunk",
            "content": {"text": "Based on the tool results, here is the answer. "},
        }
        frames = [call, failure, answer]
        validate_turn(frames, first=True, permission="a", deny=True)
        for result in (
            {"status": "completed"},
            {"toolCallId": "other"},
            {"sessionUpdate": "tool_call"},
            {"locations": [{"path": "fixture.txt"}]},
            {"rawOutput": {"status": "error"}},
        ):
            with self.subTest(result=result), self.assertRaises(RuntimeError):
                validate_turn(
                    [call, failure | result, answer],
                    first=True,
                    permission="a",
                    deny=True,
                )
        with self.assertRaises(RuntimeError):
            validate_turn(frames, first=True, deny=True)
        with self.assertRaises(RuntimeError):
            validate_turn(frames, first=True, permission="a")
