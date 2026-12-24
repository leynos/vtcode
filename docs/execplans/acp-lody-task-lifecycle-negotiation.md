# Negotiate Lody usage, tasks and subagents over ACP

This ExecPlan (execution plan) is a living document. The sections `Constraints`,
`Tolerances`, `Risks`, `Progress`, `Surprises & discoveries`, `Decision log`,
`Outcomes & retrospective`, `Conformance basis`, and `Verification plan` must
be kept up to date as work proceeds.

Status: COMPLETE

## Purpose / big picture

After this change, a Lody client connected to VTCode over the Agent Client
Protocol (ACP) can negotiate exactly the usage, background-task and subagent
features that VTCode implements. Lody will receive provider token usage, render
delegated agents and managed background processes as first-class tasks, and
list, cancel or inspect output for those tasks. VTCode's model-facing task
tracker remains a standard ACP `Plan`; this work does not create a second task
tracker.

The visible success case is an ACP session in which initialization advertises
`agentCapabilities._meta.lody`, a Baseten-backed turn produces a canonical
`_lody/session/usage_update`, and subagent progress appears as standard ACP
`tool_call` and `tool_call_update` messages carrying `_meta.lody.task`. Lody's
management requests return only tasks owned by the requested ACP session.

## Constraints

- Base the branch on `fix/acp-unresolved-tool-recovery` at
  `80bcd6530c58e4f8b03d5d53e99781024d6f4f58`, the head of PR #13.
- Preserve ACP 1.x interoperability. Lody-specific data must live under the
  `_meta.lody` namespace or `_lody/*` extension methods; other ACP clients must
  continue to work when they ignore those extensions.
- Use `diapason-exec-events::ThreadEvent` and the existing
  `diapason_core::subagents::SubagentController`; do not introduce a parallel
  runtime event or task registry.
- Keep the model-facing `task_tracker` output on the standard ACP `Plan` path.
  Lody's `tasks` capability describes background or scheduled work, not plan
  entries.
- Advertise only implemented operations. Omit `scheduled`, and omit any
  `subagents` management flag whose request handler is not present and tested.
- Do not send `stream_options.include_usage` to every OpenAI-compatible proxy.
  Some proxies reject it. Custom-provider streaming usage must be an explicit
  profile capability and default off.
- Treat every `_lody/subagents/*` request as session-scoped. A task from a
  different ACP session must be indistinguishable from an unknown task.
- Do not add an external Rust dependency. Use the pinned ACP SDK, Serde, the
  existing subagent controller and existing provider response types.
- Keep changes compatible with Rust 1.93.0 and the repository's formatting,
  Clippy, Whitaker and nextest policies.
- Follow Red-Green-Refactor for every runtime milestone. Commit and gate each
  coherent change, and install the user-level binary after each code commit.

## Tolerances (exception triggers)

- Scope: stop if the implementation needs more than 16 repository files or
  1,200 net lines outside tests, documentation and this plan.
- Interface: stop if satisfying the Lody contract requires changing a released
  public Rust API outside the pre-1.0 ACP/config integration surface.
- Dependencies: stop if a new external crate or JavaScript package is needed.
- Protocol: stop if the current Lody contract cannot be implemented without
  advertising a capability before its handler is available.
- Security: stop if task ownership cannot be established from the existing
  controller state without exposing cross-session task data.
- Iterations: stop after three unsuccessful fixes for the same focused test
  failure and record the competing hypotheses.
- Ambiguity: stop if Lody's published extension contract and its checked-out
  client disagree in a way that changes wire compatibility.
- Deviation, recorded 2026-10-31 and re-measured after the review repairs and
  the restack onto the current base head: the branch exceeds both tolerances
  against `fix/acp-unresolved-tool-recovery`
  (`51aa49eb66c0243155763d31b79a6cf7a4ce8f4f`). Counting production paths only
  — every path except `docs/`, `*.md`, `proptest-regressions/`, and any path
  segment containing `test` — 32 files changed with 1,509 insertions and 168
  deletions, 1,341 net lines, against tolerances of 16 files and 1,200 lines.
  The file-count overrun and the additional line-tolerance overrun come from
  approved scope, not incidental drift: the EP-M2 security expansion touches
  the config schema, the core controller model, provider profiles and the ACP
  adapter; the first review-repair round added tree-aware routing across those
  same modules; the second added shared queue accounting for the attach-time
  snapshot publisher; and the third made that accounting atomic against the
  forwarder's dequeue and extracted the managed-background ownership predicate.
  The requirement to keep the ownership expansion additive and both repair
  rounds were directed by the user, so the deviation is recorded rather than
  treated as a live stop condition. The documentation share is excluded from
  that count. An earlier regeneration of the generated configuration reference
  changed 928 added and 926 removed lines: a generator run that restored
  truncated JSON defaults, followed by mdtablefix's canonical re-padding of the
  widened table (see the Decision log); a diff of that size is expected for
  this one generated table and is not separate feature work. That regeneration
  was historical and its unrelated pre-existing drift was excluded, so against
  the current base `dfcc4ccfd` the file changes two added and zero removed
  lines.

## Risks

- Risk: the ACP SDK routes all unknown extension requests through one
  `ExtRequest` handler, so careless dispatch could consume unrelated methods.
  Severity: high. Likelihood: medium. Mitigation: dispatch only exact `_lody`
  method constants and return a protocol method-not-found error otherwise.
- Risk: one subagent controller may retain tasks from more than one ACP session.
  Severity: high. Likelihood: medium. Mitigation: compute the requested
  session's task closure from parent identifiers and test generated
  mixed-session forests; validate ownership before list, cancel and output.
- Risk: `SubagentStatus::Closed` and background `Stopped` do not encode every
  Lody terminal reason. Severity: medium. Likelihood: high. Mitigation: define
  one explicit, documented mapping; use `failed` for a closed child and
  `completed` for a normally stopped background process, preserving errors and
  raw summaries where the Lody schema permits them.
- Risk: provider usage may be absent or incomplete. Severity: medium.
  Likelihood: medium. Mitigation: emit no usage notification when a provider
  supplies none, never invent token counts, and represent unavailable optional
  fields by omission.
- Risk: Baseten streaming usage is currently absent because VTCode does not
  request it for custom providers. Severity: high for the user's providers.
  Likelihood: certain. Mitigation: add an opt-in `supports_stream_usage`
  profile capability, exercise a Baseten-shaped final usage chunk with
  vidai-mock, and leave the default off.
- Risk: lifecycle events can arrive after a session ends. Severity: medium.
  Likelihood: low. Mitigation: retain the existing per-session forwarder
  lifetime, parent-session filter and abort-on-drop behaviour.

## Progress

- [x] (2026-08-28 11:08Z) Create
  `fix/acp-lody-task-lifecycle-negotiation` from PR #13 in an independent
  worktree.
- [x] (2026-08-28 11:20Z) Verify the VTCode event/controller paths and the
  current Lody extension contract.
- [x] (2026-08-28 11:28Z) Confirm Baseten's streamed-usage contract and the
  current custom-provider opt-in gap.
- [x] (2026-08-28 12:39Z) Obtain approval for this ExecPlan and begin EP-M1.
- [x] (2026-08-28 13:28Z) Complete EP-M1 red and focused green tests for
  standard task lifecycle updates, conditional negotiation and stable IDs.
- [x] (2026-08-28 15:24Z) EP-M1: replace `_vtcode/taskLifecycle` with standard
  task-carrying ACP tool updates and negotiate subagent lifecycle.
- [x] (2026-08-28 16:02Z) Resolve the EP-M2 security tolerance:
  persisted background records do not carry an explicit owning ACP session, so
  foreign-task isolation cannot be proved without expanding the core model. The
  user approved the robust expansion: persist explicit ownership, hide legacy
  ownerless records from ACP management and add a bounded output-tail API
  before registering any management handlers.
- [x] (2026-08-28) EP-M2: implement and negotiate background tasks plus
  session-scoped subagent list, cancel and output methods. The core expansion
  persists optional `owner_session_id`, hides legacy ownerless records from
  ACP, and exposes bounded output tails (default 200, maximum 10,000) while
  preserving the existing 24-line preview API. The exact extension dispatcher
  and real ACP duplex tests cover negotiation, owned list/output/cancel and
  foreign-task indistinguishability from unknown tasks.
- [x] (2026-08-28) EP-M3: emit negotiated provider usage and opt custom
  providers into streaming usage. At this stage, usage deltas used the canonical
  `_lody/session/usage_update` method, and custom-provider streaming usage is
  opt-in through profile resolution.
- [x] (2026-08-28) EP-M4: update documentation, run release gates, install the
  binary, push the stack and open the draft PR.
  - Current ACP/Lody negotiation, task/subagent management and usage are now
    documented alongside the custom-provider streamed-usage opt-in.
  - The config-reference generator completed; its unrelated pre-existing
    full-file drift was excluded and the two new schema rows were retained.
    A later formatting commit (`677c32f15`) re-laid the whole table at the
    formatter's canonical column widths, so the file's diff against that
    moment's base was 922 reformatted lines plus the two-row content change.
    That reflow is historical: against the current base the file's diff is the
    two added rows with no deletions, so a reviewer compares content, not
    formatting.
  - Both user-level Baseten profiles now opt into streamed usage.
  - The final release gate passed with 6,588 tests and 16 skips; the user-level
    binary was reinstalled and resolves through `/home/leynos/.local/bin/vtcode`.
  - Draft PR [#14](https://github.com/leynos/vtcode/pull/14) targets
    `fix/acp-unresolved-tool-recovery`. PRs #11 through #14 form stack #16,
    preserving the intended four-layer base chain.
- [x] (2026-10-31) EP-M5 review repair: close the three CodeRabbit correctness
  gaps and add the boundary coverage it asked for.
  - Nested tasks are now reachable. `SubagentController` exposes
    `descendant_controllers()` (pointer-deduplicated breadth-first walk over
    `ChildRecord::child_controller`), an `attach_child_controller` seam that
    fails closed on an unknown task, and observer-scope inheritance so a
    child-scoped controller publishes under the root session's observer key.
    `_lody/subagents/{list,cancel,output}` walk the root plus every descendant
    controller and route each operation to the controller that actually owns
    the task, still filtered by the requested session's ownership closure.
  - A settled task no longer changes outcome when it is cancelled. Foreground
    `close` returns the existing entry for any terminal status, and background
    cancellation returns the recorded entry when the process is already
    inactive, so `completed`/`failed`/`closed` and `stopped`/`error` keep their
    status, timestamps and error text.
  - Attaching a lifecycle forwarder to a session that already has active work
    publishes an initial snapshot for every owned active child and background
    task. Without it, a resumed task that never transitions again stays
    invisible to the client.
  - New boundary coverage: `subagents/tests/tree_routing_tests.rs` (descendant
    discovery, deduplication, unknown-task rejection, observer-scope
    inheritance through two levels, and settled-outcome preservation for both
    close and cancel), a projection property test asserting stable tool-call
    IDs and non-regressing terminality over generated lifecycle walks, and a
    duplex assertion that an already-running background task is published when
    the forwarder attaches. Assembled provider-stream usage was already covered
    end to end by `streamed_audit.rs`; the Baseten parser and opt-in paths stay
    covered by `diapason-llm/tests/vidaimock_streaming.rs`.
- [x] (2026-11-01) EP-M5 second review repair: close the findings from
  Assessment-ID ACP-LODY-EP-20261031-2.
  - Attach-time snapshots now share the live path's queue accounting.
    `LifecycleQueueTracker` owns `is_closed`, `record_enqueued`, an awaited
    `send` and the test-only `depth`, and `publish_initial_task_snapshots`
    enqueues through `queue.send`, so one receiver dequeue can no longer cancel
    another source's tracked depth.
  - The `SESSION-ISOLATION` property now covers its stated domain: acyclic
    mixed forests of 3 to 32 tasks across two to four session roots, with
    foreground and background nodes, every status, shuffled delivery order and
    a direct-child-only negative control rejected by a generated nested
    witness.
  - The nested duplex test cancels an owned grandchild directly while its
    sibling and parent stay running, then confirms that closing the child
    settles the remaining subtree. It also compares the complete foreign and
    unknown error values for both output and cancel.
  - The assembled Baseten usage tests now carry the `USAGE-DELTA` assembled
    evidence, replacing the older split provenance in the EP-M5 addendum.
  - Tolerances record the measured scope for this head (32 production paths,
    1,496 insertions, 168 deletions, 1,328 net) and state that both the file
    and line tolerances are exceeded under directed scope.
- [x] (2026-11-01) EP-M5 third review repair: close the findings from
  Assessment-ID ACP-LODY-EP-20261101-3.
  - Channel publication and its accounting now share one synchronous critical
    section. `try_send` counts while holding the state lock across
    `Sender::try_send`, and the awaited path reserves capacity first, then
    checks closure, counts and publishes through the permit under the same
    lock, so the synchronous lock is never held across an await.
  - `the_forwarder_never_observes_an_unaccounted_item` is a concurrent
    invariant regression, not a deterministic reproduction of the removed
    window. Over 256 rounds on a multi-threaded runtime it asserts the
    receiver observes depth one at its own observation point before
    dequeueing, and that an empty channel leaves tracked depth, the metric
    depth and the drain count at zero. A scheduler that never selects the
    producer's former publish/count interval cannot make this test fail a
    faulty implementation.
  - `the_pre_repair_publish_then_count_order_fails_the_invariant` supplies the
    deterministic negative control the concurrency test cannot: it reproduces
    the old order literally against the same tracker (publish, receive,
    dequeue, then count) with no scheduler involvement, and shows the
    observation point reports zero, the dequeue is lost and the channel is
    empty while depth stays one. The repaired production paths cannot reach
    that state because they hold the state lock from before publication
    through the count.
  - The managed-background ownership predicate is now shared:
    `lody::owned_background_ids` selects by `owner_session_id` for both list
    and cancel, and
    `lody_tests.rs::background_ownership_is_the_owner_session_field` proves it
    over generated owned, foreign and ownerless records in shuffled order with
    an owner-agnostic negative control.
  - The forest property is documented as foreground-controller ancestry that
    includes the entry's `background` flag, and node 0 is forced background so
    every case carries a background witness. Managed background records are
    covered separately by the owner-session property.
  - Tolerances re-measured for this head: 32 production paths, 1,509
    insertions, 168 deletions, 1,341 net.
  - Committed as `60b2c4cc5ea8c39ce15e4f844888106af6af0233` and pushed over SSH.
    All eight deterministic gates ran sequentially on that commit: seven
    passed with exit 0, and `check-ast-grep` took the Makefile's optional-skip
    branch because the host binary is not executable. The test gate ran 10,523
    tests with 10,523 passes and 23 skips. Evidence bundle recorded below.
- [x] (2026-11-01) EP-M5 fourth review repair: close the qualifications from
  Assessment-ID ACP-LODY-EP-20261101-4.
  - The 256-round concurrency test is documented as a concurrent invariant
    regression, not a deterministic reproduction of the removed window.
  - `the_pre_repair_publish_then_count_order_fails_the_invariant` supplies the
    deterministic negative control: it reproduces the old publish, receive,
    dequeue and count order against the same tracker without involving the
    scheduler and shows the invariant failing, so the concurrent test's
    observation point is known to discriminate the old ordering.
  - Committed as `80eb649ed51fa856609f7c766a7a29f332a24716` and pushed. The
    release gates ran again on that commit and installation from the worktree
    succeeded; the resolved binary is `/home/leynos/.cargo/bin/vtcode`
    reporting `vtcode-core 0.156.1`. Evidence bundle recorded below.
- [x] (2026-11-01) EP-M5 fifth review repair: close the two Codex P2 findings.
  - **Owner-derived ids collided.** `background_record_id` derived the record
    id from the agent name alone, so two sessions in one workspace that both
    launched `worker` produced the same id. The unscoped controller loads the
    shared ledger into a map keyed only by `record.id`, which collapsed the
    pair, and the unscoped save then rewrote the ledger from that map and
    erased the loser permanently. `background_record_id_for_owner` now
    qualifies the id with the sanitized owner (`background-worker@<owner>`)
    while an unscoped controller keeps the workspace-global plain id, because
    ownerless records it creates must not change id on every restart.
    `PersistedBackgroundRecord::canonicalize_id` rewrites older persisted ids
    on load from `(agent_name, owner_session_id)`, so the ledger's own
    records migrate to the same canonical form.
  - **List never detected exit.** `_lody/subagents/list` projected the cached
    `background_status_entries()`. Only `refresh_background_processes`
    detects process exit and publishes the terminal lifecycle state, and the
    ACP management handlers never called it, so a process that had already
    exited kept being reported as running until an unrelated cancel or output
    request refreshed it. The list path now calls
    `refreshed_background_entries`, which refreshes each owned controller
    before projecting.
  - New coverage: `sibling_owners_keep_distinct_records_for_the_same_agent`
    (two owners sharing one persisted id survive an unscoped load and save),
    `owner_scoped_record_ids_distinguish_owners_and_keep_the_global_id`,
    `managed_background_records_capture_the_owning_scope` (a scoped controller
    tags its record with the owner; an unscoped controller leaves it
    ownerless), updated canonical-id expectations in the existing owner-scope
    test, and `listing_refreshes_background_records_before_projection` in
    `lody_management.rs`, which seeds a running record whose exec session is
    missing with `desired_enabled: false` and shows the cached projection
    reports `Running` while the refreshed one reports `Stopped` without a
    respawn.
- [x] (2026-11-01) EP-M5 sixth review repair: close the CodeRabbit findings on
  `0094f4928` and the regression that repair introduced.
  - **Settled cancel kept restoring.** `begin_background_cancellation` returned
    early for an already-terminal record without clearing `desired_enabled`, and
    the already-terminal path in `cancel_background` returned without saving.
    Restore selection reads `desired_enabled` alone, so a cancelled settled task
    could be relaunched. Cancel now clears the flag for a settled record while
    preserving its status, timestamps and error text, and saves the state.
    Regression: `cancelling_a_settled_background_record_keeps_it_out_of_restore`
    cancels an errored record, checks the error survives, then checks a
    restored controller keeps the flag clear and does not relaunch it.
  - **Snapshot taken outside the persistence lock.** `save_background_state`
    read the in-memory map before acquiring
    `background_state_persistence_lock`, so two concurrent saves could snapshot
    v1 and v2 and write them in the opposite order, leaving the older snapshot
    on disk. The snapshot is now taken while the lock is held.
  - **Owner-qualified ids broke a restore fixture.**
    `nested_scope_never_restores_the_workspace_background_ledger` persisted
    `background-root` while its helper's `agent_name` is `watcher`, and
    `canonicalize_id` rewrites the id on load, so the restore assertion compared
    `background-watcher@parent-session` with `background-root`. The fixture now
    builds its id with
    `background_record_id_for_owner("watcher", Some("parent-session"))` and uses
    that id throughout.
  - **Config-reference code spans.** `format_code_span` pads a value that starts
    or ends with a backtick, and its parameters are documented in a NumPy-style
    docstring. Two tests pin the leading- and trailing-backtick cases.
  - **Docs corrections.** `docs/config/config.md` and
    `docs/development/model-profiles.md` no longer claim
    `supports_stream_usage` applies to an `openai-responses` profile, and
    `docs/guides/zed-acp.md` together with `docs/acp/ACP_INTEGRATION.md` state
    that the advertised capabilities describe the launch workspace and that a
    session-scoped setup failure returns `subagent_management_unavailable`.
  - **Test module cohesion.** The Lody management tests moved from
    `handlers/tests/session.rs` to `handlers/tests/lody_management.rs`, with a
    `lody_list` helper replacing duplicated request construction and every
    `unwrap()` replaced by an expectation message. The 607-line
    `task_lifecycle/projection_tests.rs` was split into `projection_tests.rs`
    (projection and ordering properties), `forwarder_duplex_tests.rs` (duplex
    transport ordering) and `queue_accounting_tests.rs` (accounting invariants),
    with the shared fixtures made `pub(super)` in `projection_tests`.
  - Committed as `547a601f2`, then amended to `3f8f65c67` after
    `make check-fmt` reported `mdtablefix` re-wrapping in
    `docs/acp/ACP_INTEGRATION.md`, `docs/config/config.md` and
    `docs/development/model-profiles.md`. That failed run is
    `/tmp/check-fmt-pr14-r12-20261101T060516Z.out`; `make fmt` applied the
    re-wrap and the amended candidate passes.
  - All eight deterministic gates ran sequentially on `3f8f65c67`:
    `check-fmt` 0 (`/tmp/check-fmt-pr14-r13-20261101T060914Z.out`), `lint` 0
    (`/tmp/lint-pr14-r13-20261101T064128Z.out`; the first attempt at
    `/tmp/lint-pr14-r13-20261101T061010Z.out` was stopped by the harness time
    limit while queued behind compiler admission and restarted once),
    `typecheck` 0 (`/tmp/typecheck-pr14-r13-20261101T065452Z.out`), `test` 0
    with 10,528 passed and 23 skipped
    (`/tmp/test-pr14-r13-20261101T071432Z.out`), `build` 0
    (`/tmp/build-pr14-r13-20261101T073441Z.out`), `test-harness` 0
    (`/tmp/test-harness-pr14-r13-20261101T074705Z.out`), `check-ast-grep` 0 by
    the Makefile's optional-skip branch because the host binary is not
    executable (`/tmp/check-ast-grep-pr14-r13-20261101T075855Z.out`), and
    `advisory` 0 in warn mode
    (`/tmp/advisory-pr14-r13-20261101T080037Z.out`). No ast-grep scan ran.
- [x] (2026-11-01) EP-M5 seventh review repair: close the two qualifications
  CodeRabbit raised on `efaed7edf` after reading the disposition replies.
  - **Module line limit.** `handlers/tests/session.rs` (415 lines) kept the
    session-lifecycle, turn-semantics and hook tests and moved the blocking
    provider, the `reject_concurrent_prompt` helper and the concurrency duplex
    test to `session_prompt_race.rs`. `handlers/tests/lody_management.rs`
    (841 lines) was split into `lody_management.rs` (capability tests and the
    management round trip), `lody_nested_management.rs` (the nested delegation
    test) and `lody_support.rs` (fixtures, the parked provider and the Lody
    request helpers, all `pub(super)`). Final sizes: 281, 137, 344, 295 and
    199 lines.
  - **Remaining inline requests.** The two `LODY_SUBAGENTS_LIST_METHOD`
    requests still built inside the nested test now call `lody_list` for the
    owning session and for the sibling session.
  - **Duplex harness.** `task_lifecycle/forwarder_duplex_tests.rs` now owns a
    single `ForwarderDuplex` helper that builds the channels, the metrics
    collector and queue, the forwarder, the notification sink, the bounded
    receive and the teardown; both transport tests supply only their event
    sequence and assertions. The file is 155 lines.
  - Test names, assertions and behaviour are unchanged. Committed as
    `2cfcabb81`, and both replies were posted inline through the comment-token
    pool.
  - All eight deterministic gates ran sequentially on `2cfcabb81`: `check-fmt`
    0 (`/tmp/pr14-r14-check-fmt.out`), `lint` 0
    (`/tmp/pr14-r14-lint.out`), `typecheck` 0
    (`/tmp/pr14-r14-typecheck.out`), `test` 0 with 10,528 passed and 23
    skipped (`/tmp/pr14-r14-test.out`), `build` 0
    (`/tmp/pr14-r14-build.out`), `test-harness` 0
    (`/tmp/pr14-r14-test-harness.out`), `check-ast-grep` 0 by the Makefile's
    optional-skip branch because `ast-grep` is absent
    (`/tmp/pr14-r14-check-ast-grep.out`), and `advisory` 0 in warn mode
    (`/tmp/pr14-r14-advisory.out`). No ast-grep scan ran.

- [x] (2026-11-07) Ported onto the Diapason rename.
  - The base branch adopted commit `70d92ddde "Adopt Diapason naming across
    the VTCode fork (#188)"`, which renamed every crate (`vtcode-*` →
    `diapason-*`), the workspace directory (`.vtcode` → `.diapason`), the
    config type (`VTCodeConfig` → `DiapasonConfig`), and the `colour` spelling.
    The feature branch predates it, so PR #14 reported `CONFLICTING`/`DIRTY`
    across roughly 3000 files.
  - The feature was squashed to one commit and replayed onto
    `a159f03b4` (`refs/evidence/base-tip2`) with Git's own zdiff3 merge
    backend. Ambient global Weave attributes were bypassed deliberately; the
    repository has no tracked `.gitattributes`.
  - 27 code and 5 documentation conflicts were resolved. Feature-owned files
    were renamed; base-owned test scaffolding was kept and extended with the
    feature's new fields; the base's earlier `_diapason/taskLifecycle`
    iteration was superseded by the feature's standard `session/update`
    projection and `_lody/*` management requests.
  - Stale identifiers were swept (`vtcode_core::` → `diapason_core::`,
    `VTCodeConfig`/`VTCodeSessionLifecycleState` → `Diapason*`,
    `.vtcode/state` → `.diapason/state`, `vtcode acp` → `diapason acp`), the
    proptest regression seed was relocated under `diapason-acp`, and
    `Cargo.lock` was regenerated so `diapason-acp` records its `wiremock`
    dev-dependency. Ported head: `d1834e73a` on `port/lody-on-diapason`.
- [x] (2026-11-08) EP-M5 eighth review repair: close the remaining
  `Testing (Overall)` coverage gaps and restack onto the advanced base.
  - CodeRabbit's pre-merge reconciliation reply kept the error-level
    `Testing (Overall)` row open and named three gaps: management tests that
    did not assert the projected status or start/end instants, projection
    precedence and pre-epoch clamping that covered only one task kind and one
    emission form, and tail-bound assertions written against the constants
    rather than the transport literals.
  - `lody_management.rs` now asserts the literal ACP transport contract: a
    default of 200 lines, acceptance of 10,000, and rejection of 10,001.
  - `projection_tests.rs` exercises error > summary > description precedence
    and pre-epoch clamping of both the start and end instants for both task
    kinds and both emission forms, with post-epoch control cases so the test
    cannot pass by clamping everything.
  - The management duplex test now waits for the controller to record the
    background task's start and end, then compares the listed `status`,
    `startedAtEpochSeconds` and `endedAtEpochSeconds` against that record, and
    asserts an active task reports a null end instant. The nested test does the
    same for foreground tasks, including the `killed` status and end instant of
    a cancelled grandchild.
  - The base branch advanced from `a159f03b4` to `37d493337` (five commits,
    including the tool-recovery review round). The five feature commits were
    replayed onto the new tip with Git's zdiff3 backend; one conflict in
    `session_workspace.rs` was resolved by keeping both the base's
    `with_metrics` port builder and the feature's
    `attach_session_subagent_controller`. The base's new
    `SessionHandleBootstrap` fixture needed the feature's
    `subagent_controller: None` field.
- [x] (2026-11-08) EP-M5 ninth review repair: close the six findings from the
  2026-11-07 review of `30d4be819`.
  - `lody_management.rs` was 563 lines and breached the repository's 400-line
    module limit. The test module moved verbatim to `lody_management_tests.rs`
    (declared `#[cfg(test)] #[path = "lody_management_tests.rs"] mod tests;`),
    and `ManagedTask`, `managed_child_task`, `managed_background_task` and
    `epoch_seconds` moved to `lody_management/projection.rs` with `pub(super)`
    visibility. The parent is now 392 lines; test names are unchanged because
    the module path is still `zed::agent::lody_management::tests::*`.
  - `background_status_entries_with_liveness` ignored the restart budget, so a
    background process that had already spent its single restart was still
    projected as `Starting` — reported to ACP as `running` and kept inside
    `activeOnly` — although a refresh would settle it as `Error`. The overlay
    now reads `record.restart_attempts` and reports `Error` once the budget is
    spent, while preserving `Starting` for a restart genuinely in progress
    (budget still available, or the cached status already `Starting` because
    the counter was incremented before the replacement exec session was
    registered). It remains a pure query.
  - `openai_streaming.rs` gained an `api_format = "auto"` case proving the Auto
    route reaches Chat Completions with `stream_options.include_usage` and
    retains the terminal usage frame.
  - `docs/acp/ACP_QUICK_REFERENCE.md` and `docs/acp/ACP_INTEGRATION.md` now
    document the request and response shape of all three `_lody/subagents/*`
    methods, derived from `lody_management.rs`: `sessionId` required for all
    three, `taskId` additionally for `cancel` and `output`, the `tail` default
    of 200 with a hard maximum of 10,000, the `camelCase` task fields, the
    `running`/`completed`/`failed`/`killed` status set, and the explicit `null`
    end instant of an active task.
  - The "List and output are read-only" claim was wrong for a background task:
    `subagent_output` refreshes the controller first, so it can persist state
    and, with auto-restore enabled, respawn an exited process. The ExecPlan and
    `docs/development/acp-runtime.md` now state that list is a pure query,
    foreground output is a pure snapshot read, and background output is not.
  - The focused test command now uses `-p diapason-acp`, and the installation
    checks verify the `diapason` binary as well as the legacy `vtcode` path.
    Dated evidence blocks were deliberately left verbatim.
- [x] (2026-11-10) EP-M5 tenth review repair: close the nine findings from the
  2026-11-10 review of `077ed7615`, after the stacked parent landed and this
  branch was retargeted onto `main`.
  - Two test modules breached the 400-line budget. `lody_management.rs` lost
    its capability and bounded-failure cases to `lody_management_errors.rs`
    (146 lines) and three duplicated request blocks to the shared
    `lody_support.rs` helpers; it is now 385 lines. `projection_tests.rs` lost
    its full-metadata section to `projection_metadata_tests.rs` (314 lines)
    and is now 261 lines.
  - `subagent_output` refreshed the controller before reading the tail, which
    made a query into a command: it could persist state and, with auto-restore
    enabled, respawn an exited process. The refresh is removed, so all three
    management methods are pure projections; `ACP_INTEGRATION.md`,
    `ACP_QUICK_REFERENCE.md` and `docs/development/acp-runtime.md` state that
    contract.
  - Three overlapping liveness-projection tests became one `#[rstest]` table
    with named `exhausted_budget`, `restart_in_progress` and `available_budget`
    cases, keeping the mutation-safety test separate because it asserts a
    different property.
  - The guides publish marked request and response examples for all three
    management methods plus the usage notification. A new
    `lody_management_doc_tests.rs` loads them through the shared
    `doc_examples` loader and decodes them with the handler's own request types
    and the management projection, so a guide that drifts from the wire shape
    fails a test instead of misleading a client author.
  - `meta.lody.task` is corrected to `_meta.lody.task` in `ACP_INTEGRATION.md`,
    matching where the projection writes it.
  - The client-side duplex tests raised their outer timeouts from 5 s to 30 s
    so a queued compile or a loaded host cannot fail them spuriously.
  - `docs/development/acp-runtime.md` now records that lifecycle forwarding is
    best effort: the bounded channel drops an update when full or closed and
    counts it, and clients reconcile through `_lody/subagents/list`.
- [x] (2026-11-10) EP-M6 assessment follow-through: close the four items the
  assessment of `d1bf8d273` left open, plus the ExecPlan framing corrections.
  - `BackgroundOutputReader` is a new injectable port in
    `subagents/background_output.rs` with `ExecSessionOutputReader` as its
    default adapter; `SubagentControllerConfig.output_reader` lets a caller
    substitute storage access while tail bounds and error mapping stay in the
    adapter.
  - The ACP read boundary compares full records, exact ledger bytes, child
    liveness and the notification count across a `_lody/subagents/output` read.
  - A new prompt regression covers an absent session controller while a shared
    workspace controller stays attached.
  - The Context passage and the Tolerances paragraph now mark the pre-rename
    notification and the large regeneration as historical, and record the
    current two-addition configuration-reference diff.

## Surprises & discoveries

- Observation: the repository identity changed mid-flight. `leynos/vtcode` is
  now "Diapason, a df12 Productions hard fork of VTCode focused on ACP control
  and observability". Evidence: `70d92ddde` and the `diapason-*` crate tree on
  the base branch. Impact: the feature could not be merged as authored; it had
  to be replayed onto the renamed tree, which is what the port above records.

- Observation: Lody's version-1 task schema accepts only `pending`,
  `in_progress`, `completed` and `failed`; it does not accept `killed`.
  Evidence: `packages/shared/src/acp/claude-subagent-task.ts` in the
  checked-out Lody source defines the closed status enum used by
  `_meta.lody.task`. Impact: a closed child maps to `failed`, with its error
  retained, rather than the unsupported `killed` value in the draft risk
  mitigation.
- Observation: the EP-M1 red run failed at compile time because
  `lody_task_session_update` was intentionally absent. Evidence:
  `/tmp/red-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm1.out` reports
  `E0425` from the new task lifecycle unit test. Impact: the red test directly
  proves that the new standard ACP adapter is required; the existing private
  notification cannot satisfy it.
- Observation: EP-M1 passed the complete repository release gate and was
  committed as `16ba7b5160a28aab2fcf1d47cb8d37bc9c28892f`. Evidence:
  `/tmp/check-VTCode-fix-acp-lody-task-lifecycle-negotiation-2.out` records
  rustfmt, policy checks, Clippy, build, 6,582 tests, harness regressions and
  rustdoc passing. Impact: the standard lifecycle repair is a complete,
  independently releasable plateau.
- Observation: persisted background records are loaded into every controller
  for a workspace without an explicit owning ACP session, while background
  cancellation itself performs no ACP ownership check. Evidence:
  `SubagentController::new` loads `background_children` from workspace state;
  `BackgroundSubprocessEntry` contains generated runtime and exec session IDs
  but no parent ACP session ID. Impact: EP-M2 cannot prove `SESSION-ISOLATION`
  for background list, cancel or output using the existing controller state.
  This activates the plan's security tolerance and requires a deliberate
  persisted-model/API expansion or removal of background management from this
  stack.
- Observation: the current public background snapshot API hard-limits previews
  to 24 lines, while the approved Lody output contract specifies a caller
  default of 200 and a hard maximum of 10,000. Evidence:
  `SUBAGENT_PREVIEW_LINES` and `background_snapshot()` clamp both live and
  archived output before the ACP adapter can apply a requested tail. Impact:
  meeting the output contract also requires extending the controller API rather
  than adding only an ACP adapter.
- Observation: ACP SDK `ExtRequest` is a schema value, not a directly
  registerable typed request handler. Evidence:
  `ClientRequest::ExtMethodRequest` owns extension dispatch and the SDK strips
  the leading underscore before constructing `ExtRequest`. Impact: EP-M2 must
  use a custom untyped dispatcher or a carefully scoped `ClientRequest`
  catch-all that returns `Handled::No` for standard requests.
- Observation: filtering persisted records only when a controller loads is not
  sufficient isolation: an owner-scoped save would otherwise delete foreign and
  legacy records from the shared workspace state file. Evidence:
  `save_background_state` previously replaced the whole persisted record set
  with the controller's in-memory subset. Impact: scoped controllers now
  receive their real ACP session ID before restore and merge only their owner's
  records under a process-wide persistence lock; unscoped CLI controllers
  retain replace-all semantics.

- Observation: truthful background-task negotiation is controlled by
  `background_subagents_enabled`, not by the broader
  `managed_background_runtime` predicate. Evidence: the EP-M2 capability and
  duplex tests exercise the configured background-subagent feature flag
  directly. Impact: ACP advertises background tasks only when that capability
  is enabled; unrelated runtime state cannot cause an unsupported promise.

- Observation: EP-M2's red tests exposed absent ownership and management
  plumbing; the expanded core and ACP suites then passed the contract. Evidence:
  `/tmp/red-vtcode-core-epm2.out`, `/tmp/green-vtcode-core-epm2-final.out`
  (5/5),
  `/tmp/red-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm2-acp.out`, and
  `/tmp/test-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm2-final.out`
  (6/6). Impact: EP-M2 is complete; provider usage and custom-provider
  streaming opt-in are the remaining implementation work.

- Observation: VTCode already emits the model's task tracker as a standard ACP
  `Plan`, including blocked-task labels and durable replay. Evidence:
  `crates/codegen/vtcode-acp/src/zed/agent/task_progress.rs` and its duplex
  tests in `zed/agent/handlers.rs`. Impact: no new plan/task-tracker protocol
  is required. The Lody `tasks` capability will advertise only enabled
  background-subagent work.
- Observation: `_vtcode/taskLifecycle` is neither a standard ACP task update nor
  a Lody-recognized legacy extension, and its discriminator is incompatible
  with Lody's Claude compatibility parser. Evidence:
  `crates/codegen/vtcode-acp/src/zed/agent/task_lifecycle.rs` uses
  `message.type`; Lody commit `dd241fd4108ba5de2f7e2d8d627713152d812a06`
  recognizes only `_claude/taskLifecycle` and `_kimi/taskLifecycle` legacy
  carriers using a different shape. Impact: the custom notification must be
  removed rather than renamed.
- Observation: the existing `SubagentController` already exposes status,
  close/cancel, child snapshots and background output previews. Evidence:
  `vtcode-core/src/subagents/mod.rs`, `controller_spawn_run.rs` and
  `controller_background_ops.rs`. Impact: Lody management is an ACP adapter
  concern, not a new core subsystem.
- Observation: Baseten documents per-request token usage, cached input tokens
  and final streamed usage, but the final usage chunk is conditional on
  `stream_options.include_usage: true`. Evidence: Baseten's Chat Completions
  reference and GLM-5.3 Flash model page; VTCode currently adds the option only
  for native OpenAI in `vtcode-llm/src/providers/openai/provider/streaming.rs`.
  Impact: negotiated Lody usage would remain empty for the user's Baseten
  sessions without a provider-profile opt-in.
- Observation: Lody's canonical usage extension is the version-1
  `_lody/session/usage_update` method, and VTCode must advertise
  `usage: {version: 1}` even when a provider does not return usage. Evidence:
  the Lody Core usage method and the EP-M3 capability and mapping tests;
  `/tmp/test-vtcode-acp-fix-acp-lody-task-lifecycle-negotiation-epm3-final.out`.
  Impact: usage negotiation is stable across providers, while a response with
  no normalized usage produces no notification rather than invented counts.
- Observation: usage is emitted once per provider response, including each
  response in a tool loop, and the normalized terminal `choices: []` usage
  chunk is retained by the custom OpenAI-compatible adapter. Evidence: the
  official ACP duplex test and the custom-provider wiremock and vidai-mock
  tests recorded in the EP-M3 artefacts below. Version 1 replaces the staged
  prompt snapshot. Version 2 adds each response delta.
- Observation: custom-provider `supports_stream_usage` is sparse and defaults
  to false; resolved profile precedence controls the request, while native
  OpenAI request behaviour is unchanged. Evidence: the configuration precedence
  and request-shape tests in
  `/tmp/test-vtcode-config-fix-acp-lody-task-lifecycle-negotiation-epm3.out` and
  `/tmp/test-vtcode-llm-wiremock-fix-acp-lody-task-lifecycle-negotiation-epm3.out`.
  Impact: existing proxy configurations remain safe, and only an explicitly
  opted-in compatible endpoint receives `stream_options.include_usage`.
- Observation: the first standalone ACP usage duplex check exposed timing and
  extension-method normalization assumptions; the final test uses the official
  ACP extension channel and passes after those boundaries were made explicit.
  Evidence: the final green transcript is
  `/tmp/test-vtcode-acp-usage-duplex-fix-acp-lody-task-lifecycle-negotiation-epm3-green.out`.
  Impact: the behavioural test validates the wire contract rather than a
  direct helper invocation.
- Observation: Baseten's aggregate `/v1/model_apis/usage` endpoint is bucketed
  across requests and API keys. Evidence: Baseten's model API pricing and
  limits documentation. Impact: it is unsuitable for per-turn ACP usage and is
  out of scope.
- Observation: nested subagents were invisible to both lifecycle forwarding and
  management. Evidence: a nested controller is stored in the parent's
  `ChildRecord::child_controller`, not in the root controller's `children` map,
  and the ACP observer registry is keyed by the session passed to
  `register_progress_observer`. Impact: the root's status list, its observer
  and the management RPCs all missed grandchildren, and a nested controller
  published under its own child session key. The repair adds descendant
  traversal plus observer-scope inheritance rather than duplicating registries.
- Observation: cancelling an already-settled task rewrote its outcome. Evidence:
  `close_single` unconditionally set `Closed`, and background cancellation
  transitioned any non-`Running` record through the cancellation path. Impact:
  a client that re-sent cancel for a completed task observed a
  `failed`/`killed` task, so close and cancel now return the recorded terminal
  entry unchanged.
- Observation: a lifecycle forwarder attached after background restoration saw
  no events for tasks that were already running and never changed again.
  Evidence: the forwarder only receives transitions queued after observer
  registration, while restoration loads active records first. Impact: the
  forwarder now publishes an initial owned-and-active snapshot on attach.

## Decision log

- Decision: stack this work directly on PR #13 rather than the unpublished
  skill-discovery or context-limit branches in the original worktree.
  Rationale: the user requested a new stacked PR, and PR #13 is the latest
  published stack layer. This avoids silently coupling the integration to
  unrelated unpublished commits. Date/Author: 2026-08-28 / Codex.
- Decision: use standard ACP `ToolCall`/`ToolCallUpdate` messages with stable
  `task:<task-id>` identifiers and `_meta.lody.task` snapshots. Rationale: this
  is the Lody contract and remains meaningful to non-Lody ACP clients, unlike a
  provider-specific lifecycle notification. Date/Author: 2026-08-28 / Codex.
- Historical decision (usage negotiation superseded on 2026-12-12).
  Negotiate `usage: {version: 1}` unconditionally,
  `tasks: {version: 1, background: true}` only when
  `background_subagents_enabled` is true, and `subagents` only when a
  controller exists. Advertise list, cancel and output only after their
  handlers land in the same coherent commit. Rationale: capabilities are
  promises, not product marketing. Date/Author: 2026-08-28 / Codex.
- Historical decision (2026-08-28, superseded on 2026-12-12). The initial
  design assumed the client summed all response deltas. The pinned tracker
  actually replaces ordinary staged updates before flushing.
- Decision: add `supports_stream_usage` to custom-provider profiles rather than
  special-casing Baseten hostnames. Rationale: the capability is part of the
  OpenAI-compatible peer contract, while hostname inference is brittle and
  would expose other proxies to known 400 responses. Date/Author: 2026-08-28 /
  Codex.
- Decision: extend persisted background records with an optional owning ACP
  session identifier, treat a missing identifier as legacy unowned state, and
  exclude such records from every ACP list, cancel and output operation. Add a
  controller API that returns a caller-requested output tail under a hard
  bound, while preserving the existing 24-line preview API for current callers.
  Rationale: explicit ownership is the only available basis for proving session
  isolation across process restarts. An optional additive field keeps old
  records deserializable without granting them new authority, and a new bounded
  API avoids silently changing existing preview behaviour. Date/Author:
  2026-08-28 / Codex, approved by the user as option 1.
- Decision: gate the advertised background-task capability with
  `background_subagents_enabled`. Rationale: negotiation must describe the ACP
  feature that is actually enabled, rather than infer support from a separate
  runtime-management predicate. Date/Author: 2026-08-28 / Codex.
- Decision (2026-12-12): retain version 1 as the default and negotiate
  version 2 only with an explicit client opt-in. The pinned client's
  `applyUpdateToState` replaces the staged ordinary update before flushing, so
  send cumulative prompt snapshots to version 1. Keep response deltas and
  disjoint completion counts for version 2. This supersedes the original
  additive assumption below.
- Historical decision: advertise Lody usage version 1 unconditionally, but emit
  the canonical `_lody/session/usage_update` only when a provider response
  carries normalized usage. Emit one delta per response, including every
  tool-loop response, and mirror the delta in the response model's `modelUsage`
  entry. Rationale: capability negotiation is stable, absent provider data is
  not fabricated, and Lody's accumulator expects additive per-response values.
  Date/Author: 2026-08-28 / Codex.
- Decision: make custom-provider streamed usage a sparse profile capability,
  defaulting to false and following resolved profile precedence; leave native
  OpenAI behaviour unchanged. Rationale: OpenAI-compatible proxies vary in
  support for `stream_options.include_usage`, so an explicit opt-in preserves
  existing request compatibility while enabling Baseten-shaped terminal usage.
  Date/Author: 2026-08-28 / Codex.
- Decision: carry the generated configuration reference as a full regeneration
  — 928 added and 926 removed lines — instead of the two-row change first
  intended. Rationale: `scripts/generate_config_field_reference.py` proved both
  `supports_stream_usage` schema paths exist; a later commit then regenerated
  the file and a formatting pass re-laid it out. `8de48ee03` restored the full
  JSON defaults the checked-in reference had truncated
  (`agent.onboarding.recommended_actions`, `commands.extra_path_entries`,
  `permissions.auto.block_rules` and peers), and the formatting pass re-laid
  the widened table at mdtablefix's canonical column widths. That regeneration
  was historical: its unrelated pre-existing drift was excluded, so only the
  two new schema rows were retained. Against
  `dfcc4ccfdd881abf833f265ed7ad44760af26d4e` the current diff is two additions
  and no deletions. Date/Author: 2026-08-28 / Codex; revised 2026-10-31 /
  Claude Code.
- Decision: derive nested-task visibility from the existing controller tree
  instead of introducing a session-to-controller registry. Rationale: the tree
  is already the authority for which controller spawned which child, it is
  reachable only through records the session already owns, and a second
  registry would have to be kept in sync with spawn, restore and shutdown.
  Date/Author: 2026-10-31 / Claude Code.
- Decision: a terminal task is immutable to cancel. Rationale: Lody's task
  lifecycle is a monotonic ladder, so re-sending cancel for a completed or
  failed task must return the recorded outcome rather than manufacture a new
  terminal state. Date/Author: 2026-10-31 / Claude Code.
- Decision: publish an initial snapshot when the forwarder attaches rather than
  buffering restoration transitions. Rationale: the forwarder is attached per
  session and may attach after restoration has already completed; replaying the
  live owned-and-active snapshot is bounded, idempotent and does not resurrect
  terminal history the client never saw. Date/Author: 2026-10-31 / Claude Code.
- Decision: inject the two controller locks as `SubagentLockScope`, keeping a
  process-global `default_lock_scope()` for controllers that name no scope, and
  merge owner-scoped background records rather than replacing the shared
  ledger. A save joins records on their canonical id with the newest
  `updated_at` winning, removes only its own owner's dropped records, and lets
  a persisted cancellation outrank a later refresh of the same exec session.
  Rationale: the former adoption and persistence statics could not be injected
  or observed independently, while an unscoped controller must still exclude
  every other such controller in the process, so the default is the
  compatibility path; and because sessions and processes share one ledger,
  replacement would delete another owner's record or resurrect a task cancelled
  under a stale copy. Date/Author: 2026-11-19 / Claude Code.

## Outcomes & retrospective

EP-M1 landed as an independently gated lifecycle repair. Standard ACP clients
now receive task-shaped tool calls, Lody receives `_meta.lody.task`, and
capability negotiation is truthful. EP-M2 crossed its explicit security
tolerance only after the user approved an additive persisted-model expansion:
explicit owner identifiers, fail-closed handling of legacy ownerless records,
and bounded caller-selected output tails. The exact dispatcher now serves
negotiated list, output and cancel requests, with real duplex coverage for
owned and foreign tasks. The core and ACP focused suites passed (5/5 and 6/6
respectively). EP-M3 then added canonical per-response Lody usage updates,
profile-controlled custom-provider streamed usage and local Baseten-shaped
playback/physics coverage. EP-M4 documented the negotiated extensions and
custom-provider opt-in, passed the complete release gate, installed the user
binary and published draft PR #14 as the fourth layer of stack #16. The plan is
complete. Review feedback then exposed three correctness gaps that the original
milestones missed: nested controllers were not walked by lifecycle forwarding
or management, cancelling a settled task rewrote its terminal outcome, and a
forwarder attached after restoration never published already-active work. EP-M5
repaired all three through the existing controller tree and added the boundary
coverage those gaps implied. The scope deviation recorded under Tolerances is
the honest cost of the approved ownership expansion plus that repair round. The
follow-on layer, PR #17, then delivered compaction activity metadata and
provider rate-limit notices. Provider limits, final-answer phase metadata and
scheduled tasks remain explicitly independent follow-ups.

## Context and orientation

Naming convention for this plan: every current crate path and identifier uses
the `diapason-*` / `diapason_core` / `diapason_commons` naming adopted by
`70d92ddde`. `vtcode-*` names survive only where they are historical records:
the rename paragraph in Progress, the Progress and Surprises entries written
before that port, `/tmp` gate-log filenames, installed-binary version strings,
and the pre-rename `_vtcode/taskLifecycle` wire name that this branch removed.

The ACP server lives in `crates/codegen/diapason-acp`. The SACP handler
registration and initialization response are in `src/zed/agent/handlers.rs`;
standard session notifications are sent through `src/zed/agent/updates.rs` and
`src/zed/connection.rs`. Per-session runtime state is in `src/zed/types.rs`.

`src/zed/agent/task_lifecycle.rs` subscribes to
`diapason_core::subagents::SubagentProgressEvent` and filters events by parent
ACP session. Before this change, it emitted the ignored pre-rename
`_vtcode/taskLifecycle` notification; the branch replaced that with the
standard ACP tool-call projection carrying `_meta.lody.task`, so the custom
notification is no longer emitted. The controller that owns those events is in
`crates/codegen/diapason-core/src/subagents`. It already provides status lists,
child shutdown, child transcript snapshots, background shutdown and background
output previews.

Lody extensions are negotiated in `agentCapabilities._meta.lody`. Version 1
defines `usage`, `tasks` and `subagents` independently. Session usage travels
through `_lody/session/usage_update`. Management uses `_lody/subagents/list`,
`_lody/subagents/cancel` and `_lody/subagents/output`. Lifecycle itself does
not use a custom method: it is a standard ACP tool call whose `_meta.lody.task`
value is a complete task snapshot.

The word "task" has three distinct meanings here. The model-facing
`task_tracker` is an ACP `Plan`. Lody's `tasks` capability says whether the
agent supports managed background or scheduled work. Lody task metadata is the
UI/history representation for subagents, background work or scheduled work.
Only the latter two are changed by this plan.

Provider responses carry `diapason_commons::llm::Usage` with prompt,
completion, cache-read and cache-creation counts. OpenAI-compatible streams
expose usage in a terminal SSE chunk only when requested.
`requests_stream_usage` adds `stream_options.include_usage` for native OpenAI
and for a custom OpenAI-chat provider only when its **resolved profile** reports
`supports_stream_usage = true`. The resolved value is layered: an explicit
`profiles.<model>.supports_stream_usage` overrides the provider-level
`supports_stream_usage`, and a profile that sets neither inherits the provider
default. Native OpenAI and Responses requests are unchanged.

## Conformance basis

- User requirement, 2026-08-28: implement negotiated Lody usage, tasks and
  subagents, beginning with the standard task-lifecycle repair.
- ACP SDK `agent-client-protocol = 2.0.0`, schema 1.5.0, and ACP v1
  extensibility/tool-call contracts pinned by this repository.
- Lody extension contract `LodyAI/acp-extension-core` main revision
  `23c792b910a903b74601e346473827106f991715` (`capabilities.ts`, `methods.ts`,
  `session.ts`, `usage.ts`).
- Lody client/parser revision
  `dd241fd4108ba5de2f7e2d8d627713152d812a06` in `/home/leynos/Projects/Lody`.
- Baseten Chat Completions, model API pricing/limits, observability and GLM-5.3
  Flash documentation as observed on 2026-08-28.
- No separate VTCode technical design or ADR governs Lody extensions. This
  ExecPlan is the lightweight architecture contract for this branch.

Trace links:

```plaintext
USER-LIFECYCLE -> EP-M1 -> acp_duplex_emits_lody_task_updates
USER-SUBAGENTS -> EP-M1 -> EP-M2 -> acp_duplex_manages_only_session_tasks
USER-TASKS -> EP-M2 -> lody_background_capability_is_truthful
USER-USAGE -> EP-M3 -> baseten_usage_reaches_lody
```

## Verification plan

- Obligation: `NEGOTIATION-TRUTH`. Every advertised Lody feature has a working
  handler or emission path, disabled subagent/background features are omitted,
  and no unimplemented scheduled support is advertised. Method: parameterized
  unit tests plus official ACP duplex behavioural tests. Rationale: the state
  space is the finite cross-product of controller absent, controller present
  and background disabled/enabled. Domain: all capability combinations VTCode
  can construct. Artefact: tests beside `advertised_agent_capabilities` and in
  the ACP duplex harness in `zed/agent/handlers.rs`. Evidence: the red test
  observes missing `_meta.lody`; the green test parses exact versioned
  capabilities and successfully invokes every advertised method. Non-vacuity:
  include witnesses for no controller, child-only controller and
  child-plus-background controller; a negative control advertises no
  `scheduled` key and rejects an unknown `_lody` method.
- Obligation: `TASK-IDENTITY`. Every lifecycle update for one VTCode task uses
  one stable `task:<id>` tool-call identifier, carries a complete valid
  `_meta.lody.task` snapshot and maps terminal state monotonically. Method:
  table tests for the finite status enums and a property test over generated
  valid lifecycle sequences. Rationale: examples prove wire shape while
  generated sequences catch accidental identifier changes, terminal regressions
  and incomplete metadata. Domain: child and background statuses,
  summaries/errors and timestamp presence across sequences of length 1 through
  32. Artefact: `task_lifecycle.rs` unit/property tests and official ACP duplex
  lifecycle test. Evidence: the existing custom-notification assertion fails
  after the red expectation is changed; green observes an initial `ToolCall`,
  subsequent `ToolCallUpdate` values and no `_vtcode/taskLifecycle`
  notification. Non-vacuity: classify child/background and
  pending/running/terminal cases; include a seeded ID-changing mapper that the
  stable-ID property rejects.
- Obligation: `SESSION-ISOLATION`. List, cancel and output never reveal or
  mutate a task outside the requested ACP session, including nested children.
  Method: proptest-generated task forests plus behavioural requests over the
  duplex ACP connection. Rationale: ancestry and mixed-session arrangements are
  combinatorial and deserve wider coverage than hand-picked examples. Domain:
  acyclic forests up to 32 tasks across two to four session roots, with
  foreground and background nodes and every status. Artefact: pure
  ownership-selection property tests and handler-level ACP tests. Evidence:
  owned nested tasks are listed and manageable; foreign IDs return the same
  not-found response as unknown IDs and remain unchanged. Non-vacuity: require
  generators to produce direct, nested, foreign and background tasks; a
  negative control that filters only direct children must fail on a generated
  nested witness.
- Obligation: `USAGE-DELTA` retains its historical identifier. Verify both
  versions with the usage-mapping properties and duplex ACP tests. Each
  provider response with usage produces one notification. No usage means no
  notification. Cover zero and maximum `u32` counts, cache reads and writes,
  Unicode model names and the swapped prompt/completion negative control.
  - Default version 1 must retain both responses when only the last snapshot
    before a flush is persisted. Replay `lody_usage/tests/v1-prompt.json`
    through the pinned tracker. Expect 30 input tokens and 19 output tokens
    including seven reasoning tokens. Check both served models and verify
    that the next prompt starts from zero. Client-side reordering and missed
    flushes are tracked in #354.
  - Only an explicit numeric opt-in selects version 2. Check each response
    independently. Its visible completion count excludes reasoning, and the
    matching model entry equals the aggregate for that response.
- Obligation: `BASETEN-STREAM-USAGE`. A custom OpenAI-chat provider requests
  usage only when its resolved profile opts in, and a Baseten-shaped terminal
  usage chunk reaches the ACP Lody notification unchanged. Method:
  request-shape unit tests, wiremock-style deterministic provider playback and
  a vidai-mock physics test with streamed SSE chunks. Rationale: unit tests
  prove configuration, playback proves parser contract, and vidai-mock proves
  the assembled streaming path without external cost or nondeterministic
  network timing. Domain: provider default/profile override precedence,
  opt-in/out, content chunks followed by terminal usage, and usage absent
  despite opt-in. Artefact: custom-provider config/provider tests and the
  existing ACP provider fixture environment extended with a Baseten usage
  scenario. Evidence: request capture contains
  `stream_options.include_usage: true` only for the opted-in profile; Lody
  receives one update after the terminal chunk. Non-vacuity: the opt-out
  request is asserted to omit `stream_options`; a fixture with no terminal
  usage must produce no notification.

External axioms are limited to ACP's documented extension routing and Lody Core
revision `23c792b9` accepting the stated version-1 shapes. Baseten's documented
final usage chunk is treated as a peer contract; the repository-owned request
construction and parsing are still exercised against faithful local boundaries.
No formal prover or model checker is proportionate: the introduced invariants
are finite serialization, ownership filtering and monotone event mapping
without concurrency shared-memory semantics beyond the existing broadcast
channel.

EP-M5 evidence addendum (2026-10-31):

- `TASK-IDENTITY`: `subagents` projection property test
  `lifecycle_sequences_keep_stable_ids_and_monotonic_terminality` generates
  child and background lifecycle walks of length 1 to 32, asserts one stable
  `task:child-1` identifier, asserts only the first projection is a `ToolCall`,
  and asserts the projected terminality ordinal never regresses. The seeded
  ID-changing style negative control is the table test
  `maps_worker_and_background_states_to_lody_task_metadata`, which pins the
  identifier for every enum value.
- `SESSION-ISOLATION`: the ownership closure is proven combinatorially and
  behaviourally.
  `lody_tests.rs::ownership_selection_is_the_transitive_session_closure_of_a_mixed_forest`
  generates acyclic mixed forests of 3 to 32 tasks across two to four session
  roots, with foreground-controller entries of every status, covers the entry's
  own `background` flag, forces a background witness in every case, delivers
  the entries in shuffled order, and compares the answer with the
  generation-order answer. Its negative control is a direct-child-only filter
  that a generated nested witness rejects.
  `lody_tests.rs::background_ownership_is_the_owner_session_field` covers the
  separate managed-background path used by list, cancel and output:
  `lody::owned_background_ids` selects by `owner_session_id`, and the property
  generates records owned by the requested session, by a foreign root and by no
  session at all, in shuffled order, with an owner-agnostic filter as its
  negative control. Behaviourally,
  `subagents/tests/tree_routing_tests.rs::descendant_controllers_include_only_attached_child_scopes`
  and `descendant_controllers_deduplicate_shared_child_scopes` prove the walk
  reaches exactly the attached child scopes, once each.
  `nested_controller_publishes_under_the_root_observer_scope` and
  `nested_scope_is_inherited_through_more_than_one_level` prove a grandchild
  and great-grandchild publish under the root session key while the child key
  receives nothing. The official ACP duplex test
  `nested_subagent_management_is_owned_by_the_root_session` lists a child and
  two grandchildren, cancels one owned grandchild directly through the
  descendant controller, confirms the sibling and the parent stay running, and
  asserts that a foreign task returns exactly the same error value as an
  unknown task for both output and cancel. It also asserts that a background
  task which was already running is published when the forwarder attaches,
  closing the observation gap that allowed a running task to stay invisible.
- Attach-time publication accounting:
  `task_lifecycle/queue_accounting_tests.rs::initial_snapshot_enqueue_shares_accounting_with_live_updates`
  mixes an awaited initial snapshot with a live `try_send`, checks depth
  before and after each dequeue, and covers the closed-channel and full-channel
  paths, so neither enqueue source can cancel the other's tracked depth.
  `task_lifecycle/queue_accounting_tests.rs::the_forwarder_never_observes_an_unaccounted_item`
  exercises the concurrency boundary over 256 rounds on a multi-threaded
  runtime: publication and counting share one critical section, so the receiver
  sees depth one before it dequeues and an empty channel leaves depth, the
  metric count and the drain count at zero.
- Settled-outcome preservation is covered by
  `close_preserves_settled_foreground_outcomes` and
  `cancel_preserves_settled_background_outcomes`, which table the terminal
  statuses and assert status, completion/end timestamps and error text survive
  a cancel.
- `USAGE-DELTA` assembled coverage is
  `crates/codegen/diapason-acp/src/zed/agent/handlers/tests/tools/assembled_usage/chat.rs`,
  which starts a real custom-provider profile against a wiremock
  OpenAI-compatible origin, drives the ACP prompt pipeline, and asserts the
  terminal-usage chunk produces exactly one `_lody/session/usage_update` while
  a usage-free stream publishes no update; the same test also asserts the opt-in
  `stream_options.include_usage` request shape.
  `crates/codegen/diapason-acp/src/zed/agent/handlers/tests/tools/streamed_audit.rs`
  remains the synthetic-provider projection check, and
  `crates/codegen/diapason-llm/tests/vidaimock_streaming.rs` remains the parser
  boundary check.

## Plan of work

EP-M1 adds a private `zed/agent/lody.rs` module containing the versioned
subagent-lifecycle capability and task-metadata DTOs, then changes
`task_lifecycle.rs` to retain its broadcast subscription, session filter and
lifetime while replacing the custom extension notification. The forwarder will
remember which stable task IDs it has emitted: the first snapshot becomes
`SessionUpdate::ToolCall`, and later snapshots become
`SessionUpdate::ToolCallUpdate`. Both carry `_meta.lody.task` and a normal ACP
status/title. The obsolete method and legacy-shaped message builders will be
deleted. `handle_initialize` will advertise only
`subagents: {version: 1, lifecycle: true}` when an actual controller exists.

EP-M2 extends the private Lody module with typed management DTOs and registers
one `ExtRequest` dispatcher in `handlers::install_handlers`. Exact
`_lody/subagents/list`, `/cancel` and `/output` methods will parse typed
parameters, resolve the requested `SessionHandle` and controller, establish
task ownership, then call existing controller operations. List will combine
child and managed-background entries in deterministic ID order. Cancel will use
child `close` or background `force_cancel_background`. Output will render a
bounded tail (default 200 lines, hard maximum 10,000) from the existing child
snapshot or background preview. Unknown or foreign task IDs will share one
not-found response. The same commit will add `list`, `cancel` and `output`
negotiation flags, plus `tasks: {version: 1, background: true}` only when the
`background_subagents_enabled` capability is enabled.

EP-M3 emits a canonical `_lody/session/usage_update` after each provider
response that contains normalized usage, including every intermediate tool-loop
response. Version 1 reports running totals for this prompt in `usage` and
per-model totals in `modelUsage`. Version 2 reports only the current response
in both fields. A response without usage emits no notification. The
custom-provider profile gains sparse `supports_stream_usage` opt-in with
resolved profile precedence, while native OpenAI request behaviour remains
unchanged. The existing stream decoder preserves terminal `choices: []` usage.
Nested Baseten cached/reasoning detail remains optional: cached tokens are
included only when represented reliably in normalized `Usage`, and reasoning
tokens are not fabricated.

EP-M4 updates `docs/acp/ACP_INTEGRATION.md`, `docs/acp/ACP_QUICK_REFERENCE.md`,
the custom-provider configuration reference and any generated schema fixture
required by the established config workflow. It then runs release gates,
installs the user binary, updates this plan with evidence, pushes the branch
and opens a draft PR based on `fix/acp-unresolved-tool-recovery`.

Each milestone is test-first and ends with focused tests, full commit gates, a
commit and a user-level binary installation before the next milestone begins.

## Milestones and plateaus

- Identifier and outcome: EP-M1, standard task lifecycle visible to Lody and
  generic ACP clients with truthful lifecycle-only negotiation. Requirements
  and gaps: discharges USER-LIFECYCLE and advances USER-SUBAGENTS. Acceptance
  evidence: lifecycle duplex and property tests pass; custom method is absent;
  initialize advertises lifecycle only when a controller exists. Conformance
  check: existing event/filter/lifetime contracts remain intact, and no
  management handler is advertised prematurely. Recovery: revert the lifecycle
  commit; no persisted migration exists. Remaining gaps: management and usage.
  Compatibility decision: no compatibility layer for `_vtcode/taskLifecycle`;
  it had no documented consumer and Lody ignored it.
- Identifier and outcome: EP-M2, session-scoped Lody subagent/background-task
  management and truthful management/task negotiation. Requirements and gaps:
  discharges USER-SUBAGENTS and USER-TASKS. Acceptance evidence:
  list/cancel/output duplex tests and ownership property tests pass.
  Conformance check: no cross-session data, management flags match handlers,
  and scheduled support remains omitted. Recovery: revert handler registration
  and remove its advertised flags. Remaining gaps: provider usage.
  Compatibility decision: none; these are new versioned extension methods.
- Identifier and outcome: EP-M3, provider usage reaches Lody, including
  explicitly opted-in Baseten streams. Requirements and gaps: discharges
  USER-USAGE. Acceptance evidence: configuration tests (4/4), custom-provider
  wiremock playback (1/1), ACP usage and tool-loop tests (9/9), the official
  ACP usage duplex test (1/1), and vidai-mock physics (1/1) pass; see the EP-M3
  artefact block below. Version 1 consumers retain the latest cumulative
  snapshot for each prompt. Version 2 consumers add disjoint per-response
  deltas. Absent metrics stay absent, and the proxy-safe default remains off.
  Recovery: disable the profile flag or revert the usage commit. Remaining
  gaps: documentation/publication only. Compatibility decision: the new
  optional config field defaults off, so existing custom-provider request
  bodies remain byte-for-byte compatible.
- Identifier and outcome: EP-M4, documented, gated, installed and published
  stacked PR. Requirements and gaps: closes documentation and delivery
  requirements. Acceptance evidence: release gates, binary version/path, remote
  SHA, PR base and draft state. Conformance check: reconcile every discovery
  and trace link before marking COMPLETE. Recovery: use `gh stack push` after
  corrections; never force-push manually. Remaining gaps: provider limits,
  final-answer phase metadata and scheduled tasks remain independent
  follow-ups; compaction activity metadata and provider rate-limit notices were
  delivered by the follow-on PR #17 layer. Compatibility decision: none.

## Concrete steps

Work from:

```bash
cd /home/leynos/Projects/VTCode.worktrees/lody-task-lifecycle-negotiation
```

At each red/green/refactor stage, capture output under `/tmp` using the action,
project and branch naming convention. Use focused nextest filters during TDD;
never run `cargo test`.

```bash
cargo nextest run -p diapason-acp -E 'test(lody)' 2>&1 \
  | tee /tmp/test-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
```

Run all full commit gates sequentially through the `scrutineer` subagent. It
must use repository Make/script entry points, shared Cargo caches and `/tmp`
logs. Do not run formatting, linting and tests in parallel.

The original release workflow installed and verified the user binary. These
commands are historical and are outside the PR repair workflow.

```bash
cargo install --path . --locked --force 2>&1 \
  | tee /tmp/install-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
readlink -f /home/leynos/.local/bin/vtcode
/home/leynos/.local/bin/vtcode --version
readlink -f /home/leynos/.local/bin/diapason
/home/leynos/.local/bin/diapason --version
```

The original publication used the following stack commands.

```bash
gh stack link 11 12 13 14
gh stack view --json
```

If GitHub stacked PRs reject the link, preserve the branch and create an
ordinary draft PR with base `fix/acp-unresolved-tool-recovery`, then report the
stack-link limitation rather than changing the base.

## Validation and acceptance

Red-Green-Refactor evidence will be recorded in `Artefacts and notes` for every
milestone. The final branch is accepted only when:

- initialization advertises exact, versioned and conditional Lody
  capabilities;
- standard ACP plans from `task_tracker` remain unchanged;
- lifecycle produces stable standard tool calls with valid task metadata and
  never emits `_vtcode/taskLifecycle`;
- list/cancel/output succeed for owned foreground and background tasks and
  reject foreign IDs;
- usage snapshots (v1) and deltas (v2) preserve normalized counts. A response
  without usage emits nothing;
- Baseten-shaped streaming usage is requested only under explicit profile
  opt-in and reaches Lody through local playback/physics tests;
- the scrutineer runs the locked repository gate (`make check`) at the
  final branch tip and records any failures. This is the current gate for the
  December repair in place of the historical `./scripts/check.sh` run.
- the published SHA matches the local tip and PR #17 targets `main` after
  the earlier stack through PR #14 merged.

The original installation check was specific to the release host. On 2026-12-12
neither `~/.local/bin/vtcode` nor `~/.local/bin/diapason` existed on the repair
host. Installed binary verification remains outstanding for deployment. The PR
repair leaves user installations unchanged.

Performance acceptance is qualitative: the lifecycle forwarder remains one
broadcast task per session, usage conversion performs bounded map construction
per provider response, and management list/output work is bounded by the
existing controller task count and requested tail. No network call to Baseten's
aggregate usage API is permitted.

Security acceptance is the `SESSION-ISOLATION` obligation plus existing ACP
permission behaviour remaining green. No management request may bypass the
controller's cancellation semantics or read an arbitrary transcript path.

## Idempotence and recovery

Focused tests, gates and binary installation are idempotent. Extension
notifications are observational and do not change durable session history in
VTCode. List and output are pure queries for both task kinds: neither refreshes
the controller, persists state, publishes a lifecycle update, nor restarts a
process. A background task whose exec session has exited is served from its
recorded transcript or archive. Cancel is intentionally idempotent for a
terminal owned task and never automatically replays work.

If a rebase or stack operation conflicts, stop, inspect both intents and use
`gh stack rebase`/`gh stack push`; do not use `git push --force`. If a test
fixture leaves a mock server running, terminate only the process started by the
current test script, never unrelated Rust or agent processes.

## Artefacts and notes

Initial evidence:

```plaintext
Branch: fix/acp-lody-task-lifecycle-negotiation
Base:   80bcd6530c58e4f8b03d5d53e99781024d6f4f58 (PR #13)
Lody Core: 23c792b910a903b74601e346473827106f991715
Lody client: dd241fd4108ba5de2f7e2d8d627713152d812a06
```

EP-M1 Red-Green-Refactor evidence:

```plaintext
RED:   /tmp/red-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm1.out
       E0425: lody_task_session_update was absent.
GREEN: /tmp/green-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm1.out
       5 passed: status mapping, stable-ID property, official ACP duplex and
       capability present/absent tests.
```

EP-M2 Robust Core Expansion and Management evidence:

```plaintext
RED:   /tmp/red-vtcode-core-epm2.out
GREEN: /tmp/green-vtcode-core-epm2-final.out
       5/5 core tests passed, including owner persistence, legacy loading and
       bounded output-tail properties.
RED:   /tmp/red-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm2-acp.out
GREEN: /tmp/test-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm2-final.out
       6/6 ACP tests passed, including real duplex negotiation, owned
       list/output/cancel and foreign-task indistinguishability from unknown.
GREEN: /tmp/rgr-core-owner-scope-green.out
       Owner-scoped loading includes only the exact owner while the CLI remains
       unscoped.
GREEN: /tmp/rgr-core-owner-persistence-green.out
       Scoped persistence updates owned state without deleting foreign or
       legacy records.
GREEN: /tmp/rgr-acp-owner-scope-green.out
       A new ACP session does not restore another session's background record.
```

EP-M3 Provider Usage evidence:

```plaintext
GREEN: /tmp/test-vtcode-config-fix-acp-lody-task-lifecycle-negotiation-epm3.out
       4/4 configuration parsing and profile-precedence tests passed.
GREEN: /tmp/test-vtcode-llm-wiremock-fix-acp-lody-task-lifecycle-negotiation-epm3.out
       1/1 custom-provider request-shape and terminal-usage playback test passed.
GREEN: /tmp/test-vtcode-acp-fix-acp-lody-task-lifecycle-negotiation-epm3-final.out
       9/9 ACP capability, usage-mapping, tool-loop and recovery tests passed.
GREEN: /tmp/test-vtcode-acp-usage-duplex-fix-acp-lody-task-lifecycle-negotiation-epm3-green.out
       1/1 official ACP extension-channel usage duplex test passed.
GREEN: /tmp/test-vtcode-llm-vidaimock-fix-acp-lody-task-lifecycle-negotiation-epm3.out
       1/1 Baseten-shaped terminal usage physics test passed.
FORMAT: /tmp/fmt-check-VTCode-fix-acp-lody-task-lifecycle-negotiation-epm3.out
        Captured the EP-M3 formatting check and its rustfmt diagnostics; the
        final release gate remains the authoritative clean-format check.
RED:   /tmp/test-vtcode-acp-usage-duplex-fix-acp-lody-task-lifecycle-negotiation-epm3.out
       The initial duplex assertion exposed ACP's normalized extension method
       name (the leading underscore is stripped) and notification timing.
       The official-channel green rerun above covers the corrected boundary.
GATE:  /tmp/check-VTCode-fix-acp-lody-task-lifecycle-negotiation-epm3-2.out
       Full release gate passed: 6588 tests passed and 16 were skipped, with
       formatting, security, logging, governance, Clippy, build, PTY/TUI and
       documentation checks green.
INSTALL: /tmp/install-vtcode-fix-acp-lody-task-lifecycle-negotiation-epm3.out
         Commit b18a674dc installed successfully at user level; the existing
         locked-yanked chacha20 0.10.1 warning was non-fatal.
SCHEMA: /tmp/generate-config-reference-VTCode-fix-acp-lody-task-lifecycle-negotiation-epm4.out
        Exported 836 schema fields successfully; only the two feature-specific
        reference rows are retained because the remaining generated diff was
        unrelated pre-existing drift.
```

EP-M5 second review repair release-gate evidence (2026-11-01, candidate =
`7519a004` plus the review-repair working tree; gates run sequentially, once
each, by the scrutineer):

```plaintext
FORMAT:  /tmp/check-fmt-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 8s. rustfmt clean; mdtablefix left 365 files unchanged.
LINT:    /tmp/lint-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 227s. Shell syntax, repository policy scripts, workspace
         Clippy with --all-targets --all-features -D warnings, and cargo doc.
TYPE:    /tmp/typecheck-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 158s. cargo check --locked --workspace --all-targets
         --all-features.
TEST:    /tmp/test-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 317s. 10,521 tests run, 10,521 passed, 23 skipped.
BUILD:   /tmp/build-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 221s.
HARNESS: /tmp/test-harness-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 589s. 8 PTY, 10 pipe and 49 inline-event harness tests passed.
AST-GREP: /tmp/check-ast-grep-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0 through the Makefile's optional-skip branch. The only installed
         ast-grep binary (/home/leynos/.local/bin/ast-grep, mode 0600) is not
         executable, so the repository scan did not run on this host. Recorded
         as an environment limitation, not as passing scan evidence.
ADVISORY: /tmp/advisory-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 2s. File-length, unwrap/expect, zen-allowlist and
         agent-legibility advisories completed in warn mode; the unwrap/expect
         scan reported 0 findings across 1,990 files.
INSTALL: /tmp/install-r7-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         cargo install --path . --locked --force replaced the user binary with
         vtcode-core 0.156.1 in 21m50s; /home/leynos/.local/bin/vtcode
         resolves to /home/leynos/.cargo/bin/vtcode and reports 0.156.1.
```

EP-M5 third review repair release-gate evidence (2026-11-01, candidate =
`60b2c4cc5`; gates run sequentially, once each, by the scrutineer):

```plaintext
FORMAT:  /tmp/check-fmt-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, under 1s. rustfmt clean; mdtablefix left 365 files unchanged.
LINT:    /tmp/lint-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. Workspace Clippy with --all-targets --all-features
         -D warnings and cargo doc finished clean.
TYPE:    /tmp/typecheck-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 303s. cargo check --workspace --all-targets --all-features;
         sccache was not serving, so the check compiled uncached.
TEST:    /tmp/test-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 103s. 10,523 tests run, 10,523 passed, 23 skipped.
BUILD:   /tmp/build-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0, 195s. cargo build --locked --workspace.
HARNESS: /tmp/test-harness-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. 8 PTY, 10 pipe and 49 inline-event harness tests passed.
AST-GREP: /tmp/check-ast-grep-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0 through the Makefile's optional-skip branch. The installed
         ast-grep binary remains mode 0600, so no scan ran; recorded as an
         environment limitation, not as passing scan evidence.
ADVISORY: /tmp/advisory-r8-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. File-length, unwrap/expect, zen-allowlist and
         agent-legibility advisories completed in warn mode with 0
         unwrap/expect findings and 0 allowlist or legibility gaps.
```

EP-M5 fourth review repair release-gate and installation evidence (2026-11-01,
candidate = `80eb649ed`; gates run sequentially, once each, by the scrutineer):

```plaintext
FORMAT:  /tmp/check-fmt-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. rustfmt clean; mdtablefix left 365 files unchanged.
LINT:    /tmp/lint-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. Shell, policy, Clippy (-D warnings) and documentation checks.
TYPE:    /tmp/typecheck-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. sccache was not serving; the workspace check compiled uncached.
TEST:    /tmp/test-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. 10,524 tests run, 10,524 passed (1 leaky), 23 skipped.
BUILD:   /tmp/build-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0.
HARNESS: /tmp/test-harness-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. 8 PTY, 10 pipe and 49 inline-event harness tests passed.
AST-GREP: /tmp/check-ast-grep-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0 through the Makefile's optional-skip branch; the guard found
         no executable ast-grep, so no scan ran.
ADVISORY: /tmp/advisory-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. Warn mode; 0 unwrap/expect findings, 0 allowlist or
         legibility gaps.
INSTALL: /tmp/install-r9-vtcode-fix-acp-lody-task-lifecycle-negotiation.out
         EXIT 0. cargo install --path . --locked --force replaced the user
         binary from this worktree; /home/leynos/.cargo/bin/vtcode reports
         vtcode-core 0.156.1.
```

Baseten's documented streamed-usage request is:

```json
{
  "stream": true,
  "stream_options": {
    "include_usage": true
  }
}
```

`continuous_usage_stats` is model-specific prior art, not required for the
terminal delta this plan consumes.

## Interfaces and dependencies

Define private Serde DTOs in
`crates/codegen/diapason-acp/src/zed/agent/lody.rs` for the version-1
capability map, task metadata, session usage update and three management
request/response shapes. The serialized field names must match Lody Core
revision `23c792b9` exactly. These types are an adapter boundary, not a new
public crate API.

`advertised_agent_capabilities` will accept the agent/controller state needed
to build `acp::AgentCapabilities.meta`. `task_lifecycle` will construct
`acp::ToolCall` and `acp::ToolCallUpdate` values and send them through the
existing standard session-notification connection.

The extension dispatcher will accept `acp::ExtRequest` and respond with
`acp::ExtResponse`. It calls only existing `SubagentController` methods:
`status_entries`, `background_status_entries`,
`background_status_entries_with_liveness`, `background_output_tail`, `close`,
`force_cancel_background` and `snapshot_for_thread`.

Add `supports_stream_usage: Option<bool>` to
`diapason_config::core::CustomProviderProfileConfig` and
`ResolvedCustomProviderProfile`. The custom OpenAI-chat provider will consult
the resolved profile for the request model before adding
`stream_options.include_usage`; native OpenAI keeps its existing behaviour.

No new library dependency or deployed persistent-format migration is planned.

______________________________________________________________________

Revision note (2026-08-28): EP-M4 is complete. Canonical per-response usage
updates, custom-provider streamed-usage opt-in, wiremock playback, vidai-mock
physics and official ACP duplex coverage are recorded above. The complete
release gate and user installation passed, and draft PR #14 is the fourth layer
of stack #16.

Revision note (2026-11-01, exceptional restack and pre-merge row
reconciliation): the parent branch `fix/acp-unresolved-tool-recovery` was
force-updated from `51aa49eb6` to `114ed96e9`, leaving PR #14 `CONFLICTING`.
The child was not merged forward. Its exclusive replay boundary `51aa49eb6` was
established, 28 child commits were replayed with
`git rebase --onto 114ed96e9 51aa49eb6` under
`-c core.attributesFile=/dev/null -c merge.conflictStyle=zdiff3` (the host
carries an ambient `*.rs merge=weave` rule; no tracked `.gitattributes` opts
in), and the replay completed without conflicts. `git range-diff` shows 27
commits identical and only the checkpoint-cleanup commit adapted, preserving
its intent. New head: `7c21e5667`. The pre-restack head `51247a592` remains the
remote head until the force-with-lease publication.

CodeRabbit's pre-merge walkthrough on the previous head produced two errors and
three warnings, and this revision repairs each one:

- Module-Level Documentation: `//!` headers added to `background.rs`,
  `constants.rs`, `tools/registry/subagent_facade.rs`,
  `session_setup/ui/tests.rs`, and `slash_commands/agents/tests.rs`.
- Unit Architecture: `SubagentController::background_output_tail` is now a
  pure query. It no longer refreshes, persists, or publishes; the ACP
  `subagent_output` handler runs `refresh_background_processes` as an explicit
  command first. Only a typed `ExecSessionNotFound` (chain-classified by
  `is_missing_exec_session`) falls back to the archive; any other read fault
  propagates. A new core test
  `background_output_tail_reads_without_refreshing_background_state` pins the
  query's non-mutating contract, including unchanged persisted bytes.
- User-Facing and Developer Documentation: a users-guide section covers
  `diapason acp`, capability negotiation, standard lifecycle projection,
  `_lody/subagents/*`, and usage deltas; the developers guide gains an ACP/Lody
  pointer; `docs/development/acp-runtime.md` replaces the stale
  `_vtcode/taskLifecycle` text with controller resolution, lifecycle
  projection, management RPC, and usage subsections; `docs/ARCHITECTURE.md` and
  `docs/releases/0.157.0.md` are corrected to match.
- Observability: management RPCs carry an `acp_lody_subagent_management` span
  (bounded operation, session correlation hash, outcome, elapsed time, error
  category) and feed a new `AcpExtensionMetrics` snapshot in `diapason-core`
  (management started/succeeded/failed/in-flight/total duration, usage
  notification sent/failed, initial snapshots published/failed). Usage
  publication has its own span and no longer logs the raw session ID.
  Attach-time snapshot publication has its own span, counts awaited queue-send
  failures through the existing queue metrics and the new failure counter, and
  logs the bounded drop kind. The core archive-fallback log now records the
  bounded task kind and reason.
- Docstring Coverage (inconclusive): disposition is a rebuttal. `-D warnings`
  does not enforce documentation for public items in this workspace: both
  `diapason-core/src/lib.rs` and `diapason-acp/src/lib.rs` allow `missing_docs`
  explicitly, overriding the workspace `rust.missing_docs = "warn"` setting.
  Documentation adequacy is therefore assessed separately from the 80% coverage
  metric, which counts every diff-touched function, including private ones, and
  is not a repository gate.

Revision note (2026-11-01, r16 compile repair and gate evidence): the repairs
described above were applied to the working tree but were neither committed nor
compiled; `7c21e5667` contains only this note, so the batch reached the review
round as unvalidated work. Compiling it surfaced four defects, all in that
batch:

- `ManagementOperation::of` was written as a `const fn` matching on `&str`.
  String comparison is not const-stable, so it failed with E0658 and
  "`PartialEq` is not yet stable as a const trait". `const` is dropped; the
  sole call site runs in a normal async context.
- `LifecycleQueueTracker::new` takes the observer as a trait object. An
  explicit type annotation on
  `let queue_metrics: Arc<dyn Trait> = Arc::clone(&metrics)` does not help: the
  expected type propagates into the generic `Arc::clone`, so `T` is inferred as
  `dyn Trait` and the argument no longer matches. The fix is the crate's
  existing pattern, an explicit unsizing cast:
  `Arc::clone(&metrics) as Arc<dyn
  TaskLifecycleNotificationQueueMetricsObserver>`.
- `StreamToolThenAnswerProvider` gained an `emit_usage` field, and two test
  initializers were not updated: `handlers/tests/tools/terminal_create_wire.rs`
  and the delete/rename case in `handlers/tests/tools/apply_patch.rs`. Both now
  pass `emit_usage: false`, matching the other five initializers.

Lesson: compile the working tree before dispatching gates or crossing a context
boundary, and never batch unvalidated repairs.
`cargo check -p diapason-acp --all-targets --locked` reports 0 errors on the
corrected tree.

Release-gate evidence for this candidate, run sequentially by the scrutineer on
the corrected working tree: `make check-fmt` EXIT=0 (13s), `make lint` EXIT=0
(3359s, clippy `--workspace --all-targets --all-features -D warnings` plus
shell, policy, and rustdoc checks), `make typecheck` EXIT=0 (206s), `make test`
EXIT=0 (5202s), `make build` EXIT=0 (1543s), `make test-harness` EXIT=0 (427s;
pty 8 passed, pipe 10 passed, inline_events 49 passed, 2723 filtered),
`make check-ast-grep` EXIT=0, and `make advisory` EXIT=0. Long elapsed times
reflect a saturated shared compiler-admission pool (about 50 concurrent peer
sessions), not retries.

### Revision note (2026-11-02, r17 restack onto the advanced base)

The base advanced from `114ed96e9` to `f837738e3` after r16 was published, so
the branch was replayed onto the new base. Recovery refs: old head
`refs/recovery/r16-pre-restack2` (`6df4620f5`), old base
`refs/recovery/r16-base2`, target `refs/recovery/r16-target2`.

Resolution decisions:

- `session_state/archive.rs` and `session_state_tests.rs`: kept the target side,
  which already contains a superset of the r16 lease-release and `VTCodeConfig`
  import changes, so replaying them would duplicate work.
- `handlers/tests/session.rs`: the replay's commit had moved the
  concurrent-prompt test into `session_prompt_race.rs`, so the block was
  deleted from `session.rs`. The three target-added guard lines
  (`lock_history_test_guard`, temporary session archive `TempDir`, and
  `EnvGuard` for `SESSION_DIR_ENV`) were re-applied to the moved test so the
  target's isolation intent survives the move.
- `docs/users-guide.md` and `docs/developers-guide.md`: both sides added an
  independent section on an empty base; both sections are kept.

`git range-diff 114ed96e9..6df4620f5 f837738e3..628387243` shows only the two
expected differences: the archive/import hunks that the new base already
carries, and the re-arranged test move. New head: `628387243`.
`cargo check --locked -p vtcode-acp -p vtcode-core --all-targets --all-features`
reports EXIT=0 on the rebased tree.

### Revision note (2026-11-02, r18 large-file invariant repair)

The hosted `Check Custom Invariants` job failed on `957b4bb37`:

```text
docs/config/CONFIG_FIELD_REFERENCE.md: 1688237 bytes
```

Root cause: the reference is generated, and `make fmt` (mdtablefix) pads every
row of its 928-row table to the widest cell. Commit `3a946ae04` deliberately
restored the full JSON defaults that the checked-in reference had truncated, so
the widest cell became the 1111-byte `permissions.auto.block_rules` default
instead of the previous 120-byte preview. Padding then multiplied the file from
768,785 bytes on the base to 1,688,237 bytes, which exceeded the scoped
allowlist ceiling of 1,000,000 bytes.

The content decision is retained: truncating the defaults again would restore
the misleading, unparseable JSON that
`test_long_default_remains_parseable_json` guards against. The stale ceiling is
the defect, so `scripts/large_file_allowlist.txt` now caps this generated file
at 1,800,000 bytes and records the measured size and the cause. The entry
remains a cap, not an exemption: any further widening still fails the invariant.
`python3 scripts/check_large_files.py 400000` reports EXIT=0.

### Revision note (2026-11-02, r19 outside-diff review repairs)

Two CodeRabbit findings were outside the diff and therefore had no inline
thread. Both are repaired here.

**Major — an unscoped save replaced the shared ledger.** An unscoped controller
loads every owner-scoped record so it can list and route them, but its save
wrote that snapshot back as the whole file. A record another owner created
after the load was deleted, and a record the controller held a stale copy of
was restored over a newer write. `save_background_state` now reloads the ledger
in the unscoped branch and merges through `merge_unscoped_background_records`,
which keys on the canonical id and keeps the copy with the newest `updated_at`.
The scoped branch already preserved other owners' records and is unchanged. Two
regressions cover the behaviour:
`unscoped_save_preserves_records_written_by_other_owners_after_load` and
`unscoped_save_persists_its_own_newer_state`.

**Minor — the direct-entry path ran two of five tests.** The `__main__` block of
`scripts/tests/test_generate_config_field_reference.py` called two tests by
name, so a direct run could report success while the override and
boundary-backtick tests failed. It now runs every `test_*` function in the
module. The module also imported `pytest`, which the repository does not depend
on and which the system interpreter does not provide; the one `pytest.raises`
assertion is now a plain `try`/`except`, so
`python3 -I scripts/tests/test_generate_config_field_reference.py` runs the
whole suite and reports `all tests passed`.

**Publication and current state (r19).** The three repairs above are published
as `3b0bd880c`, `5648cb068` and `f52e811c9`; the branch head is `f52e811c9` and
the remote head was verified equal to it. All eight commit gates pass at that
head (`make check-fmt`, `lint`, `typecheck`, `test` with 10,567 passed and 23
skipped, `build`, `test-harness`, `check-ast-grep`, `advisory`);
`check-ast-grep` passed through its own skip fallback because `ast-grep` is
absent from the host, so it produced no structural-scan evidence. Hosted checks
are green apart from the expected skips.

Both outside-diff findings were dispositioned in a
[top-level comment](https://github.com/leynos/vtcode/pull/14#issuecomment-6573272558),
the two inline threads against the earlier candidate were replied to and are
resolved, and every review thread on the PR is now resolved.

The remaining equilibrium item is the `CodeRabbit` review of the accepted head.
Its check run on `f52e811c9` concluded `skipped` with the title
`Review paused`, so automatic reviews are paused and an explicit
`@coderabbitai review` through `comenq` is the applicable route; that request
is queued as `9640d4c9`. The base branch `fix/acp-unresolved-tool-recovery` is
not protected, so no required approval gates the merge.

### Revision note (2026-11-02, r20 restack onto `957b4bb37` and `f52e811c9`)

The base recorded in r17 above (`f837738e3`, replayed against tip `6df4620f5`)
was itself rewritten: `origin/fix/acp-lody-task-lifecycle-negotiation` now
points at `957b4bb37`, adding 34 commits of interrupted-tool-recovery work —
write-ahead placeholder staging, `tool_recovery`, strict checkpoints, and the
`tool_recovery` metrics counters. The r17 target commit is therefore orphaned,
and the 15-commit series `6df4620f5..HEAD` was replayed onto `957b4bb37`.

Conflict and repair decisions:

- `handlers/prompt.rs`: the only textual conflicts were doc comments on
  `TurnGuard::begin`, `execute_tool_round`, and `assistant_tool_call_message`.
  All three resolved in favour of the new base, which documents the write-ahead
  and recovery-join-key behaviour the replay predates. Losing the child's older
  wording is intended: the child's code is unchanged and the base text
  describes it more accurately.
- `task_lifecycle.rs` carried a duplicated module-level `use` block from the
  replay (25 × `E0252`). The second copy was removed.
- Weave advisory comments left by the merge driver were removed from
  `session_state/archive.rs` and `handlers/prompt.rs`, and a stray
  blank-line-at-EOF was trimmed from `handlers/tests/session.rs`.

Shared-helper decision: the base's
`task_lifecycle::bounded_session_correlation` is the same scheme as this
branch's `redaction::session_correlation` — the wrapper delegates to it. The
wrapper is adopted rather than duplicated, and `redaction::redact_detail` is
applied to the usage-failure log detail so retained error text is bounded and
secret-masked. No second correlation or redaction implementation exists.

Semantic audit on the new head: no file deletions, no removed
`tool_recovery`/`CheckpointFailure`/`require_session_checkpoint` lines, no
duplicate `use` statements in changed Rust files, and `git diff --check` is
clean.

The series was then replayed onto `f52e811c9`, which added the unscoped
subagent-ledger merge, the large-file invariant repair, and their regressions.
Those base changes are independent of this layer and needed no conflict
resolution outside this file.

Finally the series was replayed onto `271a5cebf`, which adds the r19
publication and queue-wait note above. That note and the r20 note here occupy
the same position at the end of this document, so the replay conflicted in this
file only; both notes are retained, with the base's r19 paragraph first. The
later r21 review-repairs note that the base added at the same position is
retained after this note.

**Review repairs (r21).** Four items CodeRabbit left open in its ExecPlan
assessment reply (2026-11-02T00:15:39Z) are now closed:

- `_lody/subagents/list` is a read-only query. It projects
  `background_status_entries_with_liveness`, which overlays exec-session
  liveness without mutating records, respawning, publishing a lifecycle update
  or persisting state, so the list contract above holds while a process whose
  exec session ended is still reported as stopped.
  `refresh_background_processes` remains an explicit command for the CLI and
  the output path.
- `docs/guides/zed-acp.md` no longer documents the removed
  `_vtcode/taskLifecycle` extension; it points at the standard `session/update`
  contract already described in the same guide.
- `publish_initial_task_snapshots` records the snapshots queued before a
  partial queue rejection, so `initial_snapshots_enqueued` no longer drops them.
- The Docstring Coverage rebuttal now states that both crates allow
  `missing_docs`, so `-D warnings` does not enforce public-item documentation.

### Revision note (2026-11-06, r24 pre-merge row repairs)

CodeRabbit's assessment reply of 2026-11-03 confirmed the four ExecPlan items
above as addressed but explicitly declined to clear the two pre-merge rows it
had raised earlier: **Testing (Overall)** (error) and **Domain Architecture**
(warning). Both are repaired here.

**Domain Architecture — transport policy lived in the domain.** The output-tail
default (200 lines), the hard cap (10,000 lines) and the request validation
were defined in `vtcode-core::subagents`, so the domain controller owned an ACP
transport contract. They now live in the ACP adapter
(`crates/codegen/vtcode-acp/src/zed/agent/lody_management.rs`), and
`SubagentController::background_output_tail` takes an already-validated
`max_lines` and documents that transport limits belong to the adapter that owns
the transport. The core constants and `normalize_output_tail_lines` are
deleted, and the remaining core comments no longer name ACP.

**Testing (Overall) — projection and management coverage.** New projection
tests assert the full task metadata for both task kinds and for initial versus
update events: title, tool-call content, description, actor, started and ended
epochs, summary, error, the error > summary > description precedence, the
creation-time fallback for a task that has not started, and clamping of
pre-epoch timestamps. New duplex management cases cover `activeOnly` with an
active background task, a cancelled terminal background task, and active and
terminal foreground tasks in a nested tree, plus the bounded failure reasons
`unknown_session`, `invalid_lody_subagent_params`,
`subagent_management_unavailable` and `invalid_tail`, and the
capability-disabled advertisement.

**Documentation correction.** `docs/development/acp-runtime.md` still said the
management list "refreshes background records", which contradicts the read-only
list contract established in r21. It now states that listing overlays liveness
on the returned projection only, and names the ACP-owned 10,000-line transport
bound.

**Gate state (r24).** The first gate run stopped at `make check-fmt` on ten
rustfmt diffs in the new test code; `cargo fmt --all` was applied and the full
sequence re-dispatched on the corrected candidate.

### Revision note (2026-11-09, r25 round: ten failed pre-merge rows)

Review `5820620441` returned CHANGES_REQUESTED with nine inline comments and
ten failed pre-merge rows. The rows and their repairs:

- **Module-Length Limits (inline).** `handlers/tests/lody_management.rs` and
  `task_lifecycle/projection_tests.rs` grew past the 400-line budget. The first
  split into `lody_management_errors.rs` (146 lines) left the remainder at 428
  lines, so three inline `ClientRequest::ExtMethodRequest` blocks became shared
  helpers in `lody_support.rs` (`lody_output_tail`, `lody_cancel_with_reason`,
  `runtime_active_sessions`); the request bytes are unchanged. The metadata
  projection tests moved to `projection_metadata_tests.rs`.
- **Test timeouts (inline).** Both outer duplex waits are 30 s; the inner
  staged waits stay at 2 s / 10 s / 10 s so a timing failure still names the
  stage that stalled.
- **Read-only output (inline, two comments).** `_lody/subagents/output` now
  calls `background_output_tail` directly and no longer runs
  `refresh_background_processes`, so a read cannot respawn a process, publish a
  lifecycle update, persist state or fail because of an unrelated record. The
  page-length comment and the two guides describe that contract instead of the
  removed side effect.
- **Best-effort forwarding (inline).** `docs/development/acp-runtime.md` states
  that publication uses a bounded non-blocking send, that a full-queue drop is
  counted under the `full` queue-drop category alongside `closed`, and that a
  client reconciles by treating `_lody/subagents/list` as authoritative.
- **Published examples (inline).** Thirteen `tested-example` markers were added
  across `docs/acp/ACP_INTEGRATION.md` (six) and
  `docs/acp/ACP_QUICK_REFERENCE.md` (seven), and the new
  `lody_management_doc_tests.rs` loads the shipped text through the same
  `doc_examples` loader the core integration tests use: every request decodes
  with the handler's own request type, responses match their published shapes,
  and the published `tasks` entry equals the serialized `managed_child_task`.
- **Docstring Coverage.** Doc comments were added to the new proptest helpers
  in `controller_spawn_run.rs` and a module docstring to `mod tests` in
  `lody_usage.rs`.
- **Testing (Overall).** New status tables assert the wire status and both
  instants for every `SubagentStatus` and `BackgroundSubprocessStatus` variant,
  in the management projection and in the lifecycle `_meta.lody.task` shape,
  against literal epoch constants rather than the helper under test.
- **Testing (Property / Proof).**
  `unscoped_merge_joins_records_by_canonical_key` checks the merge against an
  independent model over multiple owners, canonical and legacy ids, arbitrary
  orderings, and older, newer and equal timestamps.
- **Testing (Unit And Behavioural).** `handlers/tests/lody_prompt_delegation.rs`
  drives the `agent` tool through normal prompt execution, asserting task
  ownership, sibling-session isolation, and the unavailable-controller path
  through the same boundary.
- **User-Facing Documentation.** The user guide and the 0.157.0 notes name the
  removed `_diapason/taskLifecycle` notification and tell clients to read the
  standard `session/update` tool calls instead.
- **Observability.** The stale-update debug log no longer carries a
  client-supplied task id, and the management failure warning repeats the
  bounded `session_correlation` explicitly because its span has already exited.

**Operating note.** The r25 edits were applied while the r24 gate run was still
compiling, so that run's `check-fmt` and early `lint` evidence is stale for the
edited files. `cargo fmt --all -- --check` and `mdtablefix --check` were re-run
over the whole tree, and a fresh sequential four-gate run covers the final
candidate before publication.

#### Lesson: the prompt path bypassed the session-scoped tool registry

The new prompt-driven tests failed in two ways that looked contradictory: the
fail-closed case succeeded in spawning through an *ownerless* controller, and
the ownership case never recorded anything on the session controller, even
though `execute_tool_call_inner` (`tool_execution/authorization.rs`) builds a
registry scoped to `session_subagent_controller(...)` before execution.

The cause was a second, independent registry selection inside
`execute_session_local_invocation` (`tool_execution_local.rs`). The ACP local
tool path re-derived the registry from the session workspace runtime and never
applied the scoped overlay, so `agent` calls executed through the workspace's
ownerless controller. Session ownership therefore held for the management
extensions, which take the session controller explicitly, but not for a
prompt-driven spawn: the child was recorded under `background-<agent>` with no
owner instead of `background-<agent>@<session>`, and a session with no
controller could still spawn.

The fix passes the already-scoped registry into `SessionLocalToolRequest` so
one selection serves admission, permission preapproval and execution. Two
consequences worth keeping: a future change that re-derives the registry in the
execution path reintroduces the ownership escape, and the fail-closed case must
assert on the *scoped* registry rather than on the launch registry, because the
launch registry legitimately keeps its own controller.

### Revision note (2026-11-10, r26 round: assessment follow-through)

Review `5820620441`'s requested changes were repaired in r25, but the
assessment of `d1bf8d273` graded five rows resolved and five only partially
resolved, with four concrete items. This round closes them.

- **ExecPlan framing.** The Context passage described the ignored
  `_vtcode/taskLifecycle` notification as the current behaviour; it now reads
  as history and states that the branch replaced it with the standard ACP
  tool-call projection. The Tolerances paragraph kept the historical
  regeneration figures (928 added, 926 removed) as the reason that one
  generated table is exempt from the changed-line budget, and now adds the
  diff-scoped fact: against `dfcc4ccfd` the file changes two added lines and no
  removed lines.
- **Prompt fail-closed regression.** `lody_prompt_delegation` clears the launch
  registry itself, so it cannot show an absent *session* controller failing
  closed while a shared workspace controller stays able to spawn. The new
  `lody_prompt_delegation_shared_controller` test attaches a launch controller
  with `owner_session_id: None`, clears `agent.vt_config`, and asserts the
  session shares the launch runtime, owns no controller, and that the shared
  registry keeps one. The prompt then fails the tool call with the bounded
  fail-closed message and leaves the shared controller's record list empty,
  with no pid and no persisted ledger.
- **Read-only output boundary.** `lody_management` now samples an
  `ObservableBackgroundSnapshot` before and after each successful
  `_lody/subagents/output` read of the owned background task, after draining
  queued notifications so only the read's own effects remain. The snapshot
  compares every serialized record keyed by task id (not a subset of fields),
  the exact persisted ledger bytes, and OS liveness of each recorded child from
  `/proc`, and the test asserts zero notifications and full snapshot equality.
  The existing output assertions are retained.
- **Injectable output reader.** `subagents::BackgroundOutputReader` is a new
  domain port keyed by a task's `BackgroundOutputSource` and returning
  `BackgroundOutput::{Live, Archived, NotReady}`. `ExecSessionOutputReader` is
  its default adapter over the workspace exec sessions and the session archive.
  `SubagentControllerConfig` gains an optional reader and the controller
  resolves one at construction, so ACP tests can substitute a fake while tail
  bounds, transport limits, validation and error mapping stay in the adapter.
  The reader owns exec-session error classification and archive-path selection.
  Precedence and fallback are preserved: live output wins, a not-ready live
  session and only a typed `ExecSessionNotFound` fall back to the archive, and
  any other live-read error returns `BackgroundOutputError::Live` and
  propagates with `read background output for {target}` context. A failed
  archive read returns `BackgroundOutputError::Archived`. Focused tests cover
  each path across the controller and the default adapter.

#### Lesson: an injectable reader makes a side-effect assertion measurable

The read-only boundary is only provable if the read has one observable input.
Splitting storage access out of the controller behind `BackgroundOutputReader`
turned the old "did the cached record change?" check into a comparison over
records, ledger bytes, child liveness and notifications, because a fake reader
can no longer refresh, respawn or persist anything by accident. The same split
also settles the domain-architecture row: ACP keeps its tail policy and its
error mapping, and core owns only the storage seam.

### Revision note (2026-11-10, r27 round: review `5848908254`)

Review `5848908254` raised one inline finding, three outside-diff findings and
nine failed pre-merge rows. This round dispositions all of them.

- **Preview fallback (inline).** `background_snapshot` now reads its preview
  through the same task-shaped reader as the tail. A not-ready live session and
  a missing exec session fall back to the archive; any other live-read fault is
  propagated with the target in its context and never replaced by archive
  output.
- **Legacy restore (outside diff, major).** A record created before session
  ownership has no `owner_session_id`, so a session controller excludes it and
  the workspace controller previously skipped restoration. The workspace
  controller now calls `restore_legacy_background_subagents`, which restores
  only records whose `owner_session_id` is `None` and whose `desired_enabled`
  is set. A record owned by another session is never selected, so isolation is
  preserved. `legacy_restore_ignores_records_owned_by_a_session` proves the
  exclusion and contrasts it with the unfiltered restore.
- **Spelling and read-boundary wording (outside diff).** The British spelling
  in that test's name became the Oxford `-ize` form, and the read-boundary
  description now says "each successful `_lody/subagents/output` read of the
  owned background task".
- **User-facing documentation.** The 0.157.0 notes now list all four structs
  that gained a field, including `SubagentControllerConfig.output_reader` and
  `MetricsSummary.acp_extension`, and no longer claim that only two structs
  changed. The user guide signposts the breaking Rust API changes and describes
  the ACP extension counters.
- **Developer documentation.** `docs/development/acp-runtime.md` gains a
  "Background output reader" section covering the interface, the default
  adapter, the injection point, and the split of responsibility for bounds and
  error handling. The r26 progress entry above was corrected to describe the
  final task-shaped API rather than the earlier two-method port.
- **Module documentation.** The `background_output` test module has a docstring
  that states its purpose and its relationship to `BackgroundOutputReader`.
- **Unit and domain architecture.** The reader is now keyed by a task's storage
  identity and returns a domain result, so exec-session error classification
  and archive-path selection live behind the port. The `tracing::info!` that
  fired on every archive fallback was removed from the query path, so
  `_lody/subagents/output` and the snapshot preview no longer emit telemetry.
- **Observability.** `AcpExtensionMetrics` is now exported both in the JSON
  `MetricsSummary` and in the Prometheus snapshot as `diapason_acp_*` series,
  and the user guide and release notes document both paths. A rendering test
  asserts each series and its value.
- **Testing (property/proof).** Rebutted with evidence: the repository has no
  Hypothesis dependency or harness, and the table/backtick renderer named by
  the row (`diapason-core/src/ui/table_formatter.rs`) is not in this PR's diff.
  The applicable Rust property coverage for the lifecycle projection already
  exists as a proptest regression file added by this branch.

#### Lesson: a query path must not log

The archive fallback is a degraded read, but logging it inside the read made a
documented pure query emit telemetry on every call. The fallback is already
visible in the returned `BackgroundOutput::Archived` variant, so the domain
result carries the fact and the query stays side-effect free.

### Revision note (2026-11-11, r28 round: review `5848908254` follow-up)

CodeRabbit's reply to the r27 dispositions kept eight rows open. This round
closes or rebuts each one.

- **Testing (Overall), blocking.** The ACP regression now spawns a second owned
  background task from a fixture script that exits after printing, waits for
  the liveness projection to report the ended exec session while the cached
  record stays active, and then reads the task's output over ACP. It compares
  complete records, ledger bytes, child liveness and notifications around the
  request, asserts the cached record is still active afterwards, and checks the
  served output against the recorded transcript or archive. The liveness probe
  is a Linux `/proc` check; elsewhere it is a documented no-op, and the
  decisive assertions (cached status, ledger bytes, notification count) hold on
  every platform.
- **Unit Architecture.** The accounting stays in
  `handle_lody_subagent_management`, which is the ACP request boundary for all
  three extension methods; the domain queries it calls remain pure. Removing it
  would make `diapason_acp_management_requests_*` blind to list and output, so
  the round instead proves the accounting: the ACP test asserts started,
  in-flight, succeeded-plus-failed and failed counters, and renders the
  Prometheus series through the production `ToolRegistry::metrics_collector()`
  accessor.
- **User-facing documentation.** The 0.157.0 table now lists seven structs
  across eight fields, including `BackgroundSubprocessEntry.owner_session_id`
  and `supports_stream_usage` on the three custom-provider types.
- **Developer documentation.** The `677c32f15` progress entry marks the 922-line
  reflow as historical and states that the current base-to-head diff is the two
  added rows with no deletions.
- **Testing (Property / Proof).** Superseded by the r29 round, which replaced
  the planned Hypothesis properties with a dependency-free corpus: the
  repository declares no Python dependency manifest from which to provision
  Hypothesis. `scripts/tests/test_generate_config_field_reference.py` now
  enumerates backticks, pipes, spaces and text exhaustively to length four,
  plus a seeded corpus, and an independent parser-style oracle recovers the
  delimiter length and content. The tests check round-tripping, early closure,
  padding, shortest-safe-delimiter selection and rendered table cells rather
  than restating the implementation.
- **Domain Architecture.** Rebutted with evidence. The reader is a storage port:
  the controller has already resolved the task id and validated ownership, so
  the port receives the resolved storage identity. A task-id-keyed reader would
  need ledger access to resolve that identity, which would make the port a
  second controller and reintroduce the coupling the port removes. The domain
  result (`BackgroundOutput`) is task-shaped; only the input is storage-shaped.
- **Observability.** The ACP test reaches the collector through
  `ToolRegistry::metrics_collector()`, the same accessor the handler uses, and
  renders `export_prometheus()`. No binary surface renders Prometheus output
  for any metric family, which predates this branch; wiring an endpoint is a
  separate feature, not a repair to this PR.
- **Docstring Coverage.** The `background_owner_tests` module docstring and the
  two new Python property-test docstrings are added; the diff-scoped percentage
  is recomputed by the next review.

### Revision note (2026-11-11, r29 round: review reply 6782675348)

- **Testing (Overall).** The post-response notification drain is replaced by a
  deterministic observer. The test registers a `RecordingBackgroundObserver`
  through `SubagentController::register_progress_observer`, which the
  controller calls synchronously from the publication site, so the assertion
  that the read published nothing no longer depends on the asynchronous
  forwarder's delivery timing. A FIFO-barrier variant was rejected: lifecycle
  task ids are deterministic (`background-{agent}@{session}`), so a second
  spawn of the same agent cannot be told apart from the task under test.
- **User-facing documentation.** The paragraph now states the serialization
  split precisely. Five of the seven structs are serialized payloads whose new
  field is optional or `#[serde(default)]`; `SubagentControllerConfig` and
  `ResolvedCustomProviderProfile` are not serialized at all.
- **Testing (Property / Proof).** The properties now also assert generated
  table-cell rendering. The rendered row is split on unescaped pipes, so a
  default containing `|` cannot add a column, and the default cell is read with
  the same parser-style oracle. The generator is dependency-free, an exhaustive
  enumeration over backticks, pipes, spaces and text to length four plus a
  seeded corpus, because the repository declares no Python dependency manifest
  from which to provision Hypothesis.
- **Observability.** Filed #199 for a production export surface for the live
  collector. The gap predates this branch and no binary surface renders
  Prometheus output for any metric family.
- **Docstring Coverage.** Measured over the base-to-head change rather than by
  inspection: 22 added public items, 22 documented, 100%.

### Revision note (2026-11-11, r30 round: inline review threads)

- **Ledger serialization (Major, `controller_spawn_run.rs`).**
  `save_background_state` now holds an inter-process advisory lock
  (`background_subagents.lock`, `fs2::FileExt::lock_exclusive`) across the
  reload, merge and write in both save branches, in addition to the existing
  in-process mutex. Two processes sharing a workspace can no longer each read
  the old ledger and have the later atomic rename discard the other's record. A
  regression test proves the exclusion is the operating-system lock: a second
  opener cannot take it while the guard is held, and can once the guard drops.
- **Preview fallback (Minor).** Already resolved before this round. The
  preview no longer matches `Err(_)`: the reader port classifies a live fault as
  `BackgroundOutputError::Live`, which propagates with the target in context,
  and only an unreadable archive yields an empty preview, which is the
  documented preview policy. The explicit tail read propagates every fault.
- **Stale current-state prose (Minor).** The idempotence section now states
  that list and output are pure reads for both task kinds, and the dispatcher
  method list names `background_status_entries_with_liveness` and
  `background_output_tail` instead of the older `background_snapshot` path. The
  `task_lifecycle.rs` passage already described the custom notification in the
  past tense, so no edit was needed there.

### Revision note (2026-11-11, r31 round: review `5852321844`)

- **Error display duplication (Minor, `background_output.rs`).** `Display` for
  `BackgroundOutputError` now renders only its own context, and the cause stays
  available through `Error::source`. The ACP management error mapping renders
  the chain with `format!("{error:#}")`, so a client still receives the cause
  exactly once instead of twice.
- **Contrast assertion (Trivial, `tree_routing_tests.rs`).** The unfiltered
  restore now asserts that the error chain names the owned record's agent
  (`Failed to resolve background subagent 'watcher'`), so an unrelated fault
  can no longer satisfy the assertion.
- **Release-note counts (Trivial, `docs/releases/0.157.0.md`).** The paragraph
  now states seven structs and eight fields explicitly, notes that
  `MetricsSummary` gained two, and says "five of the seven structs" so the two
  counts cannot be read as a mismatch.
- **Buffered usage (Testing / Overall).** Two ACP tests now drive the buffered
  prompt path with a provider that does not support streaming:
  `buffered_response_usage_reaches_the_acp_client` asserts one usage delta with
  the provider's token counts, and
  `buffered_response_without_usage_publishes_no_delta` asserts that a response
  with no usage publishes nothing.
- **In-flight gauge (Trivial, `metrics/mod.rs`).** The paired
  `record_acp_management_started`/`finished` calls are replaced by
  `MetricsCollector::begin_acp_management`, which returns an
  `AcpManagementGuard`. The guard lowers the gauge exactly once; a request
  dropped before `finish` is recorded as a failure, so the gauge cannot stay
  elevated. Because `started` is incremented before any outcome is recorded,
  the counters relate as `started = succeeded + failed + in_flight`, and the
  equality `started = succeeded + failed` holds only once every started request
  has recorded an outcome. Two unit tests cover the completed and dropped
  paths, and the Prometheus snapshot no longer pins a wall-clock duration value.
- **Streamed-usage documentation (Trivial, `acp-runtime.md`).** The
  native-OpenAI condition is qualified with "with no provider key override",
  matching `is_native_openai_api`.
- **Developer documentation.** The r28 note claimed Hypothesis properties that
  the r29 round replaced with a dependency-free corpus; it now says so, so the
  plan no longer describes two different implementations as current.

### Revision note (2026-11-12, r32 round: review `5858944379`)

- **Usage-method assertion (Trivial, `buffered_usage.rs`).** The buffered-path
  helper now compares the decoded notification method with the literal
  `lody/session/usage_update` instead of normalizing the producer's constant,
  so an extra underscore or a producer rename fails the assertion. The SDK
  strips exactly one leading underscore when it decodes a custom notification,
  which is why the literal is the exact decoded name.
- **Bounded ledger lock (Major, `background.rs`).** `lock_background_state`
  opens the lock file in `spawn_blocking` and retries `try_lock_exclusive` with
  async backoff (5 ms doubling to a 250 ms cap) under a 10 s deadline. On
  expiry the save fails with a contextual error naming the wait and the lock
  path, and never writes without the lock.
  `background_state_lock_times_out_instead_of_blocking` covers the expiry and
  the release.
- **Persistence-task guard ownership (Major, `controller_spawn_run.rs`).** Both
  persistence guards move into a `tokio::spawn`ed task that performs the
  reload, merge, write and rename through the extracted
  `persist_background_records`. Cancelling the caller detaches that task, so
  the locks are released only after the write and rename finish. The in-memory
  snapshot is still taken under the mutex, preserving last-write-is-newest.
- **Metric invariant wording.** The `begin_acp_management` documentation and
  the r31 note above now state `started = succeeded + failed + in_flight`, with
  `started = succeeded + failed` holding only once every started request has
  recorded an outcome.

### Revision note (2026-11-13, r33 round: review `5885704235`)

- **Developer Documentation (fixed).** The Context and orientation section now
  uses `crates/codegen/diapason-acp`, `crates/codegen/diapason-core`,
  `diapason_core::subagents::SubagentProgressEvent` and
  `diapason_commons::llm::Usage`. The provider paragraph states what
  `requests_stream_usage` actually does: it adds `stream_options.include_usage`
  for native OpenAI, and for a custom OpenAI-chat profile only when that
  profile sets `supports_stream_usage = true`. The Verification plan now names
  `task_lifecycle/queue_accounting_tests.rs` for both attach-time accounting
  tests and uses the real `diapason-acp` and `diapason-llm` test paths,
  including `handlers/tests/tools/streamed_audit.rs`. The same sweep corrected
  the Constraints, Interfaces and dependencies, and Validation sections. A
  naming-convention paragraph at the top of Context and orientation records
  where pre-rename `vtcode-*` names legitimately remain: the rename paragraph,
  the pre-port Progress and Surprises entries, `/tmp` gate-log filenames,
  installed-binary version strings, and the removed `_vtcode/taskLifecycle`
  wire name.
- **Unit Architecture (actioned as a documented contract).** The reviewer's
  third item offers this alternative, and the code already has the structure
  the first two items describe: `handle_lody_subagent_management` is the single
  dispatch boundary that owns the metrics guard, the span and the bounded
  failure log, while `list_subagents` and `subagent_output` are pure query
  helpers with no telemetry. The contract is now explicit in
  `docs/development/acp-runtime.md`, in the `begin_acp_management`
  documentation, in the Prometheus `started_total` help text, and in the
  dispatch function's own doc comment: all three RPCs, queries included, are
  counted because the counters describe use of the management surface, and a
  query helper called directly records nothing. The existing duplex test
  already asserts the counter accounting, the in-flight gauge returning to
  zero, and the rendered Prometheus series.
- **Domain Architecture (rebutted, third occurrence).** The port is keyed by
  the resolved storage identity by design: the controller has already resolved
  the task id and validated ownership, so `BackgroundOutputSource` carries only
  what a storage adapter needs. A task-id-keyed reader would have to read the
  background ledger to resolve that identity, making the port a second
  controller and reintroducing the coupling it removes; it would also break the
  documented embedder extension point
  (`SubagentControllerConfig.output_reader`), whose implementations do not own
  the ledger. `BackgroundOutput` is task-shaped; only the input is
  storage-shaped. The ACP defaults and limits already live in
  `lody_management.rs`.
- **Observability (tracked, not deferred silently).** The export surface is the
  subject of open issue #199, raised during this PR's review. It needs a
  process-level scrape path plus documentation, which is a separate feature
  rather than a repair to this branch. The user guide, the release notes and
  `docs/development/acp-runtime.md` now say so explicitly: the snapshots are
  reachable through `ToolRegistry::metrics_collector()`, and no process-level
  endpoint or metrics command exists yet.

### Revision note (2026-11-13, r34 round: reply to review `5885704235`)

- **Developer Documentation (remaining item fixed).** The provider paragraph
  said a profile that does not declare support is never asked for streamed
  usage. That was too strong: `CustomProviderConfig::resolved_profile` layers
  the profile over the provider defaults with
  `profile.supports_stream_usage.or(defaults.supports_stream_usage)`, so a
  profile that sets nothing inherits the provider-level opt-in and an explicit
  profile value overrides it. The plan now says that the **resolved profile**
  controls the request, names the layering, and keeps the statement that native
  OpenAI and Responses requests are unchanged.
- **Unit Architecture (focused metrics verification added).** The duplex round
  trip only asserted aggregate totals, so
  `lody_management_tests.rs::management_metrics_belong_to_the_dispatch_boundary`
  now observes the collector around one call at a time. It calls
  `list_subagents` and `subagent_output` directly and asserts both started and
  succeeded counters are unchanged, proving the query helpers are unobserved.
  It then dispatches `list` (one started, one succeeded), `output` for an
  unknown task (one started, one failed, reason `unknown_task`), and `cancel`
  for an unknown task (one started, one failed, reason `unknown_task`, and the
  in-flight gauge back to zero). The test builds its agent through
  `zed::tests::build_agent`, which is now `pub(crate)` for that reuse.
- **Domain Architecture (rebuttal accepted by the reviewer).** No change; the
  storage-shaped input is the accepted design.
- **Observability (deferral accepted by the reviewer).** No change beyond the
  documentation already in place and issue #199.

### Revision note (2026-11-13, r35 round: subagent id collision)

- **Hosted `Code coverage` failure fixed.**
  `lody_nested_management::nested_subagent_management_is_owned_by_the_root_session`
  failed on head `4536ca7f2`. Two grandchild spawns of the same kind landed in
  the same millisecond, so `prepare_queued_child` proposed one id for both, and
  `insert_queued_child`'s `BTreeMap::insert` replaced the first record with the
  second. The root session then listed two ids where three children existed.
- **Systemic correction.** `insert_queued_child` now allocates the id *under
  the write lock* through `unique_child_id`, which suffixes a colliding
  generated id with `-2`, `-3`, … and rewrites the record's `id` and
  `session_id` before insertion. It returns the id it stored, and
  `spawn_with_spec` launches and reports that returned id, so the launch can
  never address the pre-insertion name. Only generated ids go through this
  path, so no caller-supplied naming scheme gains a suffix.
- **Regression check.**
  `controller_spawn_run::tests::a_colliding_child_id_is_suffixed_instead_of_replacing_the_record`
  pins the suffix ladder; the ACP nested-management test is the integration
  witness that all three children survive.

### Revision note (2026-11-13, r36 round: cross-controller child ids)

- **Defect.** The r35 fix made id allocation race-free, but only *within* one
  controller: it checked that controller's `children` map. A session exposes
  its whole controller tree — `session_controllers` flattens
  `root.descendant_controllers()` and `controller_tracking_child` returns the
  first controller whose entries contain the id — so two descendant controllers
  that spawned the same kind in the same millisecond could still allocate one
  id. The listing would then contain that id twice, and an output read or a
  cancel would resolve to whichever controller happened to come first.
- **Correction.** `ChildIdScope` holds the ids allocated anywhere in one
  controller tree (`BTreeSet` behind a `Mutex`, poisoned-lock tolerant). The
  root controller owns one scope, `inherit_child_id_scope` shares the same
  `Arc` with every child-scoped controller next to `inherit_progress_observers`
  in `child_controller_for`, and `insert_queued_child` allocates through
  `ChildIdScope::allocate`, which combines the scope's set with the
  controller-local `children` check under the same write lock. Ids are retained
  for the lifetime of the tree, so a finished child's id is never handed out
  again.
- **Regression check.**
  `subagents::tests::tree_routing_tests::colliding_child_ids_stay_distinct_across_sibling_controllers`
  builds a root and two sibling child-scoped controllers that inherit its
  scope, then forces both to insert under one candidate id through the
  production insertion path (`insert_child_with_candidate_id`, a `#[cfg(test)]`
  seam that only supplies the candidate). It asserts the first keeps the
  candidate, the second takes `-2`, the flattened tree lists both ids exactly
  once, the suffixed record's `session_id` is rewritten with its own id, and
  each id resolves in exactly one controller — the property the adapter's
  first-match output and cancel routing depends on. The ACP nested-management
  test remains the end-to-end witness for listing, output and cancellation, but
  it cannot force a same-millisecond spawn, which is why the deterministic core
  regression is the guard.

### Revision note (2026-11-13, r39 round: attachment adopts the tree scope)

- **Defect.** `attach_child_controller`, the public seam that grafts a
  controller a caller created itself into a tracked child, stored the
  controller as-is. Such a controller kept the allocator it was constructed
  with, so two independently created controllers attached to one tree could
  still propose the same task id; the adapter would list that id twice and route
  `output`/`cancel` to the first match. A controller that arrived after
  spawning children also brought ids the new tree did not know were taken.
- **Correction.** The allocator pointer is now a redirectable handle
  (`ChildIdScopeHandle`, an `RwLock<Arc<ChildIdScope>>`) that a controller
  shares with its own descendants. `inherit_child_id_scope` takes `&self`,
  absorbs the ids already allocated in the joining subtree into the parent's
  scope, then redirects the handle, so attaching a populated controller moves
  its whole existing subtree onto the tree's allocator at once instead of
  leaving older descendants on a stale one. `attach_child_controller` adopts
  the tree's scope for every controller it attaches, and only after the tracked
  child is known, so a rejected attachment leaves the controller untouched.
  `insert_queued_child` holds the handle's read guard for the allocation, so a
  concurrent adoption cannot swap the allocator out from under an id being
  reserved.
- **Regression check.** Two new deterministic regressions, both falsified by
  removing the adoption:
  `tree_routing_tests::attached_controllers_allocate_from_the_tree_scope`
  attaches two independently created controllers to one root and expects the
  second candidate to take `-2`; without the fix both keep the bare candidate.
  `tree_routing_tests::attaching_a_populated_controller_reserves_its_existing_ids`
  attaches a controller that already spawned a child and expects the tree to
  allocate `-2` rather than reuse that id; without the fix the tree reuses it.
- **ACP coverage boundary.** The collision itself cannot be constructed
  through the ACP surface any more: identifiers reach a controller only from
  the generator in `prepare_queued_child`, and every controller the adapter can
  see now allocates from one tree-wide scope, so forcing a duplicate would
  require a production hook that writes a caller-chosen task id into the
  controller — the allocator bypass this work exists to remove. The nested ACP
  management test remains the surface-level witness: it asserts the tree lists
  each of the root's child and two grandchildren exactly once and that `output`
  and `cancel` for a grandchild resolve through the child-scoped controller
  that owns it, while a sibling session sees none of them.
- **Superseded by the r41 round.** The handle described above was shared only
  by a controller and its *future* children: a child copied the parent's inner
  scope into its own cell, so an existing descendant did not follow a later
  redirect, and the absorption silently unioned overlapping ids. See below.

### Revision note (2026-11-14, r41 round: full review `5902825175`)

The first full review since the review base went stale (`5902825175`, head
`3708d3b06`) returned eleven inline findings and a refreshed pre-merge table.
Two of them target the r39 attachment work, and both are accepted.

- **Defect: descendants did not follow a redirect.** Each controller owned a
  separate `ChildIdScopeHandle` cell and `inherit_child_id_scope` copied the
  parent's inner scope into it. A controller `B` with descendant `C`, attached
  beneath `A`, therefore redirected `B` only; `C` kept allocating from the old
  scope and could hand out an id `A` had already issued. The r39 note's claim
  that the handle was "shared with its own descendants" was wrong: only the
  value was copied, not the cell.
- **Defect: overlap was absorbed, not rejected.** `absorb_into` silently
  unioned the joining subtree's ids into the tree, which hides an id both sides
  already hold. The adapter lists the whole tree and routes a bare id to the
  first controller that claims it, so such a duplicate double-lists and
  misroutes.
- **Correction.** `ChildIdScopeSlot` is now one object per subtree — an
  `RwLock<Arc<ChildIdScope>>` — and a controller holds
  `Arc<std::sync::RwLock<Arc<ChildIdScopeSlot>>>`. A child adopts its parent's
  slot *object*, so the slot is shared by the controller that owns it and every
  descendant it has already created. Adoption runs under the joining slot's
  write guard (allocation holds the same guard for reading through
  `with_scope`), takes one process-wide adoption mutex so two opposing joins
  cannot deadlock on the symmetric guard pair, computes the intersection of the
  two allocation maps under both of their locks, and fails closed with the
  duplicate id and no mutation. Only when the sets are disjoint does it reserve
  them in the tree and swap the slot's content to the tree scope; every
  existing descendant then allocates from the tree. `attach_child_controller`
  turns the duplicate into an error naming the child and the id, and does so
  before publishing the controller, so the record, both scopes and reachability
  are unchanged on rejection. `inherit_child_id_scope` now only replaces an
  unallocated controller's slot object with its parent's, and its doc comment
  states that precondition. The public attachment doc comment states the
  rejection contract.
- **Production reach.** No production path attaches an already-populated
  controller: `record_child_runtime` attaches controllers that inherited their
  slot in `child_controller_for` (adoption is then a no-op), so the overlap
  error is a contract for callers outside that loop and for future use.
- **Regressions.**
  `tree_routing_tests::attaching_a_nested_controller_redirects_its_descendants`
  builds `middle` with a live `deepest` child, has `deepest` allocate the
  candidate before the graft, attaches `middle` to the root, and expects the
  root to take `-2` and `deepest` to take `-3`; without the descendant redirect
  the stale scope lets `deepest` take `-2` and collide with the root.
  `tree_routing_tests::attaching_controllers_that_share_an_id_is_rejected_without_mutation`
  makes both sides hold the same id, expects an error naming it, and asserts
  the tracked record keeps `child_controller: None`, the subtree stays
  unreachable from `descendant_controllers()`, and the rejected controller
  still allocates `-2` from its own scope.
- **Self-join deadlock, found by the new regression.** The first version of
  `adopt_into` took this slot's write guard and then read the target slot. A
  child inherits its parent's slot object before it is attached, so the parent
  attaching that child passes one slot object twice and the read waited on the
  write guard the same thread already held. The regression hung for ten minutes
  until `nextest` killed it; no assertion could report the problem. The fix
  reads both scopes before taking either guard — they cannot change in between,
  because only an adoption writes a slot and the process-wide adoption mutex
  excludes every other one — and only then takes the write guard for the swap.
  This is the common production path (`record_child_runtime` attaches a child
  whose slot is the parent's own), not an edge case, so the deadlock would have
  hung the first nested delegation.
- **Graft listing.** The redirect regression asserts the flattened listing has
  five entries, one per task in the grafted tree (the root's two, the link into
  the subtree, the id the subtree brought in, and its post-graft allocation),
  and that no id is listed twice. The first draft asserted four, miscounting
  the root's second task.

The remaining nine findings are test-robustness, ordering and encoding defects
raised against code this PR adds or changes. All nine are accepted and repaired
in the same commit:

- `4572339683` (`handlers/tests/lody_management.rs`) — the two read-purity
  probes now settle in-flight transitions in the existing bounded quiet window,
  then register a `RecordingBackgroundObserver` and assert an empty publication
  list across the read. Client notification delivery is no longer part of a
  read-purity assertion, so a slow lifecycle forwarder cannot fail it.
- `4572339685` (`handlers/tests/session_prompt_race.rs`) — takes
  `lock_history_test_guard()` before `PROMPT_PROVIDER_TEST_LOCK`, matching
  every other test in the module and removing the opposing lock order.
- `4572339694` (`attach_child_controller` overlap) — covered by the fail-closed
  adoption above; the rejection names the id and leaves the record, both scopes
  and reachability unchanged.
- `4572339698` (`session_state/archive/attach.rs`) — the archive attach path
  builds the session controller with background restore deferred, runs the
  required repaired-history checkpoint, and only then restores before
  `register_resumed_session`. `AcpSubagentControllerSetup` carries a
  crate-internal `defer_background_restore` flag, and
  `restore_acp_session_background_subagents` keeps the previous bounded error
  reporting. New regression
  `failed_attach_does_not_restore_background_subagents` fails the required
  checkpoint and asserts the ledger bytes, the pid and the registration are
  unchanged; it fails against the eager path.
- `4572339700` (`metrics/mod.rs`) — the exported duration series is compared
  with the collector's recorded aggregate instead of a wall-clock bound.
- `4572339703` (`subagents/background.rs`) — the owner component is now
  percent-encoded injectively (`[A-Za-z0-9_-]` verbatim, every other byte as
  uppercase `%XX`), so owners that the display sanitizer collapsed onto `-` no
  longer share a record id. New regression covers five formerly colliding
  owners.
- `4572339708` (`subagents/controller_background_ops.rs`) — a cached `Starting`
  record stays `Starting` regardless of `auto_restore`; only a non-starting
  record depends on the restart allowance. New rstest case
  `starting_without_auto_restore`.
- `4572339714` (`tests/tree_routing_tests.rs`) — the module is now a 61-line
  parent holding the shared fixtures plus `observer_routing.rs` (218),
  `background_restoration.rs` (251), `task_id_allocation.rs` (294) and
  `task_id_adoption.rs` (245), all under the 400-line limit, with all fifteen
  tests moved verbatim.
- `4572339720` (`custom_provider/tests/openai_streaming.rs`) — the fixture now
  sends `finish_reason: "stop"` before the usage chunk, in production order,
  and asserts the decoded `FinishReason::Stop` alongside the retained usage
  totals.
- `4572339724` (`scripts/tests/test_generate_config_field_reference.py`) — the
  round-trip tests decode GFM code spans (one space stripped at each end when
  both ends are spaces and the body is not all spaces), and `format_code_span`
  pads a value whose own leading and trailing spaces are significant, so the
  value survives rendering.

The refreshed pre-merge table moved Developer Documentation and Observability
to PASS, kept the Unit Architecture error as the intentional request-level
telemetry accepted at 09:46, and repeated the Domain Architecture warning that
the 09:46 rebuttal addresses; Testing (Overall) fails on the attachment
regression this round adds.

### Revision note (2026-11-15, r42 round: review `5906713948`)

The next full review (`5906713948`, head `ef3e9c600`) returned seven inline
findings and two failed pre-merge rows. All seven findings are accepted and
repaired in one commit; one row is factually stale, and the other is remedied
with one deliberate deviation recorded below.

- `4575326072` (`handlers/tests/lody_support.rs`, 418 lines) — the executable
  fixtures moved to `handlers/tests/lody_background_fixtures.rs` (54 lines):
  both script constants and both writers. `lody_support.rs` keeps the
  connection and request helpers and is 372 lines; it re-exports the fixtures
  so no call site changed.
- `4575326079` (`lody_management.rs`, whole-transcript join per poll) — new
  `lody_management/output_tail.rs` (142 lines) walks messages newest to oldest
  and stops once the collected suffix covers the requested tail, so the
  allocation is bounded by the tail rather than the transcript. It counts lines
  exactly (a message's own `lines()` count, plus one when a prepended text ends
  in a newline) rather than over-estimating by one per separator, because the
  over-estimate stops a message early and breaks the required equivalence. A
  table-driven test asserts equality with `join("\n") + extract_tail_lines` for
  seven transcripts across `max_lines` 0 to 8, and a zero-line request returns
  before any walk.
- `4575326081` (`task_lifecycle.rs`, equal-timestamp initial snapshot) — the
  channel item is now `QueuedLifecycleUpdate { update, initial_snapshot }`,
  `LifecycleRevision` carries the flag, and `supersedes` refuses an initial
  snapshot at an equal timestamp, lets a live revision supersede an initial
  one, and keeps the terminal-wins rule between two live revisions.
  `task_lifecycle/ordering_tests.rs` delivers live `running` before an initial
  `queued` at the same `updated_at` and asserts the snapshot is refused.
  `forwarder_duplex_tests::stale_initial_task_snapshot_is_not_forwarded_after_settlement`
  now enqueues its fixtures as live transitions, since the case it pins is an
  older timestamp; the equal-timestamp case is the new unit regression.
- `4575326084` (`task_lifecycle.rs`, 579 lines) — split into
  `task_lifecycle/snapshot_publication.rs` (125 lines) and
  `task_lifecycle/queue_accounting.rs` (140 lines). The parent keeps forwarder
  setup, the observer and transport coordination and is 370 lines. Only
  `pub(super)` visibility was widened, so nothing became visible outside
  `zed::agent`.
- `4575326086` (`controller_spawn_run.rs`, 1450 lines) — the allocator moved to
  `controller_child_ids.rs` (218 lines) and ledger merging with its generated
  fixtures to `controller_persistence.rs` (239 lines), each with its tests
  beside the implementation, exactly as the finding directed. Controller
  execution stays in `controller_spawn_run.rs`, which is 1068 lines; that
  module was 973 lines on `main` before this PR, so the file's remaining size
  is pre-existing rather than an addition of this change.
- `4575326087` (`attach_child_controller`, descendants kept a stale scope) —
  confirmed as a real defect against the r41 design and repaired as the
  finding's first suggestion: `ChildIdScope` now carries a forwarding link
  (`redirect: Mutex<Option<Arc<ChildIdScope>>>`) and allocation resolves the
  chain to its terminal before allocating. Adoption resolves both sides to
  their terminals under the process-wide adoption lock, so an edge always
  targets a node with no redirect and the chain stays acyclic; it then merges
  the `taken` sets, fails closed on a duplicate, and rewrites the source's
  `redirect` plus the joining slot. Regression
  `tree_routing_tests::a_grafted_subtree_keeps_allocating_from_the_tree_it_joined`
  builds `R`, `P` and `D` independently, attaches `D` beneath `P` and `P`
  beneath `R`, then expects `R` to take the free candidate and `D` to take
  `-2`. Its falsification is recorded: with `ef3e9c600`'s allocator restored,
  the test fails with `left: "agent-explorer-20261113T061900000Z"` and
  `right: "agent-explorer-20261113T061900000Z-2"`, which is the duplicate id
  the finding predicted.
- `4575326088` (plan versus manifest compiler) — constraint 48 of this plan now
  requires Rust 1.93.0, matching `package.rust-version` in the workspace
  manifest.

**Unit Architecture row is stale.** The row states that "the current head does
not change `lody_management.rs:116-170`". That premise is false:
`crates/codegen/diapason-acp/src/zed/agent/lody_management.rs` does not exist
at the review base `3ff3befbd`; it is added by `24bac6622` in this PR. The
dispatch boundary itself is `begin_acp_management()`, called unconditionally
before dispatch, and
`lody_management_tests::management_metrics_belong_to_the_dispatch_boundary`
pins that a successful `list` counts as started and succeeded, a failing
`output` counts as started and failed, and direct helper calls publish nothing.
The all-operations counter contract is therefore documented in the handler, in
`diapason-core`'s metrics module, and pinned by a test.

**Domain Architecture row is remedied, with the ledger read declined.**
`BackgroundOutputReader::read_output` now takes `&BackgroundSubprocessEntry`
and keys on its `id`; `BackgroundOutputSource` is private to the adapter and no
longer re-exported from `subagents/mod.rs`; `ExecSessionOutputReader`, the
archive fallback and the `ExecSessionNotFound` classification moved to
`subagents/background_output/exec_session.rs`; `read_preview` and
`read_output_tail` pass the entry, so no exec-session or path type crosses the
port; the ACP line defaults are untouched; and the fake reader keys by task id
with a new regression showing two tasks resolving independently. The one
deviation is the row's step 3 instruction that the adapter resolve its handles
"from the ledger record". The adapter does resolve the exec-session id and the
recorded paths, but from the live record the controller already holds. The
persisted ledger copy can lag the running task, and re-reading it per poll
would add exactly the I/O that finding `4575326079` asks to remove. The port
therefore receives the live `BackgroundSubprocessEntry` and derives the
exec-session id and the recorded paths from that entry's own fields. What it
does not receive is a separate storage handle, and what it does not do is
re-read the ledger per poll, which is the row's actual requirement.

### Revision note (2026-11-15, post-gate CI: `Check Unmaintained Dependencies`)

**Symptom.** Head `73f1914b8` failed `Check Unmaintained Dependencies` in run
`43727632430` (job `132852928252`) with six `unreviewed or changed finding`
errors: `bytecount@0.6.9`, `lab@0.11.0`, `miow@0.6.1`, `qoi@0.4.1`,
`subtle@2.6.1` and `web-time@1.1.0`. A bounded rerun reproduced the identical
failure, so it is not a transient infrastructure result.

**Cause.** `_finding_identity` in `scripts/check_unmaintained_baseline.py`
includes each dependency's `version_latest` in the ratchet identity. crates.io
published `rand` 0.10.4 after the baseline recorded 0.10.3, so every finding
whose stale dependency is `rand ^0.8` used at `0.8.7` acquired a new identity.
This PR does not touch `Cargo.lock` or any manifest, and the same failure
applies to any branch scanned after that release.

**Remedy.** Follow step 4 of `docs/guides/cargo-unmaintained.md`: re-record the
six baseline entries' `rand` `version_latest` as `0.10.4`. No package name,
package version, requirement, classification, rationale or issue changed, and
no finding was removed, ignored or suppressed. Verified with
`python3 scripts/check_unmaintained_baseline.py`, which exits 0 against a live
scan and accepts all 32 current findings. The recorded `redox_users@0.5.2` and
`mac_address@1.1.8` entries are absent from that scan and print as eligible for
manual removal, which the checker reports without failing.

**Follow-up for #108, not actioned here.** Because `version_latest` contributes
to the identity, every upstream release of an already-stale dependency turns
the estate red until the baseline is re-recorded. Narrowing the identity to the
requirement and the used version is a change to a debt ratchet owned by #108,
so it is left to that issue rather than folded into this PR.

### Revision note (2026-11-16, review `5913102843` on `52daaec6a`)

**Context.** The mandated full review of `52daaec6a` (the head that turned the
unmaintained scan green) returned seven inline findings and two failed
pre-merge rows. Each finding was re-checked against the tree before repair; all
seven were still valid at that head, so all seven were repaired rather than
rebutted, and both pre-merge rows were implemented.

**Repairs, by finding.**

1. *Terminal end instant for liveness-detected tasks* (`projection.rs:59`). The
   read-only liveness overlay rewrote `entry.status` but left a terminal record
   with `ended_at: null`, so the wire contract's "a number, or `null` while the
   task is active" was violated. `background_status_entries_with_liveness` now
   fills `ended_at` with the record's own `updated_at` once the projected
   status is not active, so repeated polls of one unchanged record report the
   same instant and the mutating refresh is still not called. Regressions:
   `terminal_liveness_projection_reports_the_last_observed_instant`,
   `stopped_liveness_projection_carries_the_terminal_instant` and
   `active_liveness_projection_leaves_the_end_timestamp_unset`.
2. *Closing sessions must not serve management requests* (`types.rs:265`). A
   session that has begun closing releases its workspace runtime, and
   `session_subagent_controller` then falls back to the launch-scope
   controller, which would expose launch-scope tasks through a closed durable
   session. `SessionActivity::is_closing` is now the single implementation of
   the flag, `SessionHandle::is_closing` exposes it, and `session_controller`
   rejects a closing session with the existing bounded `unknown_session`
   reason. The check precedes controller resolution, so the reason does not
   depend on whether a controller is still reachable. Regression:
   `closing_session_rejects_management_requests_as_unknown_sessions`.
3. *ACP metrics family extraction* (`metrics/mod.rs:154`). The aggregate, its
   guard, the recorders, the Prometheus renderer and their tests now live in
   the private child module `metrics/acp_metrics.rs` (305 lines);
   `metrics/mod.rs` fell from 2118 to 1838 lines (base `3ff3befbd`: 1825).
   Public import paths are preserved through
   `pub use acp_metrics::{AcpExtensionMetrics, AcpManagementGuard}`, and every
   `MetricsCollector` method stays an inherent `pub` method, so no caller
   changed. No counter, help string or lock discipline changed.
4. *A failed launch settles when no restart remains*
   (`controller_background_ops.rs:190`). `spawn_background_exec_session`
   failing left the record `Starting` with `desired_enabled` set and no error,
   which the overlay reports as active forever when `auto_restore` is off. The
   new `settle_failed_background_run` sets `Error`, an explanatory `error`
   naming the spawn failure's full chain, a summary and an end instant, then
   publishes and persists; a persistence failure is logged rather than
   replacing the spawn error the caller receives. A launch that still holds its
   restart allowance stays `Starting`, matching the overlay's restart budget.
   Regression: `failed_background_spawn_settles_the_record_as_an_error`, which
   makes the demo script's launch command fail before any process exists.
5. *Owner-scoped saves must respect freshness*
   (`controller_persistence.rs:22`). The owner branch replaced the owner's
   persisted records with its in-memory snapshot, so a stale owner save could
   resurrect a task an unscoped controller had already cancelled and persisted.
   Both branches now share
   `merge_background_records(persisted, snapshot, removed_owner)`: a `BTreeMap`
   join on the canonical id that keeps the copy with the newest `updated_at`
   and the snapshot on a tie, plus an owner-side retention rule that removes
   the owner's records the snapshot dropped while never removing another
   session's or an unscoped record. An owner-scoped save canonicalizes only the
   records that session owns and carries every other persisted record verbatim,
   because another session's record, and an ownerless legacy record, belong to
   a writer that is not this controller. `merge_unscoped_background_records`
   remains the `None` wrapper, so its existing proptest still exercises the
   unscoped contract. Regressions: `owner_merge_keeps_a_newer_cancellation`,
   `owner_merge_removes_a_record_the_snapshot_dropped` and
   `owner_merge_keeps_another_sessions_record`, alongside the existing
   `owner_scoped_controller_loads_only_exact_owner_and_cli_remains_unscoped`,
   which pins that foreign-owner and legacy ids are left as the ledger stores
   them.
6. *Storage-identity claim corrected* (this document, Domain Architecture). The
   paragraph described the port as taking no storage identity, which misstated
   the boundary under review; it now says what the port does and does not
   receive, and why re-reading the ledger per poll would re-add the I/O that
   finding `4575326079` asks to remove.
7. *Arli stop payload framing* (`physics_stream_stop.j2:2`). VidaiMock prefixes
   only the first line of a rendered stop payload, so the usage line consumed
   the prefix and the finish chunk lost its `data:` framing. The finish chunk
   is first again, the usage chunk is framed explicitly, and `[DONE]` still
   terminates the payload. Because the adapter's finish reason defaults to
   `Stop`, a streamed-response assertion cannot detect the loss, so the
   template itself is pinned by
   `arli_stop_template_frames_every_event_after_the_first`.

**Pre-merge rows.** *Module-Level Documentation* is satisfied by the new module
documentation on `src/cli/background_subagent.rs` (hidden command, demo
subprocess path, terminal wait and markers, and where its collaborators come
from) and by the widened docs on `task_lifecycle.rs`. *Unit Architecture* is
satisfied by `lody_management/observability.rs`: `observe_management_request`
owns the `acp_lody_subagent_management` span, the in-flight guard, the
outcome/elapsed recording and the bounded failure log, taking the
`MetricsCollector` as an explicit parameter, while
`handle_lody_subagent_management` resolves the collector and delegates a private
`dispatch_management_request` that only parses parameters and routes. All
three operations remain counted, and the handler docs, the Prometheus help text
and `docs/development/acp-runtime.md` state the same contract.

### Revision note (2026-11-16, unmaintained baseline for `aligned-vec`)

`Check Unmaintained Dependencies` failed on `91c512cf4` with an unreviewed
finding for `aligned-vec@0.6.4` (repository status `Age`, two outdated
dependencies), reproduced locally against a live scan. The change is upstream
drift, not a regression in this PR: `aligned-vec 0.6.4` is already in this
branch's base lockfile at the same version, its only dependants (`rav1e 0.8.1`,
`v_frame 0.3.9`) are untouched, and the single `Cargo.lock` delta on this
branch adds the root package's `wiremock` dev-dependency. The scanner's
stale-dependency heuristic only reports a package once its repository has gone
a year without a commit, and the finding now carries `Age: 365`, so
`aligned-vec` crossed that threshold after `main`'s last CI run on 2026-11-13.

Following `docs/guides/cargo-unmaintained.md`, the finding is recorded as
reviewed debt for issue #108 rather than ignored: one entry with the scanner's
exact identity (`equator ^0.4.1` at 0.4.2 against 0.6.0, `bincode ^1` at 1.3.3
against 3.0.0), classified `transitive-stale-dependency-requirement` because
the AVIF encoder chain reaches it through `rav1e` and `v_frame`. No package is
ignored, no existing entry changes, and the baseline is not refreshed
automatically: `python3 scripts/check_unmaintained_baseline.py` exits 0 against
a live scan, accepting all 33 current findings.

### Revision note (2026-11-17, review round: reference, modules, close race)

Review `5921518001` on `555941c1e` left seven inline findings, two carried
threads and four failed pre-merge rows. Every finding was re-verified against
the current tree first; the dispositions below record what actually changed.

1. *Configuration reference regenerated, losslessly* (finding
   `4586902392`). A restack had restored the pre-r18 reference to
   `docs/config/CONFIG_FIELD_REFERENCE.md`, whose default column still carried
   120-character `....` previews, while the 1,800,000-byte allowlist entry
   stayed. Splicing the two new schema rows in was rejected: `mdtablefix` pads
   every row of a table to its widest cell, so un-truncating one long default
   rewrites the whole table anyway and the splice would not survive the format
   gate. The file is therefore regenerated from the schema as r18 decided. The
   handwritten "Configuration and state locations" section had been appended by
   hand and was silently dropped by an earlier regeneration, so the generator
   now owns it: `STATE_LOCATIONS_SECTION` is emitted by `render_markdown`, and
   `test_render_markdown_keeps_the_state_locations_section` fails if a
   regeneration loses it again. The result is 953 lines, 926 field rows and
   1,689,287 bytes, under the 1,800,000 cap, with
   `test_long_default_remains_parseable_json` still guarding every default.
2. *Controller modules split* (`subagents/mod.rs`, findings `4586902362` and
   `4580392624`). `mod.rs` is now 379 lines; the tree walk and the child-id
   graft moved verbatim to `controller_tree.rs` (188 lines) and the observer
   registry with its publish path to `controller_observers.rs` (185 lines).
   Bodies are unchanged, so the two carried test contracts still hold: the
   interleaving regression and the second `is_closing` check. Privacy follows
   the move rather than widening it: `child_id_slot`,
   `attach_child_controller_to_state` and `ensure_child_owned_by_invocation`
   became `pub(super)` because a private sibling-module `fn` is invisible to
   the modules that call them, and `SubagentProgressObserverRegistration` stays
   a public path through
   `pub use controller_observers::SubagentProgressObserverRegistration;`.
3. *Close during resolution rejected* (carried `4580392619`,
   `lody_management.rs`). The single `is_closing` check ran before resolution,
   but a request can pass it, wait while the session closes and releases its
   workspace runtime, and then resolve to the launch-scope controller. Both
   checks now live in `resolve_open_session_controller`, which brackets
   `resolve` so the second check rejects that interleaving with the same bounded
   `unknown_session` reason. Regression:
   `close_during_resolution_rejects_the_resolved_controller`, which closes the
   session exactly where the release happens.
4. *Ledger duplicates resolved by freshness* (finding `4586902353`,
   `controller_persistence.rs`). Two persisted ids can canonicalize to one key
   when a legacy ledger holds both a pre-canonicalization id and its current
   form. The previous merge kept the later file entry, which let a stale legacy
   copy written last overwrite the newer canonical record.
   `collect_by_canonical_id` now keeps the freshest `updated_at` and the later
   entry on a tie, so neither file order nor map-rebuild order decides the
   survivor, and the load path and the save merge share it. The property model
   in `unscoped_merge_joins_records_by_canonical_key` implements the same rule
   independently, and `colliding_persisted_ids_keep_the_newest_record` pins the
   case the model cannot express with a single id per shape.
5. *Property coverage for the two id contracts*. A generated child id is
   `agent-name` plus a millisecond clock, so two controllers in one tree can
   propose the same id at the same instant.
   `grafting_joins_every_descendant_onto_one_id_space` grafts a random sequence
   of independently-built controllers and asserts that every slot in one joined
   tree suffixes a candidate rather than repeating it; a descendant left on its
   old allocator returns the bare candidate and fails. Owner-scoped background
   ids are percent-encoded, so `owner_scoped_record_ids_stay_injective` pins
   that an owner containing `@`, `%`, a path separator or a space cannot
   collapse into another owner's id, and that an absent or empty owner keeps
   the workspace-global id.
6. *Usage example tested through the serializer* (finding `4586902326`). The
   published usage notification was compared against a handwritten shape.
   `response_usage_notification` is now `pub(super)` and
   `published_usage_update_matches_the_serialized_notification` compares the
   guide's own counts and model name against the bytes the adapter serializes,
   so a field rename or a changed optional-count rule fails the test instead of
   leaving both sides internally consistent.
7. *VidaiMock stop framing pinned* (finding `4586902373`). The template test now
   asserts exactly two framed lines before `[DONE]` — the finish chunk and one
   usage event — instead of allowing an arbitrary run of usage lines.
8. *Model-profile precedence stated precisely* (finding `4586902382`). The guide
   said `supports_stream_usage` "defaults to `false`" and then that an omitted
   profile field inherits the provider value, which read as a contradiction. It
   now says the switch is opt-in: streamed usage stays off unless some layer
   supplies `true`, an omitted profile field inherits a provider-level `true`,
   and an explicit profile `false` disables that inherited opt-in.
9. *Release-note evidence, no code change* (finding `4586902343`). The
   `supports_stream_usage` source-compatibility break is already documented in
   `docs/releases/0.157.0.md` under "Breaking Rust API changes", with all three
   structs and their migration. The finding predates that commit, so it is
   answered with the path and line evidence rather than a further edit.

10. *Metrics parent module decomposed* (carried `4580392624`). The ACP family
    had already moved to `acp_metrics.rs` (305 lines), but `metrics/mod.rs` was
    still 1,838 lines. It is now 148: record types in `types.rs`, the
    collector's construction and query surface in `collector_core.rs`,
    recording in `collector_recording.rs`, Prometheus collection and rendering
    in `prometheus.rs` (383 lines, the largest file) with the three append
    helpers in `prometheus_helpers.rs`, and the observer adapters in
    `observers.rs`. The test module split into `tests.rs` and
    `tests_provider_admission.rs` with the shared fake in `test_support.rs`.
    Every file in the tree is under 400 lines.
    `MetricsCollector`, `MetricsSummary` and `PrometheusMetricsSnapshot` stay in
    `mod.rs` so their private fields remain in scope for the sibling `impl`
    blocks, and `mod.rs` re-exports every public type, so `crate::metrics::*`
    paths are unchanged: 15 public types and 58 public methods before and
    after. Only the three private `append_*_prometheus` helpers changed
    visibility, to `pub(super)`. `PrometheusMetricsSnapshot::collect` and
    `render` stayed private by keeping `export_prometheus` in `prometheus.rs`.
    Test paths change (`metrics::tests`, `metrics::tests_provider_admission`);
    no API does.

Mechanical repairs in the same round: both new proptests pass their message
arguments positionally, because `prop_assert_eq!` expands through `concat!` and
cannot use implicit format captures; and the usage doc test now names
`acp::SessionId` and `Arc` unqualified, because CI lints with
`-W unused-qualifications`.

### Revision note (2026-11-17, second review round: locks, liveness, ordering)

This round answers the two failed pre-merge rows of review `5921518001` and the
follow-ups CodeRabbit posted to the replies on the same threads.

1. *Liveness faults are classified, not discarded* (Unit Architecture 1).
   `background_status_entries_with_liveness` no longer ends its snapshot read in
   `.ok()`. A missing exec session is still the expected exit, but any other
   fault keeps the record's cached status and returns
   `BackgroundLiveness::Unobserved { reason }`, so a listing cannot fabricate a
   terminal outcome it did not observe and one bad record cannot abort the
   list. The ACP boundary logs the unobserved case with the task id and a
   bounded reason and nothing else. The regression makes `snapshot_session`
   fail with a non-not-found error and asserts the cached status survives, the
   record stays active, and the reason names the fault without a path.

2. *Controller locks are injected* (Unit Architecture 2). The two process-global
   `OnceLock<Mutex<()>>` statics are gone. `subagents/controller_locks.rs` adds
   `SubagentLockScope`, which owns the adoption mutex (subtree grafting and
   child-id allocation) and the persistence mutex (background-ledger saves).
   `SubagentController` holds an `Arc<SubagentLockScope>` through its config
   and a child-scoped controller inherits its parent's scope, so one tree
   serializes against itself. `default_lock_scope()` is still one
   process-global instance, so a controller built without an explicit scope
   excludes other such controllers exactly as the former statics did; the
   default is the compatibility path, not a weaker guarantee.
   `lock_scope_tests.rs` proves all three properties with `try_lock`, so no
   assertion depends on timing: two unscoped controllers share the default and
   exclude each other, two distinct injected scopes do not block each other
   while a shared one does, and a child controller joins its parent's scope.

3. *The output-reader port was already task-keyed* (Unit Architecture 3). The
   port signature is `read_output(&BackgroundSubprocessEntry)`; the only key is
   `entry.id`, and exec-session handles, transcript paths and archive paths
   stay inside `ExecSessionOutputReader`. `read_preview` and `read_output_tail`
   pass that same record through. A `BackgroundTaskRef` newtype would wrap one
   field of a record the caller must hold anyway, so no change was made; the
   disposition records the reasoning rather than editing working code.

4. *Snapshot purity is split from refresh* (Unit Architecture 4).
   `background_snapshot` is now a pure query: it reads state, builds the status
   entry and reads the preview, and never settles a record, respawns, publishes
   or persists. The refresh form is a separate method whose name and doc state
   the side effects, and the management list path deliberately does not use it.
   The regression drives a cached `Running` record whose exec session is gone
   and asserts the pure read leaves both the status and the ledger untouched
   while the refresh form settles the record as `Error`.

5. *A close outranks the resolution outcome* (follow-up on `4580392619`).
   `resolve_open_session_controller` captured the resolver's result only after
   applying `?`, so a resolution that failed — or found nothing — because the
   session closed was reported as an internal or unavailable error. The result
   is now captured first, the closing check runs, and only then is the outcome
   interpreted. Two regressions cover the empty resolution and the resolver
   error; both must report `unknown_session`.

6. *Model-profile precedence sentence corrected* (follow-up on `4586902382`).
   The guide said streamed usage stays disabled "only when neither layer
   supplies `true`", which is false when a profile `false` overrides a provider
   `true`. It now states the one-way implication: when neither layer supplies
   `true`, streamed usage stays disabled. CodeRabbit withdrew its own earlier
   wording in the same reply.

7. *Unused-import suppressions removed* (follow-up on `4586902362`).
   `controller_tree.rs` and `controller_observers.rs` carried both a file-level
   `#![allow(unused_imports)]` and an item-level `#[allow(unused_imports)]` on
   `use super::*`. Both modules now name the items they use and carry no
   suppression, so the split no longer reintroduces the repo's worst lint
   escape hatch.

8. *Domain Architecture is out of scope and tracked* (pre-merge row). All six
   demands move public API: a `BackgroundLedgerStore` port with an `fs2`-owning
   implementation in an infrastructure crate, and `AcpExtensionMetrics`,
   `AcpManagementGuard`, `begin_acp_management` and `record_acp_*` leaving
   `diapason-core`. This PR reuses that structure; it does not introduce it,
   and it adds no lock file, backoff policy or `diapason_acp_*` series name.
   The work is recorded as issue #205 with the demands as its acceptance
   criteria rather than being widened into this feature PR.

9. *CI unwrap/expect regression from the metrics split* (item 10 above). Moving
   `tests_provider_admission.rs` into its own file hid the parent's `cfg(test)`
   from the enforcement scan, which then read the module as production code and
   failed on one `unwrap`. The guard now uses the repo's poison-tolerant idiom,
   with a comment naming both reasons, and the scan reports no findings.

10. *Script test rationale recorded.* The bounded-enumeration corpus in
    `scripts/tests/test_generate_config_field_reference.py` now states why it is
    an exhaustive enumeration over a four-character alphabet rather than a
    property-based test: the alphabet is the whole input domain, and the script
    suite otherwise needs only the standard library.

11. *`foreground_output_tail` property test.* For any message sequence and line
    limit, the bounded walk returns a suffix of the whole-transcript extraction,
    never exceeds the limit, and returns the whole output once the limit covers
    it. The property replaces the assumption that the handwritten cases cover
    the message-boundary behaviour.

### Revision note (2026-11-25, r31 round: rebase onto the spelling baseline)

- **The base moved under the branch.** Main advanced eleven commits, including a
  repository-wide Oxford spelling gate (`typos.toml`,
  `scripts/check-spelling.sh`, a `Spelling` workflow, and `spelling` and
  `github-actions-lint` added to `make lint`). The merge therefore makes the
  spelling policy part of this branch's own `make lint`, so every line this
  branch adds must use the Oxford `-ize` forms. The words that need correcting
  are confined to lines this branch added; the rest of the tree already
  complies.
- **Two merge conflicts, both mechanical.** `subagents/types.rs` is deleted on
  this branch (split into `types/{status,snapshot,ledger_view,foreground}.rs`)
  and modified on main, so the resolution keeps the split and ports main's
  three reworded wire-key tests into their new homes.
  `scripts/zen_allowlist.txt` is resolved to main's renamed
  `model_picker/rendering/mod.rs` path with this branch's `init.rs:528` line.
- **The 300-file review limit is now a delivery constraint.** CodeRabbit skips a
  PR over 300 changed files, and this branch reached 306. Consolidating small
  sibling modules into an inline `mod` in their parent removes the extra paths
  without changing any module path, so test names and imports are unaffected;
  the destinations all stay under the 400-line budget.
