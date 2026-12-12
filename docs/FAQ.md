# Diapason FAQ

Common questions about the headless CLI, ACP server, and tool surface.

## CLI and execution

### What should I use instead of terminal chat?

The fullscreen terminal chat interface has been removed. Use:

- `diapason ask "question"` for one tool-free model response;
- `diapason exec "task"` for a headless, tool-enabled agent task; or
- `diapason acp` to serve an IDE client over stdio.

See the
[command reference](user-guide/commands.md), [ACP quick reference](acp/ACP_QUICK_REFERENCE.md),
and [Zed ACP guide](guides/zed-acp.md).

### How do I get machine-readable execution output?

Run `diapason exec --json "task"` to stream newline-delimited JSON events to
stdout. Diagnostics go to stderr, so stdout can be consumed by another process.
Use `--events PATH` to write the complete event transcript, or
`--last-message-file PATH` to write only the final response. See the
[Tool Specifications](tools/TOOL_SPECS.md) and CLI help for the full option set.

### Can I use the browser bridge for an agent task?

Yes. Build with the `webmcp` feature, enable `[webmcp]` and
`[automation.full_auto]`, and use a trusted workspace. Run
`diapason exec --json --webmcp-origin http://localhost:5173`, pair the browser
with the printed endpoint and one-time code, and submit one task. Each process
handles one browser task. See the
[WebMCP user guide](user-guide/webmcp.md#send-a-draft-to-an-active-diapason-session).

## ACP and tools

### How does an IDE connect to Diapason?

Start `diapason acp` as the IDE's stdio server. It negotiates ACP capabilities
at initialization and sends session updates over the protocol connection. Which
optional capabilities are available depends on the launch workspace
configuration. See the [ACP integration guide](acp/ACP_INTEGRATION.md).

### Which tools are available to the agent?

The default public profile includes `exec_command`, `write_stdin`,
`apply_patch`, and `search_tools`. The advanced Diapason profile adds
`code_search`. `search_tools` discovers deferred capabilities; it does not add
legacy tool aliases. See [Tool Specifications](tools/TOOL_SPECS.md) for
contracts and profiles.

### How do I add or integrate a tool?

Use the existing tool registry for built-in tools. For external integrations,
prefer MCP, skills, plugin manifests, or configuration over adding a public
Rust trait. See the [tool registry guide](guides/tool_registry.md) and
[extension boundaries](development/EXTENSION_BOUNDARIES.md).

## See also

- [CLI and user guides](users-guide.md)
- [Architecture guide](ARCHITECTURE.md)
- [Documentation index](INDEX.md)
