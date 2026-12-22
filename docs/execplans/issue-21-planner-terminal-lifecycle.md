# Terminalize planner setup failures and preserve accepted child tasks

## Purpose / big picture

A delegated ACP child that fails during planner setup must leave a complete,
durable terminal lifecycle and an archive that identifies the task it accepted.
At baseline, request/parse failure records only `TurnFailed`; artefact-write
failures can return without a terminal event; and prompt/catalogue setup can
fail before the accepted task reaches the child snapshot. After this work,
every planner setup failure will record exactly one `TurnFailed` and one
canonical `ThreadCompleted(ErrorDuringExecution)`, close the active turn, drain
session persistence, and preserve the accepted task for child archival.

The observable outcome is that the planner-recovery ACP path reports a bounded
error without a stuck in-flight turn, does not replay a provider request or
tool call, and retains enough task history for a parent to inspect the failed
child.

## Conformance basis

- **PR53-RECOVERY-001:** PR #53 promised durable child failures, safe
  structured planner diagnostics, and retained accepted task history.
- **ISSUE-21-TERMINAL-001:**
  [Issue #21](https://github.com/leynos/vtcode/issues/21) requires typed/safe
  planner diagnostics, distinct termination causes, no duplicate children, no
  uncertain tool replay, and durable ACP-visible terminal status.
- **CODEX-3952425077:** planner request/parse and artefact-stage failures need
  one terminal lifecycle, including `ThreadCompleted(ErrorDuringExecution)`.
- **CODEX-3952425085:** the accepted task must be published before a
  prompt/catalogue failure can occur.
- **EVENT-CONTRACT-001:** `diapason-exec-events::ThreadEvent` is authoritative.
- **ISSUE-21-POLICY-002:** the application explicitly resolves `direct` versus
  `required` child planning under `agent.harness` before execution.
- **ISSUE-21-DIAGNOSTIC-003:** structured planner failures have typed,
  content-free categories for empty, truncation, malformed JSON, schema
  mismatch, parser IO, and provider transport failure.

## Verification plan

### Invariants

- **INV-TERMINAL-ONCE:** Every error returned from the planner setup phase
  produces exactly one `TurnFailed` and exactly one `ThreadCompleted` with
  `ErrorDuringExecution`.
- **INV-TURN-CLOSED:** After a setup failure, the thread handle admits a later
  `begin_turn`; no active turn remains.
- **INV-DURABLE:** The canonical session event store contains the same terminal
  events before the failure is returned.
- **INV-TASK-PUBLISHED:** Before the first fallible prompt/catalogue operation,
  the thread snapshot includes the accepted task conversation; failure archival
  therefore retains the delegated task.
- **INV-NO-REPLAY:** A planner setup failure makes no extra provider request
  and invokes no external tool. Internal tracker bookkeeping can precede an
  artefact write failure. Recovery must never replay those updates.
- **INV-DIAGNOSTIC-PRIVACY:** Existing structured error classifications and
  redaction remain unchanged.

## Constraints and tolerances

Keep public event types and the existing archive format stable. Do not retry a
failed setup, start a replacement child or replay a tool after an uncertain
effect. Keep global tracker ownership in #116. Stop if recovery would require
altering the parent's permissions or verification constraints.

## Milestones and progress

- [x] EP-M1. Exercise planner transport, decoding, persistence and prompt
  preparation failures in the runner harness.
- [x] EP-M2. Publish the accepted task before preparing the prompt. Share the
  terminal event path and drain the session store before returning an error.
- [x] Resolve child planning policy explicitly. Use identical tasks for the
  direct and required planning cases. Check ACP status and archived history.
- [x] EP-M3. Verify the runner, config and ACP regressions and run the pinned
  VidaiMock child scenario.

## Surprises and discoveries

The first replay looked for the event log at its former workspace location.
Read it through the session directory resolver used by the current store. The
direct-child fixture also ran the primary-agent tracker, which consumed an
additional response. Both sides of the comparison must run as children.

## Decision log

- Use one typed diagnostic for the phase, bounded metadata and failure class.
  Exclude provider messages and generated content from the public error.
- Preserve the parent's permission and verification constraints when resolving
  the child policy. Explicit child trackers continue to gate completion.
- Report child failure independently of successful delivery of a poll result.

## Risks and validation

A missing event log can mask incomplete termination. Check both the live event
sequence and the persisted events. Run the focused selection from the workspace
root, with VidaiMock 0.3.1 on the executable search path for the second command.

```sh
cargo nextest run --locked -p diapason-config -p diapason-core \
    -p diapason-acp -E 'test(planner) | test(child_planning) |
    test(identical_child) | test(typed_planning) | test(acp_subagent_child) |
    test(failed_child) | test(bundle_failure) | test(child_error_tests)'
cargo nextest run --locked -p diapason-acp --run-ignored only \
    -E 'test(vidaimock_child_completes_without_an_optional_planner_phase)'
```

## Outcomes and retrospective

The first run passed 18 of 23 tests. Four failures involved the log location
and one involved the child fixture. Keep both corrections covered on replay.

On 12 December 2026 all 23 focused tests passed after the fixture changes. The
separate child execution test also passed with VidaiMock 0.3.1.
