"""Check VidaiMock framing, latency, pacing, usage and tool termination."""

import json
import time
import unittest

from provider import local_provider


class ProviderPhysics(unittest.TestCase):
    """Check the mock's stream timing and tool-result behaviour."""
    def test_stream_delays_first_content_and_paces_frames(self):
        """Check stream delays first content and paces frames."""
        with local_provider() as provider:
            body = {
                "messages": [{"role": "user", "content": "Read fixture"}],
                "stream": True,
                "stream_options": {"include_usage": True},
            }
            started = time.monotonic()
            frames = []
            with provider.request(
                body, **{"X-Vidai-Latency": "80", "X-Vidai-Chaos-Trickle": "25"}
            ) as response:
                self.assertEqual(
                    response.headers.get_content_type(), "text/event-stream"
                )
                for line in response:
                    if line.strip():
                        self.assertTrue(line.startswith(b"data: "))
                        frames.append((time.monotonic() - started, line[6:].strip()))
            self.assertEqual(frames[-1][1], b"[DONE]")
            chunks = [json.loads(payload) for _, payload in frames[:-1]]
            self.assertEqual(chunks[-1]["choices"], [])
            usage = chunks[-1]["usage"]
            self.assertEqual(
                usage["total_tokens"],
                usage["prompt_tokens"] + usage["completion_tokens"],
            )
            self.assertEqual(chunks[-2]["choices"][0]["finish_reason"], "stop")
            content = [
                (frames[i][0], chunk["choices"][0]["delta"]["content"])
                for i, chunk in enumerate(chunks[:-2])
                if chunk["choices"][0]["delta"].get("content")
            ]
            self.assertGreaterEqual(len(content), 3)
            self.assertGreaterEqual(content[0][0], 0.075)
            self.assertGreaterEqual(
                content[-1][0] - content[0][0], 0.020 * (len(content) - 1)
            )

    def test_retained_tool_result_terminates_the_loop(self):
        """Check retained tool result terminates the loop."""
        with local_provider() as provider:
            messages = [{"role": "user", "content": "Read fixture"}]
            body = {
                "messages": messages,
                "tools": [
                    {
                        "type": "function",
                        "function": {
                            "name": "read_file",
                            "parameters": {"type": "object", "properties": {}},
                        },
                    }
                ],
            }
            with provider.request(body) as response:
                first = json.load(response)["choices"][0]
            self.assertEqual(first["finish_reason"], "tool_calls")
            (call,) = first["message"]["tool_calls"]
            self.assertEqual(call["function"]["name"], "read_file")
            messages.extend(
                [
                    first["message"],
                    {
                        "role": "tool",
                        "tool_call_id": call["id"],
                        "content": "fixture",
                    },
                ]
            )
            with provider.request(body) as response:
                last = json.load(response)["choices"][0]
            self.assertEqual(last["finish_reason"], "stop")
            self.assertTrue(last["message"]["content"])
            self.assertFalse(last["message"].get("tool_calls"))
