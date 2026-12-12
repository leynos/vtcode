# Retain the read result through runner history

## Purpose and scope

Issue #40 is the read-result prerequisite in #39. A model that reads a file
must be able to continue a partial read and use the returned version for a
conditional patch. Keep the existing reader, patch precondition and public tool
visibility rules.

## Progress

- [x] Preserve the reader's original structured result through reduction.
- [x] Exercise complete, ranged, paged and oversized reads through runner
  history. Apply a patch with the retained hash and reject a stale version.
- [x] Document continuation and version handling in the user and patch guides.
- [x] Verify the published candidate in CI. Revision `546350bef` passed 19
  checks with two skips. Later edits require a fresh run.

## Decisions and discoveries

A second size limit in the reducer could drop metadata even when the reader had
already bounded its output. Preserve that result unchanged. The public registry
hides internal reads, so the regression uses the internal dispatch path and the
runner's success handler. A separate fixture grants patch access for the
conditional edit. Production permission checks are unchanged.

## Validation and recovery

Run formatting, locked Clippy for all targets of `diapason-core`, then

```sh
cargo nextest run --locked -p diapason-core -E \
  "test(oversized_read_does_not_gain) | test(read_result_contract_reaches) |
  test(runner_retained_read_version)"
```

The seven cases must pass. The stale patch must leave the file untouched.
Revert this layer to restore the previous reduction behaviour.

## Outcomes and retrospective

Formatting, focused Clippy and all seven cases passed on the initial base. The
checks exercise the history value used by the next turn. They do not establish
the later headless scenario in #42.
