//! Synthetic diagnostics use a fixed schema with no runtime or config inputs.
use crate::transport::Signal;
use opentelemetry_proto::tonic::{
    collector::{
        logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
        trace::v1::ExportTraceServiceRequest,
    },
    common::v1::{AnyValue, any_value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    metrics::v1::{Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, metric, number_data_point},
    trace::v1::{ResourceSpans, ScopeSpans, Span},
};
use prost::Message;
use uuid::Uuid;

const NAME: &str = "diapason.telemetry.test";

pub(super) fn encode(signal: Signal) -> Vec<u8> {
    let now = chrono::Utc::now()
        .timestamp_nanos_opt()
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_default();
    match signal {
        Signal::Logs => {
            let record = LogRecord {
                time_unix_nano: now,
                body: Some(AnyValue {
                    value: Some(any_value::Value::StringValue(NAME.into())),
                }),
                ..Default::default()
            };
            let scope = ScopeLogs { log_records: vec![record], ..Default::default() };
            let resource = ResourceLogs { scope_logs: vec![scope], ..Default::default() };
            ExportLogsServiceRequest { resource_logs: vec![resource] }.encode_to_vec()
        }
        Signal::Metrics => {
            let point = NumberDataPoint {
                time_unix_nano: now,
                value: Some(number_data_point::Value::AsInt(1)),
                ..Default::default()
            };
            let metric = Metric {
                name: NAME.into(),
                data: Some(metric::Data::Gauge(Gauge { data_points: vec![point] })),
                ..Default::default()
            };
            let scope = ScopeMetrics { metrics: vec![metric], ..Default::default() };
            let resource = ResourceMetrics { scope_metrics: vec![scope], ..Default::default() };
            ExportMetricsServiceRequest { resource_metrics: vec![resource] }.encode_to_vec()
        }
        Signal::Traces => {
            let span = Span {
                trace_id: Uuid::new_v4().into_bytes().into(),
                span_id: Uuid::new_v4().as_bytes().iter().take(8).copied().collect(),
                name: NAME.into(),
                start_time_unix_nano: now,
                end_time_unix_nano: now,
                ..Default::default()
            };
            let scope = ScopeSpans { spans: vec![span], ..Default::default() };
            let resource = ResourceSpans { scope_spans: vec![scope], ..Default::default() };
            ExportTraceServiceRequest { resource_spans: vec![resource] }.encode_to_vec()
        }
    }
}
