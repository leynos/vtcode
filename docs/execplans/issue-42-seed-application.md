# Seed the inward application boundary for issue #42

The seed passed the focused build, graph and dispatch checks.

## Purpose / big picture

Issue #42 seeds one application-owned contract before #43 migrates canonical
tool invocations. Existing policy and execution paths now consume the same
`write_stdin` operation selector from `diapason-application`. The larger
headless turn scenario remains a later #42 acceptance milestone.

## Conformance basis

The seed follows P2 of
[the programme plan](https://github.com/leynos/vtcode/blob/81a7cf6bb/docs/execplans/hexagonal-architecture-refactor.md)
and prepares the first consumer for #43. Existing `ThreadEvent` and public
tool shapes remain unchanged.

## Constraints

Keep the application crate independent of adapters. Preserve the public
extension contract and the existing write, poll and wait behaviour.

## Tolerances

Limit the extraction to the selector and its dependency checks. Issue #43 owns
the canonical request and outcome types.

## Risks

The existing core still transports JSON, so later policy and execution stages
can interpret fields independently. #43 owns that migration.

## Progress

- [x] (2026-12-12) Read #42, #43, PR #125 plan, repository guidance and RFC
  ratchet proposal; confirm clean assigned checkout.
- [x] (2026-12-12) Move the `write_stdin` selector to a small application crate
  and keep existing core consumers wired through a private re-export.
- [x] (2026-12-12) Add resolved-graph and import ratchet, CI invocation,
  negative controls, and documented temporary allowances.
- [x] Run locked Clippy checks and six dispatch regressions.
- [x] (2026-12-12) Parse Rust paths and grouped imports, reject application
  build scripts and place the application crate before its consumers in the
  publishing order. All five boundary tests and the order check passed.

## Surprises & discoveries

The product checks in #311 target the executable. The application crate needs a
stricter boundary that also excludes provider and protocol adapters. The current
`write_stdin` selector already has core regression tests covering poll, wait
and explicit empty writes.

## Decision log

The seed migrates the existing selector because policy classification and
execution both consume it today. `serde_json` remains the sole direct
dependency while public JSON requests exist; #43 owns narrowing/removal.
`command_args` privately re-exports the selector to keep the seed surgical; #43
owns replacing it when canonical invocation is wired end to end.

## Verification plan

Install the check dependencies in a virtual environment before running the
Python commands below.

```sh
python3 -m venv .venv
. .venv/bin/activate
python3 -m pip install -r scripts/boundary-requirements.txt
```

The source check parses Rust with Tree-sitter. It rejects unparseable files,
root aliases and wildcard imports of `std` and `tokio`. It checks paths in all
Rust files under the application manifest, including grouped imports and root
aliases in literal macro bodies. Cargo targets must belong to that set. The
seed rejects source symlinks, path attributes and source inclusion with
`include!`. The checker does not expand macros. Cargo metadata identifies build
scripts even when they have a custom location. The seed allows none.

The application crate allows only its approved direct dependency. The checker
follows its normal, build and development dependencies, then follows normal and
build edges transitively. The walker skips downstream dev-only edges. The
locked, workspace-wide `cargo metadata --all-features` graph is deliberately
conservative. When another workspace member enables an optional normal
dependency of a shared helper through its own dev-dependency, the checker
rejects that forbidden edge even if an isolated application test would leave it
disabled. The Rust source check continues to reject outward imports.

The Python tests use offline local Cargo manifests to exercise forbidden direct
and transitive test-only dependencies, plus synthetic graphs to verify edge
selection. The multi-package fixture passes with the feature disabled and
reports only a transitive violation when another workspace member's tests
enable it. The helper is outside the workspace membership, so `--all-features`
on workspace members alone cannot activate its feature. Run the fixtures with
`python3 -B -m unittest scripts/tests/test_check_dependency_boundary.py`. Run
`python3 -B scripts/check_dependency_boundary.py` separately to check the
workspace's locked resolved graph and Rust sources. Existing core tests cover
legacy write, poll and wait decoding. Run
`cargo nextest run --locked -p diapason-core -E 'test(write_stdin_dispatch)'`.

## Outcomes & retrospective

Static verification passed on the original seed:
`cargo metadata --locked --format-version 1 --no-deps`,
`python3 -m unittest scripts/tests/test_check_dependency_boundary.py`,
`python3 scripts/check_dependency_boundary.py`, `cargo fmt --all -- --check` and
`git diff --check`.

The follow-up passed all 17 Python checks, including the offline Cargo metadata
fixtures. The locked workspace graph check remains part of integration
validation. The later headless slice and acceptance scenario remain open.
