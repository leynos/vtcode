# Deliver Diapason RFCs 0001–0005

Status: IN PROGRESS

Branch: `diapason-rfcs` and its descendants in the GitHub stack.

## Purpose and context

An operator should be able to run a headless session, explain why a tool
requires review, follow its trace across a delegated turn and measure the cost
of forwarding that turn. Today the presentation layer owns session behaviour,
policy decisions are distributed and a memory reading cannot distinguish
allocator retention from live session data. Replaying one fixed conversation
through each change exposes lost work before faster times are interpreted.

## Conformance basis

Use the five numbered RFCs in `docs/rfcs/`, the corresponding task lists in
`docs/project/diapason-*-roadmap.md` and the two contracts in
`docs/design/diapason-{shell-policy,observability}-design.md`. Each milestone
below includes every non-deferred task in its named roadmap. The task lists
remain the acceptance record. Record new evidence there before checking boxes.

## Constraints

Keep ThreadEvent as the runtime contract, preserve durable ordering and keep
protocol stdout clean. Never execute a shell program to analyse it. Retain the
existing authority during shadow evaluation. Only a reviewed migration with
coverage evidence permits cutover. Keep the shared build queue and cache. Run
gates sequentially and use locked Cargo and nextest. Preserve target-specific
allocator defaults pending the paired experiment.

## Tolerances

Record each layer's base: the parent-layer commit on which its first commit
sits. Review the whole layer against that base with
`git diff --numstat BASE HEAD -- . ':(exclude)docs/execplans/**'`, so that
every commit in the layer counts. Count additions plus deletions. Classify
Markdown as documentation, manifests, lockfiles, YAML and TOML as
configuration, and all other files as code. Re-slice at 5,000 code, 2,000
configuration or 1,500 documentation lines per layer. Review renderer deletion
separately by inventory because the UI crate alone has 211 tracked files. These
are review thresholds for independently testable changes. No previous local
plan covers this five-RFC migration.

## Risks

High impact and likely risks include incomplete Bash evidence, unbounded worker
execution, accidental telemetry disclosure and lost browser turns. Require
opaque effects, process limits, sentinel checks and a live pairing test
respectively. Host noise is likely to obscure small resource changes. Reject
inconclusive allocator results.

## Progress

- [x] (2026-12-12 00:42Z) Verified trunk c800fb384 and adopted the branch.
- [x] (2026-12-12 00:47Z) M1 prototype. Eight focused tests passed after
  four failing subprocess cases. Regorus builds without default features.
- [x] (2026-12-12 00:55Z) M1 reduction core. Nineteen policy tests passed.
  Kani verified four assertions and Verus reported eight checks with no errors.
  The host still needs to validate modules and construct profile masks.
- [x] (2026-12-12 01:55Z) M1 evaluator boundary. All 29 policy tests
  passed. The host rejects missing, extra and malformed evaluator decisions.
  The worker remains isolated from production authority. The
  [ledger](../design/diapason-policy-ledger.md) records known live routes and
  gaps in the inventory.
- [x] (2026-12-12 02:12Z) M1 syntax evidence. All 37 policy tests
  passed. The parser forwards a sealed graph of top-level Brush commands and
  source spans. The evaluator requires review for every ID. Nested commands,
  shell state, values and enforcement binding remain unresolved.
- [x] (2026-12-12 03:44Z) M1 replay. Twenty-six inventory, agent and
  token-policy cases agree across the existing matchers and the bounded Rego
  probe. All 43 policy tests and 22 core replay tests passed. The probe
  compared 256 list entries and rejected 257. A diagnostic difference has no
  execution authority. Live shadowing and comparison of obligations remain open.
- [ ] M1. Qualify policy dependencies, migrate decisions and audit routes.
- [x] (2026-12-12 01:29Z) M2 event admission. All 64 event and queue
  tests passed with all features. The compatibility emitters now share a
  content-free projection. The queue rejects oversized records and drops on
  contention. It has no export worker yet.
- [x] (2026-12-12 01:29Z) M2 settings. The schema-enabled configuration
  suite passed all 531 tests, including 73 OTel cases. The ortho_config
  composer uses its JSON and TOML features. Its JSON-only build failed to
  compile the upstream file parser.
- [x] (2026-12-12 01:55Z) M2 diagnostics. Offline status and doctor
  passed provider-free command tests including invalid settings and redaction.
- [x] (2026-12-12 01:57Z) M2 one-shot transport. All 72 SDK, queue and
  collector tests passed, including trace and log correlation, partial
  rejection, transient retries and a silent collector. Full provider, ACP and
  delegated interaction coverage remains open.
- [x] (2026-12-12 02:07Z) M2 dispatch. All 30 focused root tests passed.
  With VidaiMock, the explicit doctor probe sent three synthetic records.
  Workspace-only selection and the command veto sent none. The trusted ask sent
  metrics and a trace. No prompt or credential canary appeared.
- [x] (2026-12-12 03:17Z) M2 one-shot outcomes. A live exec replay
  returned zero after reporting loop detection. Consult thread completion as
  well as the command result, keep cancellation separate and bound the trace to
  32 child turns plus its root. All 75 telemetry tests passed.
- [ ] M2. Export privacy-safe signals and verify collector parity.
- [x] (2026-12-12 01:03Z) M3 dependency selection. The four normal
  dependency trees matched the requested feature states. Both default and
  enabled binary Clippy checks passed. Runtime tests and pairing remain open.
- [x] (2026-12-12 01:55Z) M3 usage and provider progress. Bare invocation
  displays usage before provider setup. Five provider tests passed after
  removing the LLM crate's direct Ratatui dependency. The root binary and core
  still link the UI.
- [x] (2026-12-12 03:08Z) M3 paired exec. Move the active bridge to the
  binary session owner. Require existing full-auto trust and explicit opt-in
  before opening a listener. The enabled build passed 108 selected tests. Six
  loopback trials each rejected an untrusted workspace, then delivered eight
  matching events to the paired client and exec stdout. The single-agent
  greeting fixture disables continuation because the harness otherwise asks the
  fixed-response provider for an additional verification step.
- [x] (2026-12-12 03:17Z) M3 compatibility checks. The default build
  passed 32 selected tests. All 89 selected MCP and provider WebSocket tests
  passed separately.
- [ ] M3. Deliver headless sessions and the WebMCP feature matrix.
- [x] (2026-12-12 01:05Z) M4 worker selection. Capture the launcher value
  before dotenv and report the scheduler's own count. Binary Clippy passed. The
  default remains host parallelism until comparative runs are available.
- [x] (2026-12-12 01:17Z) M4 replay control. The pre-fix server hung after
  the second turn on EOF. After awaiting input closure, ten and then fifty
  isolated one-worker processes completed both turns. A separate two-worker
  trial cancelled during a 250 ms reader pause and recovered. Ten Python tests
  passed against VidaiMock 0.4.0. The host denied access to smaps_rollup. These
  debug runs establish correctness only. The preceding startup and feature
  tests passed in both configurations (16 default, 23 enabled).
- [x] (2026-12-12 03:12Z) M4 and M5 trial guard. Measure a dedicated Linux
  scope including children and enforce launch, memory and sustained CPU limits.
  A live launch stopped at load 8.79. Test cancellation, incomplete evidence
  and clean exit independently of current host capacity.
- [ ] M4. Qualify forwarding budgets and cancellation under load.
- [x] (2026-12-12 01:07Z) M5 historical report and paired analysis.
  Nine synthetic tests passed. The review identified two missing controls,
  single-agent measurements and CPU cost at the intended density. Both now have
  regression tests. No allocator change or measurement claim follows.
- [x] (2026-12-12 01:25Z) M5 control repair. A one-task offline run now
  completes in the ten-second test budget. Clippy passed for the binary,
  controls and throughput bench. All 20 focused tests passed, including both
  ACP EOF cases and aborted allocator work. No production default changed. The
  full comparison still requires effective settings and PSS.
- [x] (2026-12-12 03:49Z) M5
      [decision](../development/diapason-allocator-decision.md).
  All 61 guarded agents completed two turns each. All 366 per-agent samples
  lacked PSS. The comparison stopped before paired release trials. Retain
  deployed defaults. No candidate or performance improvement was established.
- [x] (2026-12-12 04:23Z) Verify 26 draft heads and bases through #293.
  Dependency and coverage checks were still failing on some layers.
- [x] (2026-12-12 04:35Z) M2 logical inference timing. The single-response
  collector and exec adapter own their stream lifetime. The first decoded
  output sets the optional first-chunk measurement. Preserve separate
  accounting for transport attempts, outer task retries and token totals.
- [x] (2026-12-12 04:50Z) M2 HTTP attempt accounting. The concurrent
  fixture records three sends for two logical calls with distinct provider and
  agent retry series. The sampled budget preserves the root at 61 spans. Cover
  WebSocket and other SDK transports before closing task 3.1.1.
- [x] (2026-12-12 05:27Z) M2 token accounting. The retry example produced
  1,100 input and 200 output tokens, including 300 cache reads and 50 reasoning
  tokens. Generated cumulative and incremental frame sequences matched the
  independent ledger. Price evidence and migration of session consumers remain
  open.
- [x] (2026-12-12 05:38Z) M2 failed requests. Reproduced missing input
  usage with a VidaiMock HTTP 400. The rebuilt CLI exported 100 input tokens
  and a partial result without an output counter, operation histogram or
  provider error text. The LLM and telemetry suites passed 993 tests with six
  skipped.
- [x] (2026-12-12 05:50Z) M3 exec failure recovery. VidaiMock's Responses
      failure
  previously left only two start events. Scope early returns to the attempt so
  the runner emits terminal events, recovers steering and drains the session
  writer before returning the error. Verified the same event sequence on
  stdout, in the explicit file and in the saved session.
- [x] (2026-12-12 05:54Z) M1 nested syntax. The supervised probe
  required review at 16 levels and faulted at 17. Generated lists matched the
  expected parent IDs. All 54 policy tests passed. Keep every node opaque
  pending expansion, control-flow and invocation evidence.
- [x] (2026-12-12 06:14Z) M3 CLI diagnostics. Retire transcript log
  capture and isolate terminal recovery. All 153 selected binary and CLI tests
  passed, including an isolated panic. VidaiMock covered plain provider
  diagnostics, telemetry and four ACP flows.
- [x] (2026-12-12 06:22Z) M3 presentation retirement. Removed terminal
  palette probing, startup theme activation and the dormant init chat launcher.
  All 163 selected tests passed, including eight migration and help checks.
- [x] (2026-12-12 06:39Z) M3 exec resume. Reproduced a missing archive on
  workspace resume because debug setup excluded the selected ID on a second
  lookup. Share one selection and apply limits after workspace filtering.
  Passed 263 CLI tests, 10 core archive tests, both independent process
  replays, decoded telemetry checks and four ACP flows.
- [x] (2026-12-12 06:49Z) M3 authentication. Share URL classification
  and cancellation outside the interactive adapter. Atomically retain the last
  signal and phase and test exact cutoffs with Monotony. Clippy, 234 tests,
  both resume flows, decoded telemetry and four ACP flows passed.
- [x] (2026-12-12 07:01Z) M3 administration. Reproduced escape codes
  in plain update output. Use anstream, keep device codes in the CLI and
  replace raw key entry with dialoguer. Verified hidden empty input in a
  pseudo-terminal with echo disabled. Clippy, all 2605 binary and CLI tests in
  the selected suites, resume, telemetry and four ACP replays passed.
- [x] (2026-12-12 07:13Z) M3 headless forks. Added `exec resume --fork`
  with parent linkage and a fresh provider thread. Fixed the fixture to
  distinguish snapshot and event directories. The four ID and recency flows
  preserved history and event order. Verified rejection with disabled history,
  2606 binary and CLI tests, Clippy, decoded telemetry and four ACP flows.
- [x] (2026-12-12 07:50Z) M3 retire terminal chat. Remove the binary chat
  loop, first-run wizard, interactive updater and Codex widgets. Route browser
  pairing through exec. Locked binary Clippy passed for both builds. Nextest
  passed 501 default tests (eight skipped) and all 13 selected WebMCP tests.
  Replayed resume, fork, telemetry, ACP approvals, cancellation, restart and
  eight matching browser events. Core still links the renderer.
- [x] (2026-12-12 08:28Z) M3 remove the UI crate and tui feature. Keep
  PTY tools and plain diffs. ACP lists traditional skills and templates.
  Desktop notifications require explicit feature selection. Locked Rust 1.93.0
  checks passed for the minimal binary, default CLI, core and ACP. Nextest
  passed 102 selected core tests, 1,040 CLI and ACP tests (eight skipped) and
  64 harness tests. Resume, fork, decoded telemetry, four ACP flows and eight
  matching WebMCP events passed. Regenerated notices after removing 108 locked
  package versions. Hosted #307 still fails the scanner because
  verus_prettyplease has no normal version.
- [x] (2026-12-12 08:33Z) M1 document offline shell policy comparisons
  and test the worktree deletion example with pinned Regorus and the host
  reducer. Nextest passed all 61 policy tests. Both offline CLI examples exited
  2 with the expected denial comparison and review. Path facts are synthetic
  and the example has no runtime authority.
- [x] (2026-12-12 08:38Z) M3 enforce the headless product boundary. All
  five locked normal dependency graphs passed across targets. Seeded
  regressions caught renderer imports and dependencies, native notification
  selection and a default browser bridge. The policy gate and 13 workflow
  validation tests passed. Graph checks do not imply target compilation.
- [x] (2026-12-12 09:25Z) M1 added offline policy manifest checks. All 93
      policy tests
  passed. Filesystem discovery and activation remain open under 3.1.1.
- [x] (2026-12-12 09:39Z) M1 checked Linux unit snapshots and deterministic
      digests.
  All 116 policy tests passed. Cross-unit resolution remains open.
- [x] (2026-12-12 09:49Z) M1 resolved pinned candidate sets without activating
      units.
  Locked Clippy and all 123 policy tests passed, including seven new cases.
- [x] (2026-12-12 09:59Z) M1 added offline unit fixture replay. All 135 policy
      tests
  passed. Activation and auditing unused builtins remain open.
- [x] (2026-12-12 10:37Z) M1 audited all parsed rules before offline replay.
  Locked Clippy and 143 tests passed. The initial profile accepts count, min
  and is_array. Trusted helpers and live activation remain open.
- [x] (2026-12-12 11:02Z) M1 made worktree confinement a runnable offline unit.
  All 144 policy tests passed, including inside, outside and unknown fixtures.
  The host still needs to establish actual containment before enforcement.
- [x] (2026-12-12 11:14Z) M1 checked 150 policy tests including direct owner
  replacement, stale or missing permissions and mandatory control boundaries.
  The host trust store and atomic publication remain open.
- [x] (2026-12-12 11:38Z) M1 serialized snapshot replacement, revocation and
  one-use reservation under a shared barrier. All 154 policy tests passed. Host
  activation and dispatch integration remain open.
- [x] (2026-12-12 12:33Z) M1 checked offline discovery beneath host-selected
  Linux roots, including managed pins and workspace opt-in. All 159 policy
  tests passed. Host root selection and live activation remain open.
- [x] (2026-12-12 13:01Z) M1 checked a complete offline policy directory with
  isolated workers reading sealed snapshots. All 164 policy tests passed. This
  validates fixtures without authorizing live requests.
- [x] (2026-12-12 13:09Z) M1 replaced the global child signal handler with
      per-worker Linux process descriptors (#322). All 166 policy tests passed.
      Both example replay modes returned status 2 inside the restricted sandbox.
- [x] (2026-12-12 13:21Z) M3 added headless presentation warnings and explicit
      alternate-screen rejection. Locked Clippy and 72 startup tests passed.
      Isolated CLI runs verified silent defaults, stderr-only warnings and
      rejection before output.
- [x] (2026-12-12 13:31Z) M1 Linux worktree observations now feed the Rego
      example and reducer tests. All 176 policy tests passed, including mixed
      operands, nested symlinks, replacement and exhaustion. Runtime
      enforcement remains open.
- [x] (2026-12-12 13:40Z) M2 included OpenAI Responses WebSocket generation in
      the shared attempt sequence. All 117 telemetry, WebSocket and
      single-response tests passed. Warmups and handshakes remain outside
      inference counts.
- [x] (2026-12-12 14:00Z) M2 attempt timing. Share the inference clock across
      its
  transports and verify exported durations with concurrent calls. The manual
  clock advanced 17 ms for WebSocket sends and stayed still during HTTP
  fallback. All 94 telemetry tests passed.
- [x] (2026-12-12 14:06Z) M1 working directory evidence. The Linux observer
      checks
  the host directory against a rooted lookup before and after inspection. All
  185 policy tests passed, including replacement and sibling cases.
- [x] (2026-12-12 14:42Z) M3 and #42. Use one renderer catalogue for Rust
      imports
  and resolved Cargo packages. The five product feature combinations and three
  headless regression tests passed. The application integration also passed all
  five boundary tests with the same catalogue.
- [x] (2026-12-12 15:16Z) M1 directory selection. The Linux host can pin
  account and opted-in checkout policy directories relative to parent
  descriptors. All 189 policy tests passed, including directory substitution.
  Runtime trust selection and activation remain open.
- [x] (2026-12-12 15:49Z) M4 paused readers. Stop transport reads before
  writing the prompt. All 21 driver tests and four VidaiMock scenarios passed.
  Guarded debug trials with one worker per agent and 250 ms pauses at 1, 10 and
  50 agents yielded 61 complete cancellation and recovery traces. This
  exercises reader control without proving pipe saturation or a speedup.
- [x] (2026-12-12 23:12Z) M1 inventory publication. Stage a complete
  inventory under host authority, cap its lifetime at the earliest verified
  replacement expiry and exercise the barrier in the offline root checker. All
  194 policy tests passed. Live trust-store wiring, execution grants and
  dispatch remain open.
- [x] (2026-12-12 23:24Z) M1 replacement review. Compare verified
  ownership and activation changes before publication, require exact pins for
  product defaults and document the offline workflow. All 195 policy tests
  passed. The host still has to validate delegated trust chains.
- [x] (2026-12-13 00:56Z) M2 Evolink Messages accounting. Check one
  HTTP attempt for direct generation and streaming fallback. Decode metrics
  from a failed request with partial input and disjoint cache evidence. All 56
  focused tests passed. Per-attempt price provenance remains open.
- [x] (2026-12-13 01:01Z) M1 replacement delegation. Bound the supported
  indirect route to a product owner, a named administrator and a user. Validate
  both records and retain both deadlines for review. The host must still
  authenticate the records. Grant and configuration authority remain separate
  work.
- [x] (2026-12-13 02:56Z) M2 endpoint diagnostics. Report the effective
  source for environment destinations while preserving file and CLI precedence.
  Seven offline CLI tests passed, including redaction and both export vetoes.
- [x] (2026-12-13 03:05Z) M3 inline previews. Retire the chat-only PTY
  preview renderer and its export. The headless source check and 77 selected
  session, screen, Unicode and command tests passed.
- [x] (2026-12-13 07:14Z) M2 native Merge Gateway accounting. Exercise
      buffered, streamed and
  failed sends against loopback endpoints. Decode OTLP and verify that a
  provisional response cannot inflate totals. Leave currency unspecified until
  the response contract provides billing evidence.
- [x] (2026-12-13 07:31Z) M2 cost evidence. Test selection of reported or
  revision-backed estimated subtotals, unpriced operations and bounded trace
  export. All 99 telemetry tests passed. Keep adapters unpriced until they
  supply verified billing evidence.
- [x] (2026-12-13 08:04Z) M4 prompt admission. Reserve slots and compact JSON
      bytes before
  spawning work. Exercise a saturated connection over the official duplex
  transport and verify that cancellation still reaches the session. The initial
  32-request and 16 MiB limits bound retained request payloads. Measure normal
  traffic before tuning these values. All 543 ACP tests passed.
- [ ] Verify remote bases and heads and record remaining hosted checks.

## Surprises & discoveries

The checkout already contains five task-level roadmaps. Some historical links
use vtcode crate paths. Resolve them against the current diapason packages. The
toolchain and workspace declare Rust 1.93.0.

## Decision log

The user expressly authorized unattended implementation. Use the existing
roadmap numbering inside each RFC. Deliver independently verifiable layers and
keep measurement-dependent defaults unchanged until evidence exists.

## Plan of work and milestones

1. Begin with shell-policy 1.1.1–1.1.3. Parse bounded input with Brush and
   evaluate a fixed Rego v1 module in a separate process. Kill and reap on
   timeout. Freeze the existing decisions before importing rules. Implement the
   graph and fixed reducer, test isolated generations and compare shadow
   outcomes before guarded and authoritative dispatch. Audit all launch sites.
2. Follow observability phases 1–7. Project typed events in exec-events,
   own providers at process startup, and compare collected traces, logs and
   metrics for retry, approval, delegation, cancellation and exporter failure.
3. Inventory root commands and UI dependencies. Move shared session logic,
   pairing and approvals before removing widgets and UI packaging. Check help,
   ordinary usage, history and feature-disabled activation in subprocesses.
4. Establish a fixed ACP replay before selecting workers. Report the launcher
   budget, bound work before admission and compare byte and item occupancy,
   stream order, cancellation and durable completion across worker counts.
5. Allocate at most eight active hours to the allocator spike. Preregister
   candidates, host limits and decision thresholds before sampling. Run the
   restored benchmark on identical releases, archive paired raw measurements
   and decide against RFC 0005 section 3.3. Retain defaults on uncertainty.

## Verification plan

Model a request as a finite set of reachable effects and each restriction as an
intersection of allowed actions. Adding a restriction must never expand the
intersection. Denial dominates approval. Use Verus for the set lemma, Kani for
bounded reducer branches and proptest for permutation invariance. Trust the OS
confinement primitives and test their integration separately. Model concurrent
queue admission in Stateright if interleavings affect ownership. Assert
conservation of outstanding bytes through cancellation.

Start each slice with a failing rstest or rstest-bdd scenario. Use Vidaimock
for deterministic inference and physics tests, monotony for timing and insta
for stable public projections. Compare semantic events with rich assertions.
Exercise missing grants, unknown effects, canary content, slow consumers,
disconnects and replay after restart. A passing finite corpus cannot establish
shell soundness or arbitrary schedule coverage.

## Concrete steps and acceptance

From the repository root run `cargo fmt --all -- --check`, then
`cargo clippy --locked -p diapason-policy --all-targets -- -D warnings` and
`cargo nextest run --locked -p diapason-policy` for the first worker. Repeat
with affected packages and both WebMCP feature states. Inspect
`cargo tree --locked -p diapason -e features` for removed dependencies. Run
`make fmt`, inspect churn, then `make check` before release. Verify each
published layer using `gh stack view` and GitHub PR head and base data.

## Idempotence and recovery

Use fresh temporary fixtures per replay. Retry a failed worker only as a fresh
request. Keep failed comparisons and raw measurements with the revision and
toolchain. Revert a failed layer to its recorded base, preserving user data and
the last validated generation. Never replay a real tool action for shadow
comparison.

## Outcomes & retrospective

The [ACP driver](../../scripts/acp-replay/README.md) now correlates permission
requests with tool calls and rejects an unexpected listing. A denied listing
must fail without progress or locations. The default, denial and cancellation
runs all completed their second turns with VidaiMock 0.4.0. A separate clean
restart loaded the saved session ID in a fresh process and answered without a
second listing. Interrupted writes remain a separate recovery case.

The draft stack preserves existing shell authority and allocator selection. The
[experiment controls](../development/diapason-replay-controls.md)
pin the pre-export revision, thresholds and evidence requirements. The Linux
process marks itself non-dumpable at startup. Reading its memory breakdown from
the driver failed with permission denied. Do not weaken process hardening. No
resource improvement or launch-default change is established.

## Revision note

Initial plan ties the five existing task lists to shared verification and the
ordered delivery milestones.
