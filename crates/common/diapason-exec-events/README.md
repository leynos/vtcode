# diapason-exec-events

Structured execution telemetry event schema used across Diapason crates.

This crate exposes the serialized schema for thread lifecycle updates, command
execution results, and other timeline artefacts emitted by the agent runtime.
Downstream applications can deserialize these structures to drive dashboards,
logging, or auditing pipelines without depending on the full `diapason-core`
crate.

<!-- cargo-rdme start -->

Structured execution telemetry events shared across Diapason crates.

This crate exposes the serialized schema for thread lifecycle updates, command
execution results, and other timeline artefacts emitted by the automation
runtime. Downstream applications can deserialize these structures to drive
dashboards, logging, or auditing pipelines without depending on the full
`diapason-core` crate.

## Agent Trace Support

This crate implements the [Agent Trace](https://agent-trace.dev/) specification
for tracking AI-generated code attribution. See the `trace` module for details.

<!-- cargo-rdme end -->

## Modules

| Module       | Purpose                                                                   |
| ------------ | ------------------------------------------------------------------------- |
| `atif`       | ATIF trajectory format for agent execution traces                         |
| `projection` | Versioned, privacy-safe projection of `ThreadEvent` for telemetry         |
| `trace`      | [Agent Trace](https://agent-trace.dev/) attribution for AI-generated code |
| `json`       | JSON serialization/deserialization helpers (feature-gated)                |
| `schema`     | JSON Schema export via `schemars` (feature-gated)                         |

## Privacy-safe telemetry projection

`projection::ThreadEventProjection` creates a versioned export record from a
canonical `ThreadEvent` and explicit host-supplied `ProjectionContext`. The
context carries a typed UUID, per-process sequence, event and observation
timestamps, and `EvidenceProvenance`.

The event payload contains only the static `ThreadEvent` and
`ThreadItemDetails` discriminants, typed token usage counts, and numeric
durations present on permission and harness events. It excludes all free text,
source thread/session/turn/item identifiers, tool names, paths, arguments,
results, error messages, decisions, costs, and other event-specific values. It
copies `Usage` counts without combining cached or cache-creation subsets; the
preflight prompt `TokenBreakdown` is excluded. The observation UUID comes only
from the explicit host context. Projection schema versioning is independent from
`EVENT_SCHEMA_VERSION`.

The feature-gated `LogEmitter`, `TracingEmitter`, and `OtelEmitter` use the
same content-free payload allowlist but do not have host metadata; use
`ThreadEventProjection` when a complete record is needed.

## Public entrypoints

- `VersionedThreadEvent` — schema-versioned event wrapper
- `ThreadEvent` — concrete event enum (started, completed, item updates, turn
  lifecycle, plan approval lifecycle, …)
- `EVENT_SCHEMA_VERSION` — current schema version (`"0.12.0"`)
- `EventEmitter` trait — sink for processing events

## Usage

```rust,ignore
use diapason_exec_events::{ThreadEvent, VersionedThreadEvent, EVENT_SCHEMA_VERSION};

let event = ThreadEvent::ThreadStarted(/* … */);
let versioned = VersionedThreadEvent::new(event);
assert_eq!(versioned.schema_version, EVENT_SCHEMA_VERSION);

let json = serde_json::to_string(&versioned)?;
```

## Feature flags

| Flag                   | Description                              |
| ---------------------- | ---------------------------------------- |
| `serde-json` (default) | JSON helpers in the `json` module        |
| `telemetry-tracing`    | `TracingEmitter` for the `tracing` crate |
| `telemetry-log`        | `LogEmitter` for the `log` crate         |
| `telemetry-otel`       | Content-free `OtelEmitter` spans         |
| `schema-export`        | JSON Schema generation via `schemars`    |

## API reference

See [docs.rs/diapason-exec-events](https://docs.rs/diapason-exec-events).
