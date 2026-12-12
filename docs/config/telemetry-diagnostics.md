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
The `sources` map identifies explicit settings by layer. The
`supported_environment` list enumerates accepted variable names.

The diagnostic reports `export_health` as unavailable when it has no
observations. A valid configuration cannot establish collector reachability.
This build has no live SDK exporter or synthetic send operation yet. Local
trajectory, dashboard and debug-tracing switches remain independent.

A configuration validation error returns a non-zero exit code with
`valid=false`. Check for unknown fields, invalid limits and credentials or
query strings embedded in endpoint URLs. HTTPS is required for non-loopback
destinations. Each explicitly selected OTLP signal needs a complete URL.
