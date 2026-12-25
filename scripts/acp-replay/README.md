# Offline ACP replay

Use Python 3.11 or later on Linux with VidaiMock 0.4.0 on PATH. The fixture
starts VidaiMock on loopback in a fresh directory with no inherited API keys.
It checks first-content latency, inter-frame pacing, usage before the terminal
marker and termination after a tool result. Those checks exercise the provider
independently of Diapason.

```sh
export TMPDIR=/var/tmp
python3 -m unittest discover -s scripts/acp-replay -v
cargo build --locked -p diapason --bin diapason
python3 scripts/acp-replay/replay.py target/debug/diapason /var/tmp/acp-first-run
```

The driver expects a new output directory. Each JSON Lines file records one
agent's responses and notifications in receive order with monotonic elapsed
nanoseconds from before process launch. A successful run must have a final
`complete` record. Treat any partial file as a failed trial. The fixture sends
synthetic prompts only. Never point it at a private workspace or reuse real
credentials.

Use `--workers 1` or `--workers 2` to set the launcher override. Omitting the
option measures the host default. Use `--pause 0.5` to stop pipe reads before
sending each prompt and resume half a second after sending the prompt or its
cancellation. The `reader_paused` and `reader_resumed` records bracket this
interval. The kernel can still buffer a short reply. These records alone cannot
establish that a writer blocked. Earlier runs postponed parsing while asyncio
continued reading and must be kept separate.

Use `--idle` to sample the first turn immediately and after 1, 5, 30 and 60
seconds before the second turn. Samples describe the agent process. They
exclude tool children, shared provider overhead and cgroup totals. Missing
memory counters remain unavailable.

Use `--restart` to close the first process after its successful listing and
answer. The replacement starts with the same isolated home and workspace and
loads the saved session ID with `session/load`. It must answer the second
prompt without repeating the listing. The mock produces that answer when it
sees the earlier tool result. A failed restore ends the trial. The `restart`
record marks clean exit from process one. Only process two can produce the final
`complete` record. Run this separately from denial and cancellation. Crash
repair needs a separate fixture.

Use `--deny` to select the one-time refusal for the fixture listing. This
scenario requires one matching permission request, a failed tool result with
the user denial and no progress or file locations, then a second turn without a
tool. Run cancellation separately. A successful listing without permission also
fails the default scenario.

The default is one process. Use `--agents 10` or `--agents 50` only within the
experiment's host limits. Each process uses an isolated temporary home and
workspace. Requests time out after 30 seconds with a 1 MiB frame limit, a 16
MiB aggregate read limit and at most 10,000 frames per request. Unadvertised
capability requests fail the run. The client grants one-time permission only
for an empty-input List files request in its own session. It validates the
fixture filename, tool sequence and exact reconstructed answer. This two-turn
control alone cannot justify a change to scheduling or allocator defaults.

Use `--cancel` for a separate cancellation and recovery trial. The client sends
a cancellation notification 25 ms after submitting the first prompt and before
reading output. It requires a cancelled result and a successful follow-up turn.
An already completed first turn invalidates the trial.

## Resume an exec session

Run `python3 -B scripts/acp-replay/verify_resume.py target/debug/diapason` from
the repository root. For each selector, the script starts a fresh workspace,
runs a successful exec turn, and follows up in a new process. VidaiMock sends
distinct answers so normal repetition checks stay enabled. Both terminal
outcomes must succeed. The canonical log must equal the two stdout streams in
order. Unknown IDs and an empty second workspace must fail without emitting any
events. Full-auto trust applies only to the fixture processes in the temporary
directories.

The same replay exercises `--fork` with each selector. It requires a new
session and thread, a recorded parent, both replies in the child snapshot and a
separate event log exactly matching the child process output. It compares the
original snapshot and event log byte for byte.

## One-shot telemetry check

With VidaiMock on PATH, run
`python3 -B scripts/acp-replay/verify_telemetry.py target/debug/diapason` from
the repository root. The script starts a loopback collector, checks workspace
and command vetoes, then inspects trusted export for prompt, path and
credential canaries. It checks one HTTP attempt on ask. A second provider uses
the local streaming fixture to verify first output, agent attempt identity and
a single provider send through exec. Only that subprocess receives full-auto
trust for the disposable workspace, with the fixture's tool allowlist. These
checks do not measure ACP throughput.

The same script checks successful and failed Responses streams through
`exec --json --events events.jsonl`. It compares the pipe and file byte for
byte, then compares their events to the canonical log and checks the terminal
manifest. The failed stream must exit with an error, emit one `turn.failed`
before `thread.completed` and keep the fixture's error text on stderr.

To verify the exact token values, run
`uv run --script scripts/acp-replay/verify_telemetry.py target/debug/diapason --decode`.
The script uses the pinned OpenTelemetry protobuf classes to check that the
streaming fixture reports 15 input tokens and six output tokens once in both
the counters and the per-operation histograms. A separate HTTP 400 fixture
reports 100 input tokens. The check requires that contribution, a partial
result, no output counter and no operation histogram. It also checks that the
provider's error text stays out of all three signals.

## Check a paired exec turn

Build Diapason with the WebMCP feature and install VidaiMock 0.4.0. Run
`uv run --script scripts/acp-replay/verify_webmcp.py target/debug/diapason`.
The probe first requires rejection without prior workspace trust. It then pairs
a loopback client and compares every event with exec JSON. The isolated
Responses fixture uses single-agent mode with continuation off so a greeting
can finish without a separate planning or verification conversation.

## Guard a Linux replay trial

For a measured trial, run in a fresh systemd user scope on cgroup v2. The
following command exercises the guard with a debug build. Use the
[registered build and controls](../../docs/development/diapason-replay-controls.md)
for comparisons.

```sh
export TMPDIR=/var/tmp
run=$(mktemp -d /var/tmp/diapason-replay.XXXXXX)
systemd-run --user --scope --quiet --unit="diapason-replay-$$" \
    python3 -B scripts/acp-replay/replay.py target/debug/diapason \
    "$run/evidence" --guarded --workers 1
```

Keep `scope.jsonl` with the agent logs. It records the executable digest,
affinity, inherited limits and samples before, during and after replay. A
missing final `complete` record disqualifies the trial. The guard compares
initial and final affinity and limits. Its roughly 250 ms samples can miss
short-lived processes. The kernel's peak charged bytes include the driver,
provider, children and charged file cache. They cannot establish per-agent
physical savings. The summed resident bytes serve only as a stop counter.
Report unavailable PSS explicitly. Unguarded runs are for functional checks.
