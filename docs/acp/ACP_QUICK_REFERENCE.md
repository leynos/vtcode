# ACP Quick Reference

The current Diapason ACP integration is a stdio server. The REST `AcpClient`
snippets below are retained as a legacy client reference and do not describe
the server handshake or transport.

## Current ACP server

Launch the server with:

```bash
diapason acp
```

The server negotiates protocol version 1 during `initialize`. The server
advertises `result.agentCapabilities._meta.lody.usage` with `version: 1` by
default. A client can request version 2 by setting
`clientCapabilities._meta.lody.usage.version` to the number `2` during
`initialize`. Read the returned version before processing updates. When a
subagent controller is configured, the handshake also advertises
`result.agentCapabilities._meta.lody.subagents` version 1 with `lifecycle`,
`list`, `cancel`, and `output` operations. The
`result.agentCapabilities._meta.lody.tasks` capability, whose value is
`{ "version": 1, "background": true }`, is included only when background
subagents are enabled.

Subagent and background-process progress is sent through standard ACP
`session/update` tool calls and tool-call updates. The standard task fields
carry the title and status; the additional task snapshot is in
`_meta.lody.task`.

The conditional Lody management requests are:

```text
_lody/subagents/list
_lody/subagents/cancel
_lody/subagents/output
```

All three require `sessionId`; `cancel` and `output` also require `taskId`.
Requests and responses use `camelCase` field names.

`_lody/subagents/list` accepts an optional `activeOnly` boolean (default
`false`) and returns the caller session's owned tasks:

<!-- tested-example: acp-quick-reference-subagent-list-request -->
```json
{
  "sessionId": "session-id",
  "activeOnly": false
}
```

<!-- tested-example: acp-quick-reference-subagent-list-response -->
```json
{
  "tasks": [
    {
      "taskId": "task-id",
      "description": "Review the parser",
      "status": "running",
      "agentId": "agent-session-id",
      "subagentType": "reviewer",
      "startedAtEpochSeconds": 1756339200.0,
      "endedAtEpochSeconds": null
    }
  ]
}
```

Each task carries `taskId`, `description`, `status`, `startedAtEpochSeconds`,
and `endedAtEpochSeconds` (a number, or `null` while the task is active), plus
optional `agentId`, `subagentType`, and `stopReason`. `status` is one of
`running`, `completed`, `failed`, or `killed`.

`_lody/subagents/cancel` requires `sessionId` and `taskId`; an optional
`reason` is accepted and currently ignored. It returns an empty object:

<!-- tested-example: acp-quick-reference-subagent-cancel-request -->
```json
{
  "sessionId": "session-id",
  "taskId": "task-id"
}
```

<!-- tested-example: acp-quick-reference-subagent-cancel-response -->
```json
{}
```

A task id the session does not own fails with error data
`{"reason": "unknown_task"}`.

`_lody/subagents/output` requires `sessionId` and `taskId` and accepts an
optional `tail` (default 200 lines, hard maximum 10,000). The response carries
the requested lines:

<!-- tested-example: acp-quick-reference-subagent-output-request -->
```json
{
  "sessionId": "session-id",
  "taskId": "task-id",
  "tail": 200
}
```

<!-- tested-example: acp-quick-reference-subagent-output-response -->
```json
{
  "output": "last lines of task output"
}
```

Reading output is a pure query: it sends no lifecycle update, restarts no
background process, and cannot be failed by an unrelated task. A background
task whose live exec session has exited is served from its recorded transcript
or archive. A task with no output to serve yet returns an empty `output`
string. A transcript or archive that exists but cannot be read fails the
request with `subagent_management_failed` and a bounded failure category in
`detail`, so an unreadable archive is never reported as an empty task and the
reply never names the session or the file it could not read.

The server reports provider usage through the extension notification
`_lody/session/usage_update`. Its parameters contain:

Example of a version 2 response delta

<!-- tested-example: acp-quick-reference-usage-update -->
```json
{
  "sessionId": "session-id",
  "usage": {
    "inputTokens": 123,
    "outputTokens": 45,
    "cacheReadInputTokens": 0,
    "reasoningOutputTokens": 12,
    "contextWindow": 524288
  },
  "modelUsage": {
    "model-name": {
      "inputTokens": 123,
      "outputTokens": 45,
      "cacheReadInputTokens": 0,
      "reasoningOutputTokens": 12,
      "contextWindow": 524288
    }
  }
}
```

`modelUsage` is keyed by the response model. When the provider supplies usage
but the response names no model, the session model is used as the key instead.
For version 1, keep the latest snapshot for each prompt. It includes all
reported responses so far, with per-model totals in `modelUsage`. For example,
if two calls report 10 and 7 input tokens, the snapshots contain 10 and 17.
Persist 17 at the end of the prompt. Adding the snapshots would count the first
call twice.

For version 2, add the per-response deltas instead. The same calls send 10 and
7. Both versions omit notifications for responses without usage data.

`inputTokens` is the full prompt count and already includes the tokens also
reported separately as `cacheReadInputTokens` and `cacheCreationInputTokens`,
whether the backend reports an inclusive or an exclusive prompt count. Adding
the three fields together double-counts the cached tokens.

`reasoningOutputTokens`, `contextWindow`, and `costUSD` are optional. Under
usage version 2, `outputTokens` is the visible completion count and
`reasoningOutputTokens` is disjoint from it, so the two never double count;
version 1 carries the full completion total in `outputTokens`. Baseten's nested
`completion_tokens_details.reasoning_tokens` field is preserved during
normalization. `costUSD` is emitted when the resolved model profile supplies
both input and output rates (USD per million tokens): catalogue pricing for
catalogue models, or explicitly configured custom provider pricing. The example
above shows a profile that declares a window but no rates, so it carries no
cost. Cache pricing is optional; when a cache rate is omitted, cache reads are
estimated at 10% of the input rate and cache writes at 125% of the input rate,
and `costUSD` remains an estimate to reconcile against provider billing.
Normalization follows the selected backend's input-token semantics rather than
the provider name.

Automatic context compaction is advertised as `_meta.lody.compaction` version 1
and is emitted through standard `tool_call` and `tool_call_update` updates. The
updates carry `_meta.lody.activity` for the `compacted` outcome, token counts,
and duration; a failed attempt adds a closed-set `failureReason` category
(`cancelled`, `timeout`, `admission_budget`, `pre_compact_hook`, `provider`)
rather than a raw diagnostic.

Compaction preserves the complete initial task prompt and latest user steering
regardless of tool-message count. If those messages cannot fit the model's
context budget, compaction reports an error and keeps the original history
intact.

### Prompt turns and cancellation

ACP lets a client steer an active turn by sending another `session/prompt`. The
server admits each prompt for a session and serializes the turns behind one
gate, so a steer waits for the active turn instead of being rejected with
`turn_in_progress` or racing its state. Queued steers run one at a time; their
relative order is not guaranteed beyond the order in which their tasks reach
the gate. A steer admitted before `session/cancel` runs after the cancelled
turn finishes, while a cancel arriving after the next turn starts aborts that
turn.

A cancelled turn always ends with `StopReason::Cancelled`, and a cancellation
that races a provider failure still reports `Cancelled`. A non-cancelled turn
that would end with `EndTurn` must produce assistant content: a provider turn
that completes with no assistant message returns an `internal_error` with
`data.reason = "empty_response"`, and a tool-execution failure that is not a
cancellation returns `internal_error` with
`data.reason = "tool_execution_failed"`. A provider stream that ends before a
completion event, after retries are exhausted and with no assistant text or
reasoning shown, also returns `empty_response`. Neither case is acknowledged as
a silent `EndTurn`. `Refusal` and `MaxTokens` turns keep their own stop reason
even when they carry no assistant text.

### Provider rate limits

HTTP 429 notices include configured provider quota headers, preserving
per-minute, per-second, and per-request units. `Retry-After` and configured
reset intervals set a minimum for exponential back-off; missing headers are
silent. See
[provider rate-limit headers](../development/provider-rate-limit-headers.md).
Diapason advertises push-only `_meta.lody.rateLimits` version 1 and emits
`_lody/rate_limits/update` for observed quota headers. Complete limit/remaining
pairs produce utilization windows; limit-only headers retain the absolute limit
in `limitName` with no invented utilization. There is no query method.

Warning notices omit retry hints longer than 64 bytes, containing control
characters or outside the HTTP delay and date formats. Failure telemetry
includes the status, bounded error code and retry disposition. It omits the
header value.

### Responses profiles

| Boundary                    | Behaviour                                                        |
| --------------------------- | ---------------------------------------------------------------- |
| HTTP/SSE completion         | Requires `response.completed`; EOF is not success                |
| Partial output              | Checkpointed as incomplete; no automatic generation replay       |
| Reasoning and custom inputs | Incremental visibility; done text reconciled as an aggregate     |
| Usage                       | Missing/null is absent; invalid or overflowing counts are errors |
| Optional WebSockets         | Cancelled exchanges discard their socket and continuation        |
| Streamed tool input         | Bounded, non-executable previews of the first 8,192 characters   |

Streamed tool input is previewed through `tool_call`/`tool_call_update` updates
whose identifier is `provider-input-preview:<call id>`. Input beyond 8,192
Unicode characters is discarded and marked `[preview truncated]`. A preview
never executes a tool. When the stream ends, Diapason attempts to send a
terminal update reporting `completed` or `failed`. Delivery is best effort.
Diapason does not retry a failed terminal update, so the client may continue to
display a pending preview.

See
[Responses hardening and verification](../development/responses-hardening.md).

## Legacy REST ACP client reference

## Initialize ACP Client

```rust
use diapason_acp::AcpClient;

let client = AcpClient::new("my-agent".to_string())?;
let registry = client.registry();
```

## Register Remote Agent

```rust
use diapason_acp::AgentInfo;

let agent = AgentInfo {
    id: "remote-agent".to_string(),
    name: "Remote Agent".to_string(),
    base_url: "http://localhost:8081".to_string(),
    description: Some("Description".to_string()),
    capabilities: vec!["action1".to_string(), "action2".to_string()],
    metadata: Default::default(),
    online: true,
    last_seen: None,
};

registry.register(agent).await?;
```

## Discover Agents

```rust
// List all agents
let all = registry.list_all().await?;

// List online agents
let online = registry.list_online().await?;

// Find by capability
let agents = registry.find_by_capability("python").await?;

// Find by ID
let agent = registry.find("agent-id").await?;
```

## Call Remote Agent (Sync)

```rust
use serde_json::json;

let result = client.call_sync(
    "remote-agent",
    "execute".to_string(),
    json!({"param": "value"}),
).await?;

println!("Result: {}", result);
```

## Call Remote Agent (Async)

```rust
let message_id = client.call_async(
    "remote-agent",
    "long_task".to_string(),
    json!({"data": "..."}),
).await?;

// Store message_id for later polling
println!("Task queued: {}", message_id);
```

## Check Agent Health

```rust
let is_online = client.ping("remote-agent").await?;

if is_online {
    println!("Agent is reachable");
} else {
    println!("Agent is offline");
}
```

## Discover Agent Metadata

```rust
let agent_info = client.discover_agent("http://localhost:8081").await?;
println!("Agent: {} ({})", agent_info.name, agent_info.id);
println!("Capabilities: {:?}", agent_info.capabilities);
```

## Error Handling

```rust
use diapason_acp::AcpError;

match client.call_sync("id", "action".to_string(), json!({})).await {
    Ok(result) => println!("Success: {}", result),
    Err(AcpError::AgentNotFound(id)) => println!("Agent {} not found", id),
    Err(AcpError::NetworkError(e)) => println!("Network: {}", e),
    Err(AcpError::Timeout(e)) => println!("Timeout: {}", e),
    Err(AcpError::RemoteError { agent_id, message, code }) => {
        println!("Remote error from {}: {} ({:?})", agent_id, message, code);
    }
    Err(e) => println!("Error: {}", e),
}
```

## Message Types

```rust
use diapason_acp::AcpMessage;

// Create request
let msg = AcpMessage::request(
    "sender".to_string(),
    "recipient".to_string(),
    "action".to_string(),
    json!({"param": "value"}),
);

// Serialize
let json = msg.to_json()?;

// Deserialize
let msg = AcpMessage::from_json(&json)?;

// Create response
let response = AcpMessage::response(
    "agent-a".to_string(),
    "agent-b".to_string(),
    json!({"result": "data"}),
    "correlation-id".to_string(),
);

// Create error
let error = AcpMessage::error_response(
    "agent-a".to_string(),
    "agent-b".to_string(),
    "ERROR_CODE".to_string(),
    "Error message".to_string(),
    "correlation-id".to_string(),
);
```

## Update Agent Status

```rust
// Mark as offline
registry.update_status("agent-id", false).await?;

// Mark as online
registry.update_status("agent-id", true).await?;
```

## Registry Operations

```rust
// Count agents
let count = registry.count().await;

// Clear all agents
registry.clear().await;

// Unregister agent
registry.unregister("agent-id").await?;
```

## Custom Timeout

```rust
use std::time::Duration;
use diapason_acp::AcpClientBuilder;

let client = AcpClientBuilder::new("local-agent".to_string())
    .with_timeout(Duration::from_secs(60))
    .build()?;
```

## MCP Tool Usage (From Main Agent)

### MCP tool: Discover Agents

```json
{
  "tool": "acp_discover",
  "input": {
    "mode": "list_online"
  }
}
```

### Find by Capability

```json
{
  "tool": "acp_discover",
  "input": {
    "mode": "by_capability",
    "capability": "python"
  }
}
```

### MCP tool: Call Remote Agent (Sync)

```json
{
  "tool": "acp_call",
  "input": {
    "remote_agent_id": "data-processor",
    "action": "process",
    "args": {"input": "data"},
    "method": "sync"
  }
}
```

### MCP tool: Call Remote Agent (Async)

```json
{
  "tool": "acp_call",
  "input": {
    "remote_agent_id": "trainer",
    "action": "train_model",
    "args": {"epochs": 100},
    "method": "async"
  }
}
```

### MCP tool: Check Agent Health

```json
{
  "tool": "acp_health",
  "input": {
    "agent_id": "data-processor"
  }
}
```

## HTTP Endpoints (Remote Agent Must Implement)

### POST /messages

```text
Request: AcpMessage
Response: AcpResponse
```

### GET /metadata

```text
Response: AgentInfo
```

### GET /health

```text
Response: "OK" or JSON status
```

## Environment Variables

```bash
# Enable tracing
RUST_LOG=diapason_acp=trace

# Or with all details
RUST_LOG=debug
```

## Common Patterns

### Master-Worker

```rust
// Master discovers worker agents
let workers = registry.find_by_capability("worker").await?;

// Distribute work across workers
for (i, worker) in workers.iter().enumerate() {
    let result = client.call_sync(
        &worker.id,
        "process".to_string(),
        json!({"data": format!("batch_{}", i)}),
    ).await?;
    println!("Worker {} result: {}", worker.id, result);
}
```

### Pipelined Processing

```rust
// Data processor
let data = client.call_sync(
    "processor",
    "clean".to_string(),
    json!({"raw": raw_data}),
).await?;

// Model trainer
let model = client.call_sync(
    "trainer",
    "train".to_string(),
    json!({"data": data}),
).await?;

// Report generator
let report = client.call_sync(
    "reporter",
    "generate".to_string(),
    json!({"model": model}),
).await?;
```

### Async Batch Processing

```rust
// Queue multiple jobs
let mut job_ids = vec![];

for batch in batches {
    let msg_id = client.call_async(
        "processor",
        "process_batch".to_string(),
        json!({"batch": batch}),
    ).await?;
    job_ids.push(msg_id);
}

// Later, poll for results
for job_id in job_ids {
    println!("Job {}: queued", job_id);
}
```

## Testing

```bash
# Run all ACP client tests
cargo test -p diapason-acp

# Run specific test
cargo test -p diapason-acp test_agent_registry

# Run with output
cargo test -p diapason-acp -- --nocapture

# Run example
cargo run --example acp_distributed_workflow
```

## Troubleshooting

### Agent Not Found

```text
Error: Agent not found: agent-id
→ Check if agent was registered
→ Check registry.list_all() to see what's registered
```

### Network Error

```text
Error: Network error: Connection refused
→ Check if remote agent is running
→ Verify base_url is correct
→ Check firewall/network connectivity
```

### Timeout

```text
Error: Request exceeded 30s timeout
→ Increase timeout with AcpClientBuilder.with_timeout()
→ Check if remote agent is responding slowly
→ Consider using async call for long tasks
```

### Serialization Error

```text
Error: Failed to parse response
→ Check remote agent is returning valid JSON
→ Verify message format matches ACP spec
```

## Documentation Links

- [Full ACP Integration Guide](./ACP_INTEGRATION.md)
- [Client Library README](../../diapason-acp/README.md)
- [ACP Specification](https://agentcommunicationprotocol.dev/)
