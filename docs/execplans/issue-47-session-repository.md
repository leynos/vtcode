# Issue #47: session repository and durable turn boundaries

This HX-07 slice of #39 builds on the consumer ports in #45. The local contract
and recovery tests passed. Hosted checks and review remain open.

## Scope and decision log

- Preserve archive filenames and JSON shape, existing identifiers, workspace
  matching, and conservative interrupted-tool repair.
- Use `SessionRepository` for real thread reserve/load/list consumers and ACP
  snapshot commits. The file adapter delegates to the archive writer. The
  memory adapter needs no global directory override.
- Keep tool admission in the gateway, tool outcome meaning with #43, and
  provider retry with #46. The application phase value defines dispatch and
  acknowledgement transitions around existing ACP checkpoints.
- Required history persistence gates dispatch and terminal success. A failed
  terminal commit returns an ACP error and retains write-ahead protection; it
  never asserts that external effects did not occur.

## Progress and acceptance evidence

- [x] `ThreadManager` uses the repository for reserve, lookup, and listing. The
      shared contract runs against memory and file adapters, including archive
      load, workspace filtering, and commit.
- [x] File archive writes compare the loaded revision to the current disk
      snapshot under a per-archive lock. Separate stale handles cannot replace
      newer history. The writer rejects a changed workspace owner. Archive
      resume and fork preparation check workspace ownership.
- [x] Application `DurableTurn` covers staged, durable-before-dispatch,
      dispatched, outcome-ready, committed, and uncertain phases. Invalid
      transitions fail. Pure phase tests cover the three crash points and
      cancellation.
- [x] ACP tool rounds require a staged checkpoint before invocation and a
      verified terminal checkpoint before returning success. Failure after
      invocation leaves write-ahead evidence and reports a bounded persistence
      category. Existing best-effort checkpoints remain available for
      nonmutating transcript updates.
- [x] ACP checkpoint tests cover retention failure after a staged checkpoint
      and successful terminal commit. Archive tests cover stale revision and
      workspace takeover. The recovery algorithm and completed-result
      preservation remain unchanged.
- [x] Serialize ACP checkpoint capture, commit, read-back and release of
  write-ahead protection per session. Bind prepared checkpoints to both their
  target archive and the revision observed at preparation.
- [x] Run focused locked Clippy, nextest and dependency-boundary checks.
- [ ] Complete hosted checks and review.

## Surprises and discoveries

The first 138 passing tests covered stale independent handles but missed
clones. A clone could observe a newer shared revision while carrying an older
prepared snapshot. A regression now holds the older payload, commits a new one
and verifies that the old write fails without changing the bytes. A second test
pauses the ACP reader during verification, queues another checkpoint and
appends history. The queued checkpoint includes that input because it snapshots
the thread only after its predecessor completes.

## Risks

A file lock covers revision comparison and replacement for one archive. The
file adapter tests use an isolated session directory override. The in-memory
contract needs no global override. Revision comparison adds no field to
persisted history. No exactly-once external effect guarantee is made. Process
shutdown and admission draining remain part of the runtime lifecycle work in
RFC 0003.

The file adapter syncs the private temporary file before replacing the archive.
It never unlinks the destination first. On Unix it also syncs the parent
directory and reports failure if the replacement cannot be confirmed. After a
directory sync failure, the new revision may already be visible. On Windows the
guarantee covers process interruption during file replacement. Power-loss
durability of the directory entry is unverified. Storage hardware and
filesystems must honour flushes for machine-crash durability.

The repository now supplies archive creation and resume as well as discovery
and commit. The shared contract checks successive writes through the same
archive handle. ACP checks the staged request and result slots on read-back.
The request must retain its exact tool payload, even when batches reuse call
IDs. An earlier placeholder cannot stand in for a terminal outcome.

## Verification and outcome

Use the following commands to exercise the contract and persistence paths.

```sh
cargo nextest run --locked -p diapason-core -p diapason-application -p diapason-acp \
  -E 'test(repository) | test(durable_turn) | test(checkpoint) | test(session_archive) | test(tool_recovery)'
python3 scripts/check_dependency_boundary.py
```

All 140 selected tests passed in the wider run, including the ACP session state
and fork cases. The ACP mutating path requires durable evidence on both sides
of dispatch. The application owns the permitted phase transitions.

The follow-up run passed 195 focused cases on Linux. The Unix fixture pauses
execution after staging, forces the outcome checkpoint to fail and verifies
that the staged evidence survives without a terminal ACP update. Earlier
completed calls checkpoint before the next call in a batch. This avoids
discarding their results if a later call is interrupted.

## Review repair at detached `344repair`

The issue and plan assessments at `2bbc9ea818c77f58817089ae41033b3dbf7d8030`
identified a revision captured after caller-owned history, a single-listing
memory adapter, and a file-only ACP read-back. ACP now captures the archive
revision while holding the source thread snapshot lock and passes that token to
checkpoint preparation. A focused race test commits newer history after the
source revision and payload are captured but before preparation, then checks
that the stale write leaves the newer bytes intact. The shared memory/file
contract now checks first commit, reload, repeated commit, stale handles and
independent workspace listings. A forked memory archive is committed and
reloaded. ACP required-checkpoint verification reads through the injected
repository; a test uses a repository with no backing file.

The focused Clippy and Nextest run passed all 161 selected tests. The shared
contract requests a positive listing limit and checks the session identifier in
the other workspace. A zero limit truncates a scoped listing.

Thread listing, resume, fork, and prompt-cache lineage tests use independent
memory repositories, as do the memory contract and the injected ACP read-back
test. The file repository tests use temporary archive directories and serialize
access to the shared directory override. The legacy progress fixture restores
the recorded history and loaded skills through the headless thread manager.

Archive progress, checkpoints, and finalization bind writes to the revision
captured with their source history. In-memory turn phases describe the live
attempt. On restart, a retained terminal result resolves the call. Staged calls
without terminal results remain uncertain.

The application now sequences write-ahead, intermediate result, interruption
and terminal checkpoints. The ACP adapter supplies the existing read-back,
transcript and SDK projections. An in-memory fake covers required write
failures, interruption, and the one-shot return of committed results.

[#50](https://github.com/leynos/vtcode/issues/50) owns the outer model/tool
continuation. Archive attachment still projects provider-shaped history into
the existing repair and retention checks and gates background restore on the
evidence checkpoint. The durability operation preserves that restart path and
the repository contract.
