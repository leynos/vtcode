//! Privacy-safe encoding of queued projections as OTLP log requests.

use std::mem;

use anyhow::{Context, ensure};
use chrono::{DateTime, Utc};
use diapason_exec_events::projection::{
    EvidenceProvenance, TELEMETRY_PROJECTION_SCHEMA_VERSION, ThreadEventProjection,
};
use opentelemetry_proto::tonic::{
    collector::logs::v1::ExportLogsServiceRequest,
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs, SeverityNumber},
    resource::v1::Resource,
};
use prost::Message;

const MAX_BATCH_RECORDS: usize = 256;
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const MAX_RECORD_BYTES: usize = 16 * 1024;
const MAX_STRING_ATTRIBUTE_BYTES: usize = 1024;
const SCOPE_NAME: &str = "diapason-telemetry";

/// Encodes queued JSON projections as one or more bounded OTLP protobuf log
/// requests, retaining input order across requests.
pub(crate) fn encode_logs(
    service_name: &str,
    batch: Vec<Box<[u8]>>,
    context: Option<&opentelemetry::trace::SpanContext>,
) -> anyhow::Result<Vec<Vec<u8>>> {
    validate_service_name(service_name)?;
    if batch.is_empty() {
        return Ok(Vec::new());
    }

    let mut log_records = Vec::with_capacity(batch.len());
    for (index, encoded_projection) in batch.into_iter().enumerate() {
        ensure!(
            encoded_projection.len() <= MAX_RECORD_BYTES,
            "telemetry projection exceeds the per-record size limit"
        );
        let projection: ThreadEventProjection = serde_json::from_slice(&encoded_projection)
            .with_context(|| format!("invalid telemetry projection at batch index {index}"))?;
        let mut record = to_log_record(projection)
            .with_context(|| format!("could not convert telemetry projection at batch index {index}"))?;
        if let Some(context) = context {
            record.trace_id = context.trace_id().to_bytes().to_vec();
            record.span_id = context.span_id().to_bytes().to_vec();
            record.flags = u32::from(context.trace_flags().to_u8());
        }
        log_records.push(record);
    }

    split_log_records(service_name, log_records, MAX_BATCH_RECORDS, MAX_BATCH_BYTES)
}

fn validate_service_name(service_name: &str) -> anyhow::Result<()> {
    ensure!(!service_name.is_empty(), "service.name must not be empty");
    ensure!(
        service_name.len() <= MAX_STRING_ATTRIBUTE_BYTES,
        "service.name exceeds the string attribute size limit"
    );
    Ok(())
}

fn to_log_record(projection: ThreadEventProjection) -> anyhow::Result<LogRecord> {
    ensure!(
        projection.schema_version == TELEMETRY_PROJECTION_SCHEMA_VERSION,
        "unsupported telemetry projection schema version"
    );

    let event_time = unix_time_nanos(&projection.timestamp).context("invalid telemetry event timestamp")?;
    let observed_time =
        unix_time_nanos(&projection.observed_timestamp).context("invalid telemetry observation timestamp")?;
    let event_kind = projection.event.event_kind;
    let mut attributes = Vec::with_capacity(10);
    attributes.push(string_attribute("diapason.telemetry.schema_version", projection.schema_version));
    attributes.push(string_attribute("diapason.event.id", projection.event_id.to_string()));
    attributes.push(integer_attribute(
        "diapason.event.sequence",
        to_otlp_integer("diapason.event.sequence", projection.sequence)?,
    ));
    attributes.push(string_attribute("diapason.evidence.source", evidence_source(projection.evidence_provenance)));
    attributes.push(string_attribute("diapason.event.kind", event_kind.as_str()));

    if let Some(item_kind) = projection.event.item_kind {
        attributes.push(string_attribute("diapason.item.kind", item_kind.as_str()));
    }
    if let Some(usage) = projection.event.usage {
        attributes.push(integer_attribute(
            "diapason.usage.input_tokens",
            to_otlp_integer("diapason.usage.input_tokens", usage.input_tokens)?,
        ));
        attributes.push(integer_attribute(
            "diapason.usage.cached_input_tokens",
            to_otlp_integer("diapason.usage.cached_input_tokens", usage.cached_input_tokens)?,
        ));
        attributes.push(integer_attribute(
            "diapason.usage.cache_creation_tokens",
            to_otlp_integer("diapason.usage.cache_creation_tokens", usage.cache_creation_tokens)?,
        ));
        attributes.push(integer_attribute(
            "diapason.usage.output_tokens",
            to_otlp_integer("diapason.usage.output_tokens", usage.output_tokens)?,
        ));
    }
    if let Some(duration_ms) = projection.event.duration_ms {
        attributes
            .push(integer_attribute("diapason.duration_ms", to_otlp_integer("diapason.duration_ms", duration_ms)?));
    }

    Ok(LogRecord {
        time_unix_nano: event_time,
        observed_time_unix_nano: observed_time,
        severity_number: SeverityNumber::Unspecified as i32,
        severity_text: String::new(),
        body: None,
        attributes,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: Vec::new(),
        span_id: Vec::new(),
        event_name: format!("diapason.{}", event_kind.as_str()),
    })
}

fn unix_time_nanos(timestamp: &DateTime<Utc>) -> anyhow::Result<u64> {
    let seconds = u64::try_from(timestamp.timestamp()).context("timestamp predates the Unix epoch")?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|whole_seconds| whole_seconds.checked_add(u64::from(timestamp.timestamp_subsec_nanos())))
        .context("timestamp exceeds the OTLP Unix nanosecond range")
}

fn to_otlp_integer(attribute_name: &'static str, value: u64) -> anyhow::Result<i64> {
    i64::try_from(value).with_context(|| format!("{attribute_name} exceeds OTLP's signed integer range"))
}

fn evidence_source(provenance: EvidenceProvenance) -> &'static str {
    match provenance {
        EvidenceProvenance::Runtime => "runtime",
        EvidenceProvenance::Provider => "provider",
        EvidenceProvenance::Launcher => "launcher",
        EvidenceProvenance::Import => "import",
    }
}

fn string_attribute(key: &'static str, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.to_owned(),
        value: Some(AnyValue {
            value: Some(any_value::Value::StringValue(value.into())),
        }),
        key_strindex: 0,
    }
}

fn integer_attribute(key: &'static str, value: i64) -> KeyValue {
    KeyValue {
        key: key.to_owned(),
        value: Some(AnyValue { value: Some(any_value::Value::IntValue(value)) }),
        key_strindex: 0,
    }
}

fn empty_request(service_name: &str) -> ExportLogsServiceRequest {
    ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(Resource {
                attributes: vec![string_attribute("service.name", service_name)],
                dropped_attributes_count: 0,
                entity_refs: Vec::new(),
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: SCOPE_NAME.to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    attributes: Vec::new(),
                    dropped_attributes_count: 0,
                }),
                log_records: Vec::new(),
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

fn log_records_mut(request: &mut ExportLogsServiceRequest) -> anyhow::Result<&mut Vec<LogRecord>> {
    request
        .resource_logs
        .first_mut()
        .and_then(|resource_logs| resource_logs.scope_logs.first_mut())
        .map(|scope_logs| &mut scope_logs.log_records)
        .context("constructed OTLP logs request is missing its resource or scope")
}

fn split_log_records(
    service_name: &str,
    log_records: Vec<LogRecord>,
    max_records: usize,
    max_bytes: usize,
) -> anyhow::Result<Vec<Vec<u8>>> {
    validate_service_name(service_name)?;
    ensure!(max_records > 0, "OTLP batch record limit must be positive");
    ensure!(max_bytes > 0, "OTLP batch byte limit must be positive");

    let mut requests = Vec::new();
    let mut request = empty_request(service_name);

    for log_record in log_records {
        if log_records_mut(&mut request)?.len() == max_records {
            requests.push(mem::replace(&mut request, empty_request(service_name)).encode_to_vec());
        }

        log_records_mut(&mut request)?.push(log_record);
        if request.encoded_len() > max_bytes {
            let overflow_record = log_records_mut(&mut request)?
                .pop()
                .context("OTLP request overflow did not contain the new record")?;
            ensure!(!log_records_mut(&mut request)?.is_empty(), "one OTLP log record exceeds the batch byte limit");

            requests.push(mem::replace(&mut request, empty_request(service_name)).encode_to_vec());
            log_records_mut(&mut request)?.push(overflow_record);
            ensure!(request.encoded_len() <= max_bytes, "one OTLP log record exceeds the batch byte limit");
        }
    }

    if !log_records_mut(&mut request)?.is_empty() {
        ensure!(request.encoded_len() <= max_bytes, "OTLP logs request exceeds the batch byte limit");
        requests.push(request.encode_to_vec());
    }

    Ok(requests)
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result, ensure};
    use chrono::{DateTime, TimeZone, Utc};
    use diapason_exec_events::projection::{EventProjection, ProjectedEventKind, ProjectedUsage};
    use opentelemetry_proto::tonic::{
        collector::logs::v1::ExportLogsServiceRequest,
        common::v1::{AnyValue, KeyValue, any_value},
        logs::v1::LogRecord,
    };
    use prost::Message;
    use rstest::rstest;
    use serde_json::Value;
    use uuid::Uuid;

    use super::*;

    const PRIVATE_CANARY: &str = "RAW_PRIVATE_LOG_CONTENT_CANARY";

    fn timestamp(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, second)
            .single()
            .expect("valid fixture timestamp")
    }

    fn projection(sequence: u64, event_kind: ProjectedEventKind) -> ThreadEventProjection {
        ThreadEventProjection {
            schema_version: TELEMETRY_PROJECTION_SCHEMA_VERSION.to_owned(),
            event_id: Uuid::from_u128(u128::from(sequence) + 1),
            sequence,
            timestamp: timestamp(0),
            observed_timestamp: timestamp(1),
            evidence_provenance: EvidenceProvenance::Provider,
            event: EventProjection {
                event_kind,
                item_kind: None,
                usage: Some(ProjectedUsage {
                    input_tokens: 1_000,
                    cached_input_tokens: 200,
                    cache_creation_tokens: 50,
                    output_tokens: 300,
                }),
                duration_ms: Some(25),
            },
        }
    }

    fn encode_projection(projection: &ThreadEventProjection) -> Result<Box<[u8]>> {
        Ok(serde_json::to_vec(projection)?.into_boxed_slice())
    }

    fn attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a AnyValue> {
        attributes.iter().find(|attribute| attribute.key == key)?.value.as_ref()
    }

    fn string_attribute_value<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
        match attribute(attributes, key)?.value.as_ref()? {
            any_value::Value::StringValue(value) => Some(value),
            _ => None,
        }
    }

    fn integer_attribute_value(attributes: &[KeyValue], key: &str) -> Option<i64> {
        match attribute(attributes, key)?.value.as_ref()? {
            any_value::Value::IntValue(value) => Some(*value),
            _ => None,
        }
    }

    fn decode_request(encoded: &[u8]) -> Result<ExportLogsServiceRequest> {
        ExportLogsServiceRequest::decode(encoded).context("decode OTLP logs request")
    }

    fn records(request: &ExportLogsServiceRequest) -> Result<&[LogRecord]> {
        request
            .resource_logs
            .first()
            .and_then(|resource_logs| resource_logs.scope_logs.first())
            .map(|scope_logs| scope_logs.log_records.as_slice())
            .context("OTLP logs request has no resource scope")
    }

    fn records_with(service_name: &str, records: Vec<LogRecord>) -> Result<ExportLogsServiceRequest> {
        let mut request = empty_request(service_name);
        log_records_mut(&mut request)?.extend(records);
        Ok(request)
    }

    #[rstest]
    fn encodes_typed_projection_metadata_as_decodable_otlp_logs() -> Result<()> {
        let event = projection(7, ProjectedEventKind::TurnCompleted);
        let expected_event_id = event.event_id.to_string();
        let requests = encode_logs("diapason", vec![encode_projection(&event)?], None)?;

        assert_eq!(requests.len(), 1);
        let request = decode_request(&requests[0])?;
        assert_eq!(request.resource_logs.len(), 1);
        let resource_logs = request.resource_logs.first().context("resource logs missing")?;
        let resource = resource_logs.resource.as_ref().context("resource missing")?;
        assert_eq!(string_attribute_value(&resource.attributes, "service.name"), Some("diapason"));

        let scope_logs = resource_logs.scope_logs.first().context("scope logs missing")?;
        let scope = scope_logs.scope.as_ref().context("instrumentation scope missing")?;
        assert_eq!(scope.name, SCOPE_NAME);
        assert_eq!(scope.version, env!("CARGO_PKG_VERSION"));
        assert!(resource_logs.schema_url.is_empty());
        assert!(scope_logs.schema_url.is_empty());

        let record = scope_logs.log_records.first().context("log record missing")?;
        assert_eq!(record.event_name, "diapason.turn.completed");
        assert_eq!(record.time_unix_nano, unix_time_nanos(&event.timestamp)?);
        assert_eq!(record.observed_time_unix_nano, unix_time_nanos(&event.observed_timestamp)?);
        assert!(record.body.is_none());
        assert!(record.trace_id.is_empty());
        assert!(record.span_id.is_empty());
        assert_eq!(string_attribute_value(&record.attributes, "diapason.telemetry.schema_version"), Some("1.0.0"));
        assert_eq!(string_attribute_value(&record.attributes, "diapason.event.id"), Some(expected_event_id.as_str()));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.event.sequence"), Some(7));
        assert_eq!(string_attribute_value(&record.attributes, "diapason.evidence.source"), Some("provider"));
        assert_eq!(string_attribute_value(&record.attributes, "diapason.event.kind"), Some("turn.completed"));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.usage.input_tokens"), Some(1_000));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.usage.cached_input_tokens"), Some(200));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.usage.cache_creation_tokens"), Some(50));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.usage.output_tokens"), Some(300));
        assert_eq!(integer_attribute_value(&record.attributes, "diapason.duration_ms"), Some(25));
        Ok(())
    }

    #[rstest]
    fn drops_unknown_and_private_json_fields_before_encoding() -> Result<()> {
        let mut source = projection(3, ProjectedEventKind::ItemCompleted);
        source.event.usage = None;
        source.event.duration_ms = None;
        let mut value = serde_json::to_value(source)?;
        let root = value.as_object_mut().context("projection should be an object")?;
        let _previous = root.insert("raw_prompt".to_owned(), Value::String(PRIVATE_CANARY.to_owned()));
        let event = root
            .get_mut("event")
            .and_then(Value::as_object_mut)
            .context("event projection missing")?;
        let _previous = event.insert("tool_arguments".to_owned(), Value::String(PRIVATE_CANARY.to_owned()));
        let _previous = event.insert("item_kind".to_owned(), Value::String("web_search".to_owned()));

        let encoded_projection = serde_json::to_vec(&value)?.into_boxed_slice();
        let requests = encode_logs("diapason", vec![encoded_projection], None)?;
        let encoded = requests.first().context("encoded request missing")?;
        assert!(
            !encoded
                .windows(PRIVATE_CANARY.len())
                .any(|window| window == PRIVATE_CANARY.as_bytes())
        );

        let request = decode_request(encoded)?;
        let record = records(&request)?.first().context("log record missing")?;
        assert!(record.body.is_none());
        assert_eq!(record.event_name, "diapason.item.completed");
        assert_eq!(string_attribute_value(&record.attributes, "diapason.item.kind"), Some("web_search"));
        assert_eq!(record.attributes.len(), 6);
        for attribute in &record.attributes {
            ensure!(attribute.key.starts_with("diapason."), "unexpected exported attribute key");
        }
        Ok(())
    }

    #[rstest]
    fn preserves_record_order_and_count_cap_across_requests() -> Result<()> {
        let batch = (0..=u64::try_from(MAX_BATCH_RECORDS)?)
            .map(|sequence| {
                let event_kind = if sequence % 2 == 0 {
                    ProjectedEventKind::ThreadStarted
                } else {
                    ProjectedEventKind::PermissionResolved
                };
                encode_projection(&projection(sequence, event_kind))
            })
            .collect::<Result<Vec<_>>>()?;

        let requests = encode_logs("diapason", batch, None)?;
        assert_eq!(requests.len(), 2);
        let mut sequences = Vec::new();
        let mut event_names = Vec::new();
        for encoded in requests {
            assert!(encoded.len() <= MAX_BATCH_BYTES);
            let request = decode_request(&encoded)?;
            let batch_records = records(&request)?;
            assert!(batch_records.len() <= MAX_BATCH_RECORDS);
            for record in batch_records {
                sequences.push(
                    integer_attribute_value(&record.attributes, "diapason.event.sequence")
                        .context("sequence missing")?,
                );
                event_names.push(record.event_name.clone());
            }
        }
        assert_eq!(sequences, (0..=i64::try_from(MAX_BATCH_RECORDS)?).collect::<Vec<_>>());
        assert_eq!(event_names.len(), MAX_BATCH_RECORDS + 1);
        assert_eq!(event_names[0], "diapason.thread.started");
        assert_eq!(event_names[1], "diapason.permission.resolved");
        Ok(())
    }

    #[rstest]
    fn splits_on_encoded_protobuf_size_with_wrapper_overhead() -> Result<()> {
        let log_records = [1, 2, 3]
            .into_iter()
            .map(|sequence| to_log_record(projection(sequence, ProjectedEventKind::ThreadStarted)))
            .collect::<Result<Vec<_>>>()?;
        let two_record_limit = records_with("diapason", log_records[..2].to_vec())?.encoded_len();
        let three_record_size = records_with("diapason", log_records.clone())?.encoded_len();
        assert!(three_record_size > two_record_limit);

        let encoded = split_log_records("diapason", log_records, MAX_BATCH_RECORDS, two_record_limit)?;
        assert_eq!(encoded.len(), 2);
        assert_eq!(records(&decode_request(&encoded[0])?)?.len(), 2);
        assert_eq!(records(&decode_request(&encoded[1])?)?.len(), 1);
        assert!(encoded.iter().all(|request| request.len() <= two_record_limit));
        Ok(())
    }

    #[rstest]
    fn rejects_unknown_versions_and_unrepresentable_unsigned_attributes() -> Result<()> {
        let mut unsupported = projection(1, ProjectedEventKind::ThreadStarted);
        unsupported.schema_version = "99.0.0".to_owned();
        assert!(encode_logs("diapason", vec![encode_projection(&unsupported)?], None).is_err());

        let overflow = projection(u64::MAX, ProjectedEventKind::ThreadStarted);
        assert!(encode_logs("diapason", vec![encode_projection(&overflow)?], None).is_err());
        Ok(())
    }
}
