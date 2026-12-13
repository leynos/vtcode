# Canonical built-in invocations and exclusive outcomes for #43

## Purpose / big picture

Make the first three public built-ins decode into application-owned operations,
and make a registry outcome contain exactly one transport result. This is the
contract layer above the #42 seed and below #44 admission.

## Conformance basis

Issue #43 (HX-04), P2 of the #39 programme plan, proposed RFCs 0001 and 0002,
and the #42 application seed define this slice. The source baseline is the seed
for #42 at `bf43c9dcc54320518cdf0bb0f576858db861cae6`.

## Constraints

Preserve public tool aliases and schemas, the `ThreadEvent` contract, and
MCP/plugin payload extensibility. Read-only classification has no allow
authority. Preserve the existing policy and admission checks.

## Tolerances

Keep the registry admission changes in #44. Policy replacement belongs to the
separate RFC 0001 implementation.

## Progress

- [x] (2026-12-12) Confirm clean #43 branch above #42 and read parent plan and
  relevant crate guidance.
- [x] Add typed command source, write operation and patch payload decoding in
  `diapason-application`; project them onto current executor arguments.
- [x] Make the registry outcome exclusive and migrate runner, ACP and CLI
  consumers.
- [x] Mark post-dispatch mutating failures as effect-uncertain and prevent
  automatic replay in the registry retry loop.
- [x] Add decoder and outcome regressions and update command security guide.
- [x] (2026-12-12) Retain typed built-in operations in prepared calls and
  registry requests. Dispatch selects built-in operations from those values;
  add a prepared heredoc execution regression.
- [x] Validate discovered MCP input schemas at the client boundary before
  `tools/call`; test supported/unsupported dialects, extension payloads and
  Agent Plugins manifest/MCP schema versions.
- [x] (2026-12-12) Fix the application docs/unused-result diagnostics,
  test-module ordering, outcome test consumers and ACP future-size regression.
  The requested locked Clippy gate passed with `-D warnings`.
- [ ] Run focused Nextest and review the final diff.

## Surprises & discoveries

Preflight already projects `write_stdin` onto command-session arguments and
duplicates `chars` as `input`. The decoder retains this equal pair and rejects
a disagreement. The typed dispatch branch bypasses later alias normalization
and action selection. The direct MCP client path previously validated argument
size and paths, but did not check input against a discovered tool schema. The
all-targets Clippy pass exposed test consumers of the old optional outcome
fields. Boxing the registry public future and the prepared call's typed value
kept ACP futures and root turn-validation enums within the lint size limits.

## Decision log

Keep the external schema and compatibility aliases. The application decoder
owns the first typed interpretation of the three built-ins. Preserve arbitrary
MCP/plugin payloads on their existing schema-validated route. Treat mutating
post-dispatch failures as uncertain even when a category offers retry. Use the
prepared call's typed operation in the real runner's shell policy and registry
dispatch. MCP schema validation uses the current discovered schema; explicit
supported dialects are pinned and extension fields follow that schema's
`additionalProperties` rule.

## Risks

`ToolExecutionRequest` retains public compatibility `String` and `Value`
fields; its internal dispatch also carries a typed built-in operation. A
stronger opaque admission value belongs to #44. Some legacy adapters still
recover structured failures from JSON. The effect marker is internal and
deliberately does not extend the public error envelope.

## Verification plan

Run the dependency boundary check followed by locked Clippy and Nextest. Use
the application, core, ACP, Agent Plugins, MCP and binary packages.

```sh
python3 scripts/check_dependency_boundary.py
set -- -p diapason-application -p diapason-core -p diapason-acp \
    -p diapason-agent-plugins -p diapason-mcp -p diapason
cargo clippy --locked "$@" --all-targets -- -D warnings
cargo nextest run --locked "$@" -E '
    package(diapason-application) | test(prepared_) | test(transport_result)
    | test(write_stdin) | test(schema) | test(client_boundary)
    | test(versioned_) | test(built_in_preflight) | test(unsupported_)'
```

Check that aliases preserve arguments, conflicting inputs fail before dispatch
and a failed mutating call cannot trigger an automatic replay. Verify that the
runner and ACP use the same canonical payload for policy and execution.

## Outcomes and retrospective

Formatting, the dependency boundary and locked all-targets Clippy passed. The
focused run passed 150 tests after restoring the existing diagnostic for a
non-string session ID. An additional application regression checks that indexed
command words are contiguous and cannot be mixed with named sources. The four
application tests passed after that change.

The final combined run passed all 151 selected tests, including the new
argument regression and existing ACP and MCP boundary cases.

## Review follow-up

The canonical request now includes appended command arguments. Standard input
aliases must agree. Both ACP and the runloop preserve the prepared invocation
through dispatch. A typed failure retains its dispatch effect, and a process
exit status remains distinct from a transport failure.

The focused locked run passed all 634 selected cases after restoring the
existing diagnostic for a non-string public input field. Formatting, Clippy,
the dependency boundary and the unwrap check passed.

## Exact-head pre-merge follow-up

The #328 review identified a vacuous admitted-invocation mismatch test. The
test now allows fixture tools, checks the typed error and pre-dispatch effect,
proves the rejected write left its target untouched, and proves matching
arguments execute. Module headers now describe the request and runloop outcome
modules changed by this contract. These edits have format and diff checks only;
the combined Cargo gates remain with the integration owner.

The assessment's appended-argument case now also reaches the retry classifier
through the application decoder; invalid command aliases fail closed as
mutating. A registry regression checks that adding `sed -i` changes a read-only
source into a retry-unsafe invocation. Successful tool payloads may carry
string or structured diagnostics under `error`. Registry normalization
preserves both forms and checks the explicit failure flag before truncation.
Patch precondition failures set that flag at the producer.

The permission hook rechecks protected writes and shell approvals against the
replacement. A successful poll completes both invocation events while leaving
the process verdict pending. Use the operation to distinguish process results
from arbitrary payload fields on fresh and cached responses. The wider skill
and web adapter follow-up is tracked in #376.

The suggested MCP call-site test needs a provider test seam or local protocol
fixture because `McpClient` owns concrete `McpProvider` instances. A new seam
would change that client boundary, so the helper tests remain the current
evidence. A rate-limited mutating write now covers retry after a pre-dispatch
rejection; the existing timeout test covers unknown effects after dispatch.
Replacing `DISPATCH_RECEIPT` with explicit propagation would touch the registry
dispatch API and its wrappers across this branch; it is deferred pending a
targeted design rather than changing #44's admission surface here.

Preflight applies the same syntax rules to direct shell text and inline shell
operands. A quoted heredoc body stays literal while its command header and
preceding commands are checked. The PTY workload tests use temporary executable
fixtures for scripts with deliberate chaining, while separate admission
regressions verify that inline chaining is rejected.
