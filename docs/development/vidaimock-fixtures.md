# VidaiMock Chat and Responses scenarios

The Chat Completions fixtures drive the Arli ACP probe with VidaiMock 0.3.1.
The baseline stream in
[`arli_chat_stream.json`](../../tests/fixtures/vidaimock/arli_chat_stream.json)
and
[`templates/arli/captured_stream.j2`](../../tests/fixtures/vidaimock/templates/arli/captured_stream.j2)
comes from a sanitized mitmproxy reverse-proxy capture. It retains response
timing and SSE frames; request headers and the request body were removed.

## Run the probe

Use the official ACP Rust SDK as the client harness. These instructions require
a separate checkout of `diapason-arli-toolcall-fixture` and VidaiMock 0.3.1 on
`PATH`. Set `DIAPASON_FIXTURE_REPO` to that checkout and `DIAPASON_FIXTURES` to
this repository's fixture directory, adjusting both example paths to match your
checkouts. Start the mock from the fixture repository with the scenario you
want and the provider/template directory in this directory:

```bash
DIAPASON_FIXTURE_REPO=/path/to/diapason-arli-toolcall-fixture
DIAPASON_FIXTURES=/path/to/diapason/tests/fixtures/vidaimock
cd "$DIAPASON_FIXTURE_REPO"
VIDAIMOCK_ISOLATED=true vidaimock \
  --config "$DIAPASON_FIXTURES/scenarios/success.toml" \
  --config-dir "$DIAPASON_FIXTURES"
```

The captured replay route is defined in
[`providers/arli-replay.yaml`](../../tests/fixtures/vidaimock/providers/arli-replay.yaml).
The separate
[`providers/arli-physics.yaml`](../../tests/fixtures/vidaimock/providers/arli-physics.yaml)
route generates four distinct content chunks at
`/v1/physics/chat/completions`; it exists so VidaiMock applies latency,
trickle, and disconnect behaviour to actual model frames rather than to an
already-rendered capture.

Issue 21 uses three fixtures to check child planning and recovery.

- [`planner-response-sanitized.json`](../../tests/fixtures/vidaimock/planner-response-sanitized.json)
  is a sanitized, structurally valid success response derived from the supplied
  capture. It is not the historical failing response.
- [`planner-response-empty.json`](../../tests/fixtures/vidaimock/planner-response-empty.json),
  the malformed scenario, and the provider-drop scenario deliberately exercise
  empty content, invalid transport JSON, and provider failure.
- [`providers/child-single-physics.yaml`](../../tests/fixtures/vidaimock/providers/child-single-physics.yaml)
  serves one minimal buffered child response at
  `/v1/child-single/chat/completions`. Its request count can prove that a
  delegated child does not issue an optional planner request before executing
  its single task.

The
[`providers/responses-physics.yaml`](../../tests/fixtures/vidaimock/providers/responses-physics.yaml)
route uses VidaiMock 0.3.1 to apply the same deterministic scenarios to OpenAI
Responses SSE frames at `/v1/responses-physics/responses`. VidaiMock extracts
the stream source from the structured Responses `output` array, while the raw
lifecycle templates emit typed output-text events followed by reasoning and
terminal usage. This lets ACP tests distinguish the Responses wire path from
Chat Completions without a Chat-shaped tokenizer shim.

The
[`providers/responses-function-remap.yaml`](../../tests/fixtures/vidaimock/providers/responses-function-remap.yaml)
route is the issue 35 physics mutation. It preserves the sanitized Friendli
capture's differing streamed and terminal function-call IDs, but changes the
captured `fixture_echo({"text":"OK"})` call to the built-in, read-only
`list_files({"path":""})` tool so ACP can safely prove one terminal execution.
This is a mutation rather than an exact replay; the
[`function-response.sse`](../../tests/fixtures/friendli/issue35/function-response.sse)
capture supplies exact-replay coverage through WireMock.

The
[`providers/responses-physics-truncated.yaml`](../../tests/fixtures/vidaimock/providers/responses-physics-truncated.yaml)
route deliberately omits the stop lifecycle at
`/v1/responses-physics-truncated/responses`. It produces real paced Responses
deltas and then a clean EOF without `response.completed`, giving the ACP tests
a deterministic visible-prefix truncation. VidaiMock's percentage disconnect
fault is evaluated before every frame, so a 100% setting may disconnect before
the first visible delta and is not suitable for this assertion.

From the Diapason checkout, run the ignored adapter physics tests explicitly:

```bash
cargo nextest run --run-ignored ignored-only \
  -p diapason-llm vidaimock_

cargo nextest run --run-ignored ignored-only \
  -p diapason-acp vidaimock_
```

The `diapason-llm` Chat and `diapason-acp` Responses tests require VidaiMock
0.3.1. Each test checks that version on `PATH`, binds the mock to an ephemeral
localhost port, and terminates the child process after the scenario.

The issue 164 regression uses the
[provider fixture](../../tests/fixtures/vidaimock/providers/issue164-active-prompt.yaml)
and the
[active-prompt response template](../../tests/fixtures/vidaimock/templates/issue164/active_prompt.json.j2)
through the in-repository ACP duplex harness. It submits a long task,
completes twelve read-only tool exchanges, and checks the exact task in HTTP
requests after repeated automatic local compaction and a fresh runtime's
`session/load`. The observation text exceeds the old 20,000-token continuity
allowance; the test checks its BPE token estimate. Summary requests must
contain actual task and work history. A recording proxy adds deterministic
sequence headers; all task and summary responses still come from isolated
VidaiMock. This regression accepts VidaiMock 0.3.1 and 0.4.0 on `PATH`.

```bash
cargo nextest run -p diapason-acp --run-ignored only \
  vidaimock_preserves_complete_task_across_repeated_auto_compaction_and_reload
```

All scenario files use VidaiMock's exact configuration sections and keys:

```toml
[latency]
mode = "realistic"
base_ms = 0
jitter_pct = 0.0

[chaos]
enabled = false
drop_pct = 0.0
malformed_pct = 0.0
trickle_ms = 0
disconnect_pct = 0.0
```

VidaiMock 0.3.1 interprets the chaos percentages as values from `0.0` to
`100.0`; deterministic scenarios therefore use `100.0`. The success scenario
uses the captured 2,189 ms TTFT. The delayed-first-token and trickled-stream
scenarios isolate first-token latency and inter-frame pacing; the remaining
scenarios exercise parser and recovery paths.

Connection refusal is tested by pointing the ACP client at an unopened port; it
is not a VidaiMock scenario. To test repeated provider `500` responses and
recovery, keep the ACP connection alive, restart VidaiMock on the same port with
`provider-drop-500.toml`, then restart it again with `success.toml` and send
the next prompt.

| Scenario              | File                                                                                                | Deterministic behaviour                   |
| --------------------- | --------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| Success               | [`success.toml`](../../tests/fixtures/vidaimock/scenarios/success.toml)                             | Captured 2,189 ms TTFT.                   |
| Delayed first token   | [`delayed-first-token.toml`](../../tests/fixtures/vidaimock/scenarios/delayed-first-token.toml)     | Adds a fixed first-token delay.           |
| Trickled stream       | [`trickled-stream.toml`](../../tests/fixtures/vidaimock/scenarios/trickled-stream.toml)             | Spaces stream chunks by a fixed interval. |
| Mid-stream disconnect | [`mid-stream-disconnect.toml`](../../tests/fixtures/vidaimock/scenarios/mid-stream-disconnect.toml) | Disconnects every streaming response.     |
| Provider drop / `500` | [`provider-drop-500.toml`](../../tests/fixtures/vidaimock/scenarios/provider-drop-500.toml)         | Returns a `500` for every request.        |
| Malformed response    | [`malformed-response.toml`](../../tests/fixtures/vidaimock/scenarios/malformed-response.toml)       | Returns malformed JSON for every request. |
