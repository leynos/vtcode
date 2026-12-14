# #44 execution admission (HX-03)

Status: Implemented and tested locally on 12 December 2026. Hosted checks and
review remain open.

## Purpose and context

Make the prepared execution value prove that one exact canonical invocation was
admitted under one captured session, workspace, policy generation, approval and
sandbox profile. Prevent public callers from asserting `prevalidated` or
`safety_prevalidated`. #43 supplies canonical built-in operations in
`diapason-application`, where the original prepared-call constructor and both
policy flags were public. The original registry's `SafetyGateway` returns
allow, review or deny; the proposed Regorus policy loader, generation and fault
result are absent.

## Conformance basis

Issue #44 / audit HX-03 in programme #39; #43 and #42; proposed RFC 0001 R5/R6
and RFC 0003 headless approval edge. Preserve PR #11's approval checks,
model-public versus harness dispatch, hooks, command policy and sandbox
enforcement. Pinned audit source is `86ced9a6ce851c3e49f7aac5124d1d9285e8ba42`;
current implementation uses `diapason-*` names.

## Constraints and tolerances

Keep changes within execution admission, the existing callers and their
regression tests. The adapter reports policy load, evaluation, schema and
timeout faults; it never issues grants. Keep the legacy gateway authoritative
and existing approval paths. No new engine or CLI migration. Stop if a public
execution entrypoint cannot be migrated without changing its documented
model/harness access.

## Milestones and verification plan

1. **Contract tests first.** Add an external compile-fail/API fixture for
   construction and post-admission mutation; add
   request/session/workspace/policy/approval/sandbox mismatch and replay cases.
   Add separate model-public and harness cases. Verify that the compiler
   rejects private construction and mutation for the intended reasons.

2. **Opaque admission.** Keep one `PreparedToolCall`; make fields private and
   construction registry-owned. Normalize before preflight. Bind immutable
   canonical payload, invocation and captured state. Validate binding
   immediately before dispatch and rerun live enforcement where state can
   change; a token never grants policy permission by itself.
3. **Approval and fault edge.** Issue a private single-use admission at
   dispatch after canonicalization and live-state validation. Use the existing
   approval mechanisms and fail-closed default; do not add an engine or CLI
   migration. Inject each R6 fault into the fallible contract adapter and prove
   it blocks. The legacy gateway remains authoritative.
4. **Entrypoints and acceptance.** Remove public bypass flags, migrate all
   callers, preserve hooks/sandbox/command policy, update security guide and
   API tests. Run locked Clippy and nextest across the application, core, ACP
   and CLI crates. Inspect the diagnostics for the compile-fail examples.

## Progress

- [x] Read the pinned public API evidence and #43
      contracts.
- [x] Locate the R5/R6 and headless approval requirements.
- [x] Selected the policy-fault and approval-edge scope: contract adapter,
      policy-owner generation, private dispatch-time single-use admission,
      legacy gateway authority.
- [x] Made prepared-call fields and construction crate-private; removed public
      prevalidation flags and migrated runloop and ACP callers.
- [x] Added a private single-use dispatch binding and test-only injectable
      load/evaluation/schema/timeout policy faults.
- [x] Added generation bumps on policy load/replacement, policy changes,
      persisted approvals and MCP changes. One-shot issuance and consumption
      preserve the generation of concurrent approvals.
- [x] Made model-public and harness request routes explicit, added focused
      tests and updated the execution-policy guide.
- [x] Bound one-shot approval handoff to canonical arguments, invocation ID,
      session, workspace, policy generation and sandbox profile; remove the
      name-only handoff.
- [x] Added a single-use safety budget receipt for the exact invocation,
      context and gateway configuration, with live policy re-evaluation at
      dispatch.
- [x] Run locked Clippy and focused nextest, check the dependency boundary and
      verify the public API examples.
- [ ] Complete hosted checks and review.

## Surprises and discoveries

`check_safety_for_request` currently treats `NeedsApproval` as a non-error, and
`SafetyGateway::check_and_record_with_id` returns a `SafetyCheckResult`, not a
fallible policy evaluation. The current CLI still contains interactive routing;
RFC 0003's headless migration is proposed. No policy generation or
sandbox-profile admission stamp exists in `diapason-application`.

## Decision log

2026-12-12: Use the contract-level fallible adapter with injected R6 faults,
with the legacy gateway authoritative. Policy owner assigns a fresh generation
on load/replacement. Private admission is issued once at dispatch after
canonicalization and live-state validation; if revision is unavailable, recheck
via gateway. Existing approval mechanisms stay in place with fail-closed
default. No new engine or CLI migration.

2026-12-12: Bind both the approval and budget receipt to one invocation. The
runloop and ACP pass the call ID to the registry. A stable ID conversion covers
UUID and non-UUID call IDs. Permission decisions bind the final rewritten
arguments and fail closed when arguments or an ID are missing. The safety
gateway consumes an exact receipt once; mismatch rechecks and reserves a new
slot. The receipt never grants authority.

## Risks

The existing trusted approval port can issue a bound approval. Its caller
remains responsible for obtaining the actual permission decision. A missing
invocation ID cannot be used for one-shot approval. Policy engine integration
and removal of interactive routing belong to RFCs 0001 and 0003 respectively.

## Outcomes and retrospective

The first focused run passed 375 of 377 tests. Two fixtures had relied on a
missing call ID or a different ID at dispatch. Use the same session and call ID
at both points in the successful path, and separately exercise mismatches,
replay, changed gateway configuration and policy faults.

The approval fixture also called an internal routing label. A separate registry
probe confirmed that preflight rejected this label and accepted the allowlisted
`write_file` helper. After correction all 380 focused tests passed.

Follow-up coverage checks that middleware cannot transfer a consumed approval
to rewritten arguments or a changed policy generation. The three external Rust
examples failed compilation as intended. Rust reported private construction
(E0624), private fields (E0616) and a missing prevalidation setter (E0599).

The wider run passed all 639 selected tests after two corrections. The inline
input wizard handles its own interaction after policy checks and receives no
registry grant. A timeout after dispatch of a potentially mutating tool records
one failure with an unknown effect and no retry delay. Replaying it could
repeat an external effect. The tests also cover the missing command diagnostic
inherited from #43.

## Review follow-up

Public preparation now captures the registry, session, workspace, policy
generation, sandbox and invocation identity. Both public dispatch routes reject
stale preparation. The application owns an approval port and captures the exact
request before interaction. A matching single-use approval can discharge the
ordinary review prompt. Secondary authentication and dotfile confirmation
retain their own obligations. Session grants remain separate.

The legacy revision adapter reports policy read, schema, evaluation and lock
failures. The runner preserves uncertainty after a mutating timeout and avoids
sequential replay. This work does not replace the policy engine.

## Approval interaction and policy invalidation

The application now owns the approval interaction contract. CLI and ACP
translate a permission decision into a grant for the original request or a
checked rewrite. The registry verifies the original state before it can consume
either grant. Named safety reviews require their own decision.

The live policy source is the installed policy manager. Install a replacement
to activate valid external policy edits. File health checks can block dispatch
but do not hot-reload the manager. Changes to enforcement, the full-auto
allowlist and manager replacement invalidate evidence. Remembering an
additional positive key or prefix only affects future prompts. It cannot revoke
an existing decision. This lets the user persist the current approval without
invalidating it. A regression distinguishes these writes from an intervening
policy denial.

Independent compile-fail cases cover prepared field mutations. The CLI mismatch
and safety-limit regressions check rejection. Broader restructuring of the
admission query and command is tracked in
[#343](https://github.com/leynos/vtcode/issues/343).
