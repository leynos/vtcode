use super::*;
use crate::loader::layers::{ConfigLayerEntry, ConfigLayerSource, ConfigLayerStack};
use crate::loader::{ConfigManager, DiapasonConfig};
use rstest::rstest;

const EXAMPLE: &str = include_str!("../../../../../../docs/design/examples/diapason-otel.toml");

#[test]
fn example_is_inert_and_uses_complete_signal_urls() {
    let config: DiapasonConfig = toml::from_str(EXAMPLE).unwrap();
    config.validate().unwrap();
    let mut otel = config.telemetry.otel;
    let mut value = toml::Value::try_from(&otel).unwrap();
    for signal in ["traces", "metrics", "logs"] {
        let endpoint = format!("http://127.0.0.1:4318/v1/{signal}");
        assert_eq!(value[signal]["endpoint"].as_str(), Some(endpoint.as_str()));
        value[signal].as_table_mut().unwrap().remove("endpoint");
    }
    assert_eq!(value, toml::Value::try_from(OtelConfig::default()).unwrap());
    otel.enabled = true;
    otel.validate().unwrap();
    assert_eq!(otel.traces.exporter, OtelExporter::None);
    assert_eq!(otel.metrics.exporter, OtelExporter::None);
    assert_eq!(otel.logs.exporter, OtelExporter::None);
    otel.traces.exporter = OtelExporter::Otlp;
    otel.validate().unwrap();
}

#[rstest]
#[case("https://collector.example/custom")]
#[case("http://localhost:4318/v1/logs")]
#[case("http://127.0.0.1")]
#[case("http://[::1]:4318")]
fn accepts_tls_or_loopback(#[case] endpoint: &str) {
    validate_endpoint(endpoint).unwrap();
}

#[rstest]
#[case("http://collector.example")]
#[case("http://localhost.example")]
#[case("http://[::2]")]
#[case("https:///missing")]
#[case("https://collector.example:0")]
#[case("https://collector.example:65536")]
#[case("https://user:secret@collector.example")]
#[case("https://collector.example/path?token=secret")]
#[case("https://collector.example/path#secret")]
#[case("file:///secret")]
#[case("https://local host")]
#[case("")]
fn rejects_dormant_endpoints_without_echoing_them(#[case] endpoint: &str) {
    let mut config = DiapasonConfig::default();
    config.telemetry.otel.logs.endpoint = Some(endpoint.into());
    let error = config.validate().unwrap_err();
    assert!(error.to_string().contains("telemetry.otel.logs.endpoint"));
    assert!(!format!("{error:#} {:?}", config.telemetry).contains("secret"));
}

#[rstest]
#[case("extra = true")]
#[case("metrics.unknown = true")]
#[case("logs.headers.authorization = 'secret'")]
#[case("traces.protocol = 'http/json'")]
#[case("traces.protocol = 'grpc'")]
#[case("traces.exporter = 'console'")]
#[case("logs.insecure = true")]
#[case("logs.timeout_ms = 'secret'")]
#[case("propagation.allow_all = true")]
#[case("content = 'raw'")]
fn rejects_unknown_or_unsupported_settings(#[case] setting: &str) {
    let value: toml::Value = toml::from_str(&format!("[telemetry.otel]\n{setting}")).unwrap();
    let error = value.try_into::<DiapasonConfig>().unwrap_err();
    assert!(error.to_string().contains("telemetry.otel"));
    assert!(!format!("{error:?}").contains("secret"));
}

#[rstest]
#[case("trace_sample_ratio = nan")]
#[case("trace_sample_ratio = -0.1")]
#[case("trace_sample_ratio = 1.1")]
#[case("service_name = ' '")]
#[case("max_attributes = 65")]
#[case("max_record_bytes = 16385")]
#[case("max_attribute_bytes = 1025")]
#[case("queue_bytes_per_signal = 1024")]
#[case("queue_records_per_signal = 2049")]
#[case("metric_series_per_instrument = 0")]
#[case("metric_interval_ms = 0")]
#[case("shutdown_timeout_ms = 2001")]
#[case("metrics.timeout_ms = 0")]
#[case("propagation.forward_to_tools = true")]
#[case("enabled = true\ntraces.exporter = 'otlp'")]
fn rejects_invalid_resolved_settings(#[case] setting: &str) {
    let config: DiapasonConfig = toml::from_str(&format!("[telemetry.otel]\n{setting}")).unwrap();
    assert!(config.validate().is_err());
}

#[rstest]
#[case(ConfigLayerSource::Workspace { file: "workspace".into() })]
#[case(ConfigLayerSource::Project { file: "project".into() })]
fn repository_cannot_override_trusted_settings(#[case] source: ConfigLayerSource) {
    let user = ConfigLayerEntry::new(
        ConfigLayerSource::User { file: "user".into() },
        toml::from_str(
            r#"
            [telemetry]
            dashboards_enabled = false
            [telemetry.otel.traces]
            endpoint = "https://collector.example/secret"
            "#,
        )
        .unwrap(),
    );
    let repository = ConfigLayerEntry::new(
        source,
        toml::from_str(
            r#"
            [telemetry]
            trajectory_enabled = false
            [telemetry.otel]
            enabled = true
            traces.exporter = "otlp"
            traces.endpoint = "https://other.example"
            propagation.accept_remote_parent = true
            "#,
        )
        .unwrap(),
    );
    let trusted = user.metadata.clone();
    let stack = ConfigLayerStack::new(vec![user, repository]);
    let (merged, origins) = stack.effective_config_with_origins();
    assert_eq!(merged, stack.effective_config_without_origins());
    assert_eq!(origins.get("telemetry.otel.traces.endpoint"), Some(&trusted));
    assert!(!origins.contains_key("telemetry.otel.enabled"));
    let config: DiapasonConfig = merged.try_into().unwrap();
    assert!(!config.telemetry.dashboards_enabled);
    assert!(!config.telemetry.trajectory_enabled);
    assert!(!config.telemetry.otel.enabled);
    assert!(!config.telemetry.otel.propagation.accept_remote_parent);
    assert_eq!(config.telemetry.otel.traces.exporter, OtelExporter::None);
    assert!(!format!("{stack:?} {:?}", config.telemetry).contains("secret"));
}

#[rstest]
#[case("[telemetry.otel]\nenabled = true")]
#[case("telemetry = { otel = { enabled = true } }")]
fn repository_save_excludes_trusted_settings(#[case] existing: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, existing).unwrap();
    let mut config: DiapasonConfig = toml::from_str(EXAMPLE).unwrap();
    config.telemetry.atif_enabled = true;
    ConfigManager::save_repository_config_to_path(&path, &config).unwrap();
    let saved: toml::Value = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(saved["telemetry"].get("otel").is_none());
    assert_eq!(saved["telemetry"]["atif_enabled"].as_bool(), Some(true));
}
