# Diapason cross-RFC roadmap

This roadmap coordinates the five proposed Diapason RFCs and their existing
task lists. The linked RFC-specific roadmaps remain authoritative for detailed
implementation tasks and acceptance criteria; the tasks here cover only
cross-RFC sequencing, shared contracts, and integration evidence. Phase numbers
follow RFC numbers and do not imply that every task in one phase must finish
before work in the next begins. This roadmap makes no date commitments.

Each phase is a testable idea in the Goals, Ideas, Steps, and Tasks (GIST)
model. Steps identify integration questions; the numbered tasks below have
observable acceptance criteria. A task reference such as `1.2.3` points to that
task in the linked RFC-specific roadmap.

## 1. RFC 0001: Establish one explainable authorization boundary

Idea: if the policy migration can preserve current decision meaning, consume
shared redacted lifecycle evidence, and bind findings to actual execution,
Diapason can converge on one authority without weakening safety. The phase
fails if any route can bypass the common enforcer or incomplete analysis can
broaden automatic permission.

### 1.1. Align policy and observation contracts

This step settles the seam between authorization decisions and telemetry before
either feature claims complete end-to-end coverage. See
[RFC 0001](rfcs/rfc-0001-diapason-shell-policy.md) and
[RFC 0002](rfcs/rfc-0002-diapason-observability.md).

- [ ] 1.1.1. Reconcile the policy route ledger with telemetry ownership.
  - Use policy roadmap tasks
    [1.2.1-1.2.3](project/diapason-shell-policy-roadmap.md)
    and observability tasks [1.1.2, 1.2.1](project/diapason-observability-roadmap.md).
  - Success: shell, argv, PTY, native, MCP, delegated-agent, safe-mode, and
    full-auto routes have a policy owner, a lifecycle observation owner, and
    an explicit outcome for missing or incomplete evidence.
- [ ] 1.1.2. Fix the event privacy and identity boundary before policy events
  ship.
  - Requires observability tasks
    [1.1.4, 1.2.1](project/diapason-observability-roadmap.md).
  - Feed policy roadmap task
    [5.1.5](project/diapason-shell-policy-roadmap.md) from host-authenticated,
    bounded, redacted records; do not expose command contents, secrets, or
    policy inputs by default.
  - Success: seeded secret and command-content canaries are absent from
    default events, logs, exporter buffers, and diagnostics.

### 1.2. Cut routes over using common evidence

This step asks whether all execution paths can use the same decision and
observation contracts without duplicating authority or terminal events. It
informs the release cutover and telemetry parity work.

- [ ] 1.2.1. Integrate route cutover with policy lifecycle telemetry.
  - Requires policy tasks
    [5.1.1-5.1.5](project/diapason-shell-policy-roadmap.md)
    and observability tasks [4.1.1-4.1.4](project/diapason-observability-roadmap.md).
  - Success: allow, deny, review, approval, enforcement, cancellation, and
    terminal execution outcomes can be joined by stable operation identity;
    each operation has one terminal count and telemetry failure cannot alter
    its authorization or execution result.
- [ ] 1.2.2. Release the unified boundary only after route and parity gates
      pass.
  - Requires policy tasks
    [5.2.1-5.3.4](project/diapason-shell-policy-roadmap.md)
    and observability tasks [6.2.3, 7.1.3-7.1.4](project/diapason-observability-roadmap.md).
  - Success: every RFC 0001 R4 route uses the common authority, obsolete
    evaluators no longer grant access, and collector queries distinguish
    policy intent, observed enforcement, and missing evidence.

## 2. RFC 0002: Operate privacy-bounded observability across runtime changes

Idea: if a single observation contract remains useful across interactive,
headless, and ACP operation, consumers can reconstruct work without making
export a dependency of runtime correctness. The phase fails if telemetry
changes policy outcomes, blocks shutdown, or loses privacy guarantees in a
supported entrypoint.

### 2.1. Keep schema and lifecycle ownership stable

This step determines which observations remain canonical as the UI is removed
and ACP scheduling changes. See
[RFC 0002](rfcs/rfc-0002-diapason-observability.md).

- [ ] 2.1.1. Define canonical records before instrumenting each runtime path.
  - Complete observability tasks
    [1.1.2, 1.2.1-1.2.2](project/diapason-observability-roadmap.md).
  - Include correlation identity, privacy class, signal owner, projection
    version, cardinality limits, and loss semantics.
  - Success: one representative session, provider attempt, tool operation,
    and terminal result have stable projections consumed by local and OTLP
    outputs without double counting.
- [ ] 2.1.2. Validate telemetry lifecycle against headless and ACP owners.
  - Coordinate observability tasks
    [1.1.3, 2.1.3, 6.2.2](project/diapason-observability-roadmap.md)
    with headless tasks [2.1.1, 2.2.1](project/diapason-headless-roadmap.md)
    and ACP task [3.1.2](project/diapason-acp-hot-path-roadmap.md).
  - Success: no provider/exporter worker depends on a TUI handle; shutdown
    flushes within the declared shared deadline while required session
    checkpointing and ACP cancellation remain responsive.

### 2.2. Verify end-to-end parity after integration

This step answers whether the combined runtime emits sufficient evidence under
failure and feature combinations, rather than only on a successful interactive
turn.

- [ ] 2.2.1. Run the joint privacy, entrypoint, and exporter-failure matrix.
  - Requires observability task
    [6.2.3](project/diapason-observability-roadmap.md), headless task
    [3.1.1](project/diapason-headless-roadmap.md), and ACP tasks
    [3.1.1-3.1.2](project/diapason-acp-hot-path-roadmap.md).
  - Cover supported signal combinations, content opt-in, interactive/ACP/
    headless entrypoints, cancellation, slow readers, and collector failure.
  - Success: records remain bounded and redacted, required local outcomes are
    unchanged, and any dropped export is visible through the local status path.
- [ ] 2.2.2. Publish one compatibility and known-gap report for consumers.
  - Requires observability tasks
    [7.1.1-7.1.4](project/diapason-observability-roadmap.md)
    and policy task [5.3.4](project/diapason-shell-policy-roadmap.md).
  - Success: documented schemas and parity queries identify evidence source,
    unsupported joins, and absent data without treating an invocation as
    verified task success.

## 3. RFC 0003: Make the headless ACP/CLI product boundary real

Idea: if presentation removal preserves the recorded ACP/CLI contracts and
keeps optional WebMCP usable through a headless pairing surface, the smaller
product boundary is independently buildable and supportable. The phase fails if
retained behaviour silently changes or UI dependencies remain in the default
product closure.

### 3.1. Freeze a baseline that later performance work can reuse

This step settles which behaviour survives and creates comparable pre-change
evidence. It informs both the headless deletion and later ACP and allocator
experiments. See [RFC 0003](rfcs/rfc-0003-diapason-headless-runtime.md).

- [ ] 3.1.1. Reconcile retained surfaces with policy and observability plans.
  - Complete headless tasks [1.1.1-1.1.2](project/diapason-headless-roadmap.md).
  - Reconcile policy routes in [1.2.1](project/diapason-shell-policy-roadmap.md)
    and telemetry's TUI assumptions in observability tasks
    [1.1.3, 2.1.3, 7.1.1](project/diapason-observability-roadmap.md).
  - Success: ACP, CLI, PTY, shell safety, MCP, WebMCP turns, approvals,
    recovery, and image handling each have a retained/removed decision and a
    production-path acceptance fixture where retained.
- [ ] 3.1.2. Capture the pre-removal functional and resource baseline.
  - Complete headless tasks [1.2.1-1.2.2](project/diapason-headless-roadmap.md)
    and ACP tasks [1.1.1-1.2.1](project/diapason-acp-hot-path-roadmap.md).
  - Record the same source revision, toolchain, feature graph, allocator,
    worker budget, fixtures, host limits, and build-cache condition for paired
    comparisons.
  - Success: semantic traces and raw build/runtime measurements are
    reproducible, with provider delay, child-process cost, and compiler cost
    separated from local ACP overhead.

### 3.2. Remove presentation without breaking runtime contracts

This step asks whether deletion leaves a complete headless product surface and
honest default dependency graph. The result supplies the post-change baseline
for performance qualification.

- [ ] 3.2.1. Complete the headless composition, WebMCP, and UI-removal slice.
  - Follow headless tasks [2.1.1-2.2.2](project/diapason-headless-roadmap.md).
  - Preserve the common policy boundary from phase 1 and the event lifecycle
    from phase 2 in ACP/CLI operation.
  - Success: default builds cannot start WebMCP or include the UI closure;
    explicit WebMCP can pair and hand off a browser turn headlessly; retained
    ACP/CLI fixtures preserve approvals, tools, cancellation, recovery, and
    clean stdout.
- [ ] 3.2.2. Qualify the new product graph and refresh active guidance.
  - Complete headless tasks [3.1.1-3.2.2](project/diapason-headless-roadmap.md).
  - Success: source and resolved-dependency checks enforce the boundary, the
    post-change resource report uses the 3.1.2 controls, and active docs state
    the new WebMCP pairing and feature-disabled behaviour.

## 4. RFC 0004: Optimize the measured ACP path without losing semantics

Idea: if real process measurements isolate local scheduling, initialization,
and forwarding costs, bounded changes can improve the ACP envelope while
preserving ordered events, cancellation, durability, and permissions. The phase
fails when a proposed gain cannot be separated from provider delay, allocator
changes, or headless build changes.

### 4.1. Select runtime and initialization changes from controlled evidence

This step establishes a post-headless production-path baseline and fixes the
measurement controls before selecting optimizations. See
[RFC 0004](rfcs/rfc-0004-diapason-acp-hot-path.md).

- [ ] 4.1.1. Ratify controls shared with headless, telemetry, and allocator
      work.
  - Complete ACP tasks [1.1.1-1.1.2](project/diapason-acp-hot-path-roadmap.md).
  - Set the effective feature graph and observability mode; keep allocator,
    profile, worker budget, fixtures, and host load fixed except for the
    variable under test.
  - Success: a preregistered record defines semantic traces, measurement
    boundaries, resource ceiling, materiality/regression limits, and rollback.
- [ ] 4.1.2. Measure the headless production path and select evidenced changes.
  - Complete ACP tasks [1.2.1-1.2.2](project/diapason-acp-hot-path-roadmap.md)
    and headless task [3.1.2](project/diapason-headless-roadmap.md).
  - Use the real binary and local fixtures at 1, 10, and resource-permitting
    50 processes; do not infer unavailable density results.
  - Success: each selected change has raw traces, a named bottleneck,
    falsifier, and rollback; unsupported hypotheses are dropped.

### 4.2. Preserve event, policy, and shutdown contracts under load

This step tests whether the selected scheduler, initialization, and queue
changes remain safe when combined with authorization and telemetry.

- [ ] 4.2.1. Deliver bounded scheduling and capability-aware setup.
  - Complete ACP tasks [2.1.1-2.2.2](project/diapason-acp-hot-path-roadmap.md).
  - Preserve stable tool discovery, workspace isolation, provenance-bound
    approvals, and policy enforcement; defer MCP setup only with a trusted,
    invalidatable descriptor.
  - Success: the chosen worker/setup combination improves or retains the
    measured target without starving unrelated sessions, cancellation, or
    tool selection.
- [ ] 4.2.2. Verify lossless forwarding and lifecycle under combinatorial load.
  - Complete ACP tasks [3.1.1-3.2.1](project/diapason-acp-hot-path-roadmap.md)
    and observability tasks [6.2.1-6.2.3](project/diapason-observability-roadmap.md).
  - Exercise slow/stopped readers, bursty tools, steering, exporter stalls,
    cancellation, checkpointing, and shutdown together.
  - Success: item and byte limits hold; non-replaceable events retain exact
    order/content; overload and transport failure are explicit; owned work and
    children terminate within declared bounds.
- [ ] 4.2.3. Qualify combined performance and document operating limits.
  - Complete ACP tasks [4.1.1-4.1.2](project/diapason-acp-hot-path-roadmap.md)
    and observability task [7.1.2](project/diapason-observability-roadmap.md).
  - Success: paired runs show semantic equivalence and the targeted gain
    clears preregistered gates; disabled and metadata-only telemetry costs,
    tested process density, effective budgets, and rollback are recorded.

## 5. RFC 0005: Make the allocator decision from the qualified ACP workload

Idea: if a bounded allocator experiment uses the actual deployment baseline and
the already-qualified ACP workload, it can support a target-specific go, no-go,
or inconclusive decision without turning into a general tuning effort. The
phase fails if allocator identity, worker budget, workload, or headless
deployment conditions differ between paired runs.

### 5.1. Freeze experiment inputs after runtime qualification

This step uses the ACP and headless results as controls rather than mixing
their changes into allocator comparisons. See
[RFC 0005](rfcs/rfc-0005-diapason-allocator-spike.md).

- [ ] 5.1.1. Repair allocator evidence and verify the shipped baseline.
  - Complete allocator tasks
    [1.1.1-1.1.2](project/diapason-allocator-roadmap.md).
  - Identify the effective allocator per target, linked version/settings,
    profiling state, and benchmark selection; correct timing and task-failure
    handling before deciding runs.
  - Success: no candidate is labelled from OS or Cargo feature assumptions,
    and the immediate post-burst sample excludes the idle interval.
- [ ] 5.1.2. Lock candidate matrix to the qualified ACP envelope.
  - Requires ACP tasks [2.1.1, 4.1.1](project/diapason-acp-hot-path-roadmap.md)
    and headless task [3.2.2](project/diapason-headless-roadmap.md).
  - Complete allocator task [1.2.1](project/diapason-allocator-roadmap.md).
  - Success: a single record pins commit, lockfile, profile, worker budget,
    feature graph, target, fixtures, allocator settings, host ceiling, and
    thresholds; only the allocator/configuration candidate differs.

### 5.2. Decide and close the bounded spike

This step answers whether memory retention improves at intended density without
unacceptable latency, CPU, peak-memory, portability, or build cost. A retained
default or inconclusive result is a valid completion.

- [ ] 5.2.1. Run paired ACP allocator candidates and apply the preregistered
      gate.
  - Complete allocator tasks
    [2.1.1-2.1.2](project/diapason-allocator-roadmap.md).
  - Reuse deterministic provider, retained tool-result, checkpoint, and
    recovery workloads; use the same worker budget established in phase 4.
  - Success: at least five fresh-process paired repetitions report raw samples,
    uncertainty, PSS/private and process-tree memory, CPU, faults, threads,
    and resumed-turn latency; unavailable 50-process evidence is explicit.
- [ ] 5.2.2. Implement only a fully qualified win and publish the final
      decision.
  - Complete allocator tasks
    [3.1.1-3.1.2](project/diapason-allocator-roadmap.md).
  - Success: a go includes target-scoped selection, selection tests, a known
    baseline artefact, and exact rollback; no-go or inconclusive retains
    deployed defaults and removes losing scaffolding. The report records the
    evidence, effort cap, limitations, and whether a change shipped.

## Dependency guide

The numbered phases group work by RFC. The following dependency edges describe
the critical cross-RFC ordering; tasks within each linked plan retain their own
local dependencies.

| Integration dependency                 | Required ordering                                                                                                                          | Why                                                                                                                                       |
| -------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Policy events and OTel                 | Observability 1.1.4/1.2.1 before policy 5.1.5; then policy 5.2.x with observability 4.1.x                                                  | Redaction, identity, and ownership must be stable before policy lifecycle events are emitted and joined.                                  |
| Headless deletion and product evidence | Headless 1.1.x/1.2.x before 2.x; headless 3.1.x after the retained product boundary is implemented                                         | Compatibility fixtures and paired baselines must precede UI removal; graph checks verify the delivered boundary.                          |
| ACP measurements                       | Establish the driver with ACP 1.2.1 and pre-removal fixtures with headless 1.2.x; repeat after headless 3.2.2 before accepting ACP 2.x-4.x | The comparison needs both a pre-removal baseline and measurements of the shipped headless product under fixed instrumentation conditions. |
| ACP and allocator comparisons          | ACP 2.1.1 worker decision and 4.1.1 controls before allocator 1.2.1/2.1.x                                                                  | Allocator comparisons hold worker budget, build, runtime, and workload constant.                                                          |
| Cross-cutting closeout                 | Policy 5.3.x, observability 7.1.x, headless 3.2.x, ACP 4.1.x, and allocator 3.1.x                                                          | Each RFC needs its own completion evidence; a result in one does not imply another is complete.                                           |

No RFC status or acceptance is inferred from this roadmap. Proposed RFCs and
their source roadmaps remain proposals until their referenced implementation
tasks and acceptance evidence are completed.
