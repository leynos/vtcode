# Responses transport hardening

Custom providers with `api_format = "openai-responses"` use the Responses wire
format, including when launched through ACP. This setting does not imply
WebSocket support. The ordinary ACP path uses HTTP server-sent events (SSE);
the optional buffered WebSocket transport has a separate continuation cache.

## Stream event contract and module boundaries

`LLMStreamEvent` is the public provider-stream enum. The tool-progress variants
are `ToolCallStart { call_id, name }` and `ToolCallDelta { call_id, delta }`;
they carry provider-declared progress and are never authorization to execute a
call. `NormalizedStreamEvent` mirrors them so core consumers keep one shape, and
`LLMStreamEvent::into_normalized` is the single mapping used by every
provider. The enum is not `#[non_exhaustive]`, so adding a variant is a
compile-time change for downstream matches; `tests/compile_time_api.rs`
compiles an external consumer of both variants through trybuild.

The shared Responses implementation is split by responsibility:

| Module                                    | Responsibility                                                                             |
| ----------------------------------------- | ------------------------------------------------------------------------------------------ |
| `responses_wire`                          | Transport-only SSE framing over arbitrary byte chunks; no event semantics.                 |
| `responses_adapter`                       | Maps wire payloads to `ResponsesStreamEvent` values.                                       |
| `responses_reconciler`                    | Transport-independent item identity, lifecycle, and reasoning/tool-input state.            |
| `responses_stream`                        | Per-stream orchestration: sequence admission, terminal handling, merge, and normalization. |
| `responses_tool_call_remap`               | Unique semantic function-call ID correlation when explicitly enabled.                      |
| `responses_tool_calls`                    | Shared strict and fabricated-ID pairing for both decoder paths.                            |
| `responses_usage`, `responses_validation` | Checked usage conversion and completed-response validation.                                |

Both the ACP legacy `provider.stream` path and the core normalized processor
use the same reconciler and validation helpers rather than parallel
implementations.

`responses_wire` retains at most 8 MiB of an unterminated frame between `push`
calls. A peer that never sends a frame delimiter is rejected as an invalid
payload and the retained bytes are discarded, so an external endpoint cannot
grow the read buffer without bound.

## Completion and replay boundaries

A stream is successful only after a valid `response.completed` event.
Connection EOF, truncated JSON and `response.incomplete` are not successful
completion. Incomplete responses retain the provider's diagnostic reason. ACP
preserves partial visible output in its incomplete checkpoint and does not
retry the generation after output has become visible. A subsequent prompt can
continue from the checkpoint; it must not automatically replay a possibly
mutating tool call.

Reasoning done events contain aggregate text, not another delta. Reconciliation
preserves repeated legitimate deltas while avoiding a second copy of their
aggregate. Function and raw custom-tool input streams receive the same
incremental treatment, but incomplete tool arguments are never permission to
execute a tool. Execution still requires the completed response. If that
response has an empty output array, a function call requires a matching
argument or item completion snapshot with complete JSON. Argument deltas alone
cannot authorize recovery, even if they parse as JSON. A non-empty completed
output can supply arguments absent from the stream, while an explicit streamed
`{}` is checked against the completed input. ACP reports a fixed compatibility
hint for incomplete recovery or rejected opt-in ID remapping. The hint excludes
provider payloads and call identifiers.

ACP publishes partial tool input as a standard pending tool preview with an
explicit “not executed” label. Preview IDs are distinct from execution IDs and
their displayed input is capped at 8,192 characters. Preview updates are
advisory and best effort: a provider failure or cancellation attempts to close
the preview as failed, and provider completion attempts to close it as
complete, but a terminal update can be lost if the client disconnects. Preview
text is never inserted into assistant messages or durable executable tool-call
history, and no preview state authorizes execution.

Events with sequence numbers are admitted only when strictly newer than the
last admitted sequence number. Duplicate and stale frames are ignored;
unsequenced compatible-provider events retain wire order. Terminal states are
absorbing. Text equality alone never establishes that an event is a duplicate.
Conflicting call/item/index aliases are errors rather than an opportunity to
combine two calls. Reasoning tracks distinguish summary/content parts within an
output item.

Compatible endpoints may emit `response.reasoning_part.added` and
`response.reasoning_part.done` with a nested `reasoning_text` part. VTCode
reconciles its text as a snapshot, preserving an initial nonempty prefix and
avoiding duplicate done text. Missing or malformed parts remain errors; this
does not make unknown event names silently acceptable. The fixture shape
follows the
[vLLM Responses protocol](https://docs.vllm.ai/en/v0.23.0/api/vllm/entrypoints/openai/responses/protocol/).

## Usage and request compatibility

Missing or null `usage` remains absent. A present usage object must provide
unsigned, representable input and output counts. VTCode's normalized counters
are 32-bit; malformed or overflowing counts produce a provider error rather
than silently becoming zero. An omitted total is derived by checked addition.
Optional reasoning and cached-input counts remain optional, and measured zero
is distinct from missing data. Both Responses streaming paths and buffered
parsing use the same checked conversion.

Raw custom-tool definitions omit an absent or null `format`. An explicit format
remains unchanged. Tool-call history preserves raw input bytes and function
JSON strings, and pairs outputs with their original call IDs.

## WebSocket cancellation

An in-flight exchange owns its socket. Cancelling its future drops the socket
and invalidates continuation, so the next turn cannot consume abandoned
response events. Only a completed exchange returns a socket to the cache. After
output has begun, a WebSocket failure cannot reconnect or silently fall back to
HTTP. Pre-output recovery remains available for supported errors. Continuation
is provider-instance-local and requires compatible model, instructions, tools
and history.

## Observability

Both Responses streaming paths report exactly one terminal outcome per attempt
through `shared::responses_observability`. The vocabulary is closed —
`Completed`, `Incomplete`, `MissingFinalResponse`, `MalformedEvent`,
`ReconciliationFailed`, `FinalResponseInvalid`, `MetadataInvalid`,
`ToolCallReconciliationFailed`, `ProviderFailure`, `TransportFailure`, and
`Abandoned` — and each record carries only the stream path (`shared`/`legacy`),
the provider name, and one outcome. Response text, tool arguments, request
identifiers, and provider diagnostics are never exported.

`responses_stream_metrics()` snapshots process-wide counters keyed by
`(path, outcome)`. The first terminal observation wins, so an early error that
later propagates is not counted twice, and a stream dropped before any terminal
outcome is recorded once as `Abandoned`. `ProcessResponsesTelemetry` also emits
one `diapason::llm::responses::stream` tracing record with the coarse `outcome`
(`completed`/`rejected`/`abandoned`) and a fixed `error_category`. Tests inject
a `ResponsesTelemetrySink` instead of mutating process state.

WebSocket recovery adds two counters to `responses_websocket_metrics()`:
`replay_prohibited_total` increments when a post-output failure forbids replay,
and `http_fallback_total` increments when a pre-output failure falls back to
HTTP. The fallback tracing record includes a bounded `error_category` derived
from `ErrorCategory` and never the provider message. Both recovery paths are
reported through a narrow `ResponsesRecoveryTelemetry` port: the process-wide
implementation stays in `responses_observability`, tests record into a local
sink instead of mutating global state, and the production sink is injected at
the request orchestration boundary.

These counters reach production telemetry through the core metrics collector.
`MetricsCollector::get_responses_stream_metrics()` returns the current snapshot
directly, the metrics summary JSON includes it as `responses_stream`, and the
Prometheus rendering exports `diapason_responses_stream_outcomes_total`
labelled by `path` and `outcome`, alongside
`diapason_responses_websocket_replay_prohibited_total` and
`diapason_responses_websocket_http_fallback_total`. Collection flows through the
`ResponsesMetricsSource` port, so `crate::metrics` never names a provider type;
`llm::responses_metrics::ProcessResponsesMetricsSource` is the production
adapter, and each snapshot reads the live atomics rather than caching a value.
Label cardinality is bounded by the closed path and outcome vocabulary.
`MetricsCollector::with_admission_metrics_source` keeps a zero Responses source
for deterministic tests; use `with_responses_metrics_source` to supply a
recorded snapshot. Production composition must use `MetricsCollector::new()`,
which installs both live provider sources; the `ToolRegistry` builder — the
collector the ACP agent exposes as its recovery metrics — is one such call
site, and a registry-level regression asserts that a recorded outcome and the
live WebSocket recovery values appear in its snapshot.

Operators read the counters through two paths. The ACP agent calls
`MetricsCollector::emit_responses_stream_metrics()` once per prompt turn,
including a failed attempt, which emits one
`diapason::metrics::responses_stream` debug record carrying the per-path
`(outcome, total)` series and the two WebSocket counters; collect it by
enabling that target in `RUST_LOG`. Hosts that embed the collector can instead
call `get_responses_stream_metrics()`, `export_json()`, or
`export_prometheus()` directly, for example from a monitoring endpoint they
own. VTCode itself does not run a Prometheus scraper: the exposition is an
in-process interface, the counts are process-wide and monotonic rather than per
session, and a process that exits without a final prompt turn emits no last
record.

## Compatible-provider function-call IDs

Responses providers should keep a function call's streamed `call_id` in the
terminal `response.completed` item. Diapason rejects a mismatched ID by
default. This prevents a terminal call from being correlated with the wrong
streamed arguments and ensures that no call becomes executable before final
reconciliation succeeds.

For a custom provider known to rewrite function-call IDs, set
`responses_allow_function_call_id_remap = true` on its `[[custom_providers]]`
entry or exact model profile. Put the entry in user configuration or a file
selected with `--config`; repository workspace and project configuration cannot
activate non-empty `custom_providers`. The compatibility mode accepts only a
one-to-one match between unmatched ordinary function calls with the same
non-empty name and equal, complete strict JSON arguments. It rejects duplicate
IDs, duplicate semantic payloads, partial JSON, missing calls, contradictory
calls and custom/freeform calls. Exact IDs are matched first, and accepted
calls retain the terminal ID.

Keep the capability absent or `false` for providers that preserve IDs. An
explicit model-profile `false` overrides a provider-level `true`.

## Verification boundaries

The tests distinguish the legacy `provider.stream` path used by ACP from the
normalized processor used by the core runtime. Passing a generic OpenResponses
compliance test is not evidence that either wire decoder works.

Unit regressions cover reasoning reconciliation, missing completion, incomplete
diagnostics, optional tool format and checked usage. Property tests exercise
network-byte partitions, lifecycle/call histories, numeric boundaries and
tool-call/history round trips. Scripted WebSocket tests exercise recovery,
cancellation during a pending read and rejection of replay after output.

Responses-specific ACP tests use the official Rust ACP client, the real custom
provider router and the `/responses` endpoint. They observe session updates,
retry notices, partial checkpoints and continuation rather than testing only an
HTTP decoder. VidaiMock physics fixtures use Responses start/chunk/stop
templates, with a gateway only for faults or headers the pinned mock cannot
express. Deterministic clock tests and physical pacing are complementary:
neither substitutes for the other.

Bounded Kani checks exercise a deterministic reducer used by production code,
not a second implementation written solely for proofs. The proof bounds and
unwind checks are part of its contract; they do not prove arbitrary Tokio
scheduling, network behaviour or unbounded session histories. Use
[rust-prover-tools](https://github.com/leynos/rust-prover-tools) to check the
pinned verifier version before running the narrow proof harness. Mutation
witnesses must demonstrate that the new properties and proofs reject broken
production behaviour.

### Running the proofs

The pinned version lives in `tools/kani/VERSION` (currently `0.67.0`). The
proof harness is a standalone package at
`tools/kani/responses-reducer/Cargo.toml` whose `[lib] path` points at the
production module,
`crates/codegen/diapason-llm/src/providers/shared/responses_reconciler.rs`; it
is not a copy. From the repository root:

```sh
scripts/verify-responses-state-kani.sh
```

The script verifies the toolchain with `prover-tools kani check-version`, then
runs each named harness with
`cargo kani --manifest-path
tools/kani/responses-reducer/Cargo.toml --lib --harness <name>`.
Unwind checks stay enabled; do not pass `--no-unwinding-checks`. The proofs
are not part of the ordinary `make test` gate because they need the pinned
verifier.

Formal checks target the production decision functions, not the entire heap
representation. Lifecycle admission covers six events. Identity lookup uses two
fixed registered calls and symbolic query classes: exact or partial matches,
unknown identities, conflicting aliases and missing keys. A separate base-case
check exercises production capture of two calls. Snapshot checks exercise the
actual reconciliation helper over representative prefix relations; reasoning
identity checks cover output/part-index separation.

Payload append, arbitrary alias enrichment, registration histories and the
allocating `announced_custom_tool_calls()` / `completed_custom_tool_calls()`
projections remain unit/property-test obligations, not formal claims.
Proof-local values may be forgotten after all assertions: allocator teardown is
outside this state contract. No allocator growth-policy assumption or modified
pointer encoding is required.

Run the harnesses with Kani 0.67.0 and safety/unwind checks enabled. Routing
uses an unwind bound of 64 to include bytewise comparison of its full
diagnostic strings; the bound is not a claim of 64-call coverage.

The following mutation groups are the reproducible witnesses a change must
reject before it is accepted; restore production code before running ordinary
gates:

| Production fault                                      | Property/proof obligation exercised               |
| ----------------------------------------------------- | ------------------------------------------------- |
| Ignore changed continuation model                     | WebSocket context isolation property              |
| Serialize a custom output as a function output        | Tool-history round-trip property                  |
| Cast oversized counters or wrap their sum             | Both usage properties                             |
| Prepend decoded SSE frames                            | Both byte-partition/framing properties            |
| Admit an equal sequence or post-terminal event        | Sequence and terminal properties; lifecycle proof |
| Route a matched call to slot zero                     | Interleaved payload property                      |
| Bypass conflicting item aliases                       | Alias-conflict property; routing proof            |
| Append a complete snapshot again or accept divergence | Three reasoning properties; snapshot proof        |
| Ignore reasoning output index                         | Reasoning-index proof                             |
| Replace a captured call name                          | Two-call capture proof                            |
| Prefer stale final input over longer streamed input   | Final-input preference proof                      |

Run results belong in the pull request or release notes, not in this working
contract. Live Friendli compatibility is checked separately; offline
verification alone does not establish provider support.

## Live compatible-provider checks

Live checks are opt-in and use synthetic prompts with explicit token budgets.
Never record authorization headers, key-file contents or workspace documents in
replay fixtures. Record the model, endpoint, event vocabulary, terminal status
and reported usage, and distinguish actual measurements from pricing estimates.
Keep a working Chat profile alongside an experimental Responses profile until
model-specific compatibility has been demonstrated.

The ignored `friendli_responses_bounded_compatibility` integration test
requires both `VTCODE_FRIENDLI_LIVE=1` and `VTCODE_FRIENDLI_LIVE_KEY_FILE`. It
makes at most four requests capped at 1,024 output tokens each (4,096 total),
has no automatic retry loop and runs no returned tools. Its synthetic cases
cover buffered text, streamed text, a function call and a raw custom call. The
probe explicitly enables function-call ID remapping, checks the terminal
function ID, name and complete JSON arguments, and reports actual provider
usage separately from the requested cap. A response that does not rewrite the
function ID leaves verification inconclusive and fails this probe. Do not
enable it in ordinary CI or run it repeatedly without reassessing the live
budget.

The 2026-09-05 live run passed buffered and streamed text, then rejected
`response.reasoning_part.added` during the function-call case. That event-name
gap is covered by offline regression fixtures. The raw custom-call case was not
reached, and no paid rerun has verified tool compatibility after the fix. The
successful requests reported 34 input and 27 output tokens in total; usage of
the failed third attempt was unavailable, not zero.

Friendli documents
[Responses with SSE](https://friendli.ai/docs/openapi/model-apis/responses) as
beta. Its published schema does not establish WebSocket support; do not enable
WebSockets merely because its HTTP endpoint is OpenAI-compatible.
