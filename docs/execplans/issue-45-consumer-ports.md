# Issue #45: first tool consumer ports

Status: Initial consumer ports implemented. Hosted review is in progress.
Provider projection and runner construction follow in separate changes.

The compile-fail example on `ToolExecutor` checks that a registry rejects raw
JSON where admission evidence is required. The existing examples on
`PreparedToolCall` check construction and mutation from outside the crate.

## Purpose

Move a small, real application and ACP tool slice away from direct registry
execution calls. A fake catalogue and executor should support the same consumer
seams without constructing a registry, MCP client, PTY manager, scheduler, or
subagent controller. The registry still owns admission and execution behind the
ports.

## Conformance basis and boundary

Issue #45 (HX-08, Wave 2 of #39) uses the application boundary from #42,
canonical requests from #43 and opaque admission from #44. An associated type
lets ACP fakes provide an admitted value without constructing the registry's
private `PreparedToolCall`. RFC 0001 and RFC 0004 constrain future policy and
metadata changes. Provider retries belong to #46.

## Progress

- [x] Review the registry,
  AgentRunner, ACP, application crate, and boundary guidance.
- [x] Add small catalogue, admission, and admitted-execution ports with a
  registry adapter. Keep descriptor fields independent of provider wire types.
- [x] Route AgentRunner public-name resolution and admitted execution, and ACP
  local admission/execution, through those ports.
- [x] Add fake-backed consumer tests for public-name availability, rejection
  before execution, invocation identity, and process exit payload.
- [x] Exercise missing and stalled registry MCP refresh against a healthy
  public descriptor snapshot. Keep the existing MCP startup path unchanged.
- [x] Mark the legacy catalogue trait's migrated name resolver deprecated.
- [x] Run focused nextest, lint, and the dependency-boundary check after
  restacking.

## Discoveries and decisions

The #43 parent supplies `BuiltinInvocation` and `ToolExecutionOutcome`, while
its registry adapter still returns `PreparedToolCall`. The port's associated
admitted type accommodates #44 without inventing a second gateway. ACP now
executes its admitted prepared value, retaining its canonical built-in
operation. AgentRunner keeps ownership of turn state, cancellation, shell
policy, time budget, and result rendering. Existing registry public-name
resolution and schema snapshot code still determine visibility, permissions,
and dynamic tools.

The older `ToolRegistryApi`, `McpBridge`, and `PtySessionControl` remain
outside this slice. Provider schema projection and broader registry
decomposition are not claimed by this change.

## Risks and verification plan

Fake-backed tests exercise both consumers. A registry test simulates missing
and stalled MCP refresh while checking that healthy descriptors remain visible.
Retain the existing #11 server startup coverage. Run the focused checks below
to reproduce the consumer cases.

```bash
cargo nextest run --locked -p diapason-core \
  -E 'test(runner_name_resolution_accepts_partial_catalogue_without_registry)'
cargo nextest run --locked -p diapason-core \
  -E 'test(runner_execution_budget_seam_accepts_fake_without_registry)'
cargo nextest run --locked -p diapason-core \
  -E 'test(missing_or_stalled_mcp_refresh_keeps_healthy_public_descriptors)'
cargo nextest run --locked -p diapason-acp -E 'test(acp_admits_before_execution_and_preserves_process_outcome)'
python3 scripts/check_dependency_boundary.py
```

Keep `ThreadEvent` as the turn event contract. A timeout or transport failure
must never become an application-level completion signal.

## Outcome

All 233 selected tests passed, including fake-backed AgentRunner and ACP
consumers, partial MCP discovery, and the canonical command assertion from
issue #43. Focused Clippy and the dependency boundary check passed. Hosted
checks and review remain open.

## Review follow-up

The runner uses catalogue and executor ports for name lookup, public
preparation and execution. ACP supplies a session executor to its local tool
path. Registry construction, session management and existing policy checks
remain with the host. The fake adapters exercise the extracted paths.

The neutral catalogue retains registration identity, namespace, source, tool
kind and deferral eligibility. Discovery can include entries outside the
default profile. A stalled refresh stays pending during the snapshot read
alongside a healthy dynamic descriptor. Discovery grants no permission.

### Consumer review follow-up

- Added a pending-executor clock test for the runner's wall-clock deadline and
  checked that timeout retains uncertain dispatch effects without replay.
- Added module docs and extracted the runner's narrow catalogue/admission/
  execution seam. The live tool path uses it; a fake exercises that same seam.
- Extracted ACP local authorization and admitted execution into a port consumer
  callable without constructing `ZedAgent` or a registry. ACP workspace tool
  projection now reads neutral catalogue descriptors; a fake verifies the
  visible healthy tool and absence of a stalled tool in the ACP surface.

The runner host retains its registry for session policy, prompting and
snapshots. The tool consumer uses the injected ports. ACP constructs the
executor and approval adapters from the same controller-scoped registry. Its
execution context exposes those interfaces without a concrete registry.

The runner's constructor and snapshot paths now request neutral descriptors
through its catalogue port and use the shared model-definition projector. The
legacy catalogue accessor uses the same projector and retains its cached
schema-token estimate. Regression assertions compare descriptor projection
against the legacy path for client-local and hosted deferral. Moving that
projector into a provider crate requires separating its current
`SessionToolsConfig` policy input; this pass preserves the existing provider
request shape without adding a new cross-crate dependency.

## Review correction

The runner now snapshots the full profile for schema budgeting and filters
unavailable subagents after projection. Both sides of the 4,000-token threshold
are covered. The focused suite passed 119 tests. Moving provider-specific
construction and injecting the runner's remaining host services are separate
follow-ups for #45.

## Provider projection follow-up

The provider adapter now constructs native tool and hosted search definitions
from selected descriptors. Core retains profile visibility, token estimation
and deferred loading decisions. The deprecated Gemini declaration accessors
forward to the provider adapter. New consumers should request descriptors
through `ToolCatalogue`.

Run the `tool_format`, `gemini` and `session_tool_catalogue` tests to check
native and hosted shapes, schema preservation and deferred namespaces. Keep the
fake catalogue independent of Gemini and OpenAI wire types.

## Runner construction follow-up

Production builds the registry once and supplies shared planning and catalogue
state to the runner. Task execution uses narrow policy, session, verification
and observation operations. The registration accessor remains available to
embedders. The fake-backed task starts without constructing a registry and
exercises visibility, refusal, result delivery and harness verification.

Run the `core::agent::runner` tests alongside the provider projection suite.
Check that the fake receives only admitted calls and that verification stays on
its separate harness path.
