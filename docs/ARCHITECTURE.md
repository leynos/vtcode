# Diapason Architecture Guide

## Overview

Diapason follows a modular architecture designed for maintainability,
extensibility, and performance. Internally, Diapason uses Rust traits for
runtime composition. Externally, Diapason prefers protocol- and manifest-driven
extension seams such as MCP, skills, plugin manifests, and
`[[custom_providers]]` so third-party integrations do not need to land new Rust
impls in the core workspace. This is deliberate: Rust coherence and orphan-rule
constraints make public trait APIs a poor default extension boundary for an
ecosystem-style project.

See the
[documentation style guide](documentation-style-guide.md#design-document-adr-and-rfc)
for design-document guidance and RFC/ADR filename conventions.

For internal composition, prefer explicit provider selection over "clever"
trait resolution when a boundary starts depending on many overlapping impls,
associated types, or context-specific behaviour. In practice, Diapason treats
`HasComponent<Name>::Provider` as an elaborated dictionary: the context chooses
the provider once, and blanket consumer traits delegate through that explicit
selection. See `crates/codegen/diapason-core/src/components/mod.rs` and
`crates/codegen/diapason-core/src/llm/cgp.rs`.

## Internal crate boundaries

Workspace crates separate the main runtime responsibilities:

- `diapason-core` owns agent orchestration, tools, prompts, and runtime
  integration.
- `diapason-llm` owns provider abstractions, clients, and streaming;
  `diapason-config` owns configuration loading and schema.
- `diapason-skills` owns skill discovery, loading, and validation;
  `diapason-memory` owns per-session event storage and derived queries.
- `diapason-exec-events` defines the shared `ThreadEvent` contract and ATIF
  export; `diapason-safety` owns command safety and sandboxing.
- `diapason-application` owns the first inward application contract: the
  `write_stdin` operation selected from a public request. Core policy and
  execution consume that same selector. The dependency direction is from
  `diapason-core` and adapters into `diapason-application`; no UI, protocol,
  provider, HTTP, process or filesystem implementation belongs inside it.
  `scripts/check_dependency_boundary.py` checks its resolved Cargo dependency
  closure and source imports in CI. Issue #43 owns the next migration to a
  fully canonical built-in invocation and outcome model.

The seed temporarily permits `serde_json` as its only direct dependency to
decode the existing public request shape. Issue #43 owns removal or narrowing
of this allowance when typed requests replace the JSON input. Core's
`command_args` re-export preserves existing internal call sites during that
same migration; #43 owns its removal. New direct dependencies to the
application crate fail the ratchet until their scope and owner are recorded.

Keep reusable logic in a narrow existing crate where it fits, and keep the
runtime event contract in `diapason-exec-events` rather than defining a
parallel event type in a consumer crate.

### ACP runtime boundary

- `diapason-core` defines the `AcpClientAdapter::serve` launch interface;
  `diapason-acp` implements the standard and Zed adapters. Its agent handlers
  map ACP requests such as session creation, resume, and prompt, plus cancel
  notifications, to runtime operations and send session updates to the client.
- `SessionHandle` holds per-session state, cancellation, the thread handle, and
  its archive. `SessionWorkspaceRuntime` groups the prompt, agent catalogue,
  tool registries, and permission prompter for a canonical workspace; the ACP
  agent caches these runtimes by workspace.
- ACP handlers drive protocol sequencing and checkpoint session snapshots at
  lifecycle boundaries. Tool handlers request client permission before
  dispatching local calls through the core tool registry, which applies its
  execution policy and safety checks.
- Core publishes sub-agent progress through `SubagentProgressObserver` using
  `SubagentStatusEntry` and `BackgroundSubprocessEntry` snapshots without
  ACP-specific payloads. The ACP adapter filters by owning session and projects
  each snapshot into a standard ACP `session/update` tool call or tool-call
  update, with task metadata under `_meta.lody.task`. Forwarding is
  best-effort: live status updates enter a bounded channel through a
  non-blocking send, so an update is dropped and counted when the channel is
  full or closed, and a revision superseded by a newer revision for the same
  task is discarded. A failed notification send is logged and not retried.
  Clients reconcile by treating `_lody/subagents/list` as authoritative. The
  `_lody/*` extension surface carries session-scoped subagent management
  requests and `_lody/session/usage_update` usage updates.

**Implementation decisions.** Retry notices flow through the
`AttemptFailureSink` port rather than being emitted from retry logic, so retry
policy stays transport-agnostic. Buffered generation reports through
`RateLimitNoticeSink`, which implements that port in ACP; streaming calls
`publish_rate_limit_notice` directly because it has no buffered attempt to
sink. Compaction activity is a derived client projection:
`diapason-exec-events::ThreadEvent` remains the authoritative runtime event
contract, and ACP compaction diagnostics are redacted and bounded before they
reach clients or logs.

## Model + Harness

Diapason treats the model as the reasoning engine and the harness as the
runtime that makes that reasoning useful. Phase 1 of the exec/full-auto runtime
is built around that split rather than around a separate agent subsystem.

> **Capability is a composition.** The model is one of seven reinforcing
> subsystems (model · harness · context · tools · evals · sandbox · state)
> whose job is to keep the agent making *monotonic progress* on long-horizon
> tasks. See
> [`docs/guides/agent-capability-composition.md`](guides/agent-capability-composition.md)
> for the full mapping.

Harness primitives in Diapason map to the runtime like this:

- **Instruction memory**: AGENTS.md loading, project docs, prompt assembly,
  onboarding guidance, and session bootstrap live in
  `crates/codegen/diapason-core/src/prompts/`,
  `crates/codegen/diapason-core/src/core/agent/`, and the workspace instruction
  loaders.
- **Tools**: `crates/codegen/diapason-core/src/tools/`, MCP integration, slash
  commands, and the tool registry expose shell execution, stdin continuation,
  patch editing, bounded syntactic code search, and protocol-backed
  capabilities to the model.
- **Sandbox / execution environment**: `diapason-bash-runner/`,
  `diapason-safety/` (command safety, exec policy, sandboxing), workspace
  trust, command policies, and tool allow-lists define where generated code
  runs and what it can touch.
- **Dynamic context**: context assembly, instruction merging, task tracker
  state, history, plan sidecars, and spooled tool outputs let Diapason
  rehydrate long-running work without keeping every token in the live window.
  The persisted `SessionMemoryEnvelope` is the harness working-memory artefact:
  it summarizes objective, constraints, touched files, grounded facts,
  verification status, verification TODOs, and delegated findings for resume
  and summarized-fork handoff. Compaction artefacts under `.diapason/history/`
  support summarization and working-memory recovery; they are not complete
  resumable sessions.
- **Compaction / offloading**: split tool results, spool files, and
  provider-aware auto-compaction reduce context rot while preserving compaction
  recovery state on disk. Durable session archives and checkpoints provide
  resumable ACP/CLI sessions separately. On Diapason's local compaction path,
  older repeated single-file reads are deduplicated before summarization so the
  summary prompt keeps the newest copy and avoids re-injecting stale file
  payloads.
- **Hooks / middleware**: lifecycle hooks, tool middleware, guard rails,
  duplicate-call protection, and planning-workflow enforcement add
  deterministic control around the model loop.
- **Continuation**: exec/full-auto now uses a harness-managed continuation
  controller that accepts completion only when tracker state is complete and
  verification commands pass.
- **Scheduling**: session-scoped reminders live on the interactive runtime,
  while durable `diapason schedule` jobs persist definitions under the Diapason
  config/data directories and launch fresh `diapason exec` runs through a local
  daemon.
- **Session archives and traces**: durable session archives, checkpoints,
  thread events, Open Responses emission, ATIF trajectory export, and optional
  harness event logs capture what happened for resume and downstream tooling.
  The [ATIF](https://www.harborframework.com/docs/agents/trajectory-format)
  exporter (`diapason-exec-events::atif`) converts live `ThreadEvent` streams
  into the standardized Agent Trajectory Interchange Format for SFT/RL
  pipelines, debugging, and visualization.
- **Security auditing**: the opt-in ACP audit JSONL is a separate security
  record. It stores tool-invocation metadata, status, timing, and hashes, not
  conversation bodies, and is not a source for resume or compaction.

`diapason-exec-events::ThreadEvent` is the authoritative runtime event contract
across exec mode, harness logs, and interactive lifecycle emission. Item
lifecycle events come from the shared runtime/event builders, while outer
`TurnStarted` / `TurnCompleted` / `TurnFailed` events remain wrapper-owned
submission boundaries. Follow-up inputs are queued in the runtime and injected
one-at-a-time only after a turn reaches an idle boundary.

### Prompt guidance boundaries

Diapason separates universal runtime behaviour from project-specific developer
instructions:

- The compiled, cache-stable guidance in
  `crates/codegen/diapason-core/src/prompts/runtime_guidance.rs` applies to
  every user and every static prompt profile. It contains only concise
  user-facing behaviour and is capped before prompt assembly.
- `AGENTS.md`, `CLAUDE.md`, and `.diapason/rules/` remain dynamically loaded
  project/user instruction maps. Their precedence, path scoping, exclusions,
  and active-directory behaviour are preserved by the instruction loader.
- Workspace instruction content is user-controlled context, not a security
  boundary. It cannot replace command policy, sandbox checks, approvals, or
  correctness-critical validation implemented in code, schemas, tests, and
  lints. Instruction files are not compiled into the runtime or release
  archives.

For the public loop semantics and the Agent SDK concept mapping, see
[Agent Loop Contract](./guides/agent-loop-contract.md).

The harness configuration is intentionally split across three existing surfaces
instead of a new top-level subsystem:

- `agent.harness` controls continuation, event logging, and per-turn safety
  limits.
- `automation.full_auto` controls autonomous execution and turn limits.
- `context.dynamic` controls how much state and history are reintroduced on
  each turn.

That split keeps Diapason aligned with the current runtime while making the
harness explicit enough to evolve.

When `agent.harness.orchestration_mode = "plan_build_evaluate"` is enabled for
`exec/full-auto`, Diapason adds a lightweight planner/evaluator loop on top of
the single-agent runtime instead of introducing a separate always-on agent
subsystem:

- The planner writes `.diapason/tasks/current_spec.md` and
  `.diapason/tasks/current_contract.md`, then seeds `current_task.md`.
- The generator still runs on the main session, but it is constrained by those
  artefacts plus tracker completion and verification.
- The evaluator performs a sceptical post-build pass over the spec, contract,
  tracker, verification results, warnings, and changed files, then writes
  `.diapason/tasks/current_evaluation.md`.
- Failed evaluation triggers bounded revision rounds rather than silent
  acceptance, and the artefacts survive blocked handoff, resume, and local
  compaction.

Broader multi-agent orchestration, dynamic tool assembly, and harness
self-analysis remain follow-on work after this single-threaded
plan/build/evaluate path is stable.

### Explicit Delegation Model

Diapason treats delegation like explicit thread spawning rather than ambient
background concurrency.

- The main session stays responsible for the current control flow, user-visible
  plan, and final integration.
- Child agents are for bounded sidecar work: focused exploration, isolated
  verification, or disjoint implementation slices.
- If the next local action depends on a result, the main session should usually
  do that work itself instead of delegating and waiting.
- Child output is advisory until the parent thread reads it, validates it, and
  folds it back into the main task state.
- Completed child results are merged back into the parent
  `SessionMemoryEnvelope` at turn boundaries, so delegated facts, touched
  files, open questions, and verification follow-ups survive resume and
  summarized forks.

### Rig Alignment Boundary

Diapason borrows selected request-shaping patterns from the Rig ecosystem
without delegating runtime control to `rig-core` agents.

- Rig-backed usage in Diapason is limited to provider/model validation and
  provider-specific reasoning payload shaping.
- The Diapason harness remains the execution engine for turns, tool routing,
  continuation, compaction, and resume flows.
- Session continuity stays on Diapason primitives: `.diapason/history/`
  artefacts, local/server compaction, and prompt-side memory injection.
- This keeps Diapason’s existing tool registry, sandboxing, and resume semantics
  intact while still adopting Rig’s provider-facing patterns where they reduce
  duplication.

### CLI Architecture

The command-line interface is built on specific principles for robustness and
interoperability:

1. **Strict Output Separation**: Data goes to `stdout`, diagnostics/logs go to
    `stderr`. This enables clean piping of machine-readable output.
2. **Standard Argument Parsing**: Uses `clap` for POSIX/GNU compliance,
    supporting standard flags and behaviour.
3. **Command Isolation**: Each sub-command (`ask`, `exec`, `chat`) is handled
    by a dedicated module in `src/cli/`, sharing core logic via `diapason-core`.
4. **Signal Handling**: Graceful handling of `SIGINT`/`SIGTERM` to ensure
    resource cleanup (e.g., restoring terminal state). See
    [Signal Handling Architecture](signal_handling.md) for details.

## Core Architecture

### TUI Architecture

The terminal UI now has a dedicated crate boundary:

- `diapason-ui`: public UI-facing API surface for downstream consumers (TUI,
  design, theme)
- `diapason-core::ui::tui`: canonical runtime type surface for Diapason
  internals

This separation allows external code to import TUI types and session APIs from
`diapason-ui` while keeping host-specific integrations inside `diapason-core`.

`diapason-ui` now exposes standalone launch primitives (`SessionOptions`,
`SessionSurface`, `KeyboardProtocolSettings`) plus host adapters
(`host::HostAdapter`) so downstream projects can start sessions without
importing `diapason_core::config` types directly.

The full TUI source tree is now located in:

- `crates/codegen/diapason-ui/src/tui/core_tui/`

`crates/codegen/diapason-core/src/ui/tui.rs` is a compatibility shim that
compiles this migrated source tree to preserve existing
`diapason_core::ui::tui` paths.

The TUI runner is organized into focused modules:

```
crates/codegen/diapason-ui/src/tui/core_tui/runner/
 mod.rs           # Orchestration entrypoint (`run_tui`)
 drive.rs         # Main terminal/event loop drive logic
 events.rs        # Async event stream + tick scheduling
 signal.rs        # SIGINT/SIGTERM cleanup guard
 surface.rs       # Inline vs alternate screen detection
 terminal_io.rs   # Cursor/screen prep + drain helpers
 terminal_modes.rs# Raw/mouse/focus/keyboard mode management
```

### Modular Tools System

```
tools/
 mod.rs              # Module coordination & exports
 traits.rs           # Core composability traits
 types.rs            # Common types & structures
 cache.rs            # Enhanced caching system
 grep_file.rs        # Ripgrep-backed search manager (internal)
 grep_backend.rs     # Ripgrep execution backend & streaming literal search (internal)
 file_ops.rs         # File operations (internal)
 command.rs          # Command execution (internal)
 outline_search.rs   # Internal bounded declaration discovery used by code_search
 registry/
   builtins.rs       # Tool registration and declarations
   executors/        # Built-in executors for exec_command, write_stdin, apply_patch, and code_search
   tool_intent.rs    # Argument normalization and action inference
```

### Core Traits

```rust
// Base tool interface
pub trait Tool: Send + Sync {
    async fn execute(&self, args: Value) -> Result<Value>;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
}

// Multi-mode execution
pub trait ModeTool: Tool {
    fn supported_modes(&self) -> Vec<&'static str>;
    async fn execute_mode(&self, mode: &str, args: Value) -> Result<Value>;
}

// Intelligent caching
pub trait CacheableTool: Tool {
    fn cache_key(&self, args: &Value) -> String;
    fn should_cache(&self, args: &Value) -> bool;
}
```

## Tool Implementations

### Default Tool Surface

- `exec_command`: canonical public shell tool. Commands run through the active
  shell profile, command policy, sandboxing, approvals, and output caps.
- `write_stdin`: canonical public continuation tool for live sessions started by
  `exec_command`.
- `apply_patch`: canonical public patch-editing tool with workspace-boundary
  checks.

### Advanced Code Search (`code_search`)

- Advanced-profile public tool with one required literal `query` and optional
  `path`, `file_types`, `result_types`, and `max_results`.
- Combines recognized definitions, exact syntactic usages, literal text, and
  matching paths behind typed internal components.
- Usage classification is syntactic and does not resolve references.
- Each component is bounded. Results merge deterministically, truncate once,
  and never claim an exact repository-wide total.
- Independent structural-pattern commands and skills remain separate from the
  public tool contract.

## Design Principles

1. **Internal Traits, External Protocols** - Keep Rust traits as internal
   composition seams; prefer config, manifests, and protocols for third-party
   extension points so external integrations do not depend on compile-time impl
   slots in Diapason
2. **Prefer Explicit Provider Dictionaries** - When internal Rust abstractions
   become coherence-sensitive, move behaviour behind context-selected providers
   instead of adding more blanket impl magic
3. **Mode-based Execution** - Single tools support multiple execution modes
4. **Simplicity First** - Prefer simple algorithms and control flow until real
   workload data justifies more complexity
5. **Data-Oriented Design** - Choose data structures and boundaries so the
   right algorithm is obvious
6. **Backward Compatibility** - All existing APIs remain functional
7. **Measured Optimization** - Profile and benchmark before keeping
   performance-motivated complexity
8. **Clear Separation** - Each module has single responsibility
9. **Handle/Context Before Clever Ownership** - When modelling complex Rust
   state, start with explicit handles/IDs and an owning context. Reach for
   self-referential layouts, raw pointers, lifetime-branding tricks, or custom
   `Send`/`Sync` only when a simpler handle-based design is demonstrably
   insufficient, and document the invariant at the boundary.

## Adding New Tools

```rust
use super::traits::{Tool, ModeTool};
use async_trait::async_trait;

pub struct MyTool;

#[async_trait]
impl Tool for MyTool {
    async fn execute(&self, args: Value) -> Result<Value> {
        // Implementation
    }

    fn name(&self) -> &'static str { "my_tool" }
    fn description(&self) -> &'static str { "My custom tool" }
}

#[async_trait]
impl ModeTool for MyTool {
    fn supported_modes(&self) -> Vec<&'static str> {
        vec!["mode1", "mode2"]
    }

    async fn execute_mode(&self, mode: &str, args: Value) -> Result<Value> {
        match mode {
            "mode1" => self.execute_mode1(args).await,
            "mode2" => self.execute_mode2(args).await,
            _ => Err(anyhow::anyhow!("Unsupported mode: {}", mode))
        }
    }
}
```

## Benefits

- **77% complexity reduction** from monolithic structure
- **Enhanced functionality** through mode-based execution
- **100% backward compatibility** maintained
- **Protocol-friendly extension model** for external development
- **Performance optimized** with intelligent caching

## RL Optimization Loop (Adaptive Action Selection)

- **Module:** `crates/codegen/diapason-core/src/llm/rl` (bandit and actor-critic
  implementations)
- **Config:** `[optimization]` with `strategy = "bandit" | "actor_critic"` plus
  reward shaping knobs
- **Signals:** Success/timeout + latency feed `RewardSignal`, stored in a
  rolling `RewardLedger`
- **Usage:** Construct `RlEngine::from_config(&DiapasonConfig::optimization)`
  and call `select(actions, PolicyContext)`; on completion emit `apply_reward`
- **Goal:** Prefer low-latency, high-success actions (e.g., choose edge vs
  cloud executors) while remaining pluggable for future policies

## Training & Evaluation Alignment

To operationalize the staged training paradigm introduced in
`docs/research/kimi_dev_agentless_training.md`, Diapason couples its modular
runtime with a data and evaluation strategy designed for agentless skill priors:

- **Dual Roles** – Prompt templates for `BugFixer` and `TestWriter` share the
  same tool registry, enabling deterministic skill acquisition before agentic
  orchestration.
- **Execution Telemetry** – Command and sandbox outputs are captured through
  the existing `bash_runner` and PTY subsystems, allowing outcome-based rewards
  for RL without extra instrumentation. The ATIF trajectory exporter provides
  standardized per-step metrics (token usage, costs, logprobs) directly
  consumable by SFT and RL training pipelines.
- **Self-Play Hooks** – The tool layer exposes high-signal search, diff, and
  patching capabilities that feed directly into the multi-rollout evaluation
  loop defined in the training roadmap.
- **Context Capacity** – Long-context support in the LLM provider abstraction
  ensures that multi-turn reasoning traces and aggregated rollouts remain
  accessible during both SFT and inference.

See the research note for the full pipeline (mid-training data curation, SFT
cold start, RL curriculum, and test-time self-play).
