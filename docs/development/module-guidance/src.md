# Diapason binary

[Root guidance](../../../AGENTS.md) applies to the CLI and ACP process. The
[migration guide](../diapason-headless-migration.md) describes commands,
retired options and the saved session contract.

## Entry points

- `main.rs` initializes hardening, diagnostics and opt-in startup timing.
  Parse retired commands and offline help before loading configuration. Use
  `main_helpers/` for tracing, colour policy and debug routing.
- `startup/` owns configuration, provider selection and workspace trust.
  Keep offline commands independent of provider credentials. Preserve security
  initialization for commands that can run tools. Trust prompts require a
  terminal. Never read an approval from ACP input.
- `cli/` selects a command or protocol adapter. Keep runtime behaviour in
  the workspace crates. Use `ThreadEvent` for lifecycle, tool and usage events.
  Emit a terminal outcome and drain the canonical sink on failure.
- `session/` owns saved task selection, provider overrides and primary
  agent resolution. Pin one archive ID before configuring debug routing. A fork
  copies history and uses an independent provider thread.
- `browser.rs` classifies external links for CLI approval.
  `webmcp_session.rs` pairs one prompt with a trusted exec session only in
  feature builds. The standalone server cannot accept turns.
- `codex_app_server/` handles the sidecar protocol. Preserve exact thread
  and turn matching. Keep approval responses separate from model output.
- `updater/` handles explicit CLI updates. Verify archive selection,
  checksums and extraction paths before replacement.
- `allocator.rs` selects the process allocator. Follow the
  [allocator decision](../diapason-allocator-decision.md) before changing
  defaults.

## Verification

Run the [offline replays](../../../scripts/acp-replay/README.md) to verify pipe
behaviour, approval, cancellation, recovery and durable sessions. The
[development setup](../DEVELOPMENT_SETUP.md) covers build prerequisites.
