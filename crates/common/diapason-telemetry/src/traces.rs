//! Isolated, bounded interaction trace capture.

use crate::outcome::Outcome;
use diapason_exec_events::ThreadEvent;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, anyhow, ensure};
use opentelemetry::trace::{Span as _, SpanKind, TraceContextExt as _, Tracer as _, TracerProvider as _};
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
const MAX_TURNS: u16 = 32;
const MAX_INFERENCES: u16 = 16;
const MAX_ATTEMPTS: u16 = 12;
// Logical inference can carry seven bounded billing attributes alongside
// identity, attempt, usage, latency and terminal outcome.
const MAX_ATTRIBUTES_PER_SPAN: u32 = 16;
const MAX_EVENTS_PER_SPAN: u32 = 0;
const MAX_LINKS_PER_SPAN: u32 = 0;
const MAX_ATTRIBUTES_PER_EVENT: u32 = 0;
const MAX_ATTRIBUTES_PER_LINK: u32 = 0;

/// A single interaction span captured without installing global SDK state.
pub(crate) struct Interaction {
    span: SdkSpan,
    turn: Option<SdkSpan>,
    turn_index: u16,
    inferences: u16,
    attempts: u16,
    provider: SdkTracerProvider,
    finished: Arc<Mutex<Vec<SpanData>>>,
    resource: Resource,
    started_at: Instant,
    start_time: SystemTime,
}

pub(crate) struct InferenceSpan {
    span: SdkSpan,
    started: SystemTime,
}

pub(crate) struct AttemptSpan {
    span: SdkSpan,
    started: SystemTime,
}

impl AttemptSpan {
    pub(crate) fn finish(mut self, outcome: Outcome, elapsed: Duration, class: Option<&'static str>) {
        if let Some(class) = class {
            self.span.set_attribute(KeyValue::new("error.type", class));
        }
        finish_span(&mut self.span, outcome, self.started.checked_add(elapsed).unwrap_or(self.started));
    }
}

impl InferenceSpan {
    pub(crate) fn cost(&mut self, selected: Option<crate::cost::Selected>) {
        crate::cost::annotate(&mut self.span, selected);
    }

    pub(crate) fn usage(&mut self, status: &'static str) {
        self.span.set_attribute(KeyValue::new("diapason.usage.completeness", status));
    }

    pub(crate) fn context(&self) -> opentelemetry::trace::SpanContext {
        self.span.span_context().clone()
    }

    pub(crate) fn finish(mut self, outcome: Outcome, elapsed: Duration, first: Option<Duration>) {
        if let Some(first) = first {
            self.span
                .set_attribute(KeyValue::new("gen_ai.response.time_to_first_chunk", first.as_secs_f64()));
        }
        finish_span(&mut self.span, outcome, self.started.checked_add(elapsed).unwrap_or(self.started));
    }
}

impl Interaction {
    pub(crate) fn attempt(&mut self, parent: &opentelemetry::trace::SpanContext, index: u32) -> Option<AttemptSpan> {
        if self.attempts >= MAX_ATTEMPTS || parent.trace_id() != self.span.span_context().trace_id() {
            return None;
        }
        self.attempts += 1;
        let context = Context::new().with_remote_span_context(parent.clone());
        let started = self.timestamp();
        let tracer = self.provider.tracer(INSTRUMENTATION_SCOPE);
        let span = tracer.build_with_context(
            tracer
                .span_builder("diapason.provider.attempt")
                .with_kind(SpanKind::Client)
                .with_start_time(started)
                .with_attributes([
                    KeyValue::new("diapason.attempt.id", uuid::Uuid::new_v4().to_string()),
                    KeyValue::new("diapason.attempt.index", i64::from(index)),
                ]),
            &context,
        );
        Some(AttemptSpan { span, started })
    }

    pub(crate) fn inference(&mut self, identity: crate::inference::Identity) -> Option<InferenceSpan> {
        if !self.span.span_context().is_sampled() || self.inferences >= MAX_INFERENCES {
            return None;
        }
        self.inferences += 1;
        let parent = self.turn.as_ref().unwrap_or(&self.span);
        let context = Context::new().with_remote_span_context(parent.span_context().clone());
        let tracer = self.provider.tracer(INSTRUMENTATION_SCOPE);
        let started = self.timestamp();
        let name = identity
            .model
            .map_or_else(|| "chat".to_owned(), |model| format!("chat {model}"));
        let span = tracer.build_with_context(
            tracer
                .span_builder(name)
                .with_kind(SpanKind::Client)
                .with_start_time(started)
                .with_attributes(
                    identity
                        .attributes()
                        .into_iter()
                        .chain([KeyValue::new("diapason.operation.id", uuid::Uuid::new_v4().to_string())])
                        .chain(
                            crate::attempts::agent_id()
                                .map(|id| KeyValue::new("diapason.agent.attempt.id", id.to_string())),
                        ),
                ),
            &context,
        );
        Some(InferenceSpan { span, started })
    }

    pub(crate) fn sampled_context(&self) -> Option<opentelemetry::trace::SpanContext> {
        let context = self.span.span_context();
        (context.is_valid() && context.is_sampled()).then(|| context.clone())
    }

    /// Start a root interaction span using only a bounded static service label.
    pub(crate) fn start(service_name: &str, ratio: f64) -> Self {
        let service_name = sanitize_service_name(service_name);
        let resource = Resource::builder_empty().with_service_name(service_name).build();
        let finished = Arc::new(Mutex::new(Vec::new()));
        let processor = CaptureProcessor { finished: Arc::clone(&finished) };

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
            finished,
            turn: None,
            turn_index: 0,
            inferences: 0,
            attempts: 0,
            resource,
            started_at,
            start_time,
        }
    }

    fn timestamp(&self) -> SystemTime {
        self.start_time
            .checked_add(self.started_at.elapsed())
            .unwrap_or(self.start_time)
    }

    pub(crate) fn observe(&mut self, event: &ThreadEvent) {
        if !self.span.span_context().is_sampled() {
            return;
        }
        match event {
            ThreadEvent::TurnStarted(_) => {
                self.end_turn(Outcome::Abandoned);
                if self.turn_index >= MAX_TURNS {
                    return;
                }
                self.turn_index += 1;
                let parent = Context::new().with_remote_span_context(self.span.span_context().clone());
                let tracer = self.provider.tracer(INSTRUMENTATION_SCOPE);
                let mut turn = tracer.build_with_context(
                    tracer.span_builder("diapason.turn").with_start_time(self.timestamp()),
                    &parent,
                );
                turn.set_attribute(KeyValue::new("diapason.turn.index", i64::from(self.turn_index)));
                self.turn = Some(turn);
            }
            ThreadEvent::TurnCompleted(_) => self.end_turn(Outcome::Success),
            ThreadEvent::TurnFailed(_) | ThreadEvent::TurnBlocked(_) => self.end_turn(Outcome::Failure),
            ThreadEvent::ThreadCompleted(event) => {
                let outcome = Outcome::Success.terminal(event.subtype);
                self.end_turn(if outcome == Outcome::Success {
                    Outcome::Abandoned
                } else {
                    outcome
                });
            }
            _ => {}
        }
    }

    fn end_turn(&mut self, outcome: Outcome) {
        if let Some(mut turn) = self.turn.take() {
            finish_span(&mut turn, outcome, self.timestamp());
        }
    }

    pub(crate) fn end(&mut self, outcome: Outcome) {
        self.end_turn(if outcome == Outcome::Success {
            Outcome::Abandoned
        } else {
            outcome
        });
        let end_time = self.timestamp();
        finish_span(&mut self.span, outcome, end_time);
    }

    #[cfg(test)]
    fn finish(mut self, success: bool) -> Result<Option<Vec<u8>>> {
        self.end(if success { Outcome::Success } else { Outcome::Failure });
        self.encode()
    }

    pub(crate) fn encode(self) -> Result<Option<Vec<u8>>> {
        self.provider.shutdown().context("failed to shut down local trace provider")?;
        let mut spans = std::mem::take(
            &mut *self
                .finished
                .lock()
                .map_err(|_poisoned| anyhow!("local trace capture lock was poisoned"))?,
        );
        if spans.is_empty() {
            return Ok(None);
        }
        // The root closes last. Keep child spans in their original order.
        spans.rotate_right(1);
        encode_request(spans, &self.resource).map(Some)
    }
}

fn finish_span(span: &mut SdkSpan, outcome: Outcome, timestamp: SystemTime) {
    span.set_attribute(KeyValue::new(OUTCOME_ATTRIBUTE, outcome.label()));
    span.set_status(outcome.status());
    span.end_with_timestamp(timestamp);
}

#[derive(Debug)]
struct CaptureProcessor {
    finished: Arc<Mutex<Vec<SpanData>>>,
}

impl SpanProcessor for CaptureProcessor {
    fn on_start(&self, _span: &mut SdkSpan, _context: &Context) {}

    fn on_end(&self, span: SpanData) {
        if !span.span_context.trace_flags().is_sampled() {
            return;
        }

        let Ok(mut finished) = self.finished.lock() else {
            return;
        };
        if finished.len() <= usize::from(MAX_TURNS + MAX_INFERENCES + MAX_ATTEMPTS) {
            finished.push(span);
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

fn encode_request(spans: Vec<SpanData>, resource: &Resource) -> Result<Vec<u8>> {
    let resource = ResourceAttributesWithSchema::from(resource);
    let mut request = ExportTraceServiceRequest {
        resource_spans: group_spans_by_resource_and_scope(spans, &resource),
    };
    // Remove entire cost annotations, newest first. The enclosing protobuf
    // length prefixes can only shrink, so span savings are a lower bound.
    let mut excess = request.encoded_len().saturating_sub(MAX_ENCODED_REQUEST_BYTES);
    for span in request
        .resource_spans
        .iter_mut()
        .flat_map(|resource| &mut resource.scope_spans)
        .flat_map(|scope| &mut scope.spans)
        .rev()
    {
        if excess == 0 {
            break;
        }
        let before = span.encoded_len();
        let count = span.attributes.len();
        span.attributes.retain(|attribute| !attribute.key.starts_with("diapason.cost."));
        let removed = u32::try_from(count - span.attributes.len()).context("cost attribute count overflow")?;
        span.dropped_attributes_count = span.dropped_attributes_count.saturating_add(removed);
        excess = excess.saturating_sub(before.saturating_sub(span.encoded_len()));
    }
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
