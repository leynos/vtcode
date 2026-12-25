# diapason-commons

> Retained module guidance, originally written for VTCode and updated to
> Diapason naming. Current path policy supersedes older details: user config is
> XDG `config.toml` plus `AGENTS.md`, durable logs/audit/sessions use XDG
> state, workspace data defaults to configurable `.diapason/`, and legacy
> `.vtcode/` paths are never read.

[Root AGENTS.md](../../../AGENTS.md) | Shared traits and utilities. Zero
business logic — pure infrastructure.

## Module Groups

- Traits: `paths/`, `errors/`, `telemetry/`.
- Display: `ansi/`, `colors/`, `styling/`, `diff_preview/`, `color256_theme/`,
  `colour_policy/`; LLM: `llm/`.
- Filesystem: `fs/`, `paths/`, `diapason_paths/`, `diff/`, `diff_paths/`,
  `diapasongitignore/`, `workspace_snapshot/`; text: `tokens/`, `unicode/`,
  `sanitizer/`, `slug/`, `formatting/`.
- Async: `async_utils/`, `thread_safety/`; interjection: `interjection/`; UI
  protocol: `ui_protocol/` (including global activity state); other: `editor/`,
  `http/`, `project/`, `validation/`, `serde_helpers/`, `env_lock/`.

## Rules

- Re-export key types from `lib.rs`: `WorkspacePaths`, `TelemetrySink`,
  `ErrorFormatter`, `BackendKind`, etc.
- `reference.rs` provides in-memory test adapters: `StaticWorkspacePaths`,
  `MemoryTelemetry`, `MemoryErrorReporter`.
- `ui_protocol/` is a submodule, not a flat module.
- `anstyle_utils` gated behind `tui` feature.

## Gotchas

- `paths` has two containment tiers: lexical `ensure_path_within_workspace` and
  async symlink-resolving `ensure_path_within_workspace_resolved`;
  `workspace_relative_display` resolves existing candidates before lexical
  fallback so symlink escapes remain external. Downstream crates delegate here
  — do not fork the logic.
- `diapason_paths::DiapasonPaths` owns immutable global XDG/native resolution;
  `diapason_paths_migration::LegacyMigrator` owns retryable legacy scanning.
  Keep workspace-local `.diapason` paths in `paths` consumers; migration copies
  only regular files, never follows links, and reports per-item
  conflicts/failures. Preserve pre-XDG DotManager cache/state mappings,
  installer backoff cache names, canonical-over-legacy precedence, and
  `with_private_file_lock` for cross-process cache read-modify-write operations
  when extending migration.
- `retry` owns the canonical `RetryPolicy` and per-generation `RetryBackoff`
  (delay math, additive jitter, remembered provider floor). Reset backoff state
  at generation boundaries; provider minima must not be shortened by the local
  cap. diapason-core layers domain adapters on top.
- `error_category/` classifies LLM errors for retry —
  `is_retryable_llm_error_message()` is the key function;
  `classify_anyhow_error` → `ErrorCategory` is the single classifier for tool
  errors. `is_context_capacity_error` remains a separate, specific
  provider-request signal for bounded context recovery.
- `errors/` provides `MultiErrors<E>` — a reusable error collection type
  implementing the "error parameter" pattern for continuing work while
  collecting failures. Use it instead of ad-hoc `Vec<String>` or
  `Vec<ErrorEnum>` for batch/parallel operations where individual items can
  fail independently.
- `env_lock/` is macOS-specific env mutex — used by `diapason` binary, not by
  library crates; `startup_trace/` is an opt-in pre-tracing phase recorder whose
  `record_duration` calls must stay silent unless `DIAPASON_STARTUP_TRACE=1`;
  `sanitizer::StreamingSecretRedactor` carries a bounded suffix across pipe/PTY
  chunks, so use it for streamed spool writes.
- `utils/` contains `calculate_sha256()` used by `diapason-indexer`.
- `DiapasonPaths::open_private_append_file` opens a symlink-safe `0600`
  read/write append handle for private logs that also need seek/read access.
- `formatting/` owns the canonical middle-truncation helpers `truncate_middle`
  (head+tail, control chars sanitized) and `truncate_path_middle`
  (separator-aware, for path display). Downstream crates delegate here — do not
  re-implement per crate.
- `ui_protocol::SessionSurface` defaults to `Inline`; callers requiring
  alternate-screen detection must request `Auto` or `Alternate` explicitly.
  `diff::compute_diff` preserves CR, CRLF, and LF line records and derives hunk
  starts from the first represented record; downstream formatters own newline
  normalization and EOF markers.
- `ui_protocol::tool_summary` contains renderer-independent compact activity
  metadata; keep grouping/output boundaries independent of TUI/runtime types
  and out of `ThreadEvent`. `MessageMetadata.intent_id` is optional wire
  metadata for durable steering recovery; preserve it through message
  serialization.

## LLM usage semantics

`llm::usage::InputTokenSemantics` describes whether provider-reported
`prompt_tokens` includes cache-read and cache-write tokens. Use
`Usage::cache_hit_rate_for` when that distinction is known. Inclusive semantics
divides cache reads by the prompt count, with cache counts as a fallback when
the prompt count is zero. Exclusive semantics adds cache reads and writes to
the reported prompt count for the denominator. The convenience
`Usage::cache_hit_rate` retains inclusive semantics.
