# Model profiles and provider API format

This short development note describes the TOML shape used by Diapason to
express provider-level API format hints, capability defaults, and sparse
per-model profiles. It is intended for maintainers and integrators; end-users
should prefer the higher-level guidance in the Configuration guide.

## Provider-level fields (in `[[custom_providers]]`)

- api_format = "auto" | "openai-chat" | "openai-responses" |
  "anthropic-messages"
  - Optional hint that describes the provider's preferred API shape.
  - `auto` or omitted: preserve legacy autodetection and existing metadata
    flows.
  - Explicit value: instructs Diapason to use the specified API shape. Diapason
    will not silently fallback to another format when an explicit value is
    given.

- context_window = <integer tokens> (optional)
  - Provider capability in tokens. Drives UI context sizing, compaction
    thresholds, and preflight token checks.
  - When omitted Diapason uses the provider/model default (commonly 128000 for
    custom OpenAI-compatible endpoints unless otherwise discovered).

- `supports_tools`, `supports_reasoning`, `supports_reasoning_effort`,
  `supports_vision`, `supports_structured_output`,
  `supports_parallel_tool_calls`, `supports_context_caching`,
  `supports_responses_compaction`, `supports_context_edits`, and
  `supports_stream_usage` (optional booleans)
  - Provider-level conservative defaults applied when per-model metadata is
    unavailable.
  - `supports_stream_usage` is opt-in: streamed usage stays off unless a layer
    supplies `true`. Set it to `true` only when a custom OpenAI-chat endpoint
    accepts `stream_options.include_usage = true` and sends usage in the
    terminal streamed chunk; native OpenAI requests are unchanged.

`responses_allow_function_call_id_remap` is an optional provider-level boolean.
It defaults to `false` and applies only to custom Responses endpoints whose
terminal function-call IDs differ from their streamed IDs.

## Per-model profiles (sparse overrides)

Profiles belong to a `[[custom_providers]]` entry and use
`[custom_providers.profiles."<model-id>"]`. Each profile is intentionally
sparse — list only the overrides you need. Put the provider entry in user
configuration or a file explicitly selected with `--config`; repository
workspace and project configuration cannot activate non-empty
`custom_providers`.

Example for a verified Responses endpoint that rewrites function-call IDs:

```toml
[[custom_providers]]
name = "example-responses"
display_name = "Example Responses"
base_url = "https://llm.example/v1"
api_key_env = "EXAMPLE_API_KEY"
model = "gpt-5.6-sol"
api_format = "openai-responses"

[custom_providers.profiles."gpt-5.6-sol"]
supports_tools = true
responses_allow_function_call_id_remap = true
```

`supports_stream_usage` only affects OpenAI Chat Completions streams. In a
Responses profile, it has no effect, so set it on an
`api_format = "openai-chat"` profile (or provider entry) whose endpoint emits a
terminal usage chunk instead.

## Notes and semantics

- model / models remain the allowlist/defaults used to control the `/model`
  picker and what models are available. Profiles do NOT make a model available;
  they only modify runtime defaults for a model identifier that is already
  selectable.
- Precedence (highest wins): profile > provider defaults > model metadata /
  autodetect > conservative fallback.
- Explicit boolean `false` is honoured and may override an implicit `true` from
  a lower-precedence layer.
- `responses_allow_function_call_id_remap` uses profile-over-provider
  precedence. An explicit profile `false` disables a provider opt-in. It
  never applies to native OpenAI, OpenResponses, custom/freeform calls, partial
  JSON, or ambiguous semantic matches.
- `supports_stream_usage` uses the same profile-over-provider precedence. An
  omitted profile field inherits the provider's value, so a provider-level
  `true` still requests streamed usage; an explicit profile `false` disables
  that inherited opt-in. When neither layer supplies `true`, streamed usage
  stays disabled — the same resolution rule the configuration guide and the
  release notes state. When enabled, Diapason requests usage for custom
  OpenAI-chat streams by setting `stream_options.include_usage`.
- Omitting `api_format` preserves legacy behaviour. Setting `api_format`
  explicitly instructs Diapason to treat the model with that API shape; it does
  not cause silent fallbacks.

Keep examples small and conservative: prefer to declare only the fields you
need to correct autodetection or to provide conservative capability signals for
gateways that omit detailed model descriptors.
