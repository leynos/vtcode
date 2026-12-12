# diapason-acp guidance

[Root guidance](../../../AGENTS.md) applies. See
[crate README](README.md), [ACP integration](../../../docs/acp/ACP_INTEGRATION.md),
and
[module guidance](../../../docs/development/module-guidance/diapason-acp.md).

- ACP owns public protocol and session naming. Keep persisted filenames
  protocol-neutral or named `acp`; retain Zed-specific adapters and IDs.
- Preserve auth, workspace containment, session lifecycle, approval boundaries,
  and the `diapason-exec-events::ThreadEvent` runtime contract.
- ACP 2.0.0 uses SACP builder and handlers; `zed/agent/handlers.rs` is
  canonical. Tool RPCs and `block_task()` run only in `cx.spawn` tasks.
- Serialize `session/prompt` behind `SessionHandle::prompt_gate`, acquired in
  the spawned task after session lookup. Reset cancellation after acquisition.
  Observe `queued_prompts` before waiting and `wait_ms` after; never cap steers.
- Cancelled turns answer `Cancelled`, including cancellation during final
  checkpoint persistence. Persist visible cancelled drafts.
- A non-cancelled `EndTurn` needs assistant content; empty output and failed
  tools return sanitized `empty_response` or `tool_execution_failed`.
- Resolve provider keys with the configured `AuthCredentialsStoreMode`.
- Keep duplex prompt lifecycle tests deterministic, without sleeps.
