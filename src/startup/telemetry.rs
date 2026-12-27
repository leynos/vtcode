//! Offline diagnostics run before dotenv, provider setup and listener creation.
use super::validation::{parse_cli_config_entries, resolve_config_path, resolve_workspace_path};
use anyhow::{Context, Result, ensure};
use diapason_config::loader::ConfigBuilder;
use diapason_config::telemetry::{OtelConstraints, OtelEnvironment, OtelExporter, OtelSignalConfig, resolve_otel};
use diapason_core::cli::args::{Cli, TelemetryCommand};
use diapason_core::exec::events::{EVENT_SCHEMA_VERSION, projection::TELEMETRY_PROJECTION_SCHEMA_VERSION};
use serde_json::{Value, json};
use url::Url;

fn signal(enabled: bool, settings: &OtelSignalConfig) -> Result<Value> {
    let origin = settings
        .endpoint
        .as_deref()
        .map(Url::parse)
        .transpose()
        .context("invalid telemetry destination")?
        .map(|url| url.origin().ascii_serialization());
    Ok(json!({
        "selected": enabled && settings.exporter == OtelExporter::Otlp,
        "exporter": settings.exporter,
        "origin": origin,
        "protocol": settings.protocol,
        "timeout_ms": settings.timeout_ms,
    }))
}

/// Deliberately exclude arbitrary user-provided keys, values and layer paths.
fn source_category(name: &str) -> &'static str {
    match name.split(':').next() {
        Some("runtime") => "cli",
        Some("system") => "system",
        Some("user") => "user",
        Some("workspace") => "explicit_file",
        _ => "unknown",
    }
}

fn report(args: &Cli, command: &TelemetryCommand) -> Result<Value> {
    ensure!(args.print.is_none() && args.full_auto.is_none(), "telemetry diagnostics cannot run a prompt");
    let workspace = resolve_workspace_path(args.workspace_path.clone().or_else(|| args.workspace.clone()))?;
    let (path, overrides) = parse_cli_config_entries(&args.config);
    let mut builder = ConfigBuilder::new().workspace(workspace.clone()).cli_overrides(&overrides);
    if let Some(path) = path.or_else(|| {
        std::env::var_os("DIAPASON_CONFIG_PATH")
            .filter(|p| !p.is_empty())
            .map(Into::into)
    }) {
        builder = builder.config_file(resolve_config_path(&workspace, &path));
    }
    let manager = builder.build().context("could not load telemetry configuration")?;
    let (config, origins) = manager.layer_stack().effective_config_with_origins();
    let trusted = config
        .get("telemetry")
        .and_then(|v| v.get("otel"))
        .map(serde_json::to_value)
        .transpose()?
        .unwrap_or_else(|| json!({}));
    let environment = OtelEnvironment::capture(|name| std::env::var(name).ok());
    // The manager already applied explicit CLI overrides above the trusted file.
    let resolved = resolve_otel(trusted, json!({}), &environment, &OtelConstraints::default(), false)?;
    let settings = resolved.config();
    let sources = origins
        .iter()
        .filter_map(|(key, meta)| {
            key.strip_prefix("telemetry.otel.")
                .map(|field| (field, source_category(&meta.name)))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    Ok(json!({
        "operation": match command {TelemetryCommand::Status { .. } => "status", TelemetryCommand::Doctor => "doctor"},
        "valid": true,
        "enabled": settings.enabled,
        "signals": {
            "traces":signal(settings.enabled,&settings.traces)?,
            "metrics":signal(settings.enabled,&settings.metrics)?,
            "logs":signal(settings.enabled,&settings.logs)?,
        },
        "content":settings.content,
        "trace_sample_ratio":settings.trace_sample_ratio,
        "queue_records_per_signal":settings.queue_records_per_signal,
        "queue_bytes_per_signal":settings.queue_bytes_per_signal,
        "max_record_bytes":settings.max_record_bytes,
        "schemas":{"events":EVENT_SCHEMA_VERSION,"projection":TELEMETRY_PROJECTION_SCHEMA_VERSION},
        "sources":sources,
        "precedence":["managed_restrictions","cli","trusted_file","environment","defaults"],
        "supported_environment":OtelEnvironment::supported_variables(),
        "export_health":"unavailable",
        "export_started":false,
    }))
}

pub(crate) fn inspect(args: &Cli, command: &TelemetryCommand) -> Result<()> {
    // Even a parse error can carry untrusted source lines. Keep it out of both streams.
    let report = report(args, command);
    let valid = report.is_ok();
    let status = report.unwrap_or_else(|_redacted| json!({"valid":false,"export_started":false}));
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, &status).context("failed to write telemetry diagnostics")?;
    std::io::Write::write_all(&mut output, b"\n").context("failed to finish telemetry diagnostics")?;
    ensure!(valid, "invalid telemetry settings or command options");
    Ok(())
}
