# Tools Configuration

This document describes the tools-related configuration in `config.toml`.

- max_tool_loops: Maximum number of inner tool-call loops per user turn. The
  ordinary default is `40`. Plan raises smaller nonzero values to its `60`-loop
  floor; an explicit `0` means unlimited. Prompt-approved planning extensions
  remain bounded by the `240`-loop planning cap.
  - Configuration: `[tools].max_tool_loops` in `config.toml`
  - Code default:
    `diapason_config::constants::tool_limits::DEFAULT_MAX_TOOL_LOOPS`,
    consumed by
    `crates/codegen/diapason-config/src/core/tools.rs`
  - Ordinary default: `40`
  - Plan floor: `60` (for configured nonzero values below the floor)
  - Explicit `0`: unlimited
  - Planning extension cap: `240`

Example:

```toml
[tools]
default_policy = "prompt"
max_tool_loops = 40
```

## Blocked-call limits and blocked handoffs

No headless command enforces the blocked-call limits set by
`tools.max_consecutive_blocked_tool_calls_per_turn`,
`tools.max_total_blocked_tool_calls_per_turn` or
`tools.blocked_tool_thresholds`. The terminal chat was their only reader;
existing configuration that sets them still loads.

`diapason exec` writes a blocked handoff to
`.diapason/tasks/current_blocked.md`, with a copy under
`.diapason/tasks/blockers/`, when a run ends blocked. The handoff holds no
resume command. If session history is persisted, continue the run with
`diapason exec resume <session-id> "<prompt>"`, using the `session_id` that the
handoff records.

Tools should return plain text.
