# Recover interrupted ACP tool calls safely

This ExecPlan (execution plan) is a living document. The sections `Constraints`,
`Tolerances`, `Risks`, `Progress`, `Surprises & Discoveries`, `Decision Log`,
`Outcomes & Retrospective`, `Conformance Basis`, and `Verification Plan` must
be kept up to date as work proceeds.

Status: COMPLETE

## Purpose / big picture

After this change, an ACP session can be interrupted during a tool call and
resumed without leaving the model with an invalid assistant tool request that
has no corresponding Tool result. VTCode will write an incomplete terminal
result before starting each tool, replace it with the real result on normal
completion, repair old archives that predate this write-ahead behaviour, and
tell the resumed model that it must inspect the workspace and issue a new call
instead of assuming or replaying an uncertain mutation.

The same branch will make a stale `write_stdin` session identifier an explicit
non-retryable resource-not-found failure. Its message will say to start a new
command rather than claiming that partial changes may exist.

This is the third layer in the VTCode pull-request stack. It starts from
`feat/model-visible-file-versions-noop-patch-guard` (draft PR #12), which in
turn starts from `fix/acp-custom-provider-routing` (draft PR #11). Thus its
release build contains the provider, ACP, patch-version, and no-op-guard fixes
from both lower layers.

## Constraints

- Do not automatically execute or replay a tool call recovered from durable
  history. A mutating call may already have produced side effects before the
  process failed.
- Preserve the provider message invariant that every assistant tool-call ID is
  followed by exactly one Tool result before later user or assistant messages.
- Keep the persisted `SessionMessage` JSON shape backwards compatible. Legacy
  archives must load without an offline migration.
- Use `diapason-exec-events::ThreadEvent` for runtime events; do not introduce a
  parallel event contract.
- Do not hold a synchronous lock across `.await` and do not create an
  unsupervised background task solely for recovery persistence.
- Preserve ACP 1.0.1 wire compatibility and use the pinned official Rust SDK
  duplex harness for behavioural tests.
- Add no new external dependency. Use the existing `proptest`, Tokio, and ACP
  test dependencies.
- Keep the plan and documentation in the repository, and install the exact
  final release binary at user level after every implementation commit.

## Tolerances (exception triggers)

- Scope: stop if the implementation needs more than 12 production files or
  900 net new production lines, excluding tests, documentation, and this plan.
- Interface: stop if an existing public Rust API or ACP wire schema must change.
  (Historical tolerance; the final implementation adds the additive
  `stale_exec_session` error-envelope field described in the EP-M3
  compatibility decision.)
- Persistence: stop if recovery requires rewriting archives other than through
  the existing atomic checkpoint path.
- Dependencies: stop if a new crate is required.
- Iterations: stop if a focused red test remains unexplained after three
  implementation attempts.
- Concurrency: stop if preventing the race requires serializing prompts across
  different ACP sessions rather than only within one session.
- Ambiguity: stop if evidence shows that the client expects automatic replay;
  that would conflict with the explicit safety requirement.

## Risks

- Risk: a placeholder Tool result could leak into a normal provider request
  before the actual result replaces it. Severity: high. Likelihood: low.
  Mitigation: retain the existing per-thread turn guard, stage and checkpoint
  placeholders only inside the active turn, and replace them before the next
  provider request. Add a normal-completion regression proving only real
  results reach the continuation request.

- Risk: legacy repair could duplicate a valid result or reorder history.
  Severity: high. Likelihood: medium. Mitigation: make repair a pure,
  idempotent transformation and use property tests over generated tool-call
  groups, partial result subsets, and unrelated messages.

- Risk: a process can fail after a tool side effect but before its real result
  is checkpointed. Severity: high. Likelihood: medium. Mitigation: the durable
  write-ahead result explicitly marks state as uncertain, prohibits replay, and
  instructs the model to verify the workspace. This is intentional conservative
  recovery, not an attempt at distributed transaction semantics.

- Risk: the current turn guard may reject a second prompt only after doing
  ancillary work such as task-plan replay. Severity: medium. Likelihood: high.
  Mitigation: acquire the guard before any prompt-scoped tool or history work,
  and prove ordering through the official ACP duplex harness.

- Risk: generic command classification may overwrite a typed stale-session
  classification and re-enable the misleading partial-state suffix. Severity:
  medium. Likelihood: medium. Mitigation: preserve the typed classification
  through `ToolExecutionError::with_tool_call_context` and assert the complete
  structured and user-facing result.

## Progress

- [x] (2026-08-16) Falsified the hypothesis that `apply_patch` reported
  success without writing. The two problematic archive calls had no matching
  Tool message; ordinary successful calls had paired results and changed files.
- [x] (2026-08-16) Published the completed file-version/no-op-guard base as
  draft PR #12 and created `fix/acp-unresolved-tool-recovery` from its exact
  head.
- [x] (2026-08-16) Located the prompt turn guard, tool-call checkpoint gap,
  durable archive attachment path, and generic stale-session error path.
- [x] (2026-08-16) EP-M1: added red unit and 1,024-case property tests for
  missing-result repair, plus deterministic archive and official ACP duplex
  tests for no replay, real-result replacement, and prompt ordering.
- [x] (2026-08-16) EP-M2: implemented ACP write-ahead terminalization,
  idempotent legacy repair during archive attachment, and guard-first prompt
  admission. Focused unit, property, archive, and ACP wire tests pass.
- [x] (2026-08-16) EP-M3: added typed missing exec-session errors and mapped
  stale `write_stdin` write, poll, and wait calls to non-retryable,
  non-circuit-breaking `ResourceNotFound` results without partial-state claims.
- [x] (2026-08-16) EP-M4: updated user/developer documentation, passed the
  complete repository gate, installed the release binary, pushed the branch,
  and opened stacked draft PR #13 on PR #12.
- [x] (2026-10-31) Review round 2 integration: the stack merge ref for this
  PR is evaluated against the parent layer's merge ref, and appending to the
  shared ACP verification fence/paragraph conflicted with the lower layer, so
  the tool-recovery verification now lives inside its own section.
- [x] (2026-10-31) Review round 2 produced six findings, all verified and
  fixed: last-match tool-result replacement for reused ids, relocation
  persistence, truncated-prefix acceptance, `write_stdin` post-write partial
  state, the test-module split for the 400-line limit, and `-ize` spelling.
- [x] (2026-11-01) Replayed the 14 feature commits onto PR #12's rebased head
  (`d610b4db8`) after PR #11 landed on `main`. The conflict in
  `session_state/archive.rs` keeps the lower layer's concurrency-safe resumed
  session registration while retaining `history_changed()`-gated checkpointing;
  `make check-fmt`, `make lint`, `make typecheck`, and `make test` all pass on
  the restacked candidate.
- [x] (2026-11-01) Addressed the four outstanding CodeRabbit pre-merge
  warnings on that head: documented every diff-touched non-test function, added
  "ACP recovery in brief" to the user guide, added the recovery-contract
  section to the developer guide, and added bounded
  `ToolRecoveryMetrics`/`diapason_tool_recovery_total` counters for staged,
  replaced, interrupted, relocated, and archive-repaired calls, ambiguous
  histories, concurrent prompt rejections, stale `write_stdin` requests, and
  checkpoint failures. Removed three stray `weave` resolution markers left at
  the end of `session_state/archive.rs`.
- [x] (2026-11-09) Made repaired-evidence retention positional. Compaction only
  removes messages from the front, so the persisted payload is a suffix of the
  uncompacted history; each repaired message now has to occupy the one slot
  that suffix leaves for it. A later batch that reuses a call id with identical
  or prefix-matching content therefore cannot stand in for dropped evidence,
  and the `"..."` truncation marker is handled explicitly instead of treating
  either side as the other's prefix. The read-back failure test now drives
  `checkpoint_session_with_turn_diagnostics` with an injected reader, and the
  failed repair test seeds an existing archive and asserts its bytes survive
  both the rejected attempt and the retry.

## Surprises & discoveries

- Observation: `run_prompt` already holds a `TurnGuard`, but it calls
  `replay_persisted_task_plan` before acquiring that guard. Evidence:
  `crates/codegen/diapason-acp/src/zed/agent/handlers.rs::run_prompt`. Impact:
  a concurrent prompt is rejected before history mutation but can still perform
  ancillary tool work. Guard acquisition must move to the first session-scoped
  operation.

- Observation: the live tool loop checkpoints the assistant tool-call message
  before executing tools, and checkpoints Tool results only after all calls
  return. Evidence: the `assistant_tool_calls` and `tool_results` checkpoint
  boundaries in `run_prompt`. Impact: a process failure between those
  boundaries creates the exact invalid durable history observed in the user
  archives. The assistant call and its recovery results must become one
  write-ahead checkpoint.

- Observation: graceful `execute_tool_calls` errors already append interruption
  results, but task abort, process death, or a connection loss can bypass that
  caller cleanup. Evidence: `execute_tool_calls` returns only after sequential
  execution and the caller owns error-message insertion. Impact: exception-path
  cleanup remains useful, but durable safety must not depend on the future
  reaching that cleanup block.

- Observation: archive attachment has no path into the tool executor; it only
  rehydrates messages, builds the workspace runtime, and checkpoints repaired
  history. Evidence: `attach_thread_from_listing` owns the complete
  post-discovery load path, and the legacy mutation regression leaves a real
  file unchanged while persisting the synthetic Tool result. Impact: no-replay
  is proved directly at the archive attachment seam, while the official ACP
  duplex harness separately proves continuation-result replacement and prompt
  admission. No test-only executor bypass was added.

- Observation: `with_tool_call_context` marks every command tool as possibly
  mutating, even when a typed pre-execution lookup proves that a `write_stdin`
  session does not exist. Evidence:
  `crates/codegen/diapason-core/src/tools/registry/error.rs`. Impact:
  stale-session classification must survive this decoration step.

- Observation: the first full `diapason-acp` run reported one trust-sync load
  failure in an existing concurrent-workspace test, while all 20 isolated
  repetitions and the complete 187-test rerun passed. Evidence:
  `/tmp/nextest-vtcode-acp-VTCode-fix-acp-unresolved-tool-recovery-2.out`,
  `/tmp/alchemist-h1-trust-sync-vtcode-20260816-qualified.log`, and
  `/tmp/nextest-vtcode-acp-VTCode-fix-acp-unresolved-tool-recovery-3.out`.
  Impact: the race hypothesis remains inconclusive, so no unrelated trust-store
  change is included without a deterministic reproducer.

- Observation: the stack merge ref for this PR is evaluated against the parent
  layer's merge ref, and the shared ACP verification fence/paragraph is also
  edited by the lower layer. Evidence: appending the tool-recovery verification
  there conflicted with the parent layer. Impact: the tool-recovery
  verification now lives inside its own section, so the stacked diff stays
  mergeable without rewriting the lower layer's prose.

- Observation: review round 2 produced six findings, all verified and fixed:
  last-match tool-result replacement for reused ids, relocation persistence,
  truncated-prefix acceptance, `write_stdin` post-write partial state, the
  test-module split for the 400-line limit, and `-ize` spelling. Evidence:
  focused unit, archive, and registry tests cover each behaviour change.
  Impact: reused call ids no longer overwrite earlier terminal results, a
  relocation-only repair is durable, compacted archives with a truncated
  leading tool-result run resume, and a `write_stdin` session lost after the
  input write reports partial state.

## Decision log

- Decision: use a durable write-ahead Tool result, not replay metadata or a
  pending-work queue. Rationale: it restores provider-valid history before a
  risky operation and naturally prohibits automatic replay. A successful tool
  replaces the placeholder before the continuation request. Date/Author:
  2026-08-16, Codex.

- Decision: repair legacy history as a pure message transformation during
  archive attachment, then persist it through the existing checkpoint method.
  Rationale: this keeps compatibility at the deployed JSON boundary without a
  second migration store or source-API shim. Date/Author: 2026-08-16, Codex.

- Decision: insert a missing result immediately after the existing contiguous
  Tool results for its assistant call. Rationale: OpenAI-compatible providers
  require Tool results to remain next to the assistant tool request. Appending
  repairs at the end would still leave an intervening user message and an
  invalid conversation. Date/Author: 2026-08-16, Codex.

- Decision: model stale exec-session lookup as a typed internal error and map
  it to `ResourceNotFound` at the registry boundary. Rationale: retryability,
  circuit-breaker impact, partial-state claims, and recovery guidance must not
  depend on parsing an English error string. Date/Author: 2026-08-16, Codex.

## Outcomes & retrospective

EP-M1/EP-M2 plateau: an assistant tool request and one conservative incomplete
Tool result per call now enter the thread before execution and are persisted in
one write-ahead checkpoint. Successful execution replaces those placeholders
before provider continuation. Legacy load performs the same closure repair as a
pure, idempotent transformation and checkpoints it without executing any tool.
The resumed model receives explicit uncertain-state, no-replay, verify, and
conditional-resubmit guidance. Prompt admission now precedes task-plan replay
and all other prompt-scoped work.

Red/green evidence:

- Red: `/tmp/red-tool-recovery-vtcode-fix-acp-custom-provider-routing.out`
  recorded four expected failures before production integration.
- Pure recovery green:
  `/tmp/green-tool-recovery-vtcode-fix-acp-unresolved-tool-recovery-3.out`
  passed all six initial focused tests.
- Archive and official transport green:
  `/tmp/test-wire-recovery-vtcode-fix-acp-unresolved-tool-recovery-4.out`
  passed six tests, including 1,024 generated histories, mutation non-replay,
  placeholder replacement, and concurrent-prompt rejection.
- Formatting:
  `/tmp/fmt-write-ahead-vtcode-fix-acp-unresolved-tool-recovery.out` is clean.
- Milestone gates: formatter, all-target ACP Clippy, all 187 ACP tests,
  Markdown lint, and diff checks passed. Canonical logs use the suffix
  `VTCode-fix-acp-unresolved-tool-recovery-2.out` for formatter/Clippy and
  `-3.out` for nextest/diff check; Markdown lint is `-6.out`.

The complete repository gate passed at `49c2da7fd`: formatting, workflow
security, structured logging, governance checks, 72 ast-grep tests, all-target
and all-feature Clippy, the workspace build, 6,582 nextest tests with 16
configured skips, PTY/TUI harness tests, and documentation. The transcript is
`/tmp/check-full-VTCode-fix-acp-unresolved-tool-recovery.out`.

The release built from that implementation tip was installed at user level. The
target binary, Cargo-installed binary, and `~/.local/bin/vtcode` all had SHA-256
`c6c43a1b3ee32ea1f1060a42e03027e8b6c4f52741744614df1ce2f7e830432a`. The draft
pull request for this work is [#13](https://github.com/leynos/vtcode/pull/13),
based on `feat/model-visible-file-versions-noop-patch-guard` (draft PR #12),
preserving the requested three-layer stack. No implementation work remains.

EP-M3 plateau: every exec-session lookup now preserves a typed missing-session
cause. At the registry boundary, `write_stdin` maps that cause to
`ResourceNotFound`, disables retries and circuit-breaker impact, leaves partial
state false, and provides a structured `stale_exec_session` reason plus the
next action to start a new `exec_command`. The same contract holds for write,
poll, and wait dispatch, while ordinary command errors retain their existing
partial-state semantics.

Focused evidence:

- `/tmp/test-stale-exec-vtcode-fix-acp-unresolved-tool-recovery-3.out`
  passed the typed-cause, structured-error, and three-mode registry tests.
- `/tmp/fmt-stale-exec-vtcode-fix-acp-unresolved-tool-recovery.out` is clean.
- Commit gates passed: all-target `diapason-core` Clippy, 3,330 core tests with
  8 configured skips, formatting, and diff checks. Logs are
  `/tmp/clippy-vtcode-core-VTCode-fix-acp-unresolved-tool-recovery.out` and
  `/tmp/nextest-vtcode-core-VTCode-fix-acp-unresolved-tool-recovery.out`.
- The ExecPlan passes Markdownlint. `TOOL_SPECS.md` and `zed-acp.md` retain
  their unchanged baselines of 21 and 136 legacy findings respectively; a
  HEAD/current diagnostic comparison proves this diff adds none. Evidence is in
  `/tmp/markdownlint-baseline-tools-VTCode-fix-acp-unresolved-tool-recovery.out`
  and
  `/tmp/markdownlint-baseline-zed-VTCode-fix-acp-unresolved-tool-recovery.out`.

## Context and orientation

`crates/codegen/diapason-acp/src/zed/agent/handlers.rs::run_prompt` owns an ACP
prompt from admission through provider streaming, tool execution, continuation,
and final checkpointing. `TurnGuard` delegates to
`ThreadRuntimeHandle::begin_turn` and rejects a second in-flight prompt for the
same thread. `crates/codegen/diapason-acp/src/zed/agent/tool_execution.rs`
adapts model tool calls into ACP ToolCall updates and local or client-side
execution.

A provider tool request is stored as an assistant `Message` whose `tool_calls`
field contains one or more IDs. Each ID must have a later Tool-role `Message`
with the same `tool_call_id`. In the failure archives, the assistant message
was persisted, but no Tool message was ever recorded. A write-ahead Tool result
is an intentionally conservative placeholder persisted before execution. Its
content says execution is incomplete, side effects are uncertain, replay did
not occur, and the model must verify state and issue a new call if required.
Normal completion replaces that placeholder with the actual Tool result.

`crates/codegen/diapason-acp/src/zed/agent/session_state.rs` loads durable
`SessionListing` values and builds `ThreadBootstrap` state. This is the correct
compatibility boundary for repairing old archives. The repair will be isolated
in a small ACP agent module rather than expanding the already large handler.

`crates/codegen/diapason-core/src/tools/exec_session.rs` owns process-session
lookup. `crates/codegen/diapason-core/src/tools/registry/error.rs` converts
typed and `anyhow` failures into the structured `ToolExecutionError` shown to
the model. Today a missing session becomes a generic execution error and later
command decoration adds `partial_state_possible = true`.

## Conformance basis

There is no separate Terms of Reference, technical design, or ADR for this
repair. The authoritative requirements are the six behaviours in the user
request dated 2026-08-16, the ACP 1.0.1 message contract supplied by the pinned
`agent-client-protocol` crate, and the repository rules in `AGENTS.md` plus the
`diapason-acp` and `diapason-core` module guidance.

Stable requirement identifiers are:

- ACP-REC-1: every persisted assistant tool call has a terminal Tool result.
- ACP-REC-2: legacy unresolved calls are repaired on durable load/resume.
- ACP-REC-3: recovered calls are never automatically replayed.
- ACP-REC-4: recovery text tells the model to verify state and resubmit.
- ACP-REC-5: prompt-scoped work cannot race an in-flight tool execution.
- ACP-REC-6: stale `write_stdin` IDs are non-retryable resource-not-found
  failures with no partial-state or circuit-breaker claim.

Trace links:

```plaintext
ACP-REC-1, ACP-REC-3, ACP-REC-4 -> EP-M1, EP-M2
  -> ACP duplex and tool-recovery tests
ACP-REC-2 -> EP-M1, EP-M2 -> archive-load and repair property tests
ACP-REC-5 -> EP-M1, EP-M2 -> overlapping-prompt ACP duplex test
ACP-REC-6 -> EP-M3 -> typed exec-session and structured-error tests
```

## Verification plan

- Obligation: INV-TOOL-CLOSURE. For every accepted history, after staging or
  repairing, each assistant tool-call ID has exactly one contiguous Tool result
  before the next non-Tool message. A front-truncated prefix of Tool results is
  accepted, not ambiguous: front trimming of a snapshot is the only way to
  produce that shape, and providers strip orphan tool blocks at serialization.
  Duplicate, mismatched, or orphan results inside the retained history remain
  outside this invariant: they must be rejected without rewriting the archive
  or replaying a call. Method: property tests plus finite examples. Rationale:
  generated subsets and orderings cover more partial histories than
  hand-written examples, while examples make provider ordering legible. Domain:
  one to eight unique calls, arbitrary subsets of completed results, unrelated
  preceding/following messages, and repeated repair operations. Artefact: a new
  tool-recovery test module under `crates/codegen/diapason-acp/src/zed/agent/`.
  Evidence: focused
  `cargo nextest run -p diapason-acp -E 'test(tool_recovery)'`; red must expose
  at least one unresolved ID before production code exists, and green must pass
  with 1,000 or more generated cases. Non-vacuity: generators require at least
  one call and separately force empty, partial, and full result subsets. A
  negative-control helper that omits repair must fail the closure predicate.

- Obligation: INV-REPAIR-IDEMPOTENCE. Applying legacy repair twice produces
  byte-equivalent message history and never replaces an existing real result.
  Method: property test. Rationale: idempotence spans many message/result
  combinations and protects repeated load/resume attempts. Domain: the same
  generated histories as INV-TOOL-CLOSURE, including arbitrary real result
  text. Artefact and evidence: the same test module and focused nextest
  command. Non-vacuity: generated incomplete histories must change once, while
  complete histories and the second pass must not change.

- Obligation: LEMMA-WRITE-AHEAD. The durable checkpoint visible before tool
  execution contains the assistant call and incomplete Tool results; normal
  completion replaces those results before provider continuation. Method:
  deterministic unit tests with an injected blocking tool and explicit
  barriers, plus the official ACP Rust SDK duplex harness. Rationale:
  controlled barriers prove the ordering without wall-clock sleeps, and the
  duplex harness proves the real handler boundary. Domain: one local
  non-mutating test tool and one mutating-shaped call. Artefact:
  `crates/codegen/diapason-acp/src/zed/agent/handlers.rs` tests. Evidence: the
  red test inspects the archive while the tool is blocked; green sees the
  incomplete result at that point, then only the real result after release.
  Non-vacuity: the test asserts the tool has actually started and that its
  completion barrier is still closed when the checkpoint is inspected.

- Obligation: INV-NO-REPLAY. Loading an archive with an unresolved mutating call
  performs zero tool executions and gives the next provider request an
  incomplete result containing explicit verify-and-resubmit guidance. Method:
  deterministic archive-attachment test against a real mutation target,
  combined with the official ACP SDK duplex continuation test. Rationale:
  archive attachment has no executor edge, so testing that seam directly proves
  zero replay without a test-only bypass; the duplex test proves Tool messages
  cross the provider boundary correctly. Domain: a legacy `apply_patch`-named
  call with no Tool result. Artefact: archive tests in `session_state.rs` and
  ACP wire tests in `handlers.rs`. Evidence: a real patch target remains
  byte-identical after attachment; the repaired message contains
  `replayed: false`, uncertain-state language, and verify-and-resubmit
  guidance; a normal continuation contains the real result rather than the
  placeholder. Non-vacuity: the archived `apply_patch` payload would change the
  asserted fixture if executed, and the test verifies that the repaired archive
  was written to disk.

- Obligation: INV-PROMPT-SERIALITY. A second prompt performs no task replay,
  history append, provider call, or tool call while the first prompt owns the
  turn. Method: deterministic ACP duplex concurrency test using barriers.
  Rationale: this verifies the public request boundary rather than only the
  `TurnGuard` helper. Domain: two prompts for one session, with the first
  blocked in a tool; a separate-session control remains independently runnable.
  Artefact: `handlers.rs` wire tests, now backed by
  `prompt_lifecycle_tests.rs`. Evidence: the second prompt is admitted but runs
  no task replay, history append, provider call, or tool call until the first
  releases; the earlier `turn_in_progress` rejection was replaced by
  per-session gate serialization in issue #160. Non-vacuity: the
  first-tool-start barrier proves overlap; a control that moves guard
  acquisition after task replay increments the ancillary-work counter and fails.

- Obligation: INV-STALE-SESSION-CLASSIFICATION. A missing `write_stdin` ID is
  `ResourceNotFound`, non-retryable, recoverable by starting a new command,
  excluded from circuit-breaker failures, and marked as incapable of partial
  state. Method: focused typed-error unit and registry integration tests.
  Rationale: the finite state vector is small and can be exhaustively asserted.
  Domain: missing ID for write, poll, and wait dispatches, plus an existing
  session control. Artefact: `exec_session.rs`, `registry/error.rs`, and
  executor tests. Evidence: focused nextest filters pass and the rendered
  message omits `Partial changes may still exist`. Non-vacuity: an ordinary
  command execution error remains partial-state possible, proving the exception
  is not global.

Non-trivial axioms are that the existing checkpoint writer atomically replaces
the session archive, provider tool-call IDs are unique within a conversation,
and the pinned ACP duplex channel faithfully exercises request dispatch and
notifications. The plan verifies repository-owned use of those interfaces but
does not attempt to prove Tokio, serde, or the ACP SDK internals.

## Plan of work

EP-M1 adds the pure closure predicate, legacy repair examples, generated
idempotence/completeness properties, and deterministic ACP overlap tests before
production behaviour changes. Each focused test must fail for the named missing
contract rather than from fixture setup.

EP-M2 introduces a small `tool_recovery` module in `diapason-acp`. `run_prompt`
will acquire its turn guard before any session-scoped work, append the
assistant tool request and write-ahead Tool messages as one in-memory
transition, persist that transition, execute the calls, replace placeholders
with actual results, and checkpoint again. The archive attachment path will
repair legacy histories before `ThreadBootstrap::from_listing`, checkpoint a
changed archive, and never invoke a recovered tool.

EP-M3 adds a typed missing-session error in `exec_session.rs` and a narrow
mapping in `registry/error.rs`. Command-context decoration will preserve this
pre-execution resource-not-found state. Tests will assert both structured JSON
and the exact actionable user message.

EP-M4 updates `docs/guides/zed-acp.md` and the relevant tool/error guidance,
runs focused tests followed by the repository commit gates through the
scrutineer, builds and installs the release binary, pushes the branch, opens a
draft PR based on `feat/model-visible-file-versions-noop-patch-guard`, and
links the three PRs as a stack when GitHub stacked PR support is available.

## Milestones and plateaus

- Identifier and outcome: EP-M1, executable red specifications exist.
  Requirements and gaps: all six requirements have a failing behavioural or
  structural test. Acceptance evidence: failure logs show the missing
  write-ahead result, unrepaired archive, late guard, or generic stale-session
  classification. Conformance check: no production behaviour changes; no
  interface or persistence-format deviation. Recovery: tests can be reverted
  independently. Remaining gaps: all production implementation. Compatibility
  decision: none; tests describe the deployed archive boundary.

- Identifier and outcome: EP-M2, ACP histories remain provider-valid across
  interruption and durable resume. Requirements and gaps: ACP-REC-1 through
  ACP-REC-5 are discharged. Acceptance evidence: focused unit, property,
  archive, and ACP duplex tests. Conformance check: no tool replay, no new wire
  type, existing checkpoint path retained, and turn ownership remains per
  session. Recovery: revert the milestone commit; legacy archives remain
  readable. Remaining gaps: stale `write_stdin` classification and final gates.
  Compatibility decision: persisted JSON compatibility is required for archives
  written by released/local VTCode builds; repair is additive in memory and
  then uses the normal checkpoint writer.

- Identifier and outcome: EP-M3, stale process-session IDs are actionable and
  accurately classified. Requirements and gaps: ACP-REC-6 is discharged.
  Acceptance evidence: typed-error and registry integration tests. Conformance
  check: only missing exec-session lookup is special-cased; other command
  failures preserve existing safety semantics. Recovery: revert the typed error
  and mapping together. Remaining gaps: documentation, full gates,
  installation, and publication. Compatibility decision: the historical
  constraint was that the public JSON shape stay unchanged. The final
  implementation supersedes it: `ToolExecutionError::to_json_value` adds a
  `stale_exec_session` envelope field when a stale-session classification is
  present, so consumers must tolerate one additive field. The persisted
  `SessionMessage` archive shape remains unchanged.

- Identifier and outcome: EP-M4, validated stacked draft PR and installed
  aggregate build. Requirements and gaps: all requirements and documentation
  obligations are complete. Acceptance evidence: full gate logs, release
  hash/version, PR URL/base, and stack view. Conformance check: every trace
  link and upstream assumption reconciled. Recovery: commits remain
  independently revertible; the lower PRs are unaffected. Remaining gaps: none.
  Compatibility decision: none beyond the archive compatibility in EP-M2.

## Concrete steps

All commands run from `/home/leynos/Projects/VTCode`. Focused commands use the
shared Cargo cache and write transcripts under `/tmp`:

```bash
cargo nextest run -p diapason-acp -E 'test(tool_recovery) | test(prompt)' \
  2>&1 | tee /tmp/test-acp-recovery-vtcode-fix-acp-unresolved-tool-recovery.out
cargo nextest run -p diapason-core -E 'test(write_stdin) | test(exec_session)' \
  2>&1 | tee /tmp/test-stale-exec-vtcode-fix-acp-unresolved-tool-recovery.out
```

At each commit boundary, the scrutineer will run the repository-prescribed
sequential gates and report log paths. After each implementation commit:

```bash
cargo build --release --locked --bin vtcode \
  2>&1 | tee /tmp/build-release-vtcode-fix-acp-unresolved-tool-recovery.out
cargo install --path . --locked --force \
  2>&1 | tee /tmp/install-vtcode-fix-acp-unresolved-tool-recovery.out
```

The final stack publication will push the branch, create a draft PR whose base
is `feat/model-visible-file-versions-noop-patch-guard`, and verify the PR base,
draft state, head SHA, and installed binary hash.

## Validation and acceptance

Red-Green-Refactor evidence will be appended after each milestone. The minimum
acceptance set is:

- a deterministic red failure before ACP recovery implementation;
- passing unit and property tests for closure, ordering, preservation, and
  idempotence;
- a deterministic write-ahead seam test plus an ACP SDK duplex continuation
  test proving incomplete results are staged and only real results reach the
  provider after completion;
- a durable attachment test proving a recovered mutating call does not execute;
- an overlapping prompt test proving no prompt-scoped work runs before
  admission;
- structured stale-session tests proving accurate retry, partial-state,
  circuit-breaker, and next-action fields;
- sequential focused and full repository gates;
- an installed user-level release binary built from the final branch head; and
- a draft stacked PR with the correct base.

No performance regression is expected because repair is linear in message and
tool-call count and runs only during archive attachment. Property tests will
bound generated histories, and production repair will avoid quadratic global
search by processing one tool-call group at a time.

## Idempotence and recovery

Legacy repair is explicitly idempotent. Repeated load/resume cannot add more
recovery results. Runtime replacement identifies results by tool-call ID and
falls back to appending only if the placeholder is absent, so a graceful error
path remains provider-valid. No recovery path executes a historical call.

If a focused test fails after an implementation change, inspect its recorded
log and revert only the current milestone commit if necessary. Do not delete or
hand-edit user archives. The final branch can be dropped without affecting the
stacked pull requests ([PR #12](https://github.com/leynos/vtcode/pull/12) and
[PR #11](https://github.com/leynos/vtcode/pull/11)).

## Artefacts and notes

The motivating evidence is in these user-owned archives:

```plaintext
~/.config/vtcode/sessions/vtcode-zed-session-2d4c6230-eb4a-4e68-91d6-4480ce64a2e1.json
~/.config/vtcode/sessions/vtcode-zed-session-f846c51e-281b-44d6-b924-3d8457a8ef41.json
```

In the first archive, apply-patch calls `chatcmpl-tool-8d9bf52719b9a7e6` and
`chatcmpl-tool-a1d7be15e92a3af2` have no Tool-role message. Ordinary successful
calls do have paired Tool results and modified files. Both archives also show a
later `write_stdin` call using an exec-session ID whose originating command had
already completed or whose terminal result was never archived.

## Interfaces and dependencies

The implementation should add private ACP recovery functions with these
conceptual contracts; exact private names may change during red-green-refactor:

```rust
fn stage_tool_calls(messages: &mut Vec<Message>, assistant: Message) -> Vec<String>;
fn replace_tool_results(messages: &mut Vec<Message>, results: &[ToolCallResult]);
fn repair_unresolved_tool_calls(messages: &mut Vec<Message>) -> RecoveryReport;
```

`RecoveryReport` is a small named type carrying at least the repaired call
count, so load code can decide whether to checkpoint and logs can expose what
happened. Recovery content is stable structured JSON rendered as a Tool
message; it includes status `incomplete`, `replayed: false`, state uncertainty,
the original tool name when known, and an explicit next action to inspect the
workspace and submit a materially new tool call if required.

The core implementation should add a typed crate-private exec-session lookup
error and preserve its type through `anyhow` so
`ToolExecutionError::from_anyhow` can map it without parsing text. No new crate
is required. The original plan expected no wire-schema change; the final
implementation adds the additive `stale_exec_session` envelope field described
in the EP-M3 compatibility decision.

## Revision note

2026-08-16: Initial plan created after publishing PR #12 and inspecting the
current ACP handler, archive attachment, and exec-session error paths. The plan
turns the already falsified false-success hypothesis into write-ahead recovery,
legacy migration, prompt-seriality, and typed stale-session milestones.

2026-08-16: Closed the plan after both implementation commits, all focused and
full gates, release installation, and publication of stacked draft PR #13.

2026-11-01: Reopened for review remediation on PR #13. The write-ahead
checkpoint now requires a `Persisted` outcome, so a disabled or throttled
history write fails the prompt instead of letting a tool run without a durable
record; the archive-repair checkpoint uses the same strict path and releases
its workspace lease when it fails. The duplicated stale-session classification
in `registry/error.rs` is one helper behind a shared reason constant, and
`docs/tools/TOOL_SPECS.md` documents both stale-session outcomes. Test
isolation now uses one process-wide history lock shared by handler and
session-state tests, the write-ahead and tool-recovery cases moved into their
own modules to keep files under 400 lines, and the `mutate_messages` test
detects a missing lock by construction rather than by timing. The partial-state
test now formats the timeout error into its message: `-D warnings` promotes
`clippy::map_err_ignore`, so discarding the source error fails the lint gate
rather than only losing diagnostics.

2026-11-02: Second review round on `f837738e3`. `execute_tool_round` now
rejects a provider batch whose tool-call IDs are not unique before staging or
execution, because duplicate IDs make placeholder replacement ambiguous and
leave the archive unresumable; a focused unit test covers the rejection and the
unique-ID path. The tool-recovery tests replace their remaining `.unwrap()`
calls with step-naming `.expect()` messages. `docs/development/acp-runtime.md`
now scopes the fixed-variant guarantee to metric labels and exported metric
values, and states that structured logs may still carry session identifiers.

2026-11-02: Committed the second review round as `c89e005f6` and pushed it over
SSH; the remote head matches and the branch tracks
`origin/fix/acp-unresolved-tool-recovery`. All four gates passed on the
candidate (`check-fmt` 8s, `lint` 615s, `typecheck` 1657s, `test` 1327s with
10523 passed). The three inline threads are answered and resolved, and
CodeRabbit confirmed each fix. A fresh review is queued through `comenq`
(request `25da8dc2`, ETA about 10h29m) because auto-review is paused and the
included-review allowance is one per hour. CI on `c89e005f6` is in progress.

2026-11-07: Review 5807467338 raised a developer-documentation finding. The
EP-M3 compatibility decision and the interfaces section previously stated that
no public JSON shape changed. That was the historical constraint; the final
implementation adds the additive `stale_exec_session` envelope field to
`ToolExecutionError::to_json_value`, so both statements now distinguish the
constraint from the delivered behaviour. The same round corrected the product
name in the user guide and Zed ACP guide and documented that ACP tool rounds
require `[history]` persistence, so `persistence = "none"` fails the prompt
before any tool executes. No progress entry was removed.

2026-11-08: Review walkthrough `5307347085` closed the remaining testing and
documentation rows. Retention verification now takes an injectable
`CheckpointReader`, so a storage failure and a dropped staged batch are
observable at the checkpoint boundary without touching the session store.
`RecoveryReport::evidence_call_ids` carries the calls a repair inserted or
relocated into the repair checkpoint, so compaction cannot silently drop the
evidence the repair just made durable; size-limited tests cover both the
dropped and retained cases. Protocol-level tests drive initialize, load and
prompt over a duplex channel: a repaired archive continues without replaying
its mutating call, and an ambiguous archive fails the load with its bytes
unchanged. `docs/users-guide.md` gained recovery-metrics and history-mutation
sections, `docs/releases/0.157.0.md` documents the two new required struct
fields, and `docs/developers-guide.md` records the shared agent-wide collector
and the limits of `set_metrics_collector`. `session_state/archive.rs` is now
365 lines: the checkpoint gate lives in `archive/checkpoint.rs` and the
listing-attach path in `archive/attach.rs`, so no module in that subtree
exceeds the 400-line limit. The `checkpoint_session_with_turn_diagnostics` seam
became `pub(super)`, and the moved inherent methods keep
`pub(in crate::zed::agent::session_state)` visibility so the tests still reach
them.

2026-11-09: Third review round on `f2b79335e`. The Major data-integrity finding
was valid: `SessionArchive::write_snapshot_async` compacted the snapshot and
wrote it, and the required-durability retention check only ran afterwards, so a
payload that dropped staged evidence still replaced the archive on disk and a
later retry could resume from it. `SessionArchive` now exposes
`prepare_checkpoint_snapshot` and `write_prepared_checkpoint_async`, the
checkpoint runs `required_checkpoint_retention_violation` on the prepared
snapshot before writing, and only then persists and re-verifies from disk. Both
compaction tests now assert the rejected archive path does not exist and that a
second attempt fails identically, so the gate is proven to fail closed rather
than merely to return an error on one attempt.

The same round narrowed the `CheckpointReader` seam to the persisted path — the
snapshot was already discarded by the read-back, so the unused argument was
removed from the trait, its implementation and the read-back helper. The
protocol test for a repaired archive now asserts the repaired placeholder in
the archive immediately after `session/load`, between the load-time repair
checkpoint and the prompt turn, since a post-flow assertion could also pass on
the prompt's own checkpoint; the ambiguous-load test also asserts one
`AmbiguousHistory` counter, proving the rejection reaches the ambiguity path.
`handlers/tests/prompt.rs` and `tool_recovery/tests.rs` were split into
submodules (`prompt/duplicate_tool_call_ids.rs`,
`tool_recovery/tests/properties.rs`) to stay under the 400-line limit, keeping
helper access through `use super::*`. The unmarked, non-compiling Rust fragment
in the users-guide recovery-metrics section became a JSON `tool_recovery`
summary carrying a `tested-example` marker, exercised by
`tool_recovery_summary_example_matches_the_collector` in
`documented_examples.rs`, which records the documented events on a real
collector and compares the exported counters.

The same round closed the remaining observability and testing rows. Required
checkpoint failures now carry a bounded `CheckpointFailure`
(`persistence_disabled`, `archive_write_failed`, `archive_read_back_failed`,
`staged_batch_dropped`) inside a `RequiredCheckpointError`, and
`require_session_checkpoint` reports that category in both the warning and the
client error instead of labelling every failure `archive_write_failed`; the raw
cause still reaches the debug-only suppressed-error log. Retention now also
checks the staged batch as a unit: the last persisted assistant tool batch must
request every staged call, with results after it. That catches a compacted
history whose surviving request is an older, partially overlapping batch, which
the per-id check treats as retained; `retention_properties.rs` generates
multiple batches with reused ids and a dropped staged request, and also covers
the retained case. A byte-identical duplicate batch remains indistinguishable
from a retained one by content alone, and the archive repair path already
rejects the duplicated-result history as ambiguous before any checkpoint runs.
`cargo nextest run -p diapason-acp` passes 380 of 380 tests.

The final round closed the remaining retention objection. `shrink_string`
appends `"..."`, so the earlier prefix-tolerant comparison was wrong for shrunk
values in both directions; the matcher now strips one trailing marker and
requires the persisted text to be a prefix of the repaired text. More
importantly, content equality by itself could not prove which batch survived,
so retention became positional: `missing_persisted_evidence` takes the
uncompacted history as well as the persisted payload, derives how many messages
front trimming removed, and requires each repaired message to sit in the slot
its history position maps to. A later result for a reused id lives in a
different slot, so identical and prefix-matching results both fail closed
without an archive-format change. `history_messages` is copied only when a
repair supplies evidence, and the read-back seam accepts a boxed-future reader
so the failure test can run through `checkpoint_session_with_turn_diagnostics`
rather than the verifier alone. Property tests cover reused ids with different,
identical and prefix-matching results, random front-trim boundaries, and
ellipsis truncation; the failed repair test now begins with an existing archive
and asserts its bytes are unchanged after the rejected attempt and after the
retry.

The full local commit gate passed on this round: `make check-fmt`, `make lint`,
`make typecheck` and `make test` each exited 0, with 10,657 tests passing and
22 skipped.

The review of the positional fix found two remaining gaps. The repaired batch's
own assistant request was not required evidence: given
`request A(x), repaired result(x), request B(x), result B(x)`, front compaction
could drop only request A while request B satisfied the per-id checks and the
repaired result kept its slot, so the checkpoint accepted a history whose
repaired call had lost its owner. `repair_unresolved_tool_calls` now reports
the owning request, in history order before the results it made durable, for
every batch it repaired or relocated, and the positional matcher compares the
requested call ids (with the same ellipsis tolerance) because an empty-bodied
request otherwise matches any empty assistant message. The empty-content guard
was also wrong in the other direction: an unchanged empty relocated result was
rejected before equality was considered, so a tool that returned no output
could not be checkpointed at all. Equality now wins before the truncation
check. Tests cover the request-loss scenario through
`attach_thread_from_listing` (reused id, request-only trim, unchanged archive
bytes, failing retry from the preserved bytes), a unique empty relocated result
through the checkpoint boundary, and property cases for a dropped request, a
different empty request and empty evidence. The retry in the earlier compaction
test now reads the preserved archive from disk instead of rebuilding the
pre-repair snapshot. `cargo nextest run -p diapason-acp` passes 396 of 396.

The follow-up review of the request-evidence round found that the positional
check still searched the history for the repaired message. Two batches can
carry byte-identical requests for the same call id, and `evidence_slot_matches`
compares only role, content and call ids, so a history shaped
`request A(x), result A(x), request R(x), placeholder(x)` mapped the repaired
request `R` onto `A`. Front trimming that removed only the earlier completed
batch was then reported as losing the repaired request, rejecting an attach
whose own evidence had survived. Searching cannot recover this provenance:
first-match attribution is wrong for this shape, while last-match attribution
would accept the shifted shape the previous round's failing test covers.
`RetainedEvidence` now carries the message together with the `history_index`
the repair recorded when it inserted or relocated it,
`RecoveryReport::evidence` replaces `evidence_messages`, and
`missing_persisted_evidence` checks only that recorded slot. The repair records
the request at its own index, each relocated result at the index it was moved
to, and each placeholder at its known splice offset, so no search runs
afterwards. Two regression tests encode the reported shape: a repair-level test
asserts the recorded positions for reused ids, a verifier test asserts the
retained request is not reported missing, and
`repair_checkpoint_retains_a_request_after_an_earlier_identical_batch` drives
an archive whose oversized earlier request and result are trimmed while the
repaired request and placeholder survive. Both new retention tests were run
against the previous search-based verifier and failed with "dropped repaired
evidence for 1 tool call(s)", confirming they detect the reported defect.
`cargo nextest run -p diapason-acp` passes 399 of 399.
