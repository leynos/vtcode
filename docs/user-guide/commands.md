# Command Reference

This guide summarizes headless commands and common CLI workflows. Use
`diapason ask` for a tool-free response and `diapason exec` when the agent
needs workspace tools. For the removal of the former interactive interface, see
the [headless migration guide](../development/diapason-headless-migration.md).

## Search

Use `exec_command.cmd` with `rg` or `grep` for flexible shell text search.

The default model-visible tools are `exec_command`, `write_stdin`, and
`apply_patch`. `code_search` is available through the advanced Diapason
profile. It accepts a required literal `query` plus optional `path`,
`file_types`, `result_types`, and `max_results`. Its four result categories are
recognized definitions, exact syntactic usages, literal text, and matching
paths. A usage is a same-spelling syntax occurrence, not a resolved reference.
Queries use literal smart-case. When `truncated` is true, narrow a filter in
another call; the response does not claim an exact repository-wide total.

Use `exec_command` or the specialized ast-grep skill for arbitrary structural
patterns.

## Storage diagnostics

Use `diapason --version` to print the active config, data, state, cache,
runtime, and executable roots. This is the quickest way to diagnose an XDG
override or a sandbox environment without relying on platform-specific guesses.
Diapason does not read or migrate the historical `~/.diapason/` or `.vtcode/`
directories.

### Examples

- Find TODO/FIXME with 2 lines of context in Rust files only:

```
Ask: Search for TODO or FIXME across the repo with 2 lines of context in Rust files.
{
  "cmd": "rg -n -C 2 'TODO|FIXME' -g '*.rs' ."
}
```

- Literal search for `unsafe {` anywhere (hidden files ignored):

```
{
  "cmd": "rg -n -C 1 -F 'unsafe {' ."
}
```

- Search JavaScript files for a function name, case-insensitive:

```
{
  "cmd": "rg -n -i 'doSomethingImportant' -g '*.js' ."
}
```

## File operations

- Inspect files with shell commands through `exec_command.cmd`, such as
    `rg --files`, `sed -n`, `cat`, `head`, and `tail`.
- Edit files with `apply_patch`.
- Continue live shell sessions with `write_stdin`.

## Session resume and forks

Headless `exec` sessions can be resumed with a follow-up prompt. Session
selection is explicit so a script does not depend on an interactive picker.

### Resume a specific session

```bash
diapason exec resume SESSION_ID "Continue the investigation"
```

### Fork from an archived session

```bash
diapason exec resume --fork SESSION_ID "Try another approach"
```

Use `--last` in place of `SESSION_ID` to select the most recent eligible
archived exec session in the current workspace. The prompt remains required:

```bash
diapason exec resume --last "Continue the most recent task"
diapason exec resume --fork --last "Branch from the most recent task"
```

Forking requires session history to be enabled. The child gets a copy of the
conversation history and a separate event log; both sessions share the same
workspace. See the
[migration guide](../development/diapason-headless-migration.md#resume-a-headless-task)
for selection and eligibility details.

## Quick Actions in Chat Input

This heading is retained as a link target for older documentation. The binary
no longer provides chat input, file-picker shortcuts, or slash commands. Use
the corresponding CLI subcommand or an explicit `exec` prompt instead.

## Configuration quick reference

| Action                         | Command                           | Result                                              |
| ------------------------------ | --------------------------------- | --------------------------------------------------- |
| Generate configuration         | `diapason config`                 | Print a generated configuration document            |
| Reset workspace/explicit layer | `diapason config reset`           | Clear one workspace-layer file and reload the stack |
| Reset user layer               | `diapason config reset --global`  | Clear the canonical user config only                |
| Reset project layer            | `diapason config reset --project` | Clear the current project profile only              |

Configuration resets preserve lower-precedence values and secure credentials.
See the [configuration guide](../config/config.md) for layer precedence and
live-reload details.

### `/code-ide` (VS Code integration)

This legacy slash-command heading is retained as a link target. The chat
command and its slash-command integration are retired; use supported protocol
commands such as `diapason acp` for editor sessions.

### Slash-command notes

Slash commands are no longer available. Use standalone commands such as
`diapason skills`, `diapason review`, and `diapason analyse` where applicable;
see `diapason --help` for the installed command set.

## WebMCP browser bridge

The standalone command starts the opt-in authenticated WebSocket bridge for
headless workspace operations. The former in-chat `/webmcp` command is
unavailable.

```bash
diapason webmcp serve --origin http://localhost:5173
diapason webmcp pair --origin http://localhost:5173
diapason webmcp status
diapason webmcp tools
diapason webmcp roots
diapason webmcp unpair
```

The standalone `diapason webmcp unpair` command cannot revoke an already
running server's in-memory pairing state. It only reports that revocation is
owned by the server process. Stop that process separately with `Ctrl-C` to
revoke its active sessions.

The server binds to loopback and chooses an available port by default. Enter
its one-time pairing code in the browser editor. Exact origins are required;
remote access must use `--allow-remote --public-url wss://...` behind a
TLS-terminating reverse proxy, and direct non-loopback binding is rejected.
Browser confirmation cannot authorize a real write: terminal permission or the
existing explicit full-auto allowlist remains authoritative. See
[WebMCP bridge development](../development/webmcp.md).

For the browser walkthrough, including the WebMCP app, local pairing, connected
drafts, and troubleshooting, see the
[WebMCP browser bridge user guide](./webmcp.md).

## Scheduled tasks

Use `diapason schedule` when the task should survive restarts.

```bash
diapason schedule create --prompt "check the deployment" --every 10m
diapason schedule create --prompt "review the nightly build" --cron "0 9 * * 1-5"
diapason schedule create --reminder "push the release branch" --at "15:00"
diapason schedule list
diapason schedule delete 1a2b3c4d
diapason schedule serve
```

See [Scheduled Tasks](./scheduled-tasks.md) for session reminders, durable
daemon behaviour, and service installation details.

## stats (session metrics)

Display current configuration, available tools, and live performance metrics
for the running session. Use `--format` to choose `text`, `json`, or `html`
output and `--detailed` to list each tool.

## schema (runtime tool introspection)

Inspect Diapason's built-in tool schemas at runtime so automation can discover
exact tool names and input parameters without relying on stale docs.

### Usage

```bash
# Full JSON document (default)
diapason schema tools

# Compact schema descriptions for tighter context windows
diapason schema tools --mode minimal

# NDJSON output for streaming parsers
diapason schema tools --format ndjson

# Filter to specific tools
diapason schema tools --name exec_command --name apply_patch
```

### Options

- `--mode` — `minimal`, `progressive` (default), or `full`
- `--format` — `json` (default) or `ndjson`
- `--name` — repeatable exact tool-name filter

## update (binary updates)

Check for and install binary updates of Diapason from GitHub Releases. Updates
are downloaded and verified against checksums for security.

### Usage

```bash
# Check for available updates without installing
diapason update --check

# Check for updates (same as above, default behaviour)
diapason update
```

### Options

- `--check` — Check for updates and display release notes without installing
- `--force` — Force update even if already on the latest version

### How it works

1. The command checks the GitHub API for the latest Diapason release
2. It compares the remote version with your current version
3. If a new version is available, it shows release notes and download
   information
4. Managed installs (Homebrew/cargo/npm) show package-manager-specific update
   guidance

Standalone releases download the exact platform archive, verify a published
SHA-256 checksum when available, safely extract `diapason`/`diapason.exe`, and
replace the running binary natively. Binaries built with the former updater
must be bootstrapped once with the native installer before this replacement
flow can update them.

### Examples

- Check for updates:

  ```bash
  diapason update --check
  ```

- Check for updates and show if you're on the latest version:

  ```bash
  diapason update
  ```

## dependencies

Manage optional Diapason dependencies such as ripgrep and ast-grep.

### Usage

```bash
# Install both optional search tools in one step
diapason dependencies install search-tools

# Check whether Diapason can resolve the optional search tools
diapason dependencies status search-tools

# Install ripgrep using a supported system installer
diapason dependencies install ripgrep

# Install the managed ast-grep binary into the canonical executable directory
diapason dependencies install ast-grep

# Materialize the bundled ast-grep scaffold in the current workspace
diapason init

# Run ast-grep rule tests and scan for the current workspace
diapason check ast-grep

# Check whether Diapason can resolve ast-grep
diapason dependencies status ast-grep
```

### Notes

- `diapason deps ...` is a short alias for `diapason dependencies ...`
- `diapason dependencies install search-tools` bundles the recommended
  `ripgrep` + `ast-grep` setup after any install method
- `diapason dependencies install ripgrep` installs `rg` through a supported
  system installer and keeps startup non-blocking when you skip it
- `diapason init` materializes Diapason's bundled ast-grep starter files into
  the current workspace: `sgconfig.yml`, `rules/`, and `rule-tests/`
- `diapason check ast-grep` is the first-class replacement for the repo-only
  `./scripts/check.sh ast-grep` flow
- Diapason does not auto-edit your shell profile; on Linux/BSD, add
  `export PATH="${XDG_BIN_HOME:-$HOME/.local/bin}:$PATH"` yourself if you want
  managed binaries available outside Diapason
- On Linux, prefer `ast-grep` over `sg`
- The curl installer includes the search-tools bundle by default; use
  `--without-search-tools` to skip it

## check

Run built-in repository checks from Diapason.

### Usage

```bash
# Install ast-grep if needed
diapason dependencies install ast-grep

# Materialize the bundled ast-grep scaffold in the current workspace
diapason init

# Run ast-grep rule tests and scan
diapason check ast-grep
```

### Notes

- `diapason check ast-grep` runs `ast-grep test --config sgconfig.yml` and then
  `ast-grep scan --config sgconfig.yml`
- The command expects `sgconfig.yml` in the workspace root and points you to
  `diapason init` when the scaffold has not been materialized yet

## plugins

Manage [Agent Plugins](agent-plugins.md) — portable packages that bundle Agent
Skills and MCP servers under a `plugin.json` manifest.

```bash
# Install a plugin from a git URL or local directory into ~/.agents/plugins
diapason plugins add https://github.com/example/my-plugin

# List installed plugins with skill and MCP server counts
diapason plugins list

# Show plugin details
diapason plugins info my-plugin

# Validate a plugin directory without installing it
diapason plugins validate ./my-plugin

# Uninstall a plugin
diapason plugins remove my-plugin
```

### Notes

- `plugins add` clones git URLs with `git clone --depth=1` and requires local
  directories to contain a valid `plugin.json`
- Plugin MCP servers are exposed as `<plugin>.<server>` providers and connect
  at session startup

## pods

Manage remote GPU-backed model pods over SSH. See the full feature guide in
[GPU Pod Manager](../features/GPU_POD_MANAGER.md).

### Usage

```bash
# Start a pod-backed model
diapason pods start --name llama \
  --model meta-llama/Llama-3.1-8B-Instruct \
  --ssh "ssh root@gpu.example.com" \
  --gpu 0:A100 --gpu 1:A100 \
  --gpus 2

# Inspect tracked pods
diapason pods list

# Stream logs for one model
diapason pods logs --name llama
```

### Commands

- `diapason pods start` - Launch a model on the active pod
- `diapason pods stop` - Stop one tracked model
- `diapason pods stop-all` - Stop every tracked model on the active pod
- `diapason pods list` - Show tracked model status
- `diapason pods logs` - Stream the remote log for a model
- `diapason pods known-models` - Show compatible and incompatible profiles

## Did You Mean?

When you type an unrecognized `diapason` subcommand, Diapason suggests the
closest match:

```bash
$ diapason initilize
# Did you mean?
#   diapason init
```

Suggestions use fuzzy matching and are colorized.

## Continue / Resume

This heading is retained for older links. The former top-level `--continue` and
chat `/continue` commands are unavailable. Resume a headless exec session with
a follow-up prompt:

```bash
diapason exec resume SESSION_ID "Continue the task"
diapason exec resume --last "Continue the most recent task"
```

Add `--fork` after `resume` to continue in a separate session. See
[Session resume and forks](#session-resume-and-forks).

## Tips

- The agent respects `.diapasongitignore` to exclude files from search and I/O.
- Prefer `exec_command.cmd` with `rg` for fast, focused text searches with
    glob filters and context.
- Ask for “N lines of context” when searching to understand usage in-place.
- Shell commands are filtered by allow/deny lists and can be extended via
    `DIAPASON_<AGENT>_COMMANDS_*` environment variables.
- Use `diapason update --check` regularly to stay informed about new features
    and security updates.
