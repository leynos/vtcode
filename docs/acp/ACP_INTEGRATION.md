# ACP (Agent Client Protocol) Integration Guide

## Overview

Diapason exposes two ACP-related surfaces. The current integration is a
stdio-based ACP server for editor clients such as Zed. It negotiates ACP
capabilities during `initialize`, serves sessions, and sends `session/update`
notifications over the protocol connection. This is the integration described
in the [Zed ACP guide](../guides/zed-acp.md).

This document also retains the original REST-based `AcpClient` reference. That
client is a legacy inter-agent API and is not the transport used by the current
ACP server; its sections are explicitly marked below.

**Key Features:**

- stdio ACP server with `session/new`, `session/prompt`, and session resume
  support
- capability negotiation for usage, task progress, and subagent management
- streaming message, thought, and tool updates through `session/update`
- legacy REST client and registry support for existing inter-agent callers

## Current ACP server

### Initialization and capability negotiation

The server responds to ACP `initialize` with protocol version 1 and advertises
the standard session capabilities it implements. The Lody extension
capabilities live inside the returned agent capabilities, not beside them in
the top-level `_meta`: read them from `result.agentCapabilities._meta.lody`.
The server advertises `result.agentCapabilities._meta.lody.usage` with
`version: 1` by default. A client can request version 2 by setting
`clientCapabilities._meta.lody.usage.version` to the number `2` during
`initialize`. Read the returned version before processing updates. Usage
notifications are sent only when the provider response includes usage data.

When the launch workspace has a subagent controller, the response additionally
includes `result.agentCapabilities._meta.lody.subagents` version 1, with
`lifecycle`, `list`, `cancel`, and `output` set to `true` under that object. If
background subagents are enabled, it also advertises the tasks capability:

```json
{ "agentCapabilities": { "_meta": { "lody": { "tasks": { "version": 1, "background": true } } } } }
```

Reading `result._meta.lody` instead finds nothing and would disable every
extension feature a client supports. These extension capabilities describe the
launch workspace configuration, not the workspace selected by an individual
session. A client must not assume that subagent management or background tasks
are available when they are absent from the handshake. The converse is also not
guaranteed: Diapason creates a session-scoped controller for the selected
session workspace, and if that setup fails, Lody management requests for the
session return `subagent_management_unavailable`.

Subagent and background-process progress uses ordinary ACP `session/update`
tool calls and tool-call updates. The update carries task description and
status in standard fields, while `_meta.lody.task` contains the additional Lody
task snapshot, such as task ID, kind, actor, timestamps, summary, and error
details.

The following Lody extension requests are available when subagent management
was advertised:

- `_lody/subagents/list` lists the caller session's owned tasks;
- `_lody/subagents/cancel` requests cancellation of an owned task; and
- `_lody/subagents/output` returns a bounded output tail for an owned task.

The server also sends the `_lody/session/usage_update` extension notification,
described under [Usage notification](#usage-notification).

All three require `sessionId`; `cancel` and `output` also require `taskId`.
Requests and responses use `camelCase` field names.

`_lody/subagents/list` accepts an optional `activeOnly` boolean (default
`false`) and returns the caller session's owned tasks:

<!-- tested-example: acp-integration-subagent-list-request -->
```json
{
  "sessionId": "session-id",
  "activeOnly": false
}
```

<!-- tested-example: acp-integration-subagent-list-response -->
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

<!-- tested-example: acp-integration-subagent-cancel-request -->
```json
{
  "sessionId": "session-id",
  "taskId": "task-id"
}
```

<!-- tested-example: acp-integration-subagent-cancel-response -->
```json
{}
```

A task id the session does not own fails with error data
`{"reason": "unknown_task"}`.

`_lody/subagents/output` requires `sessionId` and `taskId` and accepts an
optional `tail` (default 200 lines, hard maximum 10,000). It returns the last
`tail` lines: `tail` limits the line count only, not the byte size, so each
selected line is returned unchanged and one very long line can exceed any
expected size:

<!-- tested-example: acp-integration-subagent-output-request -->
```json
{
  "sessionId": "session-id",
  "taskId": "task-id",
  "tail": 200
}
```

<!-- tested-example: acp-integration-subagent-output-response -->
```json
{
  "output": "last lines of task output"
}
```

Reading output is a pure query. It neither advances lifecycle state nor
restarts a background process, and a failure while reading one task cannot
affect another. When the live exec session for a background task is gone, the
tail is served from the recorded transcript or archive instead. If there is no
output to serve, the response carries an empty `output` string. If the
transcript or archive cannot be read, the request fails with
`subagent_management_failed` and a bounded failure category in `detail`. The
category never carries an exec-session identifier or a recorded path.

### Usage notification

The server reports provider usage with the `_lody/session/usage_update`
extension notification. It is server-to-client and has no request or response.
Its parameters contain `sessionId`, a `usage` object with normalized input,
output, and cache token counts, and `modelUsage`, keyed by model name.
`cacheCreationInputTokens` is omitted when the provider reports none.

Example of a version 2 response delta

<!-- tested-example: acp-integration-usage-update -->
```json
{
  "sessionId": "session-id",
  "usage": {
    "inputTokens": 123,
    "outputTokens": 45,
    "cacheReadInputTokens": 0
  },
  "modelUsage": {
    "model-name": {
      "inputTokens": 123,
      "outputTokens": 45,
      "cacheReadInputTokens": 0
    }
  }
}
```

Version 1 uses a fresh random UUID in `_meta.lody.usageScopeId` for each
prompt, including after a restart. All snapshots within the prompt share this
identifier. Keep the latest snapshot per scope and sum across scopes. Two
prompts reporting 10 and 7 input tokens for the same model therefore total 17.

Each snapshot includes all reported responses so far, with per-model totals in
`modelUsage`. For example, if two calls report 10 and 7 input tokens, the
snapshots contain 10 and 17. Persist 17 at the end of the prompt. Adding the
snapshots would count the first call twice.

For version 2, add the per-response deltas instead. The same calls send 10 and
7. Both versions omit notifications for responses without usage data.

The normalized usage object may contain:

- `inputTokens`, `outputTokens`, `cacheReadInputTokens`, and
  `cacheCreationInputTokens`; `inputTokens` is the full prompt count and
  already includes the cache-read and cache-creation tokens reported
  separately, whether the backend reports an inclusive or an exclusive prompt
  count;
- `reasoningOutputTokens`, when the provider reports reasoning usage (including
  the nested `completion_tokens_details.reasoning_tokens` field used by
  Baseten's OpenAI-compatible responses). Under usage version 2, `outputTokens`
  is the visible completion count and `reasoningOutputTokens` is disjoint from
  it, so the two never double count. Version 1 carries the full completion
  total in `outputTokens`, so a client that treats `outputTokens` as the total
  must add the two fields under version 2;
- `contextWindow`, from the resolved provider/model profile; and
- `costUSD`, when the resolved profile supplies both input and output rates:
  catalogue pricing for catalogue models, or opt-in custom-provider pricing.
  Pricing is expressed in USD per million tokens, with optional cache-read and
  cache-write rates. When a cache rate is omitted, cache reads are estimated at
  10% of the input rate and cache writes at 125% of the input rate. `costUSD`
  is an estimate to reconcile against provider billing, not a reproduction of
  the invoice. Cost normalization uses the input-token semantics of the backend
  the request was routed to, so a custom provider on the Anthropic Messages API
  is priced with cache reads reported separately.

Automatic context compaction is advertised as
`_meta.lody.compaction = { "version": 1 }`. Each compaction is represented by
standard ACP `tool_call`/`tool_call_update` session updates. The updates use a
stable tool call ID and carry `_meta.lody.activity` with the activity kind, the
terminal `compacted` outcome, token counts, and duration. A failed attempt adds
`failureReason` as a closed-set category — `cancelled`, `timeout`,
`admission_budget`, `pre_compact_hook`, or `provider` — and never a raw
provider or filesystem diagnostic. A completed activity with `compacted: false`
reports that the attempt made no change, and it omits `usedTokensAfter` because
no token count was reduced. No private ACP update type is required.

Diapason advertises push-only `_meta.lody.rateLimits = { "version": 1 }`.
Recognized HTTP 429 quota headers produce `_lody/rate_limits/update` snapshots
scoped to the provider and model. A complete limit/remaining pair produces
`usedPercent` and the provider's documented window duration; the limit must be
nonzero and the remaining count must not exceed it, so a limit of 60 with zero
remaining is a valid 100% utilization window. Missing reset times remain null.
Limit-only headers, including Fireworks throughput ceilings, retain their
absolute values in `limitName` with empty `windows`. There is no quota query
method or inferred account identifier. Per-request token counters,
`Retry-After`, and other diagnostics remain in warning notices; they are not
added to usage deltas. See
[provider rate-limit headers](../development/provider-rate-limit-headers.md)
for configuration and retry semantics.

Warning notices omit retry hints longer than 64 bytes, containing control
characters or outside the HTTP delay and date formats. Failure telemetry
includes the status, bounded error code and retry disposition. It omits the
header value.

### Streamed tool-input previews

While a provider streams tool-call input, the agent publishes standard
`session/update` tool calls and tool-call updates that preview that input
without executing it. Each preview uses a stable, non-executable identifier of
the form `provider-input-preview:<provider call id>`, kind `other`, and status
`pending` while input is still arriving. Its title says the input is not
executed, so a client must never treat a preview as a request to run a tool.

Preview content is bounded to the first 8,192 Unicode characters of streamed
input. Input beyond that cap is discarded rather than buffered for later
display, and a `[preview truncated]` marker is appended so the truncation is
visible. When the provider stream completes, fails, or is cancelled, the agent
sends one terminal update per preview with status `completed` or `failed` and a
title using "Prepared" or "Abandoned" respectively. Preview publication is
advisory: a delivery failure is logged and counted but never fails the turn,
and the real tool call, if the model requested one, is reported separately with
its provider-issued identifier.

See the [OpenAI Responses over ACP user guide](../user-guide/acp-responses.md)
for setup, recovery steps, and the user-visible limits of previews.

The current server is launched with `diapason acp` and communicates over stdio;
it does not expose the legacy `/messages`, `/metadata`, or `/health` HTTP
endpoints described below.

## Legacy REST/client reference

The material in the remaining sections documents the original REST-based
`AcpClient`, agent registry, and MCP wrappers. Keep it for callers that still
use that API, but do not use it as launch or wire-format documentation for the
current stdio ACP server.

## Legacy REST/client architecture

```

            Diapason Main Agent
  (Primary decision-maker & orchestrator)



         Three MCP Tools:

         acp_call             Call remote agents
         acp_discover         Discover agents
         acp_health           Monitor health



          diapason-acp
           HTTP Communication Layer
           Agent Registry
           Message Handling
           Connection Management






 Agent A     Agent B   ...  Agent N

```

## Legacy REST/client module structure

### `diapason-acp` Library

The ACP client library is located in `diapason-acp/` and provides:

#### Core Modules

1. **`client.rs`** - HTTP-based ACP communication

    - `AcpClient`: Main client for agent communication
    - `AcpClientBuilder`: Fluent builder for client configuration
    - Methods: `call_sync()`, `call_async()`, `ping()`, `discover_agent()`

2. **`discovery.rs`** - Agent registry and discovery

    - `AgentRegistry`: In-memory registry of available agents
    - `AgentInfo`: Metadata about a registered agent
    - Methods: `register()`, `find()`, `find_by_capability()`, `list_online()`

3. **`messages.rs`** - ACP message types

    - `AcpMessage`: Core message envelope
    - `AcpRequest`: Request structure
    - `AcpResponse`: Response structure
    - `MessageType`: Enum for message types (Request, Response, Error)
    - `ResponseStatus`: Status codes (Success, Failed, Timeout, Partial)

4. **`error.rs`** - Error types
    - `AcpError`: Comprehensive error handling
    - `AcpResult<T>`: Standard result type for ACP operations

### Agent Tool Integration

Three MCP tools expose ACP functionality to the main agent (now in
`diapason-core`):

1. **`acp_call`** - Inter-agent RPC calls

    - Params: `remote_agent_id`, `action`, `args`, `method` (sync/async)

2. **`acp_discover`** - Agent discovery

    - Modes: `list_all`, `list_online`, `by_capability`, `by_id`

3. **`acp_health`** - Health monitoring
    - Checks agent liveness via ping

## Usage Examples

### 1. Discovering Agents

```json
{
    "tool": "acp_discover",
    "input": {
        "mode": "list_online"
    }
}
```

Response:

```json
{
    "agents": [
        {
            "id": "data-processor",
            "name": "Data Processor",
            "base_url": "http://localhost:8081",
            "capabilities": ["bash", "python"],
            "online": true
        }
    ],
    "count": 1
}
```

### 2. Finding Agents by Capability

```json
{
    "tool": "acp_discover",
    "input": {
        "mode": "by_capability",
        "capability": "python"
    }
}
```

### 3. Calling a Remote Agent

```json
{
    "tool": "acp_call",
    "input": {
        "remote_agent_id": "data-processor",
        "action": "execute_script",
        "args": {
            "script": "import json; print(json.dumps({'status': 'ok'}))"
        },
        "method": "sync"
    }
}
```

### 4. Async Agent Call

```json
{
    "tool": "acp_call",
    "input": {
        "remote_agent_id": "long-runner",
        "action": "train_model",
        "args": {
            "epochs": 100
        },
        "method": "async"
    }
}
```

Returns immediately with `message_id`:

```json
{
    "message_id": "uuid-string",
    "status": "queued",
    "remote_agent_id": "long-runner",
    "action": "train_model"
}
```

### 5. Health Check

```json
{
    "tool": "acp_health",
    "input": {
        "agent_id": "data-processor"
    }
}
```

## Initialization

### In Rust Code

```rust
use diapason_acp::{AcpClient, AgentInfo};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Create client
    let client = AcpClient::new("my-agent".to_string())?;

    // Register a remote agent
    let agent = AgentInfo {
        id: "remote-agent".to_string(),
        name: "Remote Agent".to_string(),
        base_url: "http://localhost:8081".to_string(),
        description: Some("A sample remote agent".to_string()),
        capabilities: vec!["tool1".to_string(), "tool2".to_string()],
        metadata: Default::default(),
        online: true,
        last_seen: None,
    };

    client.registry().register(agent).await?;

    // Call the remote agent
    let result = client.call_sync(
        "remote-agent",
        "some_action".to_string(),
        serde_json::json!({"param": "value"}),
    ).await?;

    println!("Result: {}", result);
    Ok(())
}
```

### Via MCP Tools (Recommended)

The main agent simply uses the three MCP tools (`acp_call`, `acp_discover`,
`acp_health`) when calling remote agents. The ACP client is initialized
automatically during agent startup.

## Message Protocol

### Request Format

```json
{
    "id": "uuid",
    "type": "request",
    "sender": "diapason",
    "recipient": "remote-agent",
    "content": {
        "action": "execute_tool",
        "args": {
            /* tool-specific args */
        },
        "sync": true,
        "timeout_secs": 30
    },
    "timestamp": "2024-01-01T12:00:00Z",
    "correlation_id": null
}
```

### Response Format

```json
{
    "id": "uuid",
    "type": "response",
    "sender": "remote-agent",
    "recipient": "diapason",
    "content": {
        "status": "success",
        "result": {
            /* execution result */
        },
        "execution_time_ms": 245
    },
    "timestamp": "2024-01-01T12:00:00Z",
    "correlation_id": "original-request-id"
}
```

### Error Response

```json
{
    "id": "uuid",
    "type": "error",
    "sender": "remote-agent",
    "recipient": "diapason",
    "content": {
        "code": "INVALID_ACTION",
        "message": "Unknown action: invalid_tool",
        "details": null
    },
    "timestamp": "2024-01-01T12:00:00Z",
    "correlation_id": "original-request-id"
}
```

## HTTP Endpoints (Remote Agent Requirements)

For an agent to be discoverable and callable via ACP, it must implement:

### POST `/messages`

Receive and process ACP requests.

**Request:**

```json
{
    /* ACP message */
}
```

**Response:**

```json
{
    /* ACP response */
}
```

### GET `/metadata`

Return agent metadata for discovery.

**Response:**

```json
{
    "id": "agent-id",
    "name": "Agent Name",
    "base_url": "http://localhost:8080",
    "description": "Agent description",
    "capabilities": ["action1", "action2"],
    "metadata": {},
    "online": true,
    "last_seen": "2024-01-01T12:00:00Z"
}
```

### GET `/health`

Health check endpoint.

**Response:**

```json
{
    "status": "ok",
    "timestamp": "2024-01-01T12:00:00Z"
}
```

## Configuration

Agent registry can be configured via `config.toml`:

```toml
[acp]
local_agent_id = "diapason-instance-1"
timeout_secs = 30

# Pre-registered agents
[[acp.agents]]
id = "data-processor"
name = "Data Processor"
base_url = "http://localhost:8081"
capabilities = ["bash", "python"]

[[acp.agents]]
id = "model-trainer"
name = "Model Trainer"
base_url = "http://localhost:8082"
capabilities = ["tensorflow", "pytorch"]
```

## Performance Considerations

### Synchronous Calls

- Blocks main agent until response received
- Best for short-running tasks (<5 seconds)
- Recommended for control flow decisions

### Asynchronous Calls

- Returns immediately with `message_id`
- Main agent continues processing
- Best for long-running tasks (>5 seconds)
- Main agent must poll or subscribe for updates

### Timeout Handling

- Default timeout: 30 seconds
- Configurable per request
- Async calls may timeout gracefully

### Registry Caching

- Agent registry is in-memory
- Agents stay registered until explicitly unregistered
- Status updates via `update_status()` method
- Health check marks agents online/offline

## Error Handling

Common error scenarios:

```rust
// Agent not found
AcpError::AgentNotFound("agent-id".to_string())

// Network/connection failure
AcpError::NetworkError("Connection refused".to_string())

// Remote agent returned error
AcpError::RemoteError {
    agent_id: "remote-agent".to_string(),
    message: "Action not supported".to_string(),
    code: Some(400),
}

// Request timeout
AcpError::Timeout("Request exceeded 30s timeout".to_string())

// Message serialization failed
AcpError::SerializationError("Invalid JSON".to_string())
```

## Roadmap

Planned enhancements:

- [ ] Agent authentication (JWT/mutual TLS)
- [ ] Message encryption
- [ ] Decentralized agent discovery
- [ ] Agent service mesh integration
- [ ] Distributed tracing with OpenTelemetry
- [ ] Agent metrics collection
- [ ] Message queuing for resilience
- [ ] Retry policies and circuit breakers

## See Also

- [ACP Official Spec](https://agentcommunicationprotocol.dev/)
- [MCP Integration Guide](../guides/mcp-integration.md)
- [diapason Configuration](../config/config.md)
