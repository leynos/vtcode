//! Pure composition of trusted `telemetry.otel` subtrees using ortho_config.
//! Never pass a workspace merge or a default-filled config as a sparse layer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use anyhow::{Result, ensure};
use ortho_config::{MergeComposer, declarative::merge_value};
use serde::Deserialize;
#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};
use url::{Origin, Url};

use super::{OtelConfig, OtelExporter, OtelProtocol, OtelSignalConfig};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum OtelSignal {
    Traces,
    Metrics,
    Logs,
}

impl OtelSignal {
    const ALL: [Self; 3] = [Self::Traces, Self::Metrics, Self::Logs];

    fn name(self) -> &'static str {
        match self {
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Logs => "logs",
        }
    }

    fn settings(self, config: &OtelConfig) -> &OtelSignalConfig {
        match self {
            Self::Traces => &config.traces,
            Self::Metrics => &config.metrics,
            Self::Logs => &config.logs,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MetricTemporality {
    #[default]
    Cumulative,
    Delta,
}

/// Restrictions are checked against the winning values. None leaves a set
/// unrestricted, while an empty set denies every member. Origins compare
/// canonical scheme, host and effective port, never a URL string prefix.
#[derive(Default)]
pub struct OtelConstraints {
    pub disabled: bool,
    pub allowed_origins: Option<Vec<Origin>>,
    pub allowed_signals: Option<BTreeSet<OtelSignal>>,
    pub allowed_protocols: Option<Vec<OtelProtocol>>,
    pub allowed_baggage_keys: Option<BTreeSet<String>>,
    pub allowed_propagation_destinations: Option<BTreeSet<String>>,
    pub deny_remote_parent: bool,
    pub deny_tool_forwarding: bool,
    pub max_trace_sample_ratio: Option<f64>,
}

impl OtelConstraints {
    fn check(&self, config: &OtelConfig) -> Result<()> {
        if let Some(max) = self.max_trace_sample_ratio {
            ensure!(
                (0.0..=1.0).contains(&max) && config.trace_sample_ratio <= max,
                "managed OTel sampling limit violated"
            );
        }
        let propagation = &config.propagation;
        ensure!(
            !(self.deny_remote_parent && propagation.accept_remote_parent
                || self.deny_tool_forwarding && propagation.forward_to_tools)
                && self
                    .allowed_baggage_keys
                    .as_ref()
                    .is_none_or(|keys| propagation.baggage_keys.iter().all(|key| keys.contains(key)))
                && self
                    .allowed_propagation_destinations
                    .as_ref()
                    .is_none_or(|destinations| propagation
                        .allowed_destinations
                        .iter()
                        .all(|name| destinations.contains(name))),
            "managed OTel propagation policy violated"
        );
        for signal in OtelSignal::ALL {
            let settings = signal.settings(config);
            if settings.exporter == OtelExporter::None {
                continue;
            }
            ensure!(
                self.allowed_signals.as_ref().is_none_or(|set| set.contains(&signal))
                    && self
                        .allowed_protocols
                        .as_ref()
                        .is_none_or(|set| set.contains(&settings.protocol)),
                "managed OTel signal or protocol policy violated"
            );
            if let Some(origins) = &self.allowed_origins {
                let url = settings.endpoint.as_deref().and_then(|value| Url::parse(value).ok());
                ensure!(
                    url.is_some_and(|url| origins.contains(&url.origin())),
                    "managed OTel destination policy violated"
                );
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Transport {
    endpoint: Option<String>,
    protocol: Option<String>,
    timeout: Option<String>,
    headers: Option<String>,
}

impl Transport {
    fn capture(prefix: &str, lookup: &mut impl FnMut(&str) -> Option<String>) -> Self {
        let mut read = |field| lookup(&format!("OTEL_EXPORTER_OTLP_{prefix}{field}"));
        Self {
            endpoint: read("ENDPOINT"),
            protocol: read("PROTOCOL"),
            timeout: read("TIMEOUT"),
            headers: read("HEADERS"),
        }
    }
}

#[derive(Default)]
struct SignalEnvironment {
    exporter: Option<String>,
    transport: Transport,
}

/// Snapshot only the supported keys before dotenv or workspace processing.
/// No Debug or Serialize implementation, since headers can carry credentials.
#[derive(Default)]
pub struct OtelEnvironment {
    sdk_disabled: bool,
    service_name: Option<String>,
    interval: Option<String>,
    temporality: Option<String>,
    sampler: Option<String>,
    sampler_arg: Option<String>,
    generic: Transport,
    signals: BTreeMap<OtelSignal, SignalEnvironment>,
}

impl OtelEnvironment {
    /// The caller supplies a lookup into a trusted, pre-dotenv snapshot.
    /// Empty OTel variables have the same meaning as absent variables.
    pub fn capture(mut lookup: impl FnMut(&str) -> Option<String>) -> Self {
        let mut read = |key: &str| lookup(key).filter(|value| !value.is_empty());
        // Discard unapproved resource attributes at the snapshot boundary.
        let resource_service = read("OTEL_RESOURCE_ATTRIBUTES").and_then(|attributes| {
            attributes
                .split(',')
                .find_map(|pair| pair.trim().strip_prefix("service.name=").map(str::to_owned))
        });
        let mut result = Self {
            sdk_disabled: read("OTEL_SDK_DISABLED").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
            service_name: read("OTEL_SERVICE_NAME").or(resource_service),
            interval: read("OTEL_METRIC_EXPORT_INTERVAL"),
            temporality: read("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE"),
            sampler: read("OTEL_TRACES_SAMPLER"),
            sampler_arg: read("OTEL_TRACES_SAMPLER_ARG"),
            generic: Transport::capture("", &mut read),
            signals: BTreeMap::new(),
        };
        for signal in OtelSignal::ALL {
            let name = signal.name().to_ascii_uppercase();
            result.signals.insert(
                signal,
                SignalEnvironment {
                    exporter: read(&format!("OTEL_{name}_EXPORTER")),
                    transport: Transport::capture(&format!("{name}_"), &mut read),
                },
            );
        }
        result
    }

    /// Enumerate the same allowlist used for capture, without reading the host.
    pub fn supported_variables() -> Vec<String> {
        let mut names = Vec::new();
        Self::capture(|key| {
            names.push(key.to_owned());
            None
        });
        names
    }

    fn layer(&self) -> Result<Value> {
        let mut layer = Map::new();
        if let Some(service) = &self.service_name {
            layer.insert("service_name".into(), service.as_str().into());
        }
        if let Some(interval) = &self.interval {
            layer.insert("metric_interval_ms".into(), milliseconds(interval)?);
        }
        ensure!(
            self.sampler
                .as_deref()
                .is_none_or(|sampler| sampler == "parentbased_traceidratio"),
            "unsupported OTEL_TRACES_SAMPLER"
        );
        if let Some(arg) = &self.sampler_arg {
            let ratio = arg
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .ok_or_else(|| anyhow::anyhow!("invalid OTEL_TRACES_SAMPLER_ARG"))?;
            layer.insert("trace_sample_ratio".into(), Value::Number(ratio));
        }
        for (&signal, values) in &self.signals {
            let name = signal.name();
            let mut fields = Map::new();
            let transport = &values.transport;
            if let Some(exporter) = &values.exporter {
                let selector = Value::String(exporter.clone());
                OtelExporter::deserialize(&selector)
                    .map_err(|_redacted| anyhow::anyhow!("unsupported OTel {name} exporter"))?;
                fields.insert("exporter".into(), selector);
            }
            if let Some(endpoint) = &transport.endpoint {
                fields.insert("endpoint".into(), endpoint.as_str().into());
            } else if let Some(base) = &self.generic.endpoint {
                fields.insert("endpoint".into(), format!("{}/v1/{name}", base.trim_end_matches('/')).into());
            }
            if let Some(protocol) = transport.protocol.as_ref().or(self.generic.protocol.as_ref()) {
                fields.insert("protocol".into(), protocol.as_str().into());
            }
            if let Some(timeout) = transport.timeout.as_ref().or(self.generic.timeout.as_ref()) {
                fields.insert("timeout_ms".into(), milliseconds(timeout)?);
            }
            layer.insert(name.into(), Value::Object(fields));
        }
        Ok(Value::Object(layer))
    }

    fn metric_temporality(&self) -> Result<MetricTemporality> {
        match self
            .temporality
            .as_deref()
            .unwrap_or("cumulative")
            .to_ascii_lowercase()
            .as_str()
        {
            "cumulative" => Ok(MetricTemporality::Cumulative),
            "delta" => Ok(MetricTemporality::Delta),
            _ => anyhow::bail!("unsupported OTel metric temporality"),
        }
    }
}

fn milliseconds(value: &str) -> Result<Value> {
    value
        .parse::<u64>()
        .map(Value::from)
        .map_err(|_redacted| anyhow::anyhow!("invalid OTel millisecond value"))
}

/// Header strings remain separate from serializable settings. They use the
/// OTLP environment wire format and require transport-specific decoding.
pub struct ResolvedOtel {
    config: OtelConfig,
    temporality: MetricTemporality,
    headers: BTreeMap<OtelSignal, String>,
}

impl fmt::Debug for ResolvedOtel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedOtel")
            .field("config", &self.config)
            .field("temporality", &self.temporality)
            .finish_non_exhaustive()
    }
}

impl ResolvedOtel {
    pub fn config(&self) -> &OtelConfig {
        &self.config
    }

    pub fn metric_temporality(&self) -> MetricTemporality {
        self.temporality
    }

    /// Secret-bearing. Never log this value or pass it to a child process.
    pub fn headers(&self, signal: OtelSignal) -> Option<&str> {
        self.headers.get(&signal).map(String::as_str)
    }
}

fn decode(value: &Value) -> Result<OtelConfig> {
    // Serde also accepts positional arrays for structs. Require named fields
    // so a sparse layer cannot acquire meaning through field order.
    ensure!(
        value.is_object()
            && ["traces", "metrics", "logs", "propagation"]
                .iter()
                .all(|key| value.get(*key).is_none_or(Value::is_object)),
        "expected named telemetry.otel fields"
    );
    OtelConfig::deserialize(value).map_err(|_redacted| anyhow::anyhow!("invalid or unknown telemetry.otel setting"))
}

/// Supply sparse JSON objects for the trusted file and explicit CLI fields,
/// using `{}` for an absent source. Managed restrictions never activate export.
/// Only consult transport variables after an explicit master opt-in.
pub fn resolve_otel(
    trusted_file: Value,
    cli: Value,
    environment: &OtelEnvironment,
    managed: &OtelConstraints,
    cli_disabled: bool,
) -> Result<ResolvedOtel> {
    // Check source shapes even if a later layer replaces a malformed value.
    // Never merge the deserialized defaults back into a sparse source.
    let file_enabled = decode(&trusted_file)?.enabled;
    let cli_enabled = decode(&cli)?.enabled;
    let opted_in = if cli.get("enabled").is_some() {
        cli_enabled
    } else {
        file_enabled
    };
    let enabled = opted_in && !cli_disabled && !environment.sdk_disabled && !managed.disabled;

    let mut composer = MergeComposer::new();
    composer.push_defaults(serde_json::to_value(OtelConfig::default())?);
    if enabled {
        composer.push_environment(environment.layer()?);
    }
    composer.push_file(trusted_file, None);
    composer.push_cli(cli);
    let mut merged = Value::Object(Map::new());
    for layer in composer.layers() {
        merge_value(&mut merged, layer.into_value());
    }
    let mut config = decode(&merged)?;
    // A hard veto must survive every higher-precedence opt-in.
    config.enabled = enabled;
    config.validate()?;
    let mut result = ResolvedOtel {
        config,
        temporality: MetricTemporality::default(),
        headers: BTreeMap::new(),
    };
    if enabled {
        managed.check(&result.config)?;
        result.temporality = environment.metric_temporality()?;
        for (&signal, values) in &environment.signals {
            if signal.settings(&result.config).exporter == OtelExporter::Otlp
                && let Some(headers) = values.transport.headers.as_ref().or(environment.generic.headers.as_ref())
            {
                ensure!(!headers.contains(char::is_control), "invalid OTel header encoding");
                result.headers.insert(signal, headers.clone());
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
fn snapshot(entries: &[(&str, &str)]) -> OtelEnvironment {
    OtelEnvironment::capture(|key| {
        entries
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned())
    })
}

#[cfg(test)]
#[rstest::rstest]
#[case(false, false, "false", false)]
#[case(true, false, "false", true)]
#[case(false, true, "false", true)]
#[case(false, false, "True", true)]
fn disable_wins(
    #[case] cli_disabled: bool,
    #[case] managed_disabled: bool,
    #[case] sdk_disabled: &str,
    #[case] disabled: bool,
) -> Result<()> {
    let env = snapshot(&[
        ("OTEL_SDK_DISABLED", sdk_disabled),
        ("OTEL_TRACES_EXPORTER", "otlp"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector.example"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "auth=secret"),
    ]);
    let policy = OtelConstraints { disabled: managed_disabled, ..Default::default() };
    let resolved = resolve_otel(json!({}), json!({"enabled": true}), &env, &policy, cli_disabled)?;
    assert_eq!(resolved.config().enabled, !disabled);
    assert_eq!(resolved.headers(OtelSignal::Traces).is_none(), disabled);
    assert!(resolved.headers(OtelSignal::Metrics).is_none());
    assert!(!format!("{resolved:?}").contains("secret"));
    Ok(())
}

#[cfg(test)]
#[rstest::rstest]
#[case(json!({}), json!({}))]
#[case(json!({"enabled": true}), json!({"enabled": false}))]
fn environment_cannot_opt_in(#[case] file: Value, #[case] cli: Value) {
    let env = snapshot(&[
        ("OTEL_ENABLED", "true"),
        ("OTEL_TRACES_EXPORTER", "otlp"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector.example"),
    ]);
    let resolved = resolve_otel(file, cli, &env, &OtelConstraints::default(), false).unwrap();
    assert_eq!(resolved.config(), &OtelConfig::default());
    assert!(!OtelEnvironment::supported_variables().iter().any(|name| name == "OTEL_ENABLED"));
}

#[cfg(test)]
#[rstest::rstest]
#[case("https://collector.example/prefix")]
#[case("https://collector.example/prefix/")]
fn sparse_layers_preserve_siblings(#[case] base: &str) {
    let env = snapshot(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", base),
        ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "https://collector.example/custom"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "800"),
        ("OTEL_EXPORTER_OTLP_METRICS_TIMEOUT", "700"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "auth=generic"),
        ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", "auth=specific"),
        ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "DELTA"),
        ("OTEL_METRIC_EXPORT_INTERVAL", "5000"),
        ("OTEL_SERVICE_NAME", "environment"),
        ("OTEL_TRACES_SAMPLER_ARG", "0.25"),
    ]);
    let file = json!({
        "enabled": true, "service_name": "file",
        "traces": {"exporter": "otlp", "timeout_ms": 600},
        "metrics": {"exporter": "otlp"},
        "logs": {"endpoint": "https://collector.example/file"},
        "propagation": {"baggage_keys": ["old"]}
    });
    let cli = json!({"traces": {"timeout_ms": 400}, "propagation": {"baggage_keys": []}});
    let resolved = resolve_otel(file, cli, &env, &OtelConstraints::default(), false).unwrap();
    let config = resolved.config();
    assert_eq!(config.traces.timeout_ms, 400);
    assert_eq!(config.metrics.timeout_ms, 700);
    assert_eq!(config.logs.timeout_ms, 800);
    assert_eq!(config.service_name, "file");
    assert_eq!(config.metric_interval_ms, 5000);
    assert!((config.trace_sample_ratio - 0.25).abs() < f64::EPSILON);
    assert_eq!(config.traces.endpoint.as_deref(), Some("https://collector.example/custom"));
    assert_eq!(config.metrics.endpoint.as_deref(), Some("https://collector.example/prefix/v1/metrics"));
    assert_eq!(config.logs.endpoint.as_deref(), Some("https://collector.example/file"));
    assert!(config.propagation.baggage_keys.is_empty());
    assert_eq!(resolved.metric_temporality(), MetricTemporality::Delta);
    assert_eq!(resolved.headers(OtelSignal::Traces), Some("auth=specific"));
    assert_eq!(resolved.headers(OtelSignal::Metrics), Some("auth=generic"));
    assert!(resolved.headers(OtelSignal::Logs).is_none());
}

#[cfg(test)]
#[rstest::rstest]
#[case(json!({}), true)]
#[case(json!({"traces":{"endpoint":"https://collector.example:443/custom"}}), true)]
#[case(json!({"traces":{"endpoint":"https://collector.example:444/custom"}}), false)]
#[case(json!({"traces":{"endpoint":"https://collector.example.other/custom"}}), false)]
#[case(json!({"metrics":{"exporter":"otlp"}}), false)]
#[case(json!({"trace_sample_ratio":0.6}), false)]
#[case(json!({"propagation":{"baggage_keys":["unapproved"]}}), false)]
fn managed_limits_apply_after_cli(#[case] cli: Value, #[case] accepted: bool) {
    let policy = OtelConstraints {
        allowed_origins: Some(vec![Url::parse("https://collector.example").unwrap().origin()]),
        allowed_signals: Some(BTreeSet::from([OtelSignal::Traces])),
        max_trace_sample_ratio: Some(0.5),
        allowed_baggage_keys: Some(BTreeSet::new()),
        ..Default::default()
    };
    let file = json!({"enabled":true, "traces":{"exporter":"otlp"}, "trace_sample_ratio":0.5});
    let env = snapshot(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector.example")]);
    assert_eq!(resolve_otel(file, cli, &env, &policy, false).is_ok(), accepted);
}

#[cfg(test)]
#[rstest::rstest]
#[case("OTEL_EXPORTER_OTLP_ENDPOINT", "http://remote.example/secret")]
#[case("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "https://user:secret@collector.example")]
#[case("OTEL_EXPORTER_OTLP_PROTOCOL", "secret")]
#[case("OTEL_EXPORTER_OTLP_TIMEOUT", "secret")]
#[case("OTEL_TRACES_SAMPLER", "secret")]
#[case("OTEL_METRICS_EXPORTER", "secret")]
#[case("OTEL_TRACES_SAMPLER_ARG", "NaN")]
#[case("OTEL_METRIC_EXPORT_INTERVAL", "0")]
fn invalid_environment_is_redacted(#[case] name: &str, #[case] value: &str) {
    let env = snapshot(&[(name, value)]);
    let error = resolve_otel(json!({"enabled":true}), json!({}), &env, &OtelConstraints::default(), false).unwrap_err();
    assert!(!format!("{error:?}").contains("secret"));
}

#[cfg(test)]
#[rstest::rstest]
#[case(json!({"traces":{"headers":"secret"}}))]
#[case(json!({"propagation":{"unknown":true}}))]
#[case(json!({"logs":[]}))]
#[case(json!({"enabled":true,"metrics":{"exporter":"otlp"}}))]
fn invalid_trusted_layer_fails_closed(#[case] file: Value) {
    let error =
        resolve_otel(file, json!({}), &OtelEnvironment::default(), &OtelConstraints::default(), false).unwrap_err();
    assert!(!format!("{error:?}").contains("secret"));
}
