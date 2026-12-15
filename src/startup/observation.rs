//! Bridge trusted, pre-dotenv settings to the one-shot telemetry runtime.
use anyhow::{Context, Result};
use diapason_commons::{DiapasonPaths, env_lock};
use diapason_config::telemetry::{
    MetricTemporality, OtelConstraints, OtelEnvironment, OtelExporter, OtelSignal, OtelSignalConfig, ResolvedOtel,
    resolve_otel,
};
use diapason_telemetry::{
    EventQueue, LogOptions, MetricOptions, TelemetryRuntime, TraceOptions,
    transport::{Signal, Transport},
};
use serde_json::{Value, json};
use std::{ffi::OsString, fmt, time::Duration};

/// Only the filtered, sparse telemetry table. No headers or layer paths.
#[derive(Clone)]
pub(crate) struct Settings(Value);

impl fmt::Debug for Settings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Settings(redacted)")
    }
}

impl Settings {
    pub(super) fn trusted(effective: &toml::Value) -> Option<Self> {
        let table = effective.get("telemetry")?.get("otel")?;
        if !table.get("enabled")?.as_bool()? {
            return None;
        }
        serde_json::to_value(table).ok().map(Self)
    }
}

pub(crate) struct Launch {
    environment: OtelEnvironment,
    config_path: Option<OsString>,
    roots: Option<DiapasonPaths>,
    disabled: bool,
}

impl Launch {
    pub(crate) fn capture(disabled: bool) -> Self {
        Self {
            environment: OtelEnvironment::capture(|name| std::env::var(name).ok()),
            config_path: std::env::var_os("DIAPASON_CONFIG_PATH"),
            roots: DiapasonPaths::resolve().ok(),
            disabled,
        }
    }

    /// Remove exporter secrets before any tool process can inherit them.
    pub(crate) fn clear_exporter_environment() {
        let guard = env_lock::lock();
        for (key, _) in std::env::vars_os() {
            if is_exporter_variable(&key) {
                guard.remove_var(key);
            }
        }
    }

    pub(crate) fn runtime(self, settings: Option<&Settings>) -> Result<Option<TelemetryRuntime>> {
        let Some(settings) = settings else { return Ok(None) };
        if self.disabled
            || self.roots.is_none()
            || self.roots != DiapasonPaths::resolve().ok()
            || self.config_path != std::env::var_os("DIAPASON_CONFIG_PATH")
        {
            return Ok(None);
        }
        let resolved =
            resolve_otel(settings.0.clone(), json!({}), &self.environment, &OtelConstraints::default(), self.disabled)?;
        build(&resolved)
    }
}

pub(super) fn client(
    resolved: &ResolvedOtel,
    signal: OtelSignal,
    config: &OtelSignalConfig,
) -> Result<Option<Transport>> {
    if config.exporter == OtelExporter::None {
        return Ok(None);
    }
    let kind = match signal {
        OtelSignal::Traces => Signal::Traces,
        OtelSignal::Metrics => Signal::Metrics,
        OtelSignal::Logs => Signal::Logs,
    };
    Transport::new(
        kind,
        config.endpoint.as_deref().context("missing OTLP endpoint")?,
        resolved.headers(signal),
        Duration::from_millis(config.timeout_ms),
    )
    .map(Some)
}

fn build(resolved: &ResolvedOtel) -> Result<Option<TelemetryRuntime>> {
    let config = resolved.config();
    if !config.enabled {
        return Ok(None);
    }
    let traces = client(resolved, OtelSignal::Traces, &config.traces)?
        .map(|client| TraceOptions { ratio: config.trace_sample_ratio, client });
    let metrics = client(resolved, OtelSignal::Metrics, &config.metrics)?.map(|client| MetricOptions {
        delta: resolved.metric_temporality() == MetricTemporality::Delta,
        interval: Duration::from_millis(config.metric_interval_ms),
        client,
    });
    let logs = if let Some(client) = client(resolved, OtelSignal::Logs, &config.logs)? {
        Some(LogOptions {
            queue: EventQueue::new(
                config.queue_records_per_signal,
                u64::try_from(config.queue_bytes_per_signal)?,
                config.max_record_bytes,
            )?,
            client,
        })
    } else {
        None
    };
    if traces.is_none() && metrics.is_none() && logs.is_none() {
        return Ok(None);
    }
    Ok(Some(TelemetryRuntime {
        service_name: config.service_name.clone(),
        traces,
        metrics,
        logs,
        shutdown: Duration::from_millis(config.shutdown_timeout_ms),
    }))
}

fn is_exporter_variable(key: &std::ffi::OsStr) -> bool {
    let prefix = b"OTEL_EXPORTER_OTLP_";
    key.as_encoded_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::is_exporter_variable;
    use rstest::rstest;

    #[rstest]
    #[case("OTEL_EXPORTER_OTLP_ENDPOINT", true)]
    #[case("otel_exporter_otlp_logs_headers", true)]
    #[case("OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY", true)]
    #[case("OTEL_SDK_DISABLED", false)]
    #[case("OTHER_OTEL_EXPORTER_OTLP_HEADERS", false)]
    fn exporter_inheritance(#[case] key: &str, #[case] sensitive: bool) {
        assert_eq!(is_exporter_variable(key.as_ref()), sensitive);
    }
}
