//! Typed trusted OTel settings. Parsing and validation perform no I/O.
mod resolve;
pub use resolve::{MetricTemporality, OtelConstraints, OtelEnvironment, OtelSignal, ResolvedOtel, resolve_otel};

use std::fmt;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use url::{Host, Url};

/// Keep deserializer errors containing arbitrary values out of loader diagnostics.
pub(super) fn deserialize_config<'de, D: Deserializer<'de>>(input: D) -> Result<OtelConfig, D::Error> {
    let value = toml::Value::deserialize(input)?;
    value
        .try_into()
        .map_err(|_redacted| serde::de::Error::custom("invalid or unknown setting in telemetry.otel"))
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OtelExporter {
    #[default]
    None,
    Otlp,
}

/// Only the metadata-only contract is supported in this phase.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OtelContent {
    #[default]
    None,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum OtelProtocol {
    #[default]
    #[serde(rename = "http/protobuf")]
    HttpProtobuf,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct OtelSignalConfig {
    pub exporter: OtelExporter,
    pub protocol: OtelProtocol,
    /// Complete signal URL. An absent value leaves resolution to the trusted compositor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub timeout_ms: u64,
}

impl Default for OtelSignalConfig {
    fn default() -> Self {
        Self {
            exporter: OtelExporter::None,
            protocol: OtelProtocol::HttpProtobuf,
            endpoint: None,
            timeout_ms: 1000,
        }
    }
}

impl fmt::Debug for OtelSignalConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtelSignalConfig")
            .field("exporter", &self.exporter)
            .field("protocol", &self.protocol)
            .field("timeout_ms", &self.timeout_ms)
            .finish_non_exhaustive()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct OtelPropagationConfig {
    pub accept_remote_parent: bool,
    pub forward_to_tools: bool,
    pub allowed_destinations: Vec<String>,
    pub baggage_keys: Vec<String>,
}

impl fmt::Debug for OtelPropagationConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtelPropagationConfig")
            .field("accept_remote_parent", &self.accept_remote_parent)
            .field("forward_to_tools", &self.forward_to_tools)
            .finish_non_exhaustive()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct OtelConfig {
    pub enabled: bool,
    pub service_name: String,
    pub content: OtelContent,
    pub shutdown_timeout_ms: u64,
    pub metric_interval_ms: u64,
    pub trace_sample_ratio: f64,
    pub max_record_bytes: usize,
    pub max_attribute_bytes: usize,
    pub max_attributes: usize,
    pub queue_records_per_signal: usize,
    pub queue_bytes_per_signal: usize,
    pub metric_series_per_instrument: usize,
    pub traces: OtelSignalConfig,
    pub metrics: OtelSignalConfig,
    pub logs: OtelSignalConfig,
    pub propagation: OtelPropagationConfig,
}

impl fmt::Debug for OtelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtelConfig")
            .field("enabled", &self.enabled)
            .field("traces", &self.traces)
            .field("metrics", &self.metrics)
            .field("logs", &self.logs)
            .field("propagation", &self.propagation)
            .finish_non_exhaustive()
    }
}

impl Default for OtelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            service_name: "diapason".into(),
            content: OtelContent::None,
            shutdown_timeout_ms: 2000,
            metric_interval_ms: 10000,
            trace_sample_ratio: 1.0,
            max_record_bytes: 16384,
            max_attribute_bytes: 1024,
            max_attributes: 64,
            queue_records_per_signal: 2048,
            queue_bytes_per_signal: 8388608,
            metric_series_per_instrument: 256,
            traces: OtelSignalConfig::default(),
            metrics: OtelSignalConfig::default(),
            logs: OtelSignalConfig::default(),
            propagation: OtelPropagationConfig::default(),
        }
    }
}

impl OtelConfig {
    /// Validate the resolved settings, including dormant signal destinations.
    pub fn validate(&self) -> Result<()> {
        let limits = Self::default();
        ensure!(
            !self.service_name.trim().is_empty()
                && self.service_name.len() <= limits.max_attribute_bytes
                && !self.service_name.contains(char::is_control),
            "invalid telemetry.otel.service_name"
        );
        ensure!(
            (0.0..=1.0).contains(&self.trace_sample_ratio),
            "telemetry.otel.trace_sample_ratio must be between zero and one"
        );
        ensure!(
            (1..=limits.shutdown_timeout_ms).contains(&self.shutdown_timeout_ms) && self.metric_interval_ms > 0,
            "invalid telemetry.otel shutdown timeout or metric interval"
        );
        ensure!(
            (1..=limits.max_record_bytes).contains(&self.max_record_bytes)
                && (1..=limits.max_attribute_bytes.min(self.max_record_bytes)).contains(&self.max_attribute_bytes)
                && (1..=limits.max_attributes).contains(&self.max_attributes)
                && (1..=limits.queue_records_per_signal).contains(&self.queue_records_per_signal)
                && (self.max_record_bytes..=limits.queue_bytes_per_signal).contains(&self.queue_bytes_per_signal)
                && (1..=limits.metric_series_per_instrument).contains(&self.metric_series_per_instrument),
            "invalid telemetry.otel record, attribute, queue or series limit"
        );
        let propagation = &self.propagation;
        ensure!(
            (!propagation.forward_to_tools || !propagation.allowed_destinations.is_empty())
                && propagation.allowed_destinations.iter().all(|entry| !entry.trim().is_empty())
                && propagation.baggage_keys.len() <= 8
                && propagation
                    .baggage_keys
                    .iter()
                    .all(|key| !key.trim().is_empty() && key.len() <= 256),
            "invalid telemetry.otel.propagation allowlist"
        );
        for (name, signal) in [
            ("traces", &self.traces),
            ("metrics", &self.metrics),
            ("logs", &self.logs),
        ] {
            ensure!(
                (1..=OtelSignalConfig::default().timeout_ms).contains(&signal.timeout_ms),
                "invalid telemetry.otel.{name}.timeout_ms"
            );
            if let Some(endpoint) = &signal.endpoint {
                validate_endpoint(endpoint).with_context(|| format!("invalid telemetry.otel.{name}.endpoint"))?;
            } else {
                ensure!(
                    !self.enabled || signal.exporter == OtelExporter::None,
                    "missing telemetry.otel.{name}.endpoint"
                );
            }
        }
        Ok(())
    }
}

fn validate_endpoint(endpoint: &str) -> Result<()> {
    // Reject ambiguous input before URL normalization can erase it.
    let authority = endpoint
        .split_once("://")
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        .and_then(|(_, rest)| rest.split('/').next())
        .unwrap_or_default();
    ensure!(
        !authority.is_empty()
            && !authority.contains('@')
            && !authority.ends_with(':')
            && !endpoint.contains(['\\', '?', '#'])
            && !endpoint.contains(|ch: char| ch.is_control() || ch.is_whitespace()),
        "expected an absolute URL without credentials, query or fragment"
    );
    let url = Url::parse(endpoint).map_err(|_redacted| anyhow::anyhow!("invalid URL"))?;
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    };
    ensure!(
        url.has_host() && url.port() != Some(0) && (url.scheme() == "https" || (url.scheme() == "http" && loopback)),
        "expected HTTPS or loopback HTTP"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
