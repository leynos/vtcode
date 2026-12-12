# diapason-config

Config loader components shared across Diapason and downstream adopters.

Exposes `DiapasonConfig` and `ConfigManager` for reading and validating
`config.toml` files. Applications can customize the filesystem layout via
`ConfigDefaultsProvider` and opt into the `bootstrap` feature (enabled by
default) to scaffold configuration directories with project-specific defaults.

## Modules

| Module         | Purpose                                                                   |
| -------------- | ------------------------------------------------------------------------- |
| `loader`       | Config parsing, merging, watching, and layer stack                        |
| `core`         | Primary config structs (`AgentConfig`, `ModelConfig`, `SandboxConfig`, …) |
| `defaults`     | `ConfigDefaultsProvider` and helpers for search paths                     |
| `acp`          | Agent Client Protocol configuration                                       |
| `api_keys`     | API key source resolution                                                 |
| `auth`         | OAuth / ChatGPT / Copilot auth flows                                      |
| `codex`        | TUI and history persistence settings                                      |
| `constants`    | Compile-time constants                                                    |
| `context`      | Dynamic context and ledger settings                                       |
| `debug`        | Debug and trace configuration                                             |
| `hooks`        | Lifecycle hook configuration                                              |
| `ide_context`  | IDE context provider configuration                                        |
| `mcp`          | MCP server and client configuration                                       |
| `models`       | Model identifiers and metadata                                            |
| `optimization` | Performance tuning knobs (caching, pooling, profiling)                    |
| `subagents`    | Sub-agent discovery and specs                                             |

## Public entrypoints

| Export                                  | Description                                         |
| --------------------------------------- | --------------------------------------------------- |
| `DiapasonConfig`                        | Deserialized configuration root                     |
| `ConfigManager`                         | Load, merge, and watch configuration files          |
| `ConfigDefaultsProvider`                | Trait for customizing default paths and values      |
| `install_config_defaults_provider`      | Register a custom defaults provider globally        |
| `ConfigLayerStack`                      | Ordered stack of config layers with merge semantics |
| `ConfigWatcher` / `SimpleConfigWatcher` | File-system watchers for live reload                |

## OpenTelemetry settings

The [OTel example](../../../docs/design/examples/diapason-otel.toml) shows the
disabled defaults with explicit local collector URLs. The loader ignores
`telemetry.otel` in discovered project and workspace files and excludes it from
repository saves. Explicitly selected session files retain their existing
trusted status. Other telemetry settings merge as usual.

Use `telemetry::resolve_otel` with sparse trusted settings and a pre-dotenv
`OtelEnvironment` snapshot. The ortho_config composer applies defaults,
approved environment values, trusted file fields and explicit CLI overrides in
order. A managed restriction can narrow the result. An environment endpoint
alone cannot activate export. Use `OtelEnvironment::supported_variables()` to
inspect the allowlist. The resolver validates the final settings. Each enabled
OTLP signal requires its complete HTTP/protobuf URL. Use HTTPS or loopback
HTTP, without user information, query strings or fragments. Only metadata is
supported. Validation performs no network requests and creates no exporters.

## Usage

```rust
use diapason_config::ConfigManager;

fn main() -> anyhow::Result<()> {
    let manager = ConfigManager::load_from_workspace(".")?;
    println!("Active provider: {}", manager.config().agent.provider);
    Ok(())
}
```

## Features

| Feature     | Default | Description                               |
| ----------- | ------- | ----------------------------------------- |
| `bootstrap` | ✓       | Scaffold config directories on first load |
| `schema`    | —       | JSON Schema generation via `schemars`     |

<!-- cargo-rdme start -->

Shared configuration loader utilities for Diapason and downstream integrations.

This crate exposes `DiapasonConfig` and `ConfigManager` for reading and
validating `config.toml` files while allowing applications to customize the
filesystem layout via `ConfigDefaultsProvider`. Consumers can opt into the
`bootstrap` feature (enabled by default) to scaffold configuration directories
with project-specific defaults. Disable default features when you only need
parsing/validation to omit the filesystem bootstrap helpers and reduce
dependencies.

### Examples

```rust
use diapason_config::ConfigManager;

let manager = ConfigManager::load_from_workspace(".")?;
println!("Active provider: {}", manager.config().agent.provider);
```

Install a custom `ConfigDefaultsProvider` with
`install_config_defaults_provider` when you need to override search paths or
syntax highlighting defaults exposed by the loader.

<!-- cargo-rdme end -->
