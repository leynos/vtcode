# ACP Runtime

This guide describes the implementation boundaries behind the
[Zed ACP integration](../guides/zed-acp.md). The ACP crate owns protocol
translation and session orchestration; reusable agent behaviour remains in
`diapason-core`, and provider transport and custom-provider admission remain in
`diapason-llm`.

## Boundaries and request flow

- `diapason-acp/src/zed/` owns SACP request and notification handlers, the
  `ZedAgent` adapter, client updates, ACP tool authorization, and conversion of
  core task events into ACP messages. Keep ACP schema types and wire-specific
  conventions at this boundary.
- `diapason-core` owns the agent loop, tool execution and task/sub-agent state.
  Its progress observer reports protocol-neutral status snapshots; it does not
  send ACP notifications.
- `diapason-llm` owns provider interfaces and the custom-provider router. The
  router enforces the configured per-provider request limit once, so ACP and
  child-agent calls routed through the same configured provider share permits.
  ACP's provider runtime supplies cancellation, retry, deadline, and telemetry
  policy without taking a second permit.

When changing a contract, keep translation at the adapter and preserve shared
core/provider behaviour for non-ACP callers. The crate-specific rules are in
[`diapason-acp/AGENTS.md`](../../crates/codegen/diapason-acp/AGENTS.md),
[`diapason-core/AGENTS.md`](../../crates/codegen/diapason-core/AGENTS.md), and
[`diapason-llm/AGENTS.md`](../../crates/codegen/diapason-llm/AGENTS.md).

## Session workspace and durability

`session/new` requires an absolute client-selected `cwd`; ACP canonicalizes and
validates it before constructing session state. The server launch workspace is
allowed by default, with additional absolute roots configured through
`[acp.zed].allowed_workspace_roots`. Requested workspaces must fall beneath an
allowed root; filesystem roots and the home directory are rejected. The same
policy validates list, load and resume requests before workspace trust is
persisted. Each session's canonical workspace scopes its local tools, MCP
configuration, prompt context, sub-agents, compaction artefacts and archive
metadata. Do not substitute the server launch directory when the requested
workspace is invalid.

Durable session archives are controlled by `[history].persistence` and
`max_bytes`, and live under `$DIAPASON_SESSION_DIR` or the configured Diapason
data directory's `sessions/`. Checkpoints preserve user messages, assistant
tool requests, tool results, completed responses and incomplete streamed turns.
Archive metadata also carries bounded opaque ACP metadata from `session/new` and
`session/prompt`. `session/list` discovers persisted sessions and filters by
workspace when the client supplies `cwd`; `session/load` and `session/resume`
restore a session by its exact identifier, including its checkpointed
conversation. With `history.persistence = "none"`, archives and discovery are
disabled and sessions are process-local.

Compaction history under `<workspace>/.diapason/history/` is a separate store,
controlled by `[context.dynamic]`; it supports summarization but is not a
resumable ACP archive. ACP tool audit output is a third, independent store.
Changing one store's configuration does not enable or disable the others.

## Interrupted tool recovery

A turn can end after the model emits tool calls but before every call has a
terminal result, for example when the process exits or an archive is resumed
mid-round. ACP closes that gap with a write-ahead protocol instead of replaying
mutating tools:

- Before executing a tool round, ACP appends an incomplete result placeholder
  for every call and requires a durable checkpoint. If that checkpoint fails,
  the prompt fails and no tool runs.
- After execution, ACP replaces the placeholders with terminal results and
  checkpoints again, so a resumed archive never observes an unresolved batch.
- `session/load` and `session/resume` repair legacy archives by inserting an
  explicit incomplete result before later messages, then checkpoint the
  repaired history before the session becomes visible. The repair records that
  the call was not replayed and tells the model to verify workspace state
  before resubmitting.
- A repair that only relocates a uniquely attributable late result changes
  message order, so it is persisted and checkpointed exactly like a repair that
  inserts a placeholder.
- History with duplicate or otherwise ambiguous terminal results is rejected
  rather than guessed at. The archive is left untouched and the session does
  not become resumable. A compacted history whose retained prefix begins with
  Tool results is not ambiguous: only front trimming can produce that shape,
  and providers strip orphan tool blocks at serialization, so it resumes. Every
  duplicate, mismatched, or orphan result inside the retained history is still
  rejected.
- `write_stdin` reports partial state when the session is lost after the input
  write, because the bytes may already have been consumed. A pre-write
  resolution failure and a poll or wait failure do not.

Recovery never executes a tool a second time. Related failures carry typed
outcomes. A `write_stdin` continuation whose session is already gone before the
input is written becomes a non-retryable resource-not-found error with no
partial-state claim. If the session is lost after the input was delivered, the
same non-retryable classification reports `input_delivered: true` and
`partial_state_possible: true`, because the bytes may already have been
consumed. A checkpoint failure is logged with its operation and error category
before the prompt is rejected. Prompt admission remains single-turn, so a
concurrent prompt is rejected without mutating history.

Focused verification:

```sh
cargo nextest run -p diapason-acp attaching_legacy_archive_repairs_without_replaying_mutating_call
cargo nextest run -p diapason-core stale_write_stdin_modes_are_resource_not_found_without_partial_state
```

### Recovery observability

`metrics::tool_recovery_metrics` counts recovery events in bounded,
fixed-variant counters: staged calls, replaced calls, interrupted calls,
relocated results, repaired archives, ambiguous histories, concurrent prompt
rejections, stale `write_stdin` requests, checkpoint failures, and
`duplicate_tool_call_batch` for a provider batch rejected before staging. The
snapshot appears as `tool_recovery` in the metrics summary JSON and as
`diapason_tool_recovery_total{event=...}` in the Prometheus export.

Every label is a fixed event variant. Session identifiers, tool-call
identifiers, tool names, and tool output never become a metric label or an
exported metric value, so a session can export the snapshot without leaking
which tools it invoked or what they returned. Adding a dimension means adding
an enum variant and its `as_str` arm; a free-form string label is not
acceptable.

Structured recovery logs are deliberately wider than the metric labels, and
their extra fields are bounded. A recovery record carries the session
identifier and a fixed `tool_recovery_outcome` category. That category is a
separate fixed set of log values, not a `ToolRecoveryEvent` variant or an
`as_str` label: ACP records use `placeholders_staged`, `results_replaced`,
`execution_interrupted` and `ambiguous_history_rejected`, while the core
stale-session classification uses `exec_session_lost_after_input`,
`exec_session_writer_closed` and `stale_exec_session_rejected`. Only those
stale-session records also carry the tool name, drawn from the fixed tool
vocabulary; ACP tool-round records carry the call and loop counts instead. Tool
arguments, tool output, and prompt text are never recorded, so a log record
identifies which session recovered and which bounded cause applied without
reproducing conversation content.

## Providers

For custom-provider configuration and defaults, see
[Custom Provider Request Policy](./CUSTOM_PROVIDER_REQUEST_POLICY.md). Its
admission limit is shared by requests routed through the same configured
provider in one process, including ACP and child-agent requests. Waiting is
bounded by `queue_timeout_seconds`; cancellation applies while queued, during
retry backoff, and during an active request.

Retry is bounded exponential backoff with optional jitter. Only transient
failures before visible text or reasoning may be retried; a failure after
visible stream output is returned without replaying content and the incomplete
assistant response is checkpointed. When retries are exhausted after a stream
ends before a completion event without visible output, the turn reports
`empty_response`. Connection, first-token, inter-token idle, and
total-generation deadlines are configured independently. First-token and idle
limits apply to streaming calls; connection and total-generation limits also
cover buffered calls. A value of zero disables its deadline.

Provider request metrics omit provider-name labels. The shared custom-provider
admission router records current queue depth, in-flight permits, cumulative
queue wait time, and timeout count across ACP and child-agent requests, so user
configured provider names cannot create unbounded metric series.

`provider_error_code` is likewise bounded. `LLMErrorMetadata` is deserializable
and its `code` is free-form, so the warning records a code only when it appears
in the fixed allowlist, and reports `other` for anything else. ACP timeout
codes are reported through `provider_timeout_phase` instead.

### Provider rate limits and retry floors

Provider quota headers become typed `RateLimitMetadata` in `diapason-llm`
rather than free-form diagnostics. Custom providers map response header names
under `[custom_providers.rate_limit_headers]`, and known provider names supply
their provider-specific defaults. Mapping precedence, provider vocabulary, and
malformed-value handling are in the
[provider rate-limit header reference](./provider-rate-limit-headers.md); the
user-facing configuration is in the
[rate-limit guide](../user-guide/provider-rate-limits.md).

Numeric `Retry-After` values and configured reset intervals produce a retry
floor. The decision delay is the larger of the ordinary exponential backoff and
a second exponential curve whose base is the larger of the provider minimum and
the policy's initial delay. The provider curve grows with the same multiplier
and is not reduced by the local maximum backoff, so it is a floor that keeps
climbing rather than a fixed wait. With a one-second initial delay, a
ten-second local cap, and a fifteen-second provider minimum, the first retry
waits fifteen seconds and the second waits thirty. `RetryBackoff` owns that
floor for one logical retry generation. It retains the largest provider minimum
seen so far across later failures that omit the header, and resets at the start
of the next generation, including the next tool-loop segment. Jitter can
lengthen a wait but never shorten the floor, and the local maximum backoff
cannot undercut it.

An absolute HTTP date raises the current wait only. Later attempts do not
retain it as an exponential floor. Absolute `Retry-After` HTTP dates are
meaningful only relative to the instant the failure was observed, so retry
decisions take an explicit observation time.
`RetryPolicyCoreExt::decision_for_llm_error_at` and
`decision_for_llm_error_with_backoff_at` accept a `SystemTime` or
`LlmRetryAttempt`, and `DiapasonError::from_llm_error_at` converts with the
same instant. The clock-free compatibility adapters (`decision_for_llm_error`,
`decision_for_anyhow`, and `From<LLMError> for DiapasonError`) honour numeric
deltas and configured reset intervals but ignore absolute dates: reading the
wall clock inside a decision would classify the same error differently across
calls. New code at a boundary that knows the observation time must use the
explicit-time method. In the ACP provider path that instant arrives through
`RetryObservationClock`, a `Fn() -> SystemTime` seam threaded through
`RetryRequest` and the buffered and streaming attempt helpers, so a retry
decision and the failure telemetry recorded for it read the same observation
time, and tests can supply a fixed one.

ACP projects the same metadata twice. The warning notice carries the retry
instruction and configured quota values in `_meta.lody.notice`; the optional
push-only `_lody/rate_limits/update` notification carries a snapshot with a
stable `limitId`, provider/model scope, and bounded utilization. Neither path
infers an account identity, a quota query API, or a reset time from
`Retry-After`. Failures to deliver either notification are counted by the
bounded `diapason.acp.rate_limit_notification_failure_total` metric, tagged by
provider class and notification operation, and never logged with a provider
name or response body. The class tag is `ProviderClass` — `Builtin`, `Custom`,
or `Unknown`, resolved once from the configured provider name — so an arbitrary
provider name never becomes an open metric tag.

## MCP, tools and audit

ACP initializes the session's enabled MCP providers before the first prompt, so
their direct proxy tools can be included in the initial model catalogue. The
same provider allowlists and MCP security checks used by interactive sessions
apply. The ACP primary agent's tool permissions also constrain which tools are
exposed and executable. MCP connections belong to the session that declares
them; sub-agents do not inherit them implicitly. Local tool toggles are
configured under `[acp.zed.tools]`; workspace tool policy still applies, and
client-provided filesystem capabilities and permission requests remain part of
the ACP authorization path. See the
[MCP integration guide](../guides/mcp-integration.md) and the user-facing
[ACP setup and permission guide](../guides/zed-acp.md).

The append-only JSONL audit sink is opt-in through `[acp.audit].enabled` and
`[acp.audit].path`. It records tool invocation metadata, status, timing and
hashes, not conversation text, raw arguments, or tool result bodies. It is a
security audit trail, not session history or a source for resume/compaction.

## Diagnostics privacy

The repaired ACP failure boundaries — the `list_files` tool boundary and
optional-component setup — publish a fixed message and bounded fields:
`operation`, `component`, `outcome`, `error_category`, and, for suppressed
failures, `error_chain_depth`. Their client-facing failures are short fixed
messages that do not embed workspace paths, command text, environment values,
or tool payloads. That guarantee is scoped to those boundaries; it is not a
repository-wide claim that every ACP client response is detail-free. Any
surface that turns a failure into a client error — REST error bodies as well as
logs — needs the same treatment; sanitizing only the log line still leaks.

Provider incomplete-turn notices use the same bounded projection. The notice
and the incomplete assistant message carry a fixed failure category and, when
the provider supplied one, the HTTP status; the provider's message, response
body, and request identifiers are never rendered into the client-visible text.
There is no provider text to strip, so the notice does not rely on ANSI
stripping as a privacy control.

At every repaired ACP failure boundary the originating error never reaches the
operator-visible record at any level. `log_suppressed_error` emits the fixed
`operation` and `error_category`, the outer message size as `error_bytes`, and
`detail_correlation`, a deterministic, truncated SHA-256 digest of the source
chain. No part of the error's rendering is written to a log, because no
redaction of free text can be shown to remove provider payloads, hook output,
workspace paths, transport URLs, secrets, or personal data. Operators keep the
closed-set category, the byte count, and a stable key that groups repeated
identical failures across sessions and restarts. Severity suppression is not
redaction, so untrusted detail is absent from the values each record renders at
every level, not merely from the `warn`/`info` line.

## Property-model limits

The ACP lease, session-activity, and cancellation models are sequential
reference models. They check that each operation's bookkeeping matches an
independent model, and they drive the production acquire, release, drop, close,
and notification paths rather than assigning lifecycle state directly. They say
nothing about concurrent interleavings: passing them is not evidence that
simultaneous acquisition, release, and shutdown are safe.

Notification regressions need a waiter that is registered before the final
departure. A waiter created afterwards completes from the counter alone and
therefore does not detect a missing final-guard notification.

## Subagent controller and task updates

`diapason-core` publishes protocol-neutral sub-agent and background-process
status snapshots through `SubagentProgressObserver`. The ACP adapter owns all
protocol projection.

### Session-scoped controller resolution

A session resolves its own `SubagentController` from its `SessionHandle`. If
none is available, management requests return
`subagent_management_unavailable`. Management operations walk the root
controller and every reachable descendant controller, so a session can list,
cancel, or read output for any task it owns, including grandchildren. A session
lists and manipulates only tasks it owns: child agents are selected through
their `parent_thread_id` chain, while managed background records are selected
by their explicit `owner_session_id`. A task id outside that owned set and an
id that does not exist both return the same `unknown_task` error, so the
boundary does not disclose another session's tasks.

The pieces that carry that contract:

- `SubagentController::new_with_background_owner` scopes a controller to one
  persisted background owner, so a session cannot load or restore another
  session's background records. The CLI keeps `new` and its restore-all
  behaviour.
- `SubagentController::attach_child_controller` attaches a child run's
  controller so grandchildren stay reachable across resumes; it fails closed
  for a child this controller does not track. `descendant_controllers` walks
  that attached tree, deduplicated by allocation so a re-parented controller
  cannot form a cycle.
- `SubagentController::background_output_tail` is the domain-shaped output
  reader. It serves the live exec session while it exists and falls back to the
  recorded transcript or archive once that session is gone, taking an
  already-validated line bound rather than a transport default.
- `ToolRegistry::with_subagent_controller` hands a session's own controller to
  the `agent` tool. A detached view with `None` fails closed, so a session
  without a controller cannot execute through a shared, ownerless controller.

### Background output reader

`diapason_core::subagents::BackgroundOutputReader` is the injection point for
background output storage access. The trait's input is a `BackgroundTaskRef`,
not the whole `BackgroundSubprocessEntry`. Only the reference's `id` is public,
and the controller builds it from the live record it already holds with
`BackgroundTaskRef::from_entry`. The exec-session identifier and the recorded
transcript and archive paths travel in the reference's crate-private source, so
the default adapter derives those handles itself while an adapter outside the
crate serves output from the task identity alone. The persisted ledger copy can
lag the running task, which is why the adapter is not handed a ledger lookup
and does not re-read the ledger per poll. `read_output` returns a domain result:
`BackgroundOutput::Live`, `BackgroundOutput::Archived`, or
`BackgroundOutput::NotReady`. The reader owns storage access, exec-session
error classification and archive-path selection. It does not bound output,
enforce a transport limit, or validate, because those are the caller's policy.
The default adapter, `ExecSessionOutputReader`, reads through the workspace
`ExecSessionManager` and the session archive loader.

A controller receives the reader through
`SubagentControllerConfig.output_reader: Option<Arc<dyn BackgroundOutputReader>>`
and resolves it once at construction. `None` keeps the default adapter, so a
caller that does not care about storage leaves the field `None`. An embedder
that serves background output from another store injects its own reader
instead. The default adapter treats a not-ready live session and a missing exec
session, identified by the typed `ExecSessionNotFound` cause, as archive
fallback. Any other live-read fault is returned as
`BackgroundOutputError::Live` rather than masked, so an environmental fault is
not reported as an exited process. A failed archive read is returned as
`BackgroundOutputError::Archived`.

`background_output_tail` applies the line bound to whichever output the reader
returns and fails with the target in its context on any read fault. The bounded
preview in a background snapshot follows the same rule: a failed live or
archive read fails the snapshot with the target in its context. An empty
preview is returned for `BackgroundOutput::NotReady`, which means the task has
not written output yet, and for a live or archived output that is itself empty;
a client therefore cannot tell "no output yet" from "no output" by the preview
string alone. Only a read fault is treated as unavailable output.

### Lock scope and ledger persistence

Two controller-level exclusions are design boundaries, not incidental statics.
`SubagentLockScope` owns the adoption mutex, which serializes subtree grafting
and child-id allocation, and the persistence mutex, which serializes
background-ledger saves. `SubagentControllerConfig.lock_scope` injects a scope,
and a child controller inherits its parent's, so one tree excludes itself. An
unscoped controller resolves to the process-global `default_lock_scope()`, so a
production caller that leaves the field `None` keeps the former cross-tree
exclusion. An injected scope is isolated, and an adoption that would join
controllers bound to different scopes is rejected.

Ledger persistence is a merge under two locks. A save holds the tree's
persistence mutex and then the workspace ledger's advisory `flock` on
`.diapason/state/background_subagents.lock`, retried with async backoff under a
10 s deadline, so two Diapason processes sharing a workspace cannot each write
a snapshot that discards the other's record. Record ids are owner-scoped:
`background_record_id_for_owner` appends a percent-encoded `@owner` suffix. An
owner-scoped save canonicalizes ids, keeps the copy with the newest
`updated_at`, removes the records its owner dropped, and carries other owners'
records verbatim. A persisted cancellation of an exec session outranks a later
refresh of the same launch, so a stale copy cannot resurrect a stopped task.
This is the deliberate merge policy, not a best-effort save.

Both decisions are recorded in the
[Decision log](../execplans/acp-lody-task-lifecycle-negotiation.md#decision-log)
entry dated 2026-11-19.

### Lifecycle projection

Each snapshot is projected into a standard ACP `session/update`. The first
update for a task is a tool call with id `task:<taskId>`; later updates are
tool-call updates for that same id. The standard `title`, `kind` (`think`),
`status`, and `content` fields carry the task state, and `_meta.lody.task`
carries the Lody snapshot: `version`, `taskId`, `kind`, `status`, `description`,
`actor`, start and end times, and optional `summary` or `error`. Queued
sub-agents and starting background processes report `pending`; running work
reports `in_progress`; completion, failure, closure, stop, or error reports the
corresponding terminal status. The adapter filters updates by parent session,
drops a superseded revision by the controller-assigned lifecycle revision, and
replays still-active tasks when the observer is registered. The revision is the
ordering key, not `updated_at`: the controller stamps both when it records a
change, so two transitions in one tick share the timestamp, while the revision
is allocated under the state lock that captured the snapshot and is therefore a
total order over captures.

Forwarding is best-effort. Live observers publish with a bounded, non-blocking
send, so if the lifecycle queue is full the snapshot is dropped rather than
delaying the producer. A drop is counted under the `full` queue-drop category,
alongside the `closed` category used once the receiver is gone, so the loss is
visible in metrics but not retried. A client therefore cannot treat the update
stream as a complete log: after a gap, or on first attach, it reconciles by
listing its tasks with `_lody/subagents/list`. That response is a snapshot
taken when the request is served, and neither it nor the `session/update`
projection carries the lifecycle revision, so a client cannot order the
snapshot against updates it has already applied. A list row must therefore not
resurrect a task for which the client has already applied a terminal lifecycle
update that arrived after the list request started: keep the terminal state and
ignore the stale active row. The controller's internal revision ordering still
drops superseded deliveries; it is not a substitute for this client-side rule.

The attach-time replay of still-active tasks waits for room instead of
dropping, but it shares that same bounded queue. While the replay waits for, or
occupies, a slot, a live transition published in the same window can still be
refused under `full`, and that transition may be a task's terminal state. The
task then stays shown as active until the client reconciles by listing. The
shared revision ordering keeps every delivered state ordered—a replayed
snapshot carries the base revision reserved before the observer was
registered—so the residual case is a delivery gap, not a reordering.

### Management RPCs

When management is advertised, `_lody/subagents/list`,
`_lody/subagents/cancel`, and `_lody/subagents/output` accept a `sessionId`
plus their operation fields. `list` accepts `activeOnly` and reports each
active background record's liveness from the exec-session manager. Listing is a
pure query: it overlays liveness on the returned projection only, so it never
reconciles, respawns, publishes a lifecycle update, or persists state, and a
read cannot restart work. `cancel` closes a child agent or force-cancels a
background record. `output` returns a bounded tail: `tail` defaults to 200
lines, and the ACP adapter rejects values above its 10,000-line transport bound
with `invalid_tail`. Output is a pure read for both task kinds: a foreground
child is served from its in-memory snapshot, and a background task is served
from its live exec session, falling back to the recorded transcript or archive
once that session is gone. The handler never refreshes the controller, so a
read cannot advance lifecycle state, respawn an exited process, or fail because
of an unrelated record. Each request re-resolves the session's controller tree.

All three requests are counted under `diapason_acp_management_requests_*`,
including the `list` and `output` queries, because the counters measure use of
the management surface rather than state mutation. The counting, the
`acp_lody_subagent_management` span and the bounded failure log live in the
observation decorator `observe_management_request` in
`lody_management/observability.rs`, which takes the `MetricsCollector` as an
explicit parameter. `handle_lody_subagent_management` resolves the collector
once, wraps a private router that only parses parameters and dispatches
methods, and leaves the query helpers `list_subagents` and `subagent_output`
with no telemetry of their own, so they record nothing when called directly.
Purity of the query path is therefore a property of where the instrumentation
sits, not of the counters being excluded.

The counters are readable through `ToolRegistry::metrics_collector()` and
render through `MetricsCollector::export_prometheus()`. The running
`diapason acp` process has no scrapeable endpoint or metrics command yet;
adding one is tracked as
[issue #199](https://github.com/leynos/vtcode/issues/199).

### Usage publication

ACP sends `_lody/session/usage_update` with `sessionId`, `usage` and
`modelUsage` after a response containing provider usage. The server advertises
`result.agentCapabilities._meta.lody.usage` with `version: 1` by default. A
client can request version 2 by setting
`clientCapabilities._meta.lody.usage.version` to the number `2` during
`initialize`. Read the returned version before processing updates.

`PublicationClock` supplies monotonic instants used to time ACP transport sends.
`PublicationRecorder` records send attempts and failures for a publication
boundary. Production wiring uses the process clock and recorder; tests inject a
stepped clock and an isolated recorder to assert exact durations and counter
changes. Prompt usage snapshots share a per-prompt scope identifier;
`UsageScopeSource` creates it at prompt initialization, allowing tests to
assert a fixed identifier without changing the wire contract.

For version 1, keep the latest snapshot for each prompt. It includes all
reported responses so far, with per-model totals in `modelUsage`. For example,
if two calls report 10 and 7 input tokens, the snapshots contain 10 and 17.
Persist 17 at the end of the prompt. Adding the snapshots would count the first
call twice.

For version 2, add the per-response deltas instead. The same calls send 10 and
7. Both versions omit notifications for responses without usage data.

Version 1 includes reasoning in `outputTokens`. Version 2 separates visible
`outputTokens` from `reasoningOutputTokens`.

`publish_lody_usage` answers two different questions with two different models,
and `publication_profile` keeps them apart. The **served** model — named by the
response, falling back to the session model when the response names none —
decides `modelUsage` attribution, pricing, and the context window, because
those describe the model that produced the counts. The **routed** model — the
one the session asked for — decides `inputTokens` semantics only, because that
is a property of the backend the request was sent to. For a configured custom
provider, `usage_profile` layers the exact model profile over the provider
defaults for each lookup, and `api_format` picks the input semantics; otherwise
the built-in model catalogue supplies what it knows.

Keep the two lookups separate. A router may answer with a dated snapshot or an
alias that is not a configured profile key, so the served lookup can fall back
to the provider default. Resolving input semantics from that fallback would
misreport whether `inputTokens` already includes the cached tokens: an
Anthropic Messages backend reports them separately, while an OpenAI-compatible
one does not. Do not infer cache accounting from the served alias, and do not
price the routed name when the response says another model answered.

The delta carries `inputTokens`, `outputTokens`, `cacheReadInputTokens`, and,
when the provider reports it, `cacheCreationInputTokens`. `inputTokens` is the
full prompt count and already contains the cached tokens counted separately.
Reasoning tokens are reported in `reasoningOutputTokens` and subtracted from
`outputTokens`, so the two fields describe disjoint token sets. `contextWindow`
comes from the resolved profile. Cost is published as `costUSD` only when the
profile supplies both input and output rates. For the user-facing contract, see
[ACP usage, compaction, and subagents](../users-guide.md#acp-usage-compaction-and-subagents);
the wire shape is in the [ACP integration guide](../acp/ACP_INTEGRATION.md).

Custom providers opt in to streamed usage with `supports_stream_usage` in their
provider defaults or model profile. The OpenAI-compatible provider requests
usage from the stream only for native OpenAI (with no provider key override) or
when the resolved profile sets it, so a provider that does not declare support
is never asked.

### Task tracker plans

The model-facing `task_tracker` tool remains implemented by core. The ACP
adapter converts each successful checklist result to a standard ACP plan
update, retaining tracker metadata under `_meta.diapason.taskTracker`. Checklist
`in_progress` and `completed` map to the corresponding ACP entry states;
blocked items are pending and marked `[blocked]`. On `session/load`,
`session/resume`, and a later prompt, ACP reads the persisted tracker state and
re-emits the plan. Replay sends a plan update only: it does not fabricate a
model-visible tool call or repeat a tool side effect.

## Compaction activity and failure reporting

Automatic compaction publishes a paired activity over standard ACP session
updates. `lody_activity::CompactionActivity` projects a started `tool_call` and
a terminal `tool_call_update`, both carrying `_meta.lody.activity` with
`kind = "context_compaction"`. The terminal update sets `status = failed` when
a failure category is present; otherwise it reports `completed`, with
`compacted` distinguishing a reduction from a no-op. Failures carry a
`failureReason` drawn from a closed set: `cancelled`, `timeout`,
`admission_budget`, `pre_compact_hook`, or `provider`.

`diapason-exec-events::ThreadEvent` remains the authoritative runtime event
contract, including its compaction boundary events. The ACP activity is a
client projection of that runtime outcome, not a parallel event type: keep new
compaction facts in the core event contract and translate them at the adapter.

`CompactionActivitySource` supplies activity identifiers and timestamps.
`CompactionRecorder` records bounded process-local counters. The runtime
injects both so activity tests can use fixed identifiers and times, and metric
tests can use isolated recorders.

`compaction::failure::CompactionFailure` keeps the closed-set category separate
from any untrusted provider or hook detail, and deliberately does not retain
that detail's text: provider, hook, and admission errors are reduced to their
category before they reach a client or a log. Its `Display` and its error chain
both render only a fixed, client-safe message, so neither `failureReason` nor
the suppressed-failure record from `log_suppressed_compaction_failure` can leak
a provider payload, workspace path, hook script, or archive name.

What survives is a bounded `FailureDetail`: the byte length of the source
error's outer message and a truncated digest of its full chain. The compaction
reporter emits those fields on its debug and warning records when the failure
has one, and omits both when it does not. A provider or `PreCompact` hook
failure carries one, because it discarded a source error; a bare-category
failure — `cancelled`, `timeout`, `admission_budget`, or provider admission
that never started — reports its category alone. The omitted fields are absent,
not zero: a record with no `error_bytes` says the category needed no
correlation aid, not that the discarded error was empty. Provider and model
span and log fields are likewise recorded as
`provider_correlation`/`model_correlation` digests with their byte lengths,
because those identifiers come from provider implementations and configuration
and their content is not bounded or trusted.

Bounded, process-local counters accumulate across compaction attempts:
`started`, `compacted`, `no_change`, `failed`, `cancelled`, `elapsed_ms_total`,
and `elapsed_ms_max`. Read them with
`diapason_acp::metrics::compaction_metrics()`; the snapshot is cumulative and
never reset, and `cancelled` is a subset of `failed`. The fields are loaded
from separate atomics, so a snapshot can reflect slightly different instants;
the snapshot loads `cancelled` first and clamps `failed` to at least
`cancelled`, so the subset relationship holds in every snapshot. Cardinality is
fixed by construction: no session, provider, model, or path value is recorded.
Spans and logs correlate attempts with `session_correlation`, a deterministic,
truncated SHA-256 digest, never the raw session identifier.

The two ACP send boundaries that publish activity to a client are counted the
same way. `diapason_acp::metrics::notice_metrics()` reports `attempts` and
`failures` for provider rate-limit notices, and
`diapason_acp::metrics::compaction_update_metrics()` reports them for
compaction activity updates. `failures` is a subset of `attempts`. A notice
that is never built, and a serialization failure that never reaches the
transport, are not attempts and move neither counter. The two counters are
loaded independently, so a snapshot can reflect slightly different instants;
`attempts` is clamped to at least `failures` so the subset claim holds in every
snapshot. Each send runs inside a span carrying the fixed `operation` and
`stage`, the bounded `session_correlation`, and the `outcome` and `elapsed_ms`
recorded when the send returns. The span and the counters describe the local
send outcome only: a rejected send is a failure, while an accepted send is an
attempt with no confirmation that the client applied the update. Local send
failures are measurable, but the counters do not confirm client receipt, and a
client that stops reading can remain undetected.

## Retry notices

Provider retry orchestration reports attempt failures through the narrow
`AttemptFailureSink` port rather than through ACP types. The buffered
generation path constructs a `RateLimitNoticeSink`, the ACP adapter that
implements the port, and attaches it to the `RetryRequest` that
`generate_with_retry` consumes; the streaming path calls
`publish_rate_limit_notice_with_context` directly. The adapter turns a
classified retryable or terminal rate limit into a session-info notice carrying
`_meta.lody.notice`. The HTTP status and the `Retry-After` value are reported
only when the provider supplied them. The retry delay is a separate fact: it is
reported only when `RetryPolicy::decision_for_category` chose to schedule
another attempt, and the notice says when no further automatic retry is
scheduled. A delivery failure logs the fixed `operation`, `stage`, and
`error_category`, the session correlation key, the error rendering's byte
length as `error_bytes`, and `detail_correlation`, a deterministic truncated
SHA-256 digest of that rendering. The rendering itself and the raw session
identifier stay out of the log; the digest correlates repeated failures and is
not a secrecy boundary. It is a presentation adapter, not the JSON-RPC
transport: it neither retries the request nor changes retry policy.

## Crate conventions and gotchas

Module map: `capabilities/` protocol negotiation, `client/` deprecated legacy
client, `client_v2/` current client, `discovery/` agent registry, `session/`
session lifecycle, `transport/` stdio transport, `jsonrpc/` JSON-RPC types,
`tooling/` tool adapters, `zed/` Zed adapter, `workspace/` workspace helpers,
`permissions/` permission flow, `reports/` reporting, and `error/` `AcpError`.
Within `zed/agent/handlers/prompt/`, `entry.rs` owns admission, the prompt
gate, and scheduling metrics, `input.rs` prepares a turn, `streaming/` and
`buffered.rs` drive providers, `cancelled.rs` commits cancellation, `finish.rs`
owns failure finalization, `checkpoint.rs` owns durability boundaries,
`outcome.rs` classifies finished prompts, and `output.rs` tracks assistant
output visible to the client.

A queued `session/prompt` reports `queued_prompts` before it waits and
`wait_ms` after it acquires `SessionHandle::prompt_gate`, so a turn stalled on
the gate is observable while it is stalled. Neither event rejects a steer: ACP
permits them, and the gate only serializes. Tests that must order a steer
against `session/cancel` poll `SessionHandle::prompt_gate_waiter_count` until
the steer is queued, instead of relying on sleeps.

`zed/agent/handlers.rs` is the canonical SACP handler wiring;
`zed/connection.rs` wraps `ConnectionTo<Client>`. `ZedAgent::new` attaches and
refreshes parent MCP providers before snapshotting model tools. `AcpClientV2`
is the current client API (`AcpClient` is deprecated since 0.60.x), and
`StandardAcpAdapter` / `ZedAcpAdapter` in `zed/` bridge protocol to Zed.
`register_acp_connection()` is a process-global
`OnceLock<Arc<ConnectionHandle>>`; call it once from the host protocol after
the SACP `connect_with` closure receives the `cx`. The `acp` module in
`diapason-core` is a compatibility facade; canonical code lives in this crate.

- Update `PROTOCOL_VERSION` and `SUPPORTED_VERSIONS` together when protocol
  negotiation changes.
- `messages.rs` types are deprecated; use the `jsonrpc/` module.
- `ConnectionHandle` wraps `agent_client_protocol::ConnectionTo<Client>`.
  `cx.send_request(...).block_task()` is only safe in a `cx.spawn` task;
  calling it from a request handler deadlocks.
- The `acp` module re-exports `agent_client_protocol::schema::v1::*` plus
  `ProtocolVersion` from `schema::*`. `Client` and `Agent` (role structs) are
  at the crate root.
- `SessionUpdateNotification` decodes through a direct wire shape for SSE
  performance; new update variants must update that shape and its regression
  tests.
- Permission-flow tests use the duplex SACP connection harness; preserve
  allow, deny, cancel, unknown-option and request-failure coverage. Stdio EOF,
  timeout and cancellation paths must clear pending calls; frames and stderr
  stay bounded and sanitized.
- Provider quota observations use Lody's push-only rate-limit snapshots plus
  warning notices; never infer utilization without valid limit/remaining pairs,
  or treat `Retry-After` as a quota reset. See
  [provider rate-limit headers](provider-rate-limit-headers.md).

## Focused verification

Run the ACP and provider crate suites when changing these boundaries:

```sh
cargo nextest run -p diapason-acp task_tracker_tool_result_emits_standard_acp_plan
cargo nextest run -p diapason-acp forwards_lifecycle_events_through_the_official_acp_duplex
cargo nextest run -p diapason-acp checkpoint_session_persists_messages_for_a_fresh_runtime
cargo nextest run -p diapason-acp -E 'test(session_activity_matches_the_reference_model)'
cargo nextest run -p diapason-acp -E 'test(workspace_lease_accounting_matches_the_reference_model)'
cargo nextest run -p diapason-llm request_admission
```

These cover ACP plan projection and replay, duplex lifecycle forwarding,
session checkpoint persistence, the sequential activity and lease reference
models, and the custom-provider admission regressions. The relevant provider
retry/deadline unit tests are in the ACP `zed/provider_runtime.rs` module; run
them with `cargo nextest run -p diapason-acp <test-name>` after selecting a
test name from that module.
