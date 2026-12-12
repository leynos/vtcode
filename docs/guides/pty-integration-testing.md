# PTY Integration Testing Guide

This guide shows how to exercise the portable-pty powered terminal path so you
can verify command execution and captured output in headless exec runs.

## Prerequisites

1. Install the project dependencies:

   ```bash
   rustup show # ensures the pinned toolchain is active
   ```

2. Export at least one supported API key before launching an exec task (Gemini,
   OpenAI, Anthropic). For example:

   ```bash
   export GEMINI_API_KEY="your_api_key"
   ```

3. Make sure you are in the repository root (`diapason/`).

## Automated Verification

Run the focused PTY smoke tests directly:

```bash
cargo nextest run --locked -p diapason-core --test pty_tests
```

The regression surface includes ANSI and carriage-return output, large output,
command errors, labelled stdout/stderr pipe results, and callback pressure. The
automated checks work offline and use the host compiler cache.

To execute the same checks plus external tool availability in one pass, use the
helper script:

```bash
scripts/test_pty_tools.sh
```

The script runs the PTY tests and prints the captured log if any PTY assertion
fails.

## Manual Headless Walkthrough

Run a task that exercises a PTY-backed command and inspect its event stream:

```bash
diapason exec --json "Run a short shell command that prints a progress line, then report its output and exit status"
```

Inspect the JSONL events on stdout and diagnostics on stderr. The TUI
transcript review and renderer-mode checks described in earlier versions of
this guide are retired.

## Troubleshooting

- **Timeouts** – Increase `command_timeout_seconds` in `config.toml` under
  `[pty]` if long-running commands exceed the default limit.
- **Terminal size issues** – Adjust `[pty]` `default_rows` and `default_cols` in
  `config.toml`, then relaunch the agent so the PTY environment variables
  reflect the new size.
- **Windows hosts** – No additional setup is required; `portable-pty` selects
  the ConPTY backend automatically when available.

The automated and manual checks exercise PTY command execution and captured
output without a terminal renderer.
