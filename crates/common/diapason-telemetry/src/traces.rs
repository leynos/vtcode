//! Isolated, bounded interaction trace capture.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, anyhow, ensure};
use opentelemetry::trace::{Span as _, SpanKind, Status, Tracer as _, TracerProvider as _};
use opentelemetry::{Context, KeyValue};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::transform::common::tonic::ResourceAttributesWithSchema;
use opentelemetry_proto::transform::trace::tonic::group_spans_by_resource_and_scope;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider, Span as SdkSpan, SpanData, SpanLimits, SpanProcessor};
use prost::Message;

const DEFAULT_SERVICE_NAME: &str = "diapason";
const INSTRUMENTATION_SCOPE: &str = "diapason.telemetry";
const INTERACTION_SPAN_NAME: &str = "diapason.interaction";
const OUTCOME_ATTRIBUTE: &str = "diapason.outcome";
const MAX_SERVICE_NAME_BYTES: usize = 64;
const MAX_ENCODED_REQUEST_BYTES: usize = 16 * 1024;
const MAX_CAPTURED_SPANS: usize = 1;
const MAX_ATTRIBUTES_PER_SPAN: u32 = 1;
const MAX_EVENTS_PER_SPAN: u32 = 0;
const MAX_LINKS_PER_SPAN: u32 = 0;
const MAX_ATTRIBUTES_PER_EVENT: u32 = 0;
const MAX_ATTRIBUTES_PER_LINK: u32 = 0;

/// A single interaction span captured without installing global SDK state.
pub(crate) struct Interaction {
    span: SdkSpan,
    provider: SdkTracerProvider,
    finished_span: Arc<Mutex<Option<SpanData>>>,
    resource: Resource,
    started_at: Instant,
    start_time: SystemTime,
}

impl Interaction {
    pub(crate) fn sampled_context(&self) -> Option<opentelemetry::trace::SpanContext> {
        let context = self.span.span_context();
        (context.is_valid() && context.is_sampled()).then(|| context.clone())
    }

    /// Start a root interaction span using only a bounded static service label.
    pub(crate) fn start(service_name: &str, ratio: f64) -> Self {
        let service_name = sanitize_service_name(service_name);
        let resource = Resource::builder_empty().with_service_name(service_name).build();
        let finished_span = Arc::new(Mutex::new(None));
        let processor = CaptureProcessor { finished_span: Arc::clone(&finished_span) };

        let provider = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_sampler(Sampler::TraceIdRatioBased(sanitize_ratio(ratio)))
            .with_span_limits(SpanLimits {
                max_attributes_per_span: MAX_ATTRIBUTES_PER_SPAN,
                max_events_per_span: MAX_EVENTS_PER_SPAN,
                max_links_per_span: MAX_LINKS_PER_SPAN,
                max_attributes_per_event: MAX_ATTRIBUTES_PER_EVENT,
                max_attributes_per_link: MAX_ATTRIBUTES_PER_LINK,
            })
            .with_span_processor(processor)
            .build();
        let tracer = provider.tracer(INSTRUMENTATION_SCOPE);
        let start_time = SystemTime::now();
        let started_at = Instant::now();
        let span = tracer.build_with_context(
            tracer
                .span_builder(INTERACTION_SPAN_NAME)
                .with_kind(SpanKind::Internal)
                .with_start_time(start_time),
            &Context::new(),
        );

        Self {
            span,
            provider,
            finished_span,
            resource,
            started_at,
            start_time,
        }
    }

    /// Finish the interaction and encode its sampled span as an OTLP request.
    pub(crate) fn finish(mut self, success: bool) -> Result<Option<Vec<u8>>> {
        self.span
            .set_attribute(KeyValue::new(OUTCOME_ATTRIBUTE, if success { "success" } else { "failure" }));
        self.span.set_status(if success {
            Status::Ok
        } else {
            Status::Error { description: Cow::Borrowed("") }
        });
        let sampled = self.span.span_context().trace_flags().is_sampled();
        let end_time = self
            .start_time
            .checked_add(self.started_at.elapsed())
            .unwrap_or_else(SystemTime::now);
        self.span.end_with_timestamp(end_time);

        self.provider.shutdown().context("failed to shut down local trace provider")?;
        if !sampled {
            return Ok(None);
        }

        let span = self
            .finished_span
            .lock()
            .map_err(|_poisoned| anyhow!("local trace capture lock was poisoned"))?
            .take();
        let Some(span) = span else {
            return Ok(None);
        };

        encode_request(span, &self.resource).map(Some)
    }
}

#[derive(Debug)]
struct CaptureProcessor {
    finished_span: Arc<Mutex<Option<SpanData>>>,
}

impl SpanProcessor for CaptureProcessor {
    fn on_start(&self, _span: &mut SdkSpan, _context: &Context) {}

    fn on_end(&self, span: SpanData) {
        if !span.span_context.trace_flags().is_sampled() {
            return;
        }

        let Ok(mut finished_span) = self.finished_span.lock() else {
            return;
        };
        if finished_span.is_none() && MAX_CAPTURED_SPANS > 0 {
            *finished_span = Some(span);
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

pub(crate) fn sanitize_service_name(service_name: &str) -> String {
    let is_safe = !service_name.is_empty()
        && service_name.len() <= MAX_SERVICE_NAME_BYTES
        && service_name.bytes().next().is_some_and(|first| first.is_ascii_alphanumeric())
        && service_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));

    if is_safe {
        service_name.to_owned()
    } else {
        DEFAULT_SERVICE_NAME.to_owned()
    }
}

fn sanitize_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() && (0.0..=1.0).contains(&ratio) {
        ratio
    } else {
        // The infallible start API treats invalid sampling input as opt-out.
        0.0
    }
}

fn encode_request(span: SpanData, resource: &Resource) -> Result<Vec<u8>> {
    let resource = ResourceAttributesWithSchema::from(resource);
    let request = ExportTraceServiceRequest {
        resource_spans: group_spans_by_resource_and_scope(vec![span], &resource),
    };
    let encoded_len = request.encoded_len();
    ensure!(encoded_len <= MAX_ENCODED_REQUEST_BYTES, "encoded interaction trace exceeds the local size limit");

    let mut encoded = Vec::with_capacity(encoded_len);
    request
        .encode(&mut encoded)
        .context("failed to encode OTLP interaction trace")?;
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use opentelemetry::Context;
    use opentelemetry::trace::{TraceContextExt as _, Tracer as _, TracerProvider as _};
    use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
    use opentelemetry_proto::tonic::common::v1::any_value::Value;
    use opentelemetry_proto::tonic::trace::v1::status::StatusCode;
    use opentelemetry_sdk::trace::SdkTracerProvider;
    use prost::Message;
    use rstest::rstest;

    use super::{
        DEFAULT_SERVICE_NAME, INTERACTION_SPAN_NAME, Interaction, MAX_ENCODED_REQUEST_BYTES, MAX_SERVICE_NAME_BYTES,
        OUTCOME_ATTRIBUTE,
    };

    fn decode(bytes: &[u8]) -> Result<ExportTraceServiceRequest> {
        Ok(ExportTraceServiceRequest::decode(bytes)?)
    }

    #[rstest]
    #[case(true, "success", StatusCode::Ok)]
    #[case(false, "failure", StatusCode::Error)]
    fn sampled_interaction_encodes_only_safe_outcome(
        #[case] success: bool,
        #[case] expected_outcome: &str,
        #[case] expected_status: StatusCode,
    ) -> Result<()> {
        let bytes = Interaction::start("diapason-test", 1.0)
            .finish(success)?
            .expect("ratio one samples every interaction");
        assert!(bytes.len() <= MAX_ENCODED_REQUEST_BYTES);

        let request = decode(&bytes)?;
        assert_eq!(request.resource_spans.len(), 1);
        let resource_spans = &request.resource_spans[0];
        let resource = resource_spans.resource.as_ref().expect("resource is present");
        assert_eq!(resource.attributes.len(), 1);
        assert_eq!(resource.attributes[0].key, "service.name");
        assert_eq!(
            resource.attributes[0].value.as_ref().and_then(|value| value.value.as_ref()),
            Some(&Value::StringValue("diapason-test".to_owned()))
        );

        assert_eq!(resource_spans.scope_spans.len(), 1);
        let spans = &resource_spans.scope_spans[0].spans;
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert_eq!(span.name, INTERACTION_SPAN_NAME);
        assert!(span.parent_span_id.is_empty());
        assert!(span.end_time_unix_nano >= span.start_time_unix_nano);
        assert_eq!(span.attributes.len(), 1);
        assert_eq!(span.attributes[0].key, OUTCOME_ATTRIBUTE);
        assert_eq!(
            span.attributes[0].value.as_ref().and_then(|value| value.value.as_ref()),
            Some(&Value::StringValue(expected_outcome.to_owned()))
        );
        assert_eq!(span.events.len(), 0);
        assert_eq!(span.links.len(), 0);
        assert_eq!(span.dropped_attributes_count, 0);
        assert_eq!(span.dropped_events_count, 0);
        assert_eq!(span.dropped_links_count, 0);
        assert_eq!(span.status.as_ref().map(|status| status.code), Some(expected_status as i32));
        assert!(span.status.as_ref().is_some_and(|status| status.message.is_empty()));
        Ok(())
    }

    #[rstest]
    #[case("", DEFAULT_SERVICE_NAME)]
    #[case("../workspace/private", DEFAULT_SERVICE_NAME)]
    #[case("service-name", "service-name")]
    fn service_name_is_bounded_and_sanitized(#[case] input: &str, #[case] expected: &str) -> Result<()> {
        let bytes = Interaction::start(input, 1.0)
            .finish(true)?
            .expect("ratio one samples every interaction");
        let request = decode(&bytes)?;
        let attributes = &request.resource_spans[0]
            .resource
            .as_ref()
            .expect("resource is present")
            .attributes;
        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].key, "service.name");
        assert_eq!(
            attributes[0].value.as_ref().and_then(|value| value.value.as_ref()),
            Some(&Value::StringValue(expected.to_owned()))
        );
        assert!(expected.len() <= MAX_SERVICE_NAME_BYTES);
        Ok(())
    }

    #[rstest]
    #[case(64, 64)]
    #[case(65, DEFAULT_SERVICE_NAME.len())]
    fn service_name_length_limit_is_encoded(#[case] input_len: usize, #[case] expected_len: usize) -> Result<()> {
        let input = "s".repeat(input_len);
        let bytes = Interaction::start(&input, 1.0)
            .finish(true)?
            .expect("ratio one samples every interaction");
        assert!(bytes.len() <= MAX_ENCODED_REQUEST_BYTES);

        let request = decode(&bytes)?;
        let name = &request.resource_spans[0]
            .resource
            .as_ref()
            .expect("resource is present")
            .attributes[0]
            .value
            .as_ref()
            .and_then(|value| value.value.as_ref());
        assert!(matches!(name, Some(Value::StringValue(value)) if value.len() == expected_len));
        Ok(())
    }

    #[rstest]
    #[case(1.0, true)]
    #[case(0.0, false)]
    #[case(f64::NAN, false)]
    #[case(f64::INFINITY, false)]
    #[case(-0.1, false)]
    #[case(1.1, false)]
    fn sampling_is_explicit_and_invalid_ratios_fail_closed(#[case] ratio: f64, #[case] sampled: bool) -> Result<()> {
        let result = Interaction::start("diapason-test", ratio).finish(true)?;
        assert_eq!(result.is_some(), sampled);
        Ok(())
    }

    #[rstest]
    fn untrusted_active_context_is_not_used_as_parent() -> Result<()> {
        let parent_provider = SdkTracerProvider::builder().build();
        let parent_tracer = parent_provider.tracer("untrusted-test-parent");
        let parent = parent_tracer.start("untrusted-parent");
        let parent_context = Context::current_with_span(parent);
        let _parent_guard = parent_context.attach();

        let bytes = Interaction::start("diapason-test", 1.0)
            .finish(true)?
            .expect("ratio one samples every interaction");
        let request = decode(&bytes)?;
        let span = &request.resource_spans[0].scope_spans[0].spans[0];
        assert!(span.parent_span_id.is_empty());
        assert_eq!(span.name, INTERACTION_SPAN_NAME);
        Ok(())
    }
}
