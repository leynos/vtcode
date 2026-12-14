# diapason-application guidance

[Root guidance](../../../AGENTS.md) applies. This crate owns application values
and invariants shared by the runtime's policy and execution paths. Dependency
direction is inward: `diapason-core` and outer adapters may depend on this
crate; this crate must never depend on them. Keep protocol, provider, HTTP,
process, filesystem and renderer implementations outside it. Extend the scoped
graph/import ratchet when a real application slice moves here.
