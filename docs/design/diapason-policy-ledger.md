# RFC 0001 task 1.2.1: route and authority ledger

This ledger records the current source routes requested by
[the shell-policy roadmap, task 1.2.1](../project/diapason-shell-policy-roadmap.md#L68).
It describes implementation evidence, not the proposed common policy boundary
in [RFC 0001](../rfcs/rfc-0001-diapason-shell-policy.md) or its technical
design. “Default” below means the source fallback when no explicit value is
present; registration-specific defaults still apply.

## Shared request ordering

The unified runloop route is `PreToolUse` hook and argument rewrite, schema
validation, safety gateway, then `ensure_tool_permission`. Permission handling
checks cached denial, registry tool policy, global and active-agent
permissions, full-auto membership, shell approval reasons and saved approvals,
then either allows, auto-reviews, blocks, or prompts. A `PermissionRequest`
rewrite is schema-validated and the safety gateway is rerun if its arguments
changed; the source does not rerun the earlier permission policy evaluation in
that branch. See
[execution_run.rs](../../src/agent/runloop/unified/tool_pipeline/execution_run.rs#L189)
and
[tool_routing/mod.rs](../../src/agent/runloop/unified/tool_routing/mod.rs#L1048).

The registry execution facade is a second shared guard: full-auto membership,
consume any registry preapproval, persisted tool policy, then policy
constraints and executor dispatch. Direct `AgentRunner` calls reach this facade
through `execute_prepared_public_tool_request`; its separate pre-dispatch gates
are recorded under native and shell routes below. See
[execution_facade.rs](../../crates/codegen/diapason-core/src/tools/registry/execution_facade.rs#L1196)
and
[tool_access.rs](../../crates/codegen/diapason-core/src/core/agent/runner/tool_access.rs#L196).

Policy-manager initialization errors are logged and replaced by a gateway with
no manager. In that state runloop policy evaluation falls back to the tool
registration default (or `Prompt` if absent), while the registry execution
guard's `should_execute_tool` fallback is `Allowed`. Invalid policy JSON is
backed up when possible and reset to defaults. These are distinct failure
paths, not a single fail-closed result. See
[policy.rs](../../crates/codegen/diapason-core/src/tools/registry/policy.rs#L142)
and
[tool_policy.rs](../../crates/codegen/diapason-core/src/tool_policy.rs#L500).

## Route ledger

### Shell text and argv

- **Owner and callsites:** The unified runloop owns request admission. Core
  `prepare_exec_run_request` parses the `command`/`cmd`/`raw_command` forms and
  argv, checks `Inventory::command_policy_allows`, resolves sandbox settings,
  then builds and applies the runtime sandbox. `CommandPolicyEvaluator` is the
  live inventory matcher. See
  [executors/mod.rs](../../crates/codegen/diapason-core/src/tools/registry/executors/mod.rs#L303)
  and
  [inventory.rs](../../crates/codegen/diapason-core/src/tools/registry/inventory.rs#L142).
- **Decision and order:** Tool permission policy and user/agent permission
  gates precede executor dispatch; command-policy rejection precedes sandbox
  planning. Permission defaults are registration/persisted-policy specific;
  absent persisted tool entries default to `Prompt`. See the
  [compatibility cases](#compatibility-cases) for matcher order and defaults.
- **Failure, persistence, cache:** Invalid command shapes and policy rejection
  return errors before dispatch. Sandbox planning/transform errors also return
  errors. Session approvals use `ToolPermissionCache` keys scoped by tool and,
  for shell, command and permission suffix. Persisted shell prefixes are saved
  in the tool-policy approval cache and workspace `commands.approval_prefixes`;
  matching is token- and permission-scope-aware. See
  [approval_cache.rs](../../src/agent/runloop/unified/tool_routing/approval_cache.rs#L70)
  and
  [approval_persistence.rs](../../src/agent/runloop/unified/tool_routing/approval_persistence.rs#L78).
- **Enforcement and oracle:** The execution plan uses configured sandbox policy;
  likely workspace writes can require approval and raise read-only to
  workspace-write. Escalated permissions, disabled sandboxing, or
  `DangerFullAccess` yield no internal sandbox policy. Source oracles include
  `shell_approval_prefix_rules_persist_to_workspace_config`,
  `shell_approval_prefix_matching_respects_token_boundaries`,
  `shell_approval_prefix_matching_respects_permission_scope`,
  `legacy_unscoped_shell_prefixes_do_not_match_escalated_runs`, and
  `parse_command_parts_accepts_cmd_alias` in the linked routing, persistence,
  and
  [sandbox runtime tests](../../crates/codegen/diapason-core/src/tools/registry/executors/sandbox_runtime_tests.rs#L359).

### PTY

- **Owner and callsites:** PTY is a backend of the same command preparation
  path. `ExecRunBackendKind::Pty` selects PTY shell resolution and dimensions;
  policy admission and sandbox planning are shared with pipe execution. Tool
  intent also classifies `run_pty_cmd`, `create_pty_session`, and PTY command
  actions. See
  [classify.rs](../../crates/codegen/diapason-core/src/tools/tool_intent/classify.rs#L149)
  and
  [executors/mod.rs](../../crates/codegen/diapason-core/src/tools/registry/executors/mod.rs#L317).
- **Decision and failure:** After command-policy check, the PTY-only deny
  prefix/standalone table rejects a match unless `confirm=true`; the default is
  `false`. A rejected command returns an error. Sandbox enforcement follows
  this check. See
  [exec_support.rs](../../crates/codegen/diapason-core/src/tools/registry/executors/exec_support.rs#L363).
- **Persistence/cache and oracle:** The common tool and shell approval stores
  apply; PTY denial itself is not a persisted approval. The inspected executor
  tests cover command parsing and sandbox planning, but no dedicated test for
  the PTY deny/`confirm` branch was located in that test module.

### Native tools

- **Owner and callsites:** Unified-runloop calls go through the shared ordering
  above. The reusable core `AgentRunner` is a second live orchestration path:
  tool advertisement filters by feature, active-agent permission, full-auto,
  and registry policy; execution then reaches the registry facade. See
  [tool_access.rs](../../crates/codegen/diapason-core/src/core/agent/runner/tool_access.rs#L108)
  and
  [tool_exec.rs](../../crates/codegen/diapason-core/src/core/agent/runner/tool_exec.rs#L464).
- **Default and failure:** Per-registration permission is used, with `Prompt`
  as the missing-registration/default-policy fallback. A manager-backed
  `Prompt` in the direct registry path denies if no permission handler exists;
  policy errors propagate. A no-manager registry execution guard allows, as
  noted above. Unified-runloop hook, safety, permission, and cancellation
  failures become failed/blocked/cancelled tool outcomes.
- **Persistence/cache and enforcement:** Tool policies and constraints are
  stored by `ToolPolicyManager`; session approvals/denials use the in-memory
  permission cache. Native handlers enforce their own argument and operation
  contracts after registry admission; there is no general shell sandbox for
  every native operation.
- **Oracle:** `tool_policy_deny_overrides_cached_session_approval`,
  `skip_confirmations_does_not_bypass_cached_tool_denial`,
  `public_alias_resolution_stays_consistent_across_execution_preflight_and_policy`,
  and `full_auto_allowlist_enforced` are current source tests.

### MCP tool calls

- **Owner and ordering:** Model-visible MCP tool calls resolve aliases to a
  canonical provider/tool key in `ToolRegistry` and use the shared runloop
  gates. Provider policy is evaluated after provider lookup; unknown provider
  defaults to `Prompt`, full-auto exclusion denies, and persisted provider/tool
  policy then yields Allow, Deny, or Prompt. MCP `Allow` is recorded as an
  in-memory one-shot registry preapproval. See
  [policy_facade.rs](../../crates/codegen/diapason-core/src/tools/registry/policy_facade.rs#L265).
- **Persistence/cache and failure:** Provider policies and MCP allowlist live
  in `tool-policy.json`; an absent provider/tool entry defaults to `Prompt`.
  The manager fallback behaviour in the shared section applies. Provider
  lookup, policy errors, and executor errors fail the call; no tool call is
  dispatched on the explicit Deny path.
- **Oracle:** `mcp_policy_paths_resolve_model_visible_aliases` in
  [registry/tests.rs](../../crates/codegen/diapason-core/src/tools/registry/tests.rs#L1605)
  and `mcp_connect_and_disconnect_are_not_auto_approved_by_risk` in
  [policy.rs](../../crates/codegen/diapason-core/src/tools/registry/policy.rs#L599).

### MCP server launch and model lifecycle control

- **Configured startup owner:** Binary session setup composes configured
  providers, active-agent servers, and discovered plugin providers, then creates
  `AsyncMcpManager`. When sandboxing is enabled and the configured policy is
  not `DangerFullAccess`, setup passes an MCP sandbox context. Sandbox
  construction failure returns no manager; async connection failure records
  `McpInitStatus::Error`, and tools attach only when status is Ready. This is
  startup/configuration, not the per-tool approval route. See
  [init.rs](../../src/agent/runloop/unified/session_setup/init.rs#L480) and
  [async_mcp_manager.rs](../../src/agent/runloop/unified/async_mcp_manager.rs#L123).
- **Model-initiated control:** The `mcp` connect/disconnect actions also pass
  through generic tool permission/policy gates, then require
  `mcp.lifecycle.allow_model_control`; its config default is `false`. Missing
  client, disabled lifecycle control, connection errors, and tool refresh
  errors return errors. See
  [search_introspection.rs](../../crates/codegen/diapason-core/src/tools/registry/executors/search_introspection.rs#L216)
  and
  [config mcp module](../../crates/codegen/diapason-config/src/mcp/mod.rs#L198).
- **Persistence/cache and oracle:** Provider configuration and lifecycle flag
  are configuration-layer state; tool permissions use the MCP policy store. A
  focused startup failure oracle was not located in the inspected manager
  callsites; lifecycle default is asserted in the config tests.

### Delegated-agent requests

- **Owner and ordering:** `spawn_agent` is a normal tool request through shared
  runloop/registry permission gates, then `SubagentController::spawn` resolves
  delegation context/spec and prepares a child. Controller checks subagents
  enabled, shutdown state, maximum depth, and nested worktree restrictions
  before spawn. See
  [subagents.rs](../../crates/codegen/diapason-core/src/tools/registry/executors/subagents.rs#L41)
  and
  [controller_spawn_run.rs](../../crates/codegen/diapason-core/src/subagents/controller_spawn_run.rs#L77).
- **Child authority:** `build_child_config` clones parent configuration,
  installs child runtime permissions, resolves child allow/deny lists, and
  selects MCP providers from the child spec. Nested delegation controls which
  lifecycle tools remain allowed. Child tool exposure additionally requires an
  attached child controller. The spawn controller itself has no separate
  session approval cache; child requests use their own runtime/tool routing. See
  [config.rs](../../crates/codegen/diapason-core/src/subagents/config.rs#L76)
  and
  [controller_child_loop/runner.rs](../../crates/codegen/diapason-core/src/subagents/controller_child_loop/runner.rs#L347).
- **Failure, persistence, oracle:** Disabled/depth/shutdown/isolation and child
  preparation failures return errors. Child permission decisions derive from
  config/spec; there is no separate delegated-grant persistence identified.
  Current oracles include
  `build_child_config_intersects_allowed_tools_and_preserves_global_denies`,
  `build_child_config_default_denies_all_subagent_tools`, and
  `spawn_defaults_to_write_capable_run_subagent_selection`.

### Safe-mode prompts

- **Owner and ordering:** Session setup derives the safe-mode prompt flag from
  workspace trust and auto-review state. For a registered tool whose behaviour
  metadata sets `safe_mode_prompt`, `ToolPolicyGateway::evaluate_tool_policy`
  returns Prompt before full-auto allowlist evaluation. The flag is disabled
  for full-auto or active auto-permission review. See
  [state.rs](../../src/agent/runloop/unified/state.rs#L736), [init.rs](../../src/agent/runloop/unified/session_setup/init.rs#L701),
  and
  [policy.rs](../../crates/codegen/diapason-core/src/tools/registry/policy.rs#L419).
- **Default and failure:** The flag starts false. If the policy manager is
  absent, the facade returns registration default before consulting the
  gateway, so the safe-mode metadata overlay is not applied on that fallback
  path. Prompt handling follows the ordinary permission route.
- **Persistence/cache and oracle:** Trust level and flag are runtime/session
  state; no separate safe-mode approval store was found. Oracles are
  `safe_mode_prompt_uses_behaviour_metadata`,
  `safe_mode_prompts_are_disabled_for_auto_permission`, and
  `safe_mode_prompts_follow_workspace_trust_for_edit_mode`.

### Full-auto requests

- **Owner and ordering:** `ToolPolicyGateway` keeps a canonicalized allowlist in
  memory for the session; wildcard initialization snapshots available tools and
  refreshes the catalogue. The unified route denies explicit permission rules
  and tools outside the list before auto-review; Ask may become Auto for an
  allowlisted tool, but safety-required approval and explicit tool-policy Deny
  remain gates. Registry execution repeats its full-auto exclusion check. See
  [policy.rs](../../crates/codegen/diapason-core/src/tools/registry/policy.rs#L325)
  and
  [tool_routing/mod.rs](../../src/agent/runloop/unified/tool_routing/mod.rs#L1131).
- **Default and failure:** No active allowlist means this gate does not restrict
  tools. Active-list exclusion returns Deny. Auto-review errors block without
  prompt fallback; headless prompt paths return Blocked or Denied according to
  the configured approval policy.
- **Persistence/cache and oracle:** The allowlist is session state, not durable
  policy. Persisted tool policies still apply; approval cache reuse remains
  command/scope-specific. Oracles include
  `full_auto_allowlist_does_not_bypass_explicit_deny_rule`,
  `full_auto_allowlist_does_not_bypass_tool_policy_deny`,
  `full_auto_allowlist_denies_outside_tools_before_auto_review`, and
  `full_auto_reviewer_error_blocks_without_prompt_fallback`.

## Persistence, caches, and dormant helpers

`ToolPolicyManager` stores global policy under the resolved user config
`tool-policy.json`, or workspace policy under `.diapason/tool-policy.json`;
missing tool and MCP entries default to Prompt. Shell prefix approvals are also
mirrored into workspace `commands.approval_prefixes`. `ToolPermissionCache` is
in-memory and keyed by tool identity (shell keys include command/scope); it can
retain session grants and denials. The separate `ApprovalRecorder` stores
approval-pattern history and supplies counts to risk context. Its
`should_auto_approve` method has no production caller in the inspected source
search, so it is not listed as an active grant authority.

The relevant sources are the [tool policy][policy-cache],
[permission cache][permission-cache], [approval history][approval-history] and
[tool routing][tool-routing].

[policy-cache]: ../../crates/codegen/diapason-core/src/tool_policy.rs#L447
[permission-cache]: ../../crates/codegen/diapason-core/src/acp/permission_cache.rs#L120
[approval-history]: ../../crates/codegen/diapason-core/src/tools/registry/approval_recorder.rs#L113
[tool-routing]: ../../src/agent/runloop/unified/tool_routing/mod.rs#L1193

`CommandTool::prepare_invocation` and its `UnifiedCommandEvaluator` are
compatibility/test helpers explicitly marked dead outside tests; the old
`CommandTool` trait implementations were removed. Its `CommandPolicyEvaluator`
is still live through `Inventory::command_policy_allows` in shell execution.
Keep these authorities distinct. See
[command.rs](../../crates/codegen/diapason-core/src/tools/command.rs#L64) and
[inventory.rs](../../crates/codegen/diapason-core/src/tools/registry/inventory.rs#L146).

## RFC 0002 telemetry ownership

RFC 0002's design assigns lifecycle semantics to `ThreadEvent`, safe
observation types/projection/export lifecycle to `diapason-telemetry`, trusted
configuration to `diapason-config`, and the single `TelemetryRuntime` lifecycle
to the binary. The RFC 2 design labels this ownership target Proposed; the
roadmap's task 1.2.1 requires additive projection records and keeps
`ThreadEvent` authoritative. See
[observability design §2](diapason-observability-design.md#L47), [§3](diapason-observability-design.md#L97),
and
[observability roadmap task 1.2.1](../project/diapason-observability-roadmap.md#L61).

Current source includes the independent projection schema and bounded
`EventQueue`. The projection maps permission event kinds but deliberately omits
tool names, decisions, args, results, and source thread/session IDs. Queue
contention, encoding failure, or exhaustion drops the newest record and
increments a local counter. Permission `ThreadEvent`s are emitted around
runloop user prompts and policy-denial enable prompts; cached/automatic
decisions do not pass those emission sites. See
[projection.rs](../../crates/common/diapason-exec-events/src/projection.rs#L1)
and
[diapason-telemetry/lib.rs](../../crates/common/diapason-telemetry/src/lib.rs#L41).

The binary builds a task-local telemetry scope for one-shot commands. The
[core recorder](../../crates/codegen/diapason-core/src/core/agent/events/mod.rs)
observes before fan-out. The
[Codex execution route](../../src/cli/exec/run.rs) also has a direct canonical
sink and observes at its own emission site. The
[runtime](../../crates/common/diapason-telemetry/src/runtime.rs) does not
decide authorization. Propagation into spawned tasks and cross-process identity
correlation remain unverified.

## Compatibility cases

The
[shared cases](../../crates/codegen/diapason-policy/tests/fixtures/migration.jsonl)
compare inventory denial precedence against the first matching token rule. The
[core replay](../../crates/codegen/diapason-core/tests/legacy_policy_compatibility.rs)
also covers all six environment variables, original configuration entries,
comma splitting, empty patterns, invalid regexes and unrecognized policy files.
The
[comparison probe](../../crates/codegen/diapason-policy/README.md#compare-legacy-rules-offline)
reports only source identities and fixed outcomes.

The inventory matcher joins argv with spaces. The separate
[agent checker](../../crates/codegen/diapason-core/src/tools/registry/shell_policy.rs)
splits on double ampersand, double pipe and semicolon even inside quotes. It
checks regexes before globs on each segment. Its no-match result only means
this checker did not object. The tests also change patterns on a single checker
to exercise cache invalidation. The structured parser retains quoted argument
boundaries.

The approval persistence tests check token and permission boundaries, legacy
unscoped entries and workspace persistence in temporary configuration.

```sh
cargo nextest run --locked -p diapason --bin diapason \
    -E 'test(shell_approval_prefix) | test(legacy_unscoped_shell_prefixes)'
```

## Evidence limits and remaining unknowns

- The route inventory records source callsites. The compatibility replay
  checks selected matchers independently of dispatch and sandbox enforcement.
- The direct `AgentRunner` path is separately live in core source and shares
  registry execution, but complete dynamic reachability across embedders was
  not established. Delegated-child sandbox and event-context inheritance were
  not exhaustively traced beyond child config and dispatch setup.
- MCP configured startup and model-initiated lifecycle control are distinct;
  a dedicated startup-failure test oracle was not located in the inspected
  manager paths.
