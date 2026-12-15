# Use OpenAI Responses providers through ACP

Use this guide when an editor or agent client connects to Diapason through the
Agent Client Protocol (ACP) and the selected provider serves the OpenAI
Responses wire format. It explains the events visible while a turn runs, how an
interrupted response recovers, and which limits apply to tool previews.

## Configure a Responses provider

Declare the provider with `api_format = "openai-responses"`. The format applies
to ACP turns in the same way as to interactive turns:

```toml
[[custom_providers]]
name = "my-responses-gateway"
display_name = "My responses gateway"
base_url = "https://llm.example/v1"
api_key_env = "MY_RESPONSES_GATEWAY_API_KEY"
api_format = "openai-responses"
model = "my-model"
```

The environment variable named by `api_key_env` must be present in the
environment that the ACP client passes to the Diapason process. An editor or
agent client spawns the ACP server itself, so a `VAR=value` prefix typed before
an interactive `diapason` run never reaches it, and the `api_key_env` lookup
fails.

Start the editor from a shell or secrets manager that already exports the
variable. Keep the value out of settings files and command history.

The agent-server entry then only needs the non-secret launch fields:

```json
{
    "agent_servers": {
        "diapason": {
            "type": "custom",
            "command": "/absolute/path/to/diapason",
            "args": ["acp"]
        }
    }
}
```

If the client cannot inherit the variable, use a launcher that retrieves the
key from your operating system's credential store and sets it for the agent
process. Keep the key out of the client's settings file and command line.

See the [Zed ACP guide](../guides/zed-acp.md) for the full client setup.

Select the provider and model in the ACP client, then start a session as usual.
The Responses format does not by itself enable WebSocket transport; the
optional WebSocket path applies only when it is configured separately.

### Function-call ID compatibility

If a custom Responses endpoint rewrites a streamed function-call ID, Diapason
rejects the completed call and reports a compatibility error. For a verified
endpoint, set `responses_allow_function_call_id_remap = true` in its
`[[custom_providers]]` entry or an exact-model profile. The default is strict;
only unique ordinary function calls with complete, semantically equal JSON
arguments may be remapped. Raw custom calls are excluded.

## Completion, partial output, and recovery

A turn succeeds only after the provider sends a valid `response.completed`
event. A closed connection, truncated JSON, or an `incomplete` response is not
a successful completion.

- **Completed turn.** Assistant text, reasoning, and tool calls arrive normally.
- **Incomplete turn.** Output that was already shown stays visible, and the
  session checkpoint records the provider's stop reason. Diapason does not
  retry a generation automatically after any of its output has become visible.
- **Interrupted tool call.** Partial tool input is never permission to execute
  the tool. Execution requires the completed response.
- **Continuing the conversation.** Send a follow-up prompt. The next turn
  continues from the checkpoint instead of replaying a possibly mutating tool
  call.
- **Retries.** A retry happens before any output is visible. It may be delayed
  by `Retry-After` or a configured rate-limit window.

## Streamed tool-input previews

While a provider streams tool input, Diapason publishes a pending preview on
the tool call. The preview is advisory:

- it is labelled as **not executed** in both the pending and terminal states;
- it shows at most **8,192 characters** and appends `[preview truncated]` when
  input is longer;
- preview updates are advisory and best effort: a terminal update is attempted
  before the real tool-call lifecycle begins, but it can fail to arrive if the
  client disconnects;
- its identifier is distinct from the execution identifier, so a preview cannot
  be mistaken for an executed call;
- preview text is kept out of assistant messages and durable executable
  tool-call history.

When a turn fails or is cancelled, Diapason attempts to mark each open preview
as failed. The preview cannot trigger execution. Earlier tool calls in the turn
may already have run.

## Cancellation

Cancelling a turn stops the provider request and requests preview closure. If
the provider had already produced output, that output remains in the session
checkpoint and the next prompt continues from it. Diapason does not replay the
cancelled generation.

## Usage errors

If the provider returns usage counters that are negative, too large for
Diapason's counters, or not numeric, the turn fails with a provider error.
Diapason does not silently treat malformed counters as zero. A missing total is
derived from input and output when both are valid.

## Optional WebSocket transport

When WebSocket transport is configured and the connection fails before any
output begins, Diapason may recover or fall back to HTTP. After output has
begun, it never replays the request over a new connection, because the provider
may already have acted on it. Reset the session or start a new prompt instead
of expecting an automatic replay.

## Related documentation

- [ACP integration reference](../acp/ACP_INTEGRATION.md)
- [ACP quick reference](../acp/ACP_QUICK_REFERENCE.md)
- [Provider rate limits](./provider-rate-limits.md)
- [Responses transport hardening](../development/responses-hardening.md)
- [Responses stream events for API consumers](../development/responses-hardening.md#stream-event-contract-and-module-boundaries)
- [0.157.0 release notes](../releases/0.157.0.md)
