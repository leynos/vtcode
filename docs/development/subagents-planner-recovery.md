# Subagent planner recovery

Delegated child agents receive a bounded task from their parent. The
application resolves `agent.harness.child_planning_policy` before launching a
child: `direct` (the default) selects `Single`, while `required` selects
`PlanBuildEvaluate`. This decision is independent of the parent's own
`agent.harness.orchestration_mode`. The child retains the resolved permission,
model, reasoning, tool, and turn-limit constraints in either mode. Unknown
policy values fail configuration loading rather than silently enabling a
planner. Ordinary top-level runs use their own configured orchestration mode.

Delegated children also skip the automatically generated `analyse`/`change`/
`verify` tracker. This prevents a completed read-only task from being held open
by a synthetic verification step. An explicitly created child tracker still
enforces its outstanding steps, and primary-agent tracking is unchanged.

## Diagnose structured-response failures

Planner, evaluator, and replanner request and parse failures report metadata
instead of model-generated content. A diagnostic includes:

- the structured-response phase;
- a normalized finish reason;
- the response content size in bytes;
- a typed failure class: `empty`, `syntax`, `schema`, `truncated`, `io`, or
  `provider_transport`; and
- the parser line and column when available.

Where available, the diagnostic includes a validated request identifier and a
structural excerpt from the first 192 characters. The excerpt shows JSON
punctuation and spacing with values redacted. A parser reason comes from a
fixed vocabulary.

The diagnostic never includes the response body or the provider text carried by
`FinishReason::Error`. Provider transport failures are classified separately
from parse failures. This keeps terminal child status useful without echoing
model-generated values.

## Failed child history

A failed `execute_task` remains a failed child run. Before returning that
error, the child loop finalizes the session archive from the runner's current
messages. If archive finalization also fails, child status retains the
execution classification and adds a fixed warning that the archive may be
incomplete.

A runtime resolution failure records the accepted prompt and typed setup
failure in the child's archive when history is enabled. A child that loses its
required isolation checkout stops before runner construction.

The child checkpoints the accepted task before loading the memory appendix.
This checkpoint adds the task to the saved snapshot only. Normal setup still
receives the original bootstrap messages and appends the task once. The live
snapshot also includes the accepted task before the canonical store opens, so a
store-open failure retains it in the live snapshot and archive without starting
a turn.

`ChildRecord` records the terminal `Failed` status, completion timestamp, and a
typed terminal classification. Status history and ACP child snapshots carry the
optional classification separately from the display message. The record retains
its archive path and effective child configuration for status and ACP
projections.

The ACP prompt handler applies its own provider retry budget. The child planner
calls the provider directly. The wire test configures one parent retry and
observes one child request on a provider failure.

## Verify the contracts

Run the focused configuration, parser, property, and terminal-error tests with
`cargo nextest run --locked -p diapason-core` before the wider changed-crate
gate. The tests compare identical child requests under `direct` and `required`,
preserve the parent's mode and permissions, cover each typed failure class,
reject response-content echoing, and prevent arbitrary provider text from
entering status diagnostics.
