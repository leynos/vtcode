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
- [ ] M2. Export privacy-safe signals and verify collector parity.
- [ ] M3. Deliver headless sessions and the WebMCP feature matrix.
- [ ] M4. Qualify forwarding budgets and cancellation under load.
- [x] (2026-12-12 05:54Z) M1 nested syntax. The supervised probe
  required review at 16 levels and faulted at 17. Generated lists matched the
  expected parent IDs. All 54 policy tests passed. Keep every node opaque
  pending expansion, control-flow and invocation evidence.
- [x] (2026-12-12 08:33Z) M1 document offline shell policy comparisons
  and test the worktree deletion example with pinned Regorus and the host
  reducer. Nextest passed all 61 policy tests. Both offline CLI examples exited
  2 with the expected denial comparison and review. Path facts are synthetic
  and the example has no runtime authority.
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
- [x] (2026-12-12 13:31Z) M1 Linux worktree observations now feed the Rego
      example and reducer tests. All 176 policy tests passed, including mixed
      operands, nested symlinks, replacement and exhaustion. Runtime
      enforcement remains open.
- [x] (2026-12-12 14:06Z) M1 working directory evidence. The Linux observer
      checks
  the host directory against a rooted lookup before and after inspection. All
  185 policy tests passed, including replacement and sibling cases.
- [x] (2026-12-12 15:16Z) M1 directory selection. The Linux host can pin
  account and opted-in checkout policy directories relative to parent
  descriptors. All 189 policy tests passed, including directory substitution.
  Runtime trust selection and activation remain open.
- [x] (2026-12-12 23:12Z) M1 inventory publication. Stage a complete
  inventory under host authority, cap its lifetime at the earliest verified
  replacement expiry and exercise the barrier in the offline root checker. All
  194 policy tests passed. Live trust-store wiring, execution grants and
  dispatch remain open.
- [x] (2026-12-12 23:24Z) M1 replacement review. Compare verified
  ownership and activation changes before publication, require exact pins for
  product defaults and document the offline workflow. All 195 policy tests
  passed. The host still has to validate delegated trust chains.
- [x] (2026-12-13 01:01Z) M1 replacement delegation. Bound the supported
  indirect route to a product owner, a named administrator and a user. Validate
  both records and retain both deadlines for review. The host must still
  authenticate the records. Grant and configuration authority remain separate
  work.
- [ ] M5. Run the paired allocator experiment and record the decision.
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

Stack initialization succeeded. Implementation and qualification remain open.

## Revision note

Initial plan ties the five existing task lists to shared verification and the
ordered delivery milestones.
