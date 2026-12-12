# Interactive Mode Reference

The interactive terminal interface has been removed. This page retains its
section headings as link targets and gives migration pointers to current
headless workflows. See the
[headless migration guide](../development/diapason-headless-migration.md) for
the full command transition.

## Keyboard Shortcuts

Keyboard shortcuts belonged to the retired chat interface. Submit a prompt
directly with `diapason ask` or `diapason exec`.

### General Controls

There is no interactive composer or TUI control layer in the binary.

### Multiline Input

Quote a multi-word prompt for a CLI command, or pipe prompt text to `ask` or
`exec`.

### Clipboard Paste

Clipboard and terminal paste behaviour is handled by your terminal and is not
part of the headless CLI contract.

### Quick Commands

Slash commands have been removed. Use the corresponding `diapason` subcommand;
run `diapason --help` to see available commands.

## Fullscreen Rendering

Fullscreen and alternate-screen rendering are retired. Headless command output
is line-oriented; `exec --json` emits newline-delimited JSON events.

### Fullscreen Navigation

There is no fullscreen view to navigate. Capture or page command output with
your terminal or shell tools.

### Transcript Review

Transcript review UI is retired. Use the persisted session store and headless
resume command to work with archived exec sessions; see
[session resume and forks](./commands.md#session-resume-and-forks).

### Mouse Capture, Copy, and tmux

Mouse capture, in-app copy, and TUI-specific tmux settings no longer apply. Use
terminal selection or redirect output as needed.

### Session Context Commands

The former `/continue`, `/resume`, and `/fork` controls are unavailable. For
headless exec sessions, use:

```bash
diapason exec resume SESSION_ID "Follow-up prompt"
diapason exec resume --last "Follow-up prompt"
diapason exec resume --fork SESSION_ID "Branch prompt"
```

`--last` selects the most recent eligible session in the current workspace. Add
`--fork` with `--last` to branch from that session. A follow-up prompt is
required. See the
[migration guide](../development/diapason-headless-migration.md#resume-a-headless-task).

## Scheduled Prompts And Reminders

Session-scoped reminder phrases in chat are retired. Use `diapason schedule`
for durable scheduled tasks; see the
[Scheduled Tasks guide](./scheduled-tasks.md).

## Vim Mode

Vim-style editing of chat prompts is retired. The `[ui].vim_mode` setting and
`/vim` command do not provide a headless workflow.

## Prompt Suggestions, Tasks, and Jobs

Interactive prompt suggestions and job pickers are retired. Use explicit CLI
commands for supported task and schedule operations.

## Active Run Steering

In-chat steering controls are retired. Provide the full task prompt to
`diapason exec`; cancellation and process signals follow the CLI contract in the
[migration guide](../development/diapason-headless-migration.md#authentication-and-interruption).

## PR Review Status

Use the headless review command to review a diff or selected files:

```bash
diapason review --last-diff
```

Run `diapason review --help` for other review targets and options.

## Planning Workflow Notes

The interactive `/plan` workflow is unavailable. Describe the desired plan in an
`exec` prompt, or use a project planning tool independently.

## Command History

The chat command history is retired. Use shell history for commands and the
session store for persisted exec history.

### Reverse Search with `Ctrl+R`

Reverse search applied to the retired chat composer. Use your shell's history
search for CLI commands.

## Background Bash Commands

The former interactive Bash panels are retired. Agent shell work runs through
the configured tools and policies during `diapason exec`.

### Running in the Background

Use `diapason schedule` for durable scheduled work. Background command
behaviour inside the chat interface is no longer available.

### Waiting for long-running command sessions

There is no TUI command-session panel. `exec` runs as a process; monitor its
standard output, standard error, exit status, and optional JSON event stream.

### Bash Mode with `!`

The `!` chat-input shortcut is retired. Run shell commands directly in your
shell, subject to your normal shell policy.

## Additional Resources

- [Command Reference](./commands.md)
- [Headless command migration](../development/diapason-headless-migration.md)
- [Command security model](../development/COMMAND_SECURITY_MODEL.md)
