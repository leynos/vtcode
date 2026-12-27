# Inspect OpenTelemetry configuration

Use the installed binary without a provider key. Both operations write one JSON
document to stdout and exit before provider setup or any collector request. Run
them with the same workspace and configuration arguments you intend to use for
your session.

```sh
diapason telemetry status --json
diapason telemetry doctor
diapason -c /absolute/path/to/config.toml telemetry doctor
```

Start with the [disabled example](../design/examples/diapason-otel.toml). Only
use a trusted file with `-c`. Discovered project and workspace files cannot
select a destination. A launcher-supplied `OTEL_SDK_DISABLED=true` vetoes
activation. These commands ignore repository dotenv files. Environment
endpoints alone cannot activate collection.

Read `selected` as a configuration choice. The diagnostic itself starts no
exporter. Each signal reports its exporter, protocol, timeout and origin. An
origin contains the scheme, host and effective non-default port. It omits the
path. The output never includes transport headers or configuration file paths.
The `sources` map identifies explicit settings by layer. Check
`traces.endpoint`, `metrics.endpoint` and `logs.endpoint` for the winning
source of each destination. A shared or signal-specific OTLP environment
variable appears as `environment` only when it supplies the effective endpoint.
An export veto prevents these variables from supplying destinations. The
`supported_environment` list enumerates accepted variable names.

The diagnostic reports `export_health` as unavailable when it has no
observations. A valid configuration cannot establish collector reachability.
Local trajectory, dashboard and debug-tracing switches remain independent.

To check delivery explicitly, run `diapason telemetry doctor --send-test`. This
sends one synthetic `diapason.telemetry.test` record per selected signal to its
trusted destination. No provider key is required. An acknowledgement reports
`accepted`. Rejection or transport failure reports `failed` and exits non-zero.
Disabled export or an empty selection prevents the test.

A configuration validation error returns a non-zero exit code with
`valid=false`. Check for unknown fields, invalid limits and credentials or
query strings embedded in endpoint URLs. HTTPS is required for non-loopback
destinations. Each explicitly selected OTLP signal needs a complete URL.

## Export one interaction

For a one-shot ask, print, exec, review or automation prompt, select the
signals you need in a trusted configuration. Supply each complete HTTP/protobuf
URL, including its signal path. Keep headers in the launch environment.
Diapason removes OTLP exporter variables before starting tools. Use `--no-otel`
for a single invocation without export.

A sampled trace contains one command span and up to 32 turn spans. A turn
starts on `turn.started`. Its first completion, failure or block closes it. An
overlapping start abandons an unfinished turn. Later turns beyond the cap can
still produce logs and metrics.

The single-response collector and the exec model adapter measure one logical
inference from dispatch through the terminal response. This includes internal
retries. A sampled command can keep 16 inference spans alongside its turn and
root spans. A call without an active turn attaches to the command. The
`gen_ai.client.inference.duration` histogram records seconds even when a
request fails. Streaming calls also record
`gen_ai.client.inference.time_to_first_chunk` once when text, reasoning or tool
output arrives. Usage, stage transitions and empty chunks do not count. A
complete non-streaming reply has no chunk measurement.

The exact provider labels are `openai`, `anthropic` and `ollama`. Only OpenAI's
`gpt-4`, `gpt-4o` and `gpt-4o-mini` have exact model labels. Other values use
the custom provider or model group `other`. Prompt and tool content never
supply labels.

A sampled interaction retains at most 12 `diapason.provider.attempt` spans in
addition to the logical spans. The OpenAI-compatible, Anthropic, Gemini and
Ollama HTTP adapters time a send until response headers arrive or the transport
fails. This includes a second send after a credential refresh. Reading the body
and decoding stream events remain part of the logical call. The attempt
duration uses `diapason.operation.duration` with `kind=provider.attempt`. A
transport failure and an unsuccessful HTTP status set a classified error
without including the URL, headers or response text. For OpenAI Responses over
WebSockets, each generation request runs from send through the terminal event
or failure. A repeat generation or HTTP fallback shares the same attempt
sequence. Each attempt measures its own interval on the parent inference’s
monotonic clock. Handshakes, keepalives and warmups with `generate=false` do
not count. Third-party SDK transports remain outside this coverage.

`diapason.retry.count` distinguishes `layer=provider` for additional sends
within a call and `layer=agent` for a scheduled outer task backoff. A sampled
exec call carries a local `diapason.agent.attempt.id`. Each logical call has
its own `diapason.operation.id`. Provider child spans carry a fresh
`diapason.attempt.id` and a one-based `diapason.attempt.index`. These IDs never
become metric labels or stand in for external task identities.

### Token accounting

The OpenAI, shared chat completions, OpenRouter, Anthropic, Gemini and Ollama
adapters report numeric provider usage to the current inference. At completion,
known positive input and output counts increment
`gen_ai.client.inference.usage.input_tokens` and
`gen_ai.client.inference.usage.output_tokens`. Counters under the same prefix
for `cache_read.input_tokens`, `cache_write.input_tokens` and
`reasoning.output_tokens` describe subsets. Adding them to the totals would
double-count work. Anthropic reports uncached input separately, so Diapason
adds its disjoint cache counts once. Adapters without modality detail use
`unknown`. Local tokenizer estimates never supply these counters.

Evolink's Claude models use the Anthropic Messages endpoint. A streaming
request falls back to a single non-streaming HTTP send. The resulting
completion event does not add a second attempt. For example, seven uncached
input tokens, three cache reads and two cache writes contribute twelve input
tokens even if the provider fails before reporting any output.

For native Merge Gateway requests, each HTTP send counts as one physical
attempt. A stream can replace a provisional response. Only the selected
terminal usage contributes to the totals. The gateway's internal routing
history does not establish additional client attempts. The response fields
`usage.cost` and `routing.cost` carry no currency in the native contract.
Diapason leaves USD cost unknown for these fields.

A failed OpenAI-compatible, OpenRouter or native Merge Gateway request can
still report input usage. The adapter looks for `usage` or `response.usage` in
the bounded error body already read for diagnostics. It ignores counts embedded
in error messages. A cache miss alone gives no evidence of a cache write.

Sampled inference spans carry `diapason.usage.completeness`. The values are
`complete`, `partial`, `invalid` and `unknown`. Only complete input and output
totals enter the per-operation histograms. A known zero produces a histogram
sample and no counter increment. Other states increment
`diapason.usage.unknown` with the reason. A missing attempt leaves valid
contributions intact. A decreasing snapshot or impossible subset invalidates
that attempt. Cancellation before a provider reports usage can leave charges
unknown. This evidence cannot establish invoice totals.

### Inference cost

The current adapters supply no currency-qualified billing evidence. Expect
`diapason.usage.unknown` with `reason=unpriced` even for complete token counts.
Filter by reason when counting operations. An operation missing both tokens and
pricing contributes to both series.

An integration with verified operation totals can use
`Inference::finish_with_cost`. Supply amounts in billionths of the declared
currency, with opaque UUID references to the evidence set and billing model. A
reported subtotal takes precedence over any estimate, including when the report
covers only some attempts. An estimate requires a price revision. Include
retries once and exclude token subsets already counted in the totals.

For USD, group `diapason.usage.cost` by `basis` to separate `provider_reported`
and `estimated`. A partial subtotal also increments `reason=partial_cost`.
Other currencies increment `reason=non_usd` and contribute no USD sample.
Sampled inference spans contain the selected amount, currency, completeness and
references under `diapason.cost.*`. References never become metric labels. To
fit the 16 KiB trace limit the exporter can remove whole cost annotations
starting at the end of the span list. The OTLP dropped attribute count records
this loss. Metrics remain independent.

### Completion and shutdown

Completion metrics and the root span share one outcome. A command error or
failed or unknown thread completion records failure even when exec returns a
zero exit code. A cancelled thread records cancellation unless the command also
failed. Dropping an active operation records abandonment locally. An aborted
operation cannot guarantee export.

Log records require an observed runtime event on the dispatch task. A simple
ask can therefore produce a trace and metrics without logs. Detached tasks and
long-lived ACP sessions are outside this scope. Use an ASCII service name
starting with a letter or digit and containing only letters, digits, dots,
hyphens and underscores. Other names and names over 64 bytes fall back to
`diapason`.

A slow collector can delay shutdown by up to two seconds. Rejected records and
timeouts can lose telemetry. They do not change the command result.
