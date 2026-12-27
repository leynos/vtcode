# Headless command migration

This inventory covers the WebMCP-enabled help output and the two hidden
commands in `crates/codegen/diapason-core/src/cli/args/mod.rs` at `0ecab1abc`.
It separates the current behaviour from the target in
[RFC 0003](../rfcs/rfc-0003-diapason-headless-runtime.md).

## Entry points

A bare invocation, a workspace path alone or ordinary global settings alone now
print usage and exit successfully before provider setup. Choose
`diapason ask "question"` or `--print` for tool-free output, `diapason exec`
for a task with tools, or `diapason acp standard` for an editor session. The
terminal chat loop and first-run wizard have been removed. Configure providers
with `diapason login` or `diapason secret add`. Use `diapason update --check`
to check for releases explicitly. No implicit task inherits approval.

The CLI rejects `chat`, `chat-verbose`, `continue`, `--continue`,
`--continue-session`, `--resume` (`-r`), `--fork-session`, `--session-id` and
`--summarize` before loading workspace configuration. To continue or copy a
saved exec task,
[choose a session and supply a prompt](#resume-a-headless-task). There is no
automatic conversion of chat histories.

| Disposition                     | Commands                                                                                                                                            | Contract                                                                                                                                             |
| ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| Keep protocol endpoints         | acp, app-server, anthropic-api, a2a                                                                                                                 | Protocol stdout only. Preserve session isolation, images, cancellation and approval channels.                                                        |
| Keep task execution             | ask, exec, review, analyse, benchmark, background-subagent, create-project, schedule                                                                | Preserve tools and policy per command. Keep ask tool-free.                                                                                           |
| Keep inspection and persistence | trajectory, session-store, snapshots, cleanup-snapshots, revert                                                                                     | Read existing histories. Preserve rollback and file version checks.                                                                                  |
| Keep offline controls           | help, schema, man, check, bench-allocator                                                                                                           | Keep diagnostics separate from machine output.                                                                                                       |
| Keep administration             | init, init-project, config, login, logout, auth, secret, tool-policy, models, mcp, pods, skills, list-skills, plugins, dependencies, update, notify | Retain line-based authentication and explicit administrative operations. Move any widget-only choice to explicit options before removing the picker. |
| Gate at build and runtime       | webmcp                                                                                                                                              | Pair an origin inside an active session. Standalone serve cannot accept turns.                                                                       |
| Retire presentation             | chat, chat-verbose, continue                                                                                                                        | Retired. Use ACP for a conversation or exec for a saved task.                                                                                        |

Use `--color` or `--no-colour` for ordinary CLI styling. Remove `--theme`,
`--tick-rate` (`-t`), `--frame-rate` (`-f`) and `--show-file-diffs` from
scripts. The binary rejects these retired options before loading configuration.
Startup no longer activates a theme or writes a theme preference. Preserve
saved sessions and move useful resume, fork and history selection to explicit
identifiers. Never silently reinterpret an interactive picker as the latest
session.

### Retired presentation settings

Remove these settings from your configuration:

- `agent.theme` and the `agent.prompt_suggestions` table;
- `tui.alternate_screen`, `tui.animations` and `tui.show_tooltips`;
- everything under `ui` except `ui.notifications`, including `keybindings`,
  `keyboard_protocol`, `terminal_title` and the tool output, reasoning, layout,
  colour and accessibility settings;
- the `tools.editor` table;
- `ide_context.show_in_tui`; and
- the `provider.openai.manual_compaction` table.

During the transition, startup accepts these settings with one warning on
standard error. The warning names the retired settings it finds without
printing your values. Defaults do not trigger it. When Diapason rewrites a
configuration file, it keeps the retired settings you wrote. The
`DIAPASON_FULLSCREEN_MOUSE_CAPTURE`, `DIAPASON_FULLSCREEN_COPY_ON_SELECT` and
`DIAPASON_FULLSCREEN_SCROLL_SPEED` environment variables are ignored. So are
`DIAPASON_SCREEN_READER`, `DIAPASON_REDUCE_MOTION`,
`DIAPASON_KEYBOARD_PROTOCOL_ENABLED` and `DIAPASON_KEYBOARD_PROTOCOL_MODE`.

Diapason no longer watches configuration files while it runs. An edit applies
to the next run.

Editor context went with the chat. The terminal interface added the active file
and selection from the [editor context bridge](../ide/editor-context-bridge.md)
to requests. `exec`, `ask` and ACP sessions do not send editor context to the
model, and the bridge file and `.diapason/ide-context.json` have no effect.

### Old spooled tool output

The terminal interface saved long tool results to files, and startup deleted
the large ones after 24 hours. Nothing does that now. Delete these files
yourself if you no longer need them:

- the `large-output` directory in the Diapason
  [cache directory](../guides/user-data-directories.md);
- `.diapason/tool-output/` in each workspace; and
- the directory you set in `ui.tool_output_spool_dir`, if any.

The `[tui]` notification settings (`notifications`, `notification_method` and
`notification_condition`) still apply.

One setting requires action before startup. Remove
`tui.alternate_screen = "always"`, which explicitly requests the retired
renderer. Use ACP for an interactive client or `exec` for a single task. The
effective value after configuration merging determines the diagnostic. This
change leaves syntax highlighting alone.

### Initialization and protocols

Ordinary MCP and provider WebSockets remain available in both WebMCP feature
states.

`init` and `init-project` work without provider credentials and print plain
text. Initialization writes project scaffolding and can ask line-oriented setup
questions. It never launches chat. Startup no longer queries the terminal
palette or opens a raw-mode input window to receive colour replies. Ordinary
CLI styling still respects the colour policy.

## Resume a headless task

Use `diapason exec --json resume SESSION_ID "Follow up"` to select a saved
task. Use `diapason exec --json resume --last "Follow up"` to select the most
recent non-empty archive for the current workspace. Add `--all` to the latter
only when the intended search covers other workspaces. The selected workspace
must still pass the normal execution checks.

Startup selects the latest eligible archive once, before debug routing can mark
it as current. Dispatch reopens that exact ID and checks that the workspace is
still eligible. A missing archive fails the command. No new session is selected
as a fallback. The
[resume replay](../../scripts/acp-replay/README.md#resume-an-exec-session)
checks identity and the persisted event order.

To branch from a saved task, run
`diapason exec --json resume --fork SESSION_ID "Try another approach"`. Replace
`SESSION_ID` with `--last` for the most recent eligible session. Forking
requires file history. The child inherits the conversation and loaded skills,
records its parent, and starts a separate event log and provider thread. This
copies history without summarizing it. The workspace is shared. Changes to
files in one session are visible in the other.

## Authentication and interruption

Browser approval defaults to no. A known host still requires explicit approval.
When either input or output is a pipe, open the displayed link manually. The
login command never reads browser approval from a pipe.

The terminal double-interrupt gesture has retired with chat. Editor clients use
ACP cancellation. A non-interactive Codex approval request is declined when the
CLI cannot prompt on a terminal.

## Administrative commands

Login prints the link once as plain text. Device codes stay in the CLI. Open
the link manually if the automatic browser prompt is unavailable. `secret add`
reads a hidden line on a terminal and accepts a single line from a pipe. Empty
input fails before storage. Keep redirected output private when signing in.

`update --show-config`, `dependencies` and `check` honour the ordinary colour
policy. Use `NO_COLOR=1` or `--no-colour` when collecting their output. The
install prompt for an available update requires interactive input and standard
error. Pressing Enter leaves the installed binary unchanged. Use
`update --check` for a check without installation.

## Diagnostics

Headless commands write errors to stderr with their cause chain and without
terminal control sequences. A panic terminates the process with status 1 and a
fixed diagnostic. The headless panic handler omits the panic payload and
creates no crash report.

Use `RUST_LOG` or the existing debug tracing settings for session log files.
The binary has retired `DIAPASON_TUI_LOGS` and the transcript log subscriber.
The session error collector remains active. Exporting telemetry still requires
the [trusted telemetry configuration](../config/telemetry-diagnostics.md).

## Reading failed exec attempts

For a provider failure during a single-agent `exec --json` attempt, expect
`turn.failed` followed by `thread.completed` with `outcome_code` set to
`error`. The process returns a failure status when retries are exhausted. Read
diagnostics from stderr. The event carries a fixed failure message because the
provider can return arbitrary response text.

The [pipe check](../../scripts/acp-replay/README.md#one-shot-telemetry-check)
compares stdout with the explicit `--events` file and the persisted session. A
manifest status of `completed` means the session closed. Use the outcome code
to determine success.

## Headless builds

Build the CLI and ACP adapter with `cargo build --locked -p diapason`. The
workspace no longer contains `diapason-ui`. Remove `diapason-core/tui` from
downstream feature lists. Both default and minimal builds include real PTY
sessions for tools, with scrollback and output spooling. The browser adapter
requires [the webmcp feature](webmcp.md).

The inline chat preview renderer and its public re-export have been removed.
For a running tool, use `PtyManager::list_sessions` to read the session's
screen contents. The PTY backend maintains these snapshots independently of the
retired chat display.

The `notify` command and scheduler can use the native desktop backend in builds
with `--features desktop-notifications`. The default build omits that backend.
External notification hooks retain their existing authorization requirements.

## Runtime ownership

- The binary owns startup, panic reporting, logging and progress.
  Keep approval on the existing authorized protocol path and fail closed when
  it is unavailable.
- The binary owns [active pairing](webmcp.md#pair-a-headless-exec-session).
  Exec accepts one prompt through the shared adapter and forwards its
  `ThreadEvent` stream. Pair again for another turn.
- Core owns PTY execution, ANSI sanitization and plain unified diffs.
  Tool previews and turn diffs retain their wire format. Protocol image
  handling remains available. Core safety checks that need authorization
  decline unconfirmed resource usage or return a model selection error without
  reading the client's input stream.
- The Ollama provider owns download and cancellation. Progress can use
  stderr without terminal events or raw mode.
- The reusable renderer proposals in
  [#79](https://github.com/leynos/vtcode/issues/79) and
  [#80](https://github.com/leynos/vtcode/issues/80) are superseded for this
  product. Preserve useful lifecycle and event contracts. Observability should
  follow the retained session boundary without depending on a TUI.

Use the [offline fixture](../../scripts/acp-replay/README.md) before and after
each extraction. Compare ordered protocol content and tool outcomes before
interpreting timings. Debug smoke runs cannot supply release build cost, PSS or
compiler peak memory evidence.

## Check the product boundary

Run `make lint-policies` from the workspace root. The headless checks also run
in CI. The source check examines tracked and new Rust files for renderer
imports, screen mode activation and the retired feature. Cargo metadata
identifies the default workspace members. The graph check asks Cargo for normal
dependencies rooted at the executable across targets in five builds. Both
checks use the [renderer catalogue](../../scripts/renderer_boundary.py). A
package such as `ratatui-core` matches the same rule as a `ratatui_core`
import. PTY execution stays outside the renderer catalogue.

| Features            | Browser bridge | Native desktop backend |
| ------------------- | -------------- | ---------------------- |
| Default             | Absent         | Absent                 |
| Minimal             | Absent         | Absent                 |
| Default with WebMCP | Present        | Absent                 |
| Minimal with WebMCP | Present        | Absent                 |
| All features        | Present        | Optional by platform   |

Each graph must include the portable PTY backend and exclude terminal widgets,
clipboard adapters and the former UI crate. The combined target graph can
reveal platform-specific dependencies. It does not verify that a binary
compiles or runs on another platform. Use the
[paired exec replay](../../scripts/acp-replay/README.md#check-a-paired-exec-turn)
to exercise actual browser handoff.
