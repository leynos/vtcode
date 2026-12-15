# Zed Agent Client Protocol Integration

Diapason adopts
[ACP (Agent Client Protocol) by Zed](https://agentclientprotocol.com/).

It took the reference from the official Zed implementations
([`zed-industries/claude-code-acp`][zed-claude-code-acp],
[`cola-io/codex-acp`][cola-codex-acp]) and follows the
[Goose ACP client guidance](https://block.github.io/goose/docs/guides/acp-clients/).
Use the steps below to configure, launch, and validate the integration end to
end.

## Setup overview

1. Build Diapason (`target/debug` is fine for local development;
   `target/release` is recommended for regular editor workflows).
2. Enable the ACP bridge in `config.toml` or via environment overrides.
3. Wire either the Diapason binary or a small wrapper script into Zed's
   `settings.json` under `agent_servers`.
4. Start an external agent session in Zed and confirm ACP logs report healthy
   traffic.

## Prerequisites

- Rust toolchain pinned by `rust-toolchain.toml`.
- Diapason configuration with provider, model, and credentials.
- Zed `v0.201` or later with the Agent Client Protocol feature flag enabled.
- An ACP client that advertises the `fs.read_text_file` capability so Diapason
  can proxy `read_file` requests. If the handshake omits it, the bridge keeps
  the tool disabled and reports a reasoning notice.

## Build Diapason

```bash
cargo build --release
```

Record the resulting binary path (`target/release/diapason`) or add it to your
`PATH`.

For local repository development, this is also fine:

```bash
cargo build -p diapason
```

That produces `target/debug/diapason`, which is usually the simplest binary to
point Zed at while iterating on ACP fixes.

## Configure Diapason for ACP

Open your `config.toml` (project-local copy or the default in the repo root)
and enable the bridge:

```toml
[acp]
enabled = true

    [acp.audit]
    # Optional; disabled by default. Entries contain metadata and hashes only.
    enabled = false
    path = "~/.local/state/diapason/audit/acp-tools.jsonl"

    [acp.zed]
    enabled = true
    transport = "stdio"
    workspace_trust = "full_auto"
    allowed_workspace_roots = []

        [acp.zed.tools]
        read_file = true
        list_files = true
```

Environment overrides provide the same control surface:

| Variable                                    | Purpose                                                                            |
| ------------------------------------------- | ---------------------------------------------------------------------------------- |
| `DIAPASON_ACP_ENABLED`                      | Toggles the global ACP bridge.                                                     |
| `DIAPASON_ACP_ZED_ENABLED`                  | Enables the Zed transport.                                                         |
| `DIAPASON_ACP_ZED_TOOLS_READ_FILE_ENABLED`  | Switches the `read_file` tool forwarding on or off.                                |
| `DIAPASON_ACP_ZED_TOOLS_LIST_FILES_ENABLED` | Controls whether the `list_files` bridge is available.                             |
| `DIAPASON_ACP_ZED_WORKSPACE_TRUST`          | Forces the workspace trust mode (`full_auto` by default, `tools_policy` optional). |

When targeting models that cannot call tools (for example
`openai/gpt-oss-20b:free` on OpenRouter), disable the `read_file` bridge. VT
Code emits reasoning notices and structured logs when it detects models without
function calling and automatically downgrades to plain completions.

### Session working directories

The ACP client selects the workspace for each new session through the absolute
`cwd` in `session/new`. Diapason canonicalizes that directory before creating
the session and rejects missing, relative, or non-directory paths. The launch
workspace is allowed by default; add absolute paths to
`[acp.zed].allowed_workspace_roots` to allow other workspaces. Client paths
must be beneath an allowed root, and filesystem roots and the home directory
are rejected. The same policy applies when listing, loading or resuming
sessions, and a rejected path is denied before Diapason persists workspace
trust. Diapason does not silently fall back to the directory from which the ACP
server was launched.

The canonical session workspace scopes archive metadata, system instructions,
prompt templates, lifecycle hooks, compaction artefacts, local and ACP tools,
MCP sandboxing, and subagents. Multiple sessions on one ACP connection may use
different workspaces; their tool registries and mutable harness state are kept
separate.

### MCP providers in ACP sessions

ACP sessions initialize the enabled providers from the effective session MCP
configuration before the first prompt. This makes the providers' direct MCP
proxy tools available in the initial model tool catalogue rather than waiting
for a later discovery step. Configure the providers and the global MCP switch
in the [`[mcp]` configuration](mcp-integration.md).

Direct MCP proxy tools remain subject to the same MCP provider allowlists and
security checks as interactive sessions. The selected ACP primary agent's tool
permissions also apply, so a provider or tool blocked by either policy is not
exposed to, or executable by, the ACP session.

### Lifecycle hooks in ACP

The canonical `[hooks.lifecycle]` configuration is also used by ACP sessions;
no ACP-specific hook schema is required. Hooks are scoped to each ACP session
and follow this ordering: `SessionStart` once for `session/new` or resumed
sessions, `UserPromptSubmit` before provider work, `PreToolUse` and
`PermissionRequest` before a tool runs, `PostToolUse` after its result,
`PreCompact` before automatic compaction, and `Stop` before ACP reports a final
turn. A blocking prompt is refused; a blocking stop hook feeds its reason back
into the same turn and continues until the hook allows the draft or the turn is
cancelled.

For `PermissionRequest`, hook `updatedInput` is applied to the tool call. ACP
does not persist hook permission scopes or apply `permission_updates`; it logs
an explicit warning when those fields are returned. An `interrupt` decision
fails the tool safely.

`SessionEnd` runs when a client closes an ACP session and when the ACP
connection shuts down, not after every prompt. On `session/close`, Diapason
removes the session from that connection, cancels it, waits for admitted prompt
work to finish, stops its task-lifecycle forwarder, runs `SessionEnd`, and then
releases its workspace runtime. The close request waits up to three seconds; if
cleanup has not finished by then, it returns an ACP error while cleanup
continues and retains the workspace runtime until cleanup releases it. Closing
a session does not delete its durable archive, so the session can still be
loaded or resumed later when durable history is enabled.

When the ACP connection shuts down, Diapason cancels and drains its registered
sessions and runs their cleanup within the bounded shutdown wait. If that wait
expires, cleanup continues in the background. Notification hooks are not
invented for ACP protocol messages; they run only for real Diapason
notification events.

### ACP capability negotiation and Lody extensions

During `initialize`, Diapason advertises version 1 of
`result.agentCapabilities._meta.lody.usage` by default. Each update replaces
the previous snapshot for this prompt. Its `outputTokens` includes reasoning. A
client that sets `clientCapabilities._meta.lody.usage.version` to the number
`2` receives version 2 response deltas instead. In these deltas, `outputTokens`
counts visible completion tokens and `reasoningOutputTokens` counts reasoning
tokens separately. If the launch workspace has a subagent controller, it also
advertises version-1 subagent lifecycle and management capabilities under
`result.agentCapabilities._meta.lody.subagents`: `lifecycle`, `list`, `cancel`,
and `output`. `result.agentCapabilities._meta.lody.tasks.background` is
advertised only when background subagents are enabled. These capabilities
reflect the launch workspace configuration, not the workspace selected by an
individual session. Diapason builds a session-scoped controller for the
selected session workspace, and if that setup fails, Lody management requests
for the session return `subagent_management_unavailable` even though the
handshake advertised the capability. Clients should inspect the handshake
before using any conditional extension and handle that error response.

Subagent and background-process lifecycle is represented with standard ACP
`session/update` tool calls and tool-call updates. Their standard title, kind,
content, and status fields are accompanied by `_meta.lody.task`, which carries
the Diapason/Lody task snapshot and its additional identifiers, actor, timing,
summary, or error fields. Diapason does not require non-standard
`SubagentStart` or `SubagentStop` update types.

When subagent management is advertised, the following Lody requests are
available: `_lody/subagents/list`, `_lody/subagents/cancel`, and
`_lody/subagents/output`. They list owned tasks, request cancellation, and
return a bounded output tail respectively.

Provider usage is sent as the `_lody/session/usage_update` extension
notification. Its parameters contain `sessionId`, a `usage` object and
`modelUsage` keyed by model name. Keep the latest snapshot per prompt for
version 1. Clients that explicitly negotiate version 2 add each response delta
instead. See the [ACP quick reference](../acp/ACP_QUICK_REFERENCE.md). No usage
notification is sent when the provider response contains no usage data.

MCP connections are scoped to the session that declares them. A subagent does
not implicitly inherit its parent's MCP connections; declare the required MCP
servers in the subagent's own configuration.

## Manual smoke test

Run the bridge directly to ensure it starts cleanly:

```bash
./target/release/diapason acp
```

Add `--config /absolute/path/to/config.toml` if the configuration lives outside
the default lookup locations. You can also mirror Codex CLI behaviour with
inline overrides such as `--config agent.provider="openai"` when launching the
bridge. Successful startup leaves the process waiting on stdio; stop it with
`Ctrl+C`.

For a source checkout, test the same binary Zed will use:

```bash
./target/debug/diapason --config /absolute/path/to/config.toml acp
```

If you see a crash or panic here, fix that before debugging Zed itself. Zed can
only report "server shut down unexpectedly" after the process exits; it will
not explain Diapason panics for you.

## Register Diapason in Zed

Edit `settings.json` (Command Palette → `zed: open settings`) and add a custom
agent entry:

```jsonc
{
    "agent_servers": {
        "diapason": {
            "command": "/absolute/path/to/diapason",
            "args": ["acp"],
            "env": {
                "DIAPASON_ACP_ENABLED": "1",
                "DIAPASON_ACP_ZED_ENABLED": "1",
                "RUST_LOG": "info"
            },
            "cwd": "/workspace/containing/diapason"
        }
    }
}
```

- Rename the key from `diapason` if you want a different label in Zed.
- Trim `command` to just `"diapason"` when the binary is on `PATH`.
- Add CLI flags such as `--config` or `--log-level debug` to `args` if required.

### Recommended development wrapper

When running Diapason from a local repo checkout, prefer a wrapper script over
pointing Zed at an installed copy in `~/.local/bin`. A wrapper keeps the binary
path, config path, provider overrides, and working directory in one place.

Example:

```sh
#!/bin/sh
set -eu

REPO="/absolute/path/to/Diapason"
cd "$REPO"

exec "$REPO/target/debug/diapason" \
  --config "$REPO/config.toml" \
  acp
```

Then register that wrapper in Zed:

```jsonc
{
    "agent_servers": {
        "diapason": {
            "type": "custom",
            "command": "/absolute/path/to/Diapason/scripts/zed-diapason-acp.sh",
            "args": [],
            "env": {}
        }
    }
}
```

This avoids a common failure mode where Zed launches an older installed binary
that does not match the source tree you are editing.

## Use it inside Zed

1. Open the agent panel (`Cmd-?` on macOS) and choose **External Agent**.
2. Select the `diapason` entry you added. Zed spawns Diapason and bridges ACP
   over stdio.
3. Chat normally. Mention files (`@src/lib.rs`) or attach buffers. When
   enabled, the `read_file` tool proxies to Zed's `fs.readTextFile` capability
   and streams results back into the turn, while `list_files` uses Diapason's
   workspace indexer for directory exploration.

## Package Diapason as a Zed Agent Server Extension

When you are ready to distribute Diapason to other Zed users, wrap the ACP
bridge inside an Agent Server Extension. Extensions bundle both metadata and
platform-specific binaries so users can install Diapason from Zed's marketplace
without touching `settings.json`. This repository ships a manifest at
`extensions/zed-extension/extension.toml`, but its archive URLs are inherited
VTCode upstream examples, not Diapason downloads. Diapason has no verified
published release assets yet, so do not publish this manifest until a Diapason
release supplies real archives and checksums.

### Extension manifest layout

Add the Diapason agent definition under the `[agent_servers]` table in
`extension.toml`. The example below shows the target shape with placeholder
URLs for a future Diapason release (note the required top-level metadata):

```toml
[agent_servers.diapason]
name = "Diapason"
icon = "icons/diapason.svg"            # Optional, 16x16 monochrome SVG recommended

[agent_servers.diapason.env]
DIAPASON_ACP_ENABLED = "1"
DIAPASON_ACP_ZED_ENABLED = "1"

[agent_servers.diapason.targets.darwin-aarch64]
archive = "https://github.com/leynos/vtcode/releases/download/<VERSION>/diapason-<VERSION>-aarch64-apple-darwin.tar.gz"
cmd = "./diapason"
args = ["acp"]
sha256 = "replace-with-real-sha256"

[agent_servers.diapason.targets.darwin-x86_64]
archive = "https://github.com/leynos/vtcode/releases/download/<VERSION>/diapason-<VERSION>-x86_64-apple-darwin.tar.gz"
cmd = "./diapason"
args = ["acp"]
sha256 = "replace-with-real-sha256"

[agent_servers.diapason.targets.linux-x86_64]
archive = "https://github.com/leynos/vtcode/releases/download/<VERSION>/diapason-<VERSION>-x86_64-unknown-linux-gnu.tar.gz"
cmd = "./diapason"
args = ["acp"]
sha256 = "replace-with-real-sha256"

[agent_servers.diapason.targets.windows-x86_64]
archive = "https://github.com/leynos/vtcode/releases/download/<VERSION>/diapason-<VERSION>-x86_64-pc-windows-msvc.zip"
cmd = "./diapason.exe"
args = ["acp"]
sha256 = "replace-with-real-sha256"
```

- `name` controls the label shown in Zed menus.
- `schema_version = 1`, `id`, `name`, `version`, and `display_name` live at the
  top level.
- `id` must be globally unique (reverse-domain style is recommended).
- Each `{os}-{arch}` target block supplies a download URL, the command to
  launch, and optional arguments. The example above reuses the `acp`
  entry-point so the extension behaves like the manual setup described earlier
  in this guide.
- The checked-in manifest currently declares macOS targets (`darwin-aarch64`,
  `darwin-x86_64`). Add Linux or Windows target tables when you start
  publishing those builds.
- Set `sha256` to the checksum of the published archive to harden supply-chain
  trust. The release script (`./scripts/release.sh`) regenerates these values
  automatically after the binaries are built; you can also run
  `shasum -a 256 <archive>` on macOS/Linux or
  `certutil -hashfile <archive> SHA256` on Windows to verify them manually.
- Provide an optional `[agent_servers.diapason.env]` section when you need to
  carry configuration such as ACP toggles or provider credentials. Avoid
  hard-coding secrets; rely on Zed's environment overlays or documented setup
  steps instead.

### Building and publishing the archives

1. Produce release builds for every platform you intend to support (see
   `scripts/` for cross-compiling helpers). Bundle the artefacts as `.tar.gz` or
   `.zip` archives that include the `diapason` binary at the root, plus any
   support files (for example `config.toml.example`).
2. Create a GitHub release and upload each archive. Copy the asset URLs into
   `extensions/zed-extension/extension.toml`.
3. Run `./scripts/release.sh` to execute the automated release flow. It
   rebuilds the binaries, uploads release assets, and rewrites
   `extensions/zed-extension/extension.toml` with fresh SHA-256 checksums for
   every archive that exists in `dist/`.
4. Confirm each target you ship is represented in the manifest; add new target
   tables as you introduce additional builds.
5. Commit the extension assets alongside `extension.toml`. Keep the directory
   structure stable so future updates can reuse the same icon and metadata.

### Local testing workflow

1. Use the Command Palette (`Cmd-Shift-P`) → `zed: install dev extension` to
   load the local workspace as an extension.
2. Open the Agent panel, pick the **Diapason** entry, and confirm the download
   succeeds on your platform.
3. Exercise ACP capabilities (tool calls, workspace prompts, cancellation)
   while watching Zed’s ACP logs to ensure the packaged binary behaves the same
   as your development build.
4. Repeat on every supported platform (macOS, Linux, Windows) before publishing
   the extension to the marketplace, verifying the correct archive is fetched
   and the shell wrapper behaves as expected.

## Troubleshooting launch failures

Use this order:

1. Run the exact ACP command manually in a terminal.
2. Confirm the same binary path works outside Zed before changing editor
   settings.
3. Check `~/Library/Logs/Zed/Zed.log` for `agent_servers::acp` lines.
4. On macOS, check `~/Library/Logs/DiagnosticReports/` if the process is killed
   before it prints errors.

Common cases:

| Symptom                                                          | Likely cause                                     | Fix                                                                     |
| ---------------------------------------------------------------- | ------------------------------------------------ | ----------------------------------------------------------------------- |
| `server shut down unexpectedly` in Zed, but no useful ACP stderr | Diapason crashed very early                      | Run `diapason acp` manually and inspect the generated crash report      |
| `zsh:1: no such file or directory: .local/bin/diapason`          | Relative `command` path in Zed                   | Use an absolute path or a wrapper script                                |
| `Failed to create workspace .diapason directory at /.diapason`   | Zed launched Diapason with `/` as cwd            | Set `cwd` correctly or use a wrapper that runs `cd /path/to/repo` first |
| `Authentication not found for OpenAI` during ACP startup         | ACP is booting with the wrong config or provider | Pass `--config /absolute/path/to/config.toml` or use a wrapper script   |
| Process is killed immediately on macOS                           | Local binary signature/install issue             | Rebuild locally and point Zed at `target/debug/diapason` or a wrapper   |

### Keep protocol alignment

- Review the
  [ACP initialization contract](https://agentclientprotocol.com/protocol/initialization)
  when updating handshake fields so `agent_capabilities`, `agent_info`, and
  auth methods stay in sync with the spec.
- Cross-check `NewSession` behaviour with Zed’s expectations outlined in the
  [session setup flow](https://agentclientprotocol.com/workflows/session/new)
  before changing session lifecycle code.
- Tool routing (for example `fs.readTextFile`) should continue to follow the
  [tools guidance](https://agentclientprotocol.com/protocol/tools) so
  capability negotiation and permission prompts remain interoperable.

## Runtime behaviour

### Prompt serialization, steering, and cancellation

Zed sends a follow-up `session/prompt` to steer a turn that is still running.
Diapason serializes prompts per session: the active turn finishes before a
queued steer starts, so a steer never races the turn it was sent to and each
prompt receives its own response. Steers are queued, not rejected, so a client
may send several while a long turn runs.

Cancellation is scoped to the turn that was active when `session/cancel`
arrived. A steer queued before the cancel still runs as a fresh turn, and the
cancellation flag is cleared only after the previous turn has fully completed.

Every cancelled turn answers with the ACP `cancelled` stop reason, including
when the provider fails after the cancel was observed. Assistant text the
client already saw is not sent twice: a buffered draft is published once when
the turn is finalized, streamed text is left alone, and either draft is
appended to durable session history so the transcript matches the client. If a
turn that was not cancelled would finish without assistant content, Diapason
returns an internal error with reason `empty_response` instead of a silent
`end_turn`; tool execution that fails before producing results reports reason
`tool_execution_failed`.

Prompt scheduling and completion emit bounded metrics with fixed labels:
`diapason.acp.prompt_gate_queue_depth` and `diapason.acp.prompt_gate_wait_ms`
for the per-session queue, and `diapason.acp.prompt_outcome_total` tagged with
`mode` (`buffered`, `stream`, or `pre_init` for a prompt that finishes during
admission before a provider turn starts) and `outcome` (`end_turn`,
`max_tokens`, `max_turn_requests`, `refusal`, `cancelled`, `empty_response`,
`tool_execution_failed`, or `failed`). Every admitted prompt records exactly
one outcome, including cancellation, hook refusal, and preparation or
initialization failures. No prompt text or provider diagnostics are attached.

### Storage boundaries

ACP continuity uses three independent stores:

1. **Compaction history/artefacts** – Stored under
   `<workspace>/.diapason/history/` and controlled by
   `[context.dynamic] enabled` and `persist_history`. These artefacts support
   summarization and working-memory recovery, including the session memory
   envelope. They are not a complete resumable session and are not read by ACP
   `session/load`.
2. **Durable session archive** – Stored under `$DIAPASON_SESSION_DIR`, or the
   resolved Diapason configuration directory's `sessions/`, and controlled by
   `[history].persistence` and `max_bytes`. These JSON snapshots are used by ACP
   `session/load` and checkpoint user messages, assistant tool requests, tool
   results, completed responses, and incomplete turns. The archive metadata
   also preserves opaque ACP `_meta` values received on `session/new` and
   `session/prompt` under the `dev.diapason.acp` archive extension namespace,
   bounded to 64 entries and 16 KiB. Legacy top-level `acp_meta` and
   `client_metadata` object fields migrate into that namespace on load. Prompt
   values merge into the session map and replace earlier values with the same
   key.
3. **ACP security tool audit** – Written to `[acp.audit].path` only when
   `[acp.audit].enabled = true`. This append-only JSONL contains invocation
   metadata, status, timing, and hashes. It does not contain conversation,
   request, or result bodies and cannot be used for resume or compaction.

These stores are independent: disabling one does not disable the others. In
particular, `context.dynamic` settings do not control durable session archives,
and `[history]` settings do not control ACP audit output.

- **Session management** – ACP advertises and implements `session/list`,
  `session/resume`, and `session/close` while retaining the legacy
  `session/load` method. Closing a session ends its active connection state but
  preserves its durable archive. With durable history enabled, `session/list`
  discovers durable archives and, when the client supplies `cwd`, returns only
  archives belonging to that workspace. An ACP client can pass a returned
  session ID to either `session/load` or `session/resume`; both restore that
  archive by exact session ID, including after a Diapason process or editor
  restart. Durable archives are required for ACP tool rounds: the write-ahead
  checkpoint that precedes execution must be persisted. Set
  `history.persistence = "none"` to disable durable archives and discovery;
  sessions then remain process-local, and a prompt that requests tools fails
  with a checkpoint error before execution. No tool side effects occur in that
  case.
- **Interrupted tool recovery** – Before executing model-requested tools, ACP
  checkpoints the assistant request with one incomplete Tool result per call.
  That write-ahead checkpoint is required: if it cannot be persisted, including
  when `history.persistence = "none"`, the prompt fails before any tool runs,
  so no tool side effect occurs without a recoverable record. Normal completion
  replaces those placeholders with real results before the provider
  continuation. Loading a legacy archive repairs any unresolved call in the
  same form, marks its side effects as uncertain, and tells the model to verify
  workspace state and resubmit only if needed. A uniquely attributable late
  terminal result is moved beside its assistant request. Duplicate,
  conflicting, or orphaned terminal evidence leaves the archive untouched;
  `session/load` and `session/resume` reject it rather than registering the
  session. Inspect the workspace and archive, then resubmit only work that is
  still needed. Diapason never replays a recovered tool call automatically
  because it may already have mutated state.

  Maintainers preserve this order: stage placeholders, require the durable
  write-ahead checkpoint, execute, replace terminal results, then make the
  ordinary best-effort checkpoint. Archive repairs also checkpoint before
  session registration, so an uncertain history cannot become resumable.
- **Sub-agent delegation** – When ACP sub-agents are enabled, the session
  exposes the canonical `agent` tool. Its actions are `spawn`,
  `spawn_subprocess`, `send_input`, `wait`, `resume`, and `close`. Before
  delegation, Diapason synchronizes the current parent ACP session identity and
  parent context with the sub-agent controller. The active primary agent's tool
  permissions still apply; delegation does not bypass its allowed or disallowed
  tools.
- **Task lifecycle notifications** – When the session has an ACP sub-agent
  controller, sub-agent and background-process status changes are forwarded as
  standard ACP `session/update` tool calls and tool-call updates carrying
  `_meta.lody.task`, as described under
  [ACP capability negotiation and Lody extensions](#acp-capability-negotiation-and-lody-extensions).
  Diapason does not require a non-standard notification type for lifecycle.
  Forwarding is best-effort: queued updates may be dropped if the bounded
  notification queue is full or the connection closes.
- **Background sub-agent ownership on resume** – A background sub-agent record
  written before session ownership was tracked names the ACP session that
  launched it in `parent_session_id` but carries no owner. `session/load` and
  `session/resume` migrate such a row to the resuming session before that
  session's subagent controller loads the ledger, so the session adopts the
  existing launch instead of the workspace controller restoring it as its own
  work. The migration rewrites only `owner_session_id`, and only where
  `parent_session_id` is exactly the resuming session; it keeps the record id,
  the launch's exec session and every other field, holds the ledger's
  inter-process lock, and is idempotent, so a second resume changes nothing. A
  missing ledger migrates nothing.

  If the migration fails, the resume continues but the row stays ownerless. The
  session controller retries the migration when it is built: a successful retry
  makes the row this session's, while a failed retry leaves it ownerless and
  restores nothing. A resumed attach also defers the workspace controller's
  restore of ownerless rows, whatever the migration outcome, until its required
  history checkpoint succeeds: a restored child can outlive an attach that then
  fails, because the fail-closed path releases the workspace lease but shutdown
  aborts only tracked children. Only a resume that has reconciled its ownership
  releases that deferred restore, and it does so after the checkpoint. An
  ordinary `session/new` never migrates, so it cannot show that ownership is
  reconciled and never releases a blocked restore; it may only complete one a
  resume has already released. A restore pass that fails keeps the obligation,
  and a later acquisition retries it.

  The launch workspace runtime is created before any session resumes, so its
  controller may still hold an ownerless copy of a row the migration has since
  given to a session. A resume therefore also reconciles that controller before
  the session controller is built: the owner migration runs, then the workspace
  controller adopts the migrated rows. Adoption and its save are best effort: a
  failure is logged and the attach continues. When the migration succeeded the
  durable ledger already records the owner, and the ledger merge refuses to
  write an ownerless copy over a copy of the same launch that records an owner,
  so a stale copy cannot become durable. If the adoption itself fails, the
  resume keeps the workspace-scope restore deferred, so the workspace
  controller cannot relaunch a row the ledger attributes to the session.
- **Provider request capacity** – For a custom provider with
  `max_in_flight_requests` configured, each ACP session's subagent controller
  caps its own child concurrency at one fewer than the provider limit, computed
  when that controller is created. The cap is per controller, while the permit
  gate is shared by every request routed through that provider in the process,
  so concurrent ACP sessions, or other in-process work using the same provider,
  draw from the same permits. Two sessions whose controllers each leave one
  slot free can together occupy every permit, and a request may then wait for
  another to return. The cap limits how much one controller adds; it sets no
  permit aside for its session, and no request is guaranteed admission. A limit
  of `1` (or `0`) leaves no room for children, so ACP sub-agents are disabled
  for that provider. See
  [custom provider request policy](../development/CUSTOM_PROVIDER_REQUEST_POLICY.md)
  for the related timeout, retry, and admission settings.
- **Provider diagnostics** – Debug logs record queue depth, active and
  maximum provider permits, retry count and disposition, time to first output,
  generation duration, output tokens, and tokens per second. Providers that
  support streaming report first-output latency from before stream
  establishment, so response-header delay counts toward the first-output
  timeout. Buffered responses label their time-to-first-token observation as
  the full buffered response latency. Diapason does not currently gate provider
  requests with a circuit breaker, so provider events report
  `circuit_breaker_state = "not_configured"`; the tool and MCP circuit breakers
  are separate. HTTP 408, 429, 500, 502, 503, and 504 failures are eligible for
  the configured bounded retry policy before output becomes visible.
- **Failure diagnostics** – For `list_files` and optional-component setup,
  operator-visible logs (WARN and above) report a fixed message plus bounded
  fields: `operation`, `component`, `outcome`, `error_category`, and
  `error_chain_depth`. Failures from those boundaries returned to Zed use short
  fixed messages that do not embed workspace paths, command text, environment
  values, or tool payloads. Provider incomplete-turn notices use the same
  bounded projection: they report a fixed failure category and, when the
  provider supplied one, the HTTP status, never the provider's message or
  response body, so they do not depend on ANSI stripping as a privacy control.
  That guarantee is scoped to those surfaces, not to every ACP response. At the
  repaired boundaries the error's rendering is never written to a log at any
  level, so debug logs do not restore the workspace paths, provider detail, or
  prompt and tool payload text that the fixed messages omit. A DEBUG record
  keeps the same fixed fields; when the failure retains a bounded detail it
  also carries `error_bytes`, the outer message size, and `detail_correlation`,
  a deterministic truncated SHA-256 digest that groups repeated identical
  failures without retaining their content. A failure raised as a bare category
  keeps only `operation` and `error_category`, because there is no error
  rendering to measure or digest.
- **Tool-call budgets** – ACP applies `agent.harness.max_tool_calls_per_turn`
  and the optional `agent.harness.max_tool_calls_per_session` to local tool
  execution. Set either value to `0` to disable that cap. The separate
  `tools.max_tool_loops` provider-loop guard also accepts `0` for unlimited
  turns.
- **Context ingestion** – URIs such as `file://`, `zed://`, or `zed-fs://`
  resolve through Zed's `fs.readTextFile` capability, following Goose's
  recommended structure.
- **Embedded resources** – Inline text is wrapped in `<context>` blocks so the
  model can separate supporting material from primary instructions. Binary data
  is acknowledged but omitted from the prompt payload.
- **Streaming updates** – Token deltas and reasoning updates arrive via
  `session/update` notifications, keeping Zed's UI responsive during
  generation. Tool-enabled turns remain streamed: Diapason waits for the
  provider's completed tool-call arguments, executes the tool, appends its
  result, and opens the next provider stream. A configured `Stop` lifecycle
  hook is the deliberate exception; Diapason buffers that draft so the hook can
  accept or block it before any text becomes visible. A stream failure after
  visible output is never replayed and checkpoints an incomplete assistant
  response instead.
- **Provider reasoning and commentary** – When a buffered provider response
  exposes reasoning or assistant commentary alongside tool calls, Diapason
  sends the reasoning as an `AgentThoughtChunk` and then the commentary as an
  `AgentMessageChunk` before executing those tools. The buffered assistant tool
  message also retains that reasoning, matching streamed turns. When the shared
  tool-loop limit refuses the calls, the same reasoning and commentary are
  relayed before the limit message ends the turn. Exposed reasoning and
  commentary on the final buffered provider response are relayed in the same
  order. When a Stop hook blocks a buffered draft and generation retries, that
  iteration's reasoning is still relayed as a thought chunk while its blocked
  commentary stays hidden from the client. Cancellation suppresses updates that
  have not yet been sent, but it cannot recall chunks already relayed to the
  client. Debug logs record `Sending provider reasoning to ACP client`,
  `Sending assistant commentary to ACP client`, and
  `Tool-bearing provider response carried no assistant commentary or reasoning`;
  they log byte counts and tool metadata only, never the text content.
- **Plan tracking** – Diapason emits ACP plans from successful `task_tracker`
  results and replays the persisted checklist when a session is loaded or
  resumed and at the start of a later prompt. It does not synthesize a plan
  merely because a prompt begins. Plan entries retain tracker data under the
  namespaced `_meta.diapason.taskTracker` field, while checklist statuses map
  to ACP pending, in-progress, and completed states (blocked items remain
  pending and are labelled `[blocked]`). Replay restores the plan view without
  repeating a model tool call.
- **Tool execution** – The `read_file` tool forwards to Zed when enabled. The
  `list_files` tool uses Diapason's local workspace access, mirroring the CLI
  experience. When the model lacks function calling or the tool toggle is
  disabled, Diapason surfaces a reasoning notice and skips the invocation.
  Pending `apply_patch` calls include the decoded patch text as ACP tool-call
  content so the client can show the proposed edit before execution. Paths
  supplied by tools are normalized against the trusted workspace so relative
  segments stay inside the project before the request reaches the client.
- **File versions and patch preconditions** – `read_file` results include a
  full-file `content_hash` in `sha256:<64 lower-hex>` form. A windowed read is
  versioned only when the returned window matches the same window projected
  from the on-disk bytes, so a response that differs within that window yields
  no hash rather than certifying possibly unsaved content. The check covers the
  returned window only; unsaved edits elsewhere in the buffer are not detected.
  A model can carry that value into `apply_patch.expected_content_hash` when a
  patch has exactly one pre-existing source file. A mismatch is write-free and
  reports the expected and current hashes, bounded failed-anchor context with a
  fixed `reason`, whether the patch can be safely rebased, and an explicit
  reread or regeneration action. Rebaseability is assessed with strict, unique
  anchors: a patch that would only apply fuzzily or to one of several identical
  locations reports `false`. Omitting the precondition remains supported and
  retains Diapason's internal external-mutation protection.
- **Identical patch guard** – If the rendered post-patch bytes already equal the
  initial bytes, the first identical request succeeds with an explanation and
  the second succeeds with a warning not to retry it. The third is a
  non-retryable structured tool error. Changing the parsed patch, canonical
  path set, or file versions resets this streak; changing only the
  `input`/`patch` alias, base64 wrapper, path order, line-ending envelope, or
  the order of operations on disjoint files does not. Operations on the same
  file keep their supplied order, which is part of the signature. These
  structured results and errors are forwarded through ACP and retained in tool
  execution history.
- **Tool policy compatibility** – Diapason advertises the current core tool
  suite through ACP when the model supports function calling, including
  `exec_command`, `write_stdin`, `apply_patch`, and advanced `code_search`
  where enabled. The bridge evaluates each request against the workspace's
  tool-policy settings before executing commands locally, ensuring shell access
  and editing tools behave the same as in the native CLI. Policy defaults and
  overrides defined under `[tools]` in `config.toml` apply to ACP sessions just
  like the CLI.
- **Policy persistence** – Auto-approved tool prompts in ACP mode (for example
  shell execution in a non-interactive environment) are stored in the workspace
  policy file so subsequent runs reuse the remembered decision instead of
  prompting on every invocation.
- **Workspace trust** – On first launch the bridge records the workspace as
  fully trusted (matching the default `workspace_trust = "full_auto"`).
  Existing full auto entries are respected, and previously trusted workspaces
  aren't downgraded automatically.
- **Permission prompts** – The bridge requests explicit approval in Zed before
  each `read_file` invocation so you can confirm access to sensitive paths. If
  Zed cannot surface the prompt, the tool call is cancelled instead of
  executing without consent.
- **Cancellations** – When you stop a turn in Zed, Diapason stops streaming
  tokens, aborts pending tool execution with cancellation notices, and responds
  to the prompt with the ACP `cancelled` stop reason so no extra output appears
  after you abort the run.
- **Graceful degradation** – Unsupported payloads (images, binary blobs) emit
  structured placeholders rather than failing the prompt turn.

### Assistant update relay

The diagrams below describe how a buffered provider response reaches the ACP
client. Each diagram carries a Mermaid accessible title and description, so a
screen reader announces the same caption that is shown visually.

**Figure 1: Buffered tool-bearing turn.** Reasoning and commentary reach the
client after the write-ahead checkpoint and before tool execution.

```mermaid
sequenceDiagram
    accTitle: Buffered tool-bearing turn update order
    accDescr {
        The provider returns a buffered response to ToolRound. ToolRound writes
        a session checkpoint, sends reasoning as an AgentThoughtChunk and
        commentary as an AgentMessageChunk to the ACP client, then executes the
        tool calls. Tool results return to ToolRound, which persists a session
        checkpoint.
    }
    participant Provider
    participant ToolRound as ToolRound
    participant Session as Session
    participant ACP as ACPClient
    participant Tools as ToolExecutor

    Provider->>ToolRound: generate_buffered_response()
    ToolRound->>Session: require_session_checkpoint()
    ToolRound->>ACP: send_assistant_updates()
    ACP-->>ACP: AgentThoughtChunk
    ACP-->>ACP: AgentMessageChunk
    ToolRound->>Tools: execute_tool_calls()
    Tools-->>ToolRound: tool_results
    ToolRound->>Session: persist_session_checkpoint()
```

**Figure 2: Stop-hook-blocked draft.** A blocked iteration relays its
reasoning, keeps its rejected commentary hidden, and retries generation.

```mermaid
sequenceDiagram
    accTitle: Stop-hook-blocked buffered draft
    accDescr {
        The provider returns a buffered response to PromptExecution, which runs
        the Stop hook check. The hook blocks the draft. PromptExecution sends
        the draft reasoning to the ACP client as an AgentThoughtChunk, keeps the
        blocked commentary hidden, and asks the provider for a retried
        generation.
    }
    participant Provider
    participant Prompt as PromptExecution
    participant ACP as ACPClient
    participant Hook as StopHook

    Provider->>Prompt: generate_buffered_response()
    Prompt->>Hook: stop hook check
    Hook-->>Prompt: blocked
    Prompt->>ACP: send_assistant_updates()
    ACP-->>ACP: AgentThoughtChunk
    Prompt-->>Prompt: Hide blocked commentary
    Prompt->>Provider: retry generation
```

### Capability negotiation and safety

- Diapason inspects the Zed initialization payload before enabling each tool.
  When `fs.read_text_file` is absent, the bridge refuses to expose `read_file`
  and inserts a reasoning notice so transcripts document the downgrade.
- Every filesystem request is paired with a `session/request_permission` call
  so the user approves or rejects path access inside Zed. Denials and
  cancellations are surfaced as ACP tool updates rather than silent failures.
- Arguments are validated as absolute workspace paths prior to invoking the
  client method, preventing accidental traversal outside the project boundary.

### Telemetry and auditing

- Plan updates reflect model-managed task checklists and their persisted
  replay; they do not describe a synthetic per-prompt workflow.
- Cancellation signals from Zed immediately cut off streaming, mark pending
  tool calls as cancelled, and end the turn with `StopReason::Cancelled`,
  providing a clean timeline in the transcript.
- Downgrades (such as models without tool calling) are emitted as explicit
  reasoning notices so reviewers can understand why a turn completed without
  filesystem access.

## Debugging and verification

| Symptom                                     | Resolution                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| ------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Only the stdio transport is supported`     | Ensure `transport = "stdio"` in `config.toml`.                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Empty responses in Zed                      | Confirm ACP env vars are present in the `env` map and that ACP is enabled in `config.toml`.                                                                                                                                                                                                                                                                                                                                                                       |
| `read_file` returns placeholders            | Validate the referenced URI is accessible from Zed's workspace.                                                                                                                                                                                                                                                                                                                                                                                                   |
| Tool calls report "Unsupported tool"        | Disable the tool bridge or switch to a model that supports function calling. Diapason emits a reasoning notice when the downgrade occurs.                                                                                                                                                                                                                                                                                                                         |
| Missing thought or commentary traces in Zed | Enable debug logging and inspect whether Diapason reports `Sending provider reasoning to ACP client`, `Sending assistant commentary to ACP client`, or `Tool-bearing provider response carried no assistant commentary or reasoning`. The last means a tool-bearing response exposed neither channel; verify that the selected provider/model and API format return reasoning and assistant content. These messages log byte counts only, never the text content. |
| Sessions cancel unexpectedly                | Inspect Diapason logs (and Zed's ACP logs) for cancellations triggered by the client.                                                                                                                                                                                                                                                                                                                                                                             |

## Next steps

- Forward additional tools (for example MCP proxies) when the workspace
  requires editing or shell access directly from the editor.
- Advertise ACP command palettes once Zed surfaces richer UI affordances.
- File integration issues upstream so the bridge can track protocol or client
  changes.

[zed-claude-code-acp]: https://github.com/zed-industries/claude-code-acp
[cola-codex-acp]: https://github.com/cola-io/codex-acp
