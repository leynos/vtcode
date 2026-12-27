//! Diagnostics run before dotenv, provider setup and listener creation.
use super::validation::{parse_cli_config_entries, resolve_config_path, resolve_workspace_path};
use anyhow::{Context, Result, ensure};
use diapason_config::loader::ConfigBuilder;
use diapason_config::telemetry::{
    OtelConstraints, OtelEnvironment, OtelExporter, OtelSignal, OtelSignalConfig, ResolvedOtel, resolve_otel,
};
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

fn send_test(resolved: &ResolvedOtel) -> Result<bool> {
    let config = resolved.config();
    ensure!(config.enabled, "export disabled");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let mut clients = Vec::new();
        for (signal, settings) in [
            (OtelSignal::Logs, &config.logs),
            (OtelSignal::Metrics, &config.metrics),
            (OtelSignal::Traces, &config.traces),
        ] {
            if let Some(client) = super::observation::client(resolved, signal, settings)? {
                clients.push(client);
            }
        }
        ensure!(!clients.is_empty(), "no authorized destination");
        let mut healthy = true;
        for client in clients {
            healthy &= client.probe().await.is_ok();
        }
        Ok(healthy)
    })
}

fn report(args: &Cli, command: &TelemetryCommand, disabled: bool) -> Result<Value> {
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
    let resolved = resolve_otel(trusted, json!({}), &environment, &OtelConstraints::default(), disabled)?;
    let settings = resolved.config();
    let mut sources = origins
        .iter()
        .filter_map(|(key, meta)| {
            key.strip_prefix("telemetry.otel.")
                .map(|field| (field, source_category(&meta.name)))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    // Endpoints default to absent. The resolver adds environment settings only
    // when enabled, below every explicit layer captured by the manager.
    for (field, signal) in [
        ("traces.endpoint", &settings.traces),
        ("metrics.endpoint", &settings.metrics),
        ("logs.endpoint", &settings.logs),
    ] {
        if settings.enabled && signal.endpoint.is_some() {
            sources.entry(field).or_insert("environment");
        }
    }
    let probe = match command {
        TelemetryCommand::Doctor { send_test: true } => Some(send_test(&resolved)?),
        _ => None,
    };
    Ok(json!({
        "operation": match command {TelemetryCommand::Status { .. } => "status", TelemetryCommand::Doctor {..} => "doctor"},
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
        "export_health":match probe {None => "unavailable", Some(true) => "accepted", Some(false) => "failed"},
        "export_started":probe.is_some(),
    }))
}

pub(crate) fn inspect(args: &Cli, command: &TelemetryCommand, disabled: bool) -> Result<()> {
    // Even a parse error can carry untrusted source lines. Keep it out of both streams.
    let report = report(args, command, disabled);
    let valid = report.is_ok();
    let status = report.unwrap_or_else(|_redacted| json!({"valid":false,"export_started":false}));
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, &status).context("failed to write telemetry diagnostics")?;
    std::io::Write::write_all(&mut output, b"\n").context("failed to finish telemetry diagnostics")?;
    ensure!(valid, "invalid telemetry settings or command options");
    ensure!(status["export_health"] != "failed", "telemetry test failed");
    Ok(())
}
