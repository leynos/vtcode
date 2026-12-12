//! Caller-owned SDK aggregation with explicit periodic and final collection.
use opentelemetry::{
    KeyValue,
    metrics::{Counter, Histogram, MeterProvider},
};
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_sdk::{
    Resource,
    error::OTelSdkResult,
    metrics::{
        InstrumentKind, ManualReader, Pipeline, SdkMeterProvider, Temporality, data::ResourceMetrics,
        reader::MetricReader,
    },
};
use prost::Message;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Debug, Clone)]
struct Reader(Arc<ManualReader>);

impl MetricReader for Reader {
    fn register_pipeline(&self, pipeline: Weak<Pipeline>) {
        self.0.register_pipeline(pipeline);
    }
    fn collect(&self, metrics: &mut ResourceMetrics) -> OTelSdkResult {
        self.0.collect(metrics)
    }
    fn force_flush(&self) -> OTelSdkResult {
        self.0.force_flush()
    }
    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.0.shutdown_with_timeout(timeout)
    }
    fn temporality(&self, kind: InstrumentKind) -> Temporality {
        self.0.temporality(kind)
    }
}

const INTERACTION_COUNT: &str = "diapason.interaction.completed";
const INTERACTION_DURATION: &str = "diapason.interaction.duration";
const EVENT_COUNT: &str = "diapason.thread.event.count";

const DURATION_BUCKETS_SECONDS: &[f64] = &[
    0.01, 0.02, 0.04, 0.08, 0.16, 0.32, 0.64, 1.28, 2.56, 5.12, 10.24, 20.48, 40.96, 81.92, 180.0, 600.0, 1800.0,
];

fn inference_boundaries() -> Vec<f64> {
    DURATION_BUCKETS_SECONDS
        .iter()
        .copied()
        .take_while(|bound| *bound < 180.0)
        .collect()
}

pub(crate) struct Metrics {
    _provider: SdkMeterProvider,
    reader: Reader,
    pub(crate) tokens: crate::usage::TokenMetrics,
    events: Counter<u64>,
    interactions: Counter<u64>,
    duration: Histogram<f64>,
    inference: Histogram<f64>,
    attempts: Histogram<f64>,
    retries: Counter<u64>,
    first_chunk: Histogram<f64>,
}

impl Metrics {
    pub(crate) fn new(service_name: &str, delta: bool) -> Self {
        let resource = Resource::builder_empty().with_service_name(service_name.to_owned()).build();
        let temporality = if delta {
            Temporality::Delta
        } else {
            Temporality::Cumulative
        };
        let reader = Reader(Arc::new(ManualReader::builder().with_temporality(temporality).build()));
        let provider = SdkMeterProvider::builder()
            .with_reader(reader.clone())
            .with_resource(resource)
            .build();
        let meter = provider.meter("diapason");
        Self {
            _provider: provider,
            tokens: crate::usage::TokenMetrics::new(&meter),
            reader,
            attempts: meter
                .f64_histogram("diapason.operation.duration")
                .with_unit("s")
                .with_description("Provider send through HTTP response headers")
                .with_boundaries(inference_boundaries())
                .build(),
            retries: meter
                .u64_counter("diapason.retry.count")
                .with_unit("{retry}")
                .with_description("Retries at agent and provider boundaries")
                .build(),
            inference: meter
                .f64_histogram("gen_ai.client.inference.duration")
                .with_description("Logical inference duration including provider retries")
                .with_unit("s")
                .with_boundaries(inference_boundaries())
                .build(),
            first_chunk: meter
                .f64_histogram("gen_ai.client.inference.time_to_first_chunk")
                .with_description("Time from dispatch to first non-empty decoded output")
                .with_unit("s")
                .with_boundaries(inference_boundaries())
                .build(),
            events: meter.u64_counter(EVENT_COUNT).build(),
            interactions: meter.u64_counter(INTERACTION_COUNT).build(),
            duration: meter
                .f64_histogram(INTERACTION_DURATION)
                .with_unit("s")
                .with_boundaries(DURATION_BUCKETS_SECONDS.to_vec())
                .build(),
        }
    }

    pub(crate) fn observe(&self, event: &diapason_exec_events::ThreadEvent) {
        let kind = diapason_exec_events::projection::ProjectedEventKind::from(event);
        self.events.add(1, &[KeyValue::new("event.name", kind.as_str())]);
    }

    pub(crate) fn agent_retry(&self) {
        self.retries.add(1, &[KeyValue::new("layer", "agent")]);
    }

    pub(crate) fn provider_retry(&self) {
        self.retries.add(1, &[KeyValue::new("layer", "provider")]);
    }

    pub(crate) fn finish_attempt(&self, outcome: crate::outcome::Outcome, elapsed: Duration) {
        self.attempts.record(
            elapsed.as_secs_f64(),
            &[
                KeyValue::new("kind", "provider.attempt"),
                KeyValue::new("outcome", outcome.label()),
            ],
        );
    }

    pub(crate) fn finish_inference(
        &self,
        identity: crate::inference::Identity,
        outcome: crate::outcome::Outcome,
        elapsed: Duration,
        first: Option<Duration>,
    ) {
        let [operation, provider, model] = identity.attributes();
        let labels = [operation, provider, model, KeyValue::new("outcome", outcome.label())];
        self.inference.record(elapsed.as_secs_f64(), &labels);
        if let Some(first) = first {
            self.first_chunk.record(first.as_secs_f64(), &labels);
        }
    }

    pub(crate) fn finish_interaction(&self, outcome: crate::outcome::Outcome, duration: Duration) {
        let labels = [KeyValue::new("outcome", outcome.label())];
        self.interactions.add(1, &labels);
        self.duration.record(duration.as_secs_f64(), &labels);
    }

    pub(crate) fn collect(&self) -> anyhow::Result<Vec<u8>> {
        let mut metrics = ResourceMetrics::default();
        self.reader.collect(&mut metrics)?;
        let message = ExportMetricsServiceRequest::from(&metrics);
        anyhow::ensure!(message.encoded_len() <= usize::try_from(super::BATCH_BYTES)?, "metrics batch exceeds budget");
        Ok(message.encode_to_vec())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opentelemetry_proto::tonic::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        common::v1::{KeyValue, any_value},
        metrics::v1::{AggregationTemporality, Histogram, NumberDataPoint, metric::Data, number_data_point},
    };
    use prost::Message as _;
    use rstest::rstest;

    use super::{DURATION_BUCKETS_SECONDS, EVENT_COUNT, INTERACTION_COUNT, INTERACTION_DURATION, Metrics};

    fn string_attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
        attributes
            .iter()
            .find(|attribute| attribute.key == key)?
            .value
            .as_ref()?
            .value
            .as_ref()
            .and_then(|value| match value {
                any_value::Value::StringValue(value) => Some(value.as_str()),
                _ => None,
            })
    }

    fn int_value(point: &NumberDataPoint) -> i64 {
        match point.value {
            Some(number_data_point::Value::AsInt(value)) => value,
            other => panic!("expected integer counter value, got {other:?}"),
        }
    }

    #[rstest]
    #[case(false, AggregationTemporality::Cumulative)]
    #[case(true, AggregationTemporality::Delta)]
    fn exports_decoded_canonical_metrics(#[case] delta: bool, #[case] expected_temporality: AggregationTemporality) {
        use diapason_exec_events::{ThreadEvent, ThreadStartedEvent};

        let metrics = Metrics::new("diapason-test", delta);
        metrics.observe(&ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "PRIVATE-CANARY".to_owned() }));
        metrics.observe(&ThreadEvent::Unknown);
        metrics.finish_interaction(crate::outcome::Outcome::Success, Duration::from_millis(1250));
        metrics.finish_interaction(crate::outcome::Outcome::Failure, Duration::from_millis(250));

        let encoded = metrics.collect().expect("metrics collection succeeds");
        assert!(!String::from_utf8_lossy(&encoded).contains("PRIVATE-CANARY"));
        let request = ExportMetricsServiceRequest::decode(encoded.as_slice())
            .expect("collection is an OTLP ExportMetricsServiceRequest");
        assert_eq!(request.resource_metrics.len(), 1);

        let resource_metrics = &request.resource_metrics[0];
        let resource = resource_metrics.resource.as_ref().expect("resource is present");
        assert_eq!(resource.attributes.len(), 1);
        assert_eq!(string_attribute(&resource.attributes, "service.name"), Some("diapason-test"));

        let exported = &resource_metrics.scope_metrics[0].metrics;
        assert_eq!(exported.len(), 3);
        let by_name = exported
            .iter()
            .map(|metric| (metric.name.as_str(), metric))
            .collect::<std::collections::HashMap<_, _>>();
        assert!(by_name.contains_key(EVENT_COUNT));
        assert!(by_name.contains_key(INTERACTION_COUNT));
        assert!(by_name.contains_key(INTERACTION_DURATION));
        assert!(!by_name.keys().any(|name| name.contains("attempt")));

        let interaction_count = by_name[INTERACTION_COUNT]
            .data
            .as_ref()
            .and_then(|data| match data {
                Data::Sum(sum) => Some(sum),
                _ => None,
            })
            .expect("interaction count is a sum");
        assert_eq!(interaction_count.aggregation_temporality, expected_temporality as i32);
        let mut outcomes = interaction_count
            .data_points
            .iter()
            .map(|point| {
                (
                    string_attribute(&point.attributes, "outcome").expect("outcome dimension is present"),
                    int_value(point),
                )
            })
            .collect::<Vec<_>>();
        outcomes.sort_unstable();
        assert_eq!(outcomes, [("failure", 1), ("success", 1)]);

        let event_count = by_name[EVENT_COUNT]
            .data
            .as_ref()
            .and_then(|data| match data {
                Data::Sum(sum) => Some(sum),
                _ => None,
            })
            .expect("event count is a sum");
        assert_eq!(event_count.aggregation_temporality, expected_temporality as i32);
        let mut event_names = event_count
            .data_points
            .iter()
            .map(|point| {
                assert_eq!(int_value(point), 1);
                string_attribute(&point.attributes, "event.name").expect("canonical event dimension is present")
            })
            .collect::<Vec<_>>();
        event_names.sort_unstable();
        assert_eq!(event_names, ["thread.started", "unknown"]);

        let histogram = by_name[INTERACTION_DURATION]
            .data
            .as_ref()
            .and_then(|data| match data {
                Data::Histogram(histogram) => Some(histogram),
                _ => None,
            })
            .expect("interaction duration is a histogram");
        assert_histogram(histogram, expected_temporality);
    }

    fn assert_histogram(histogram: &Histogram, expected_temporality: AggregationTemporality) {
        assert_eq!(histogram.aggregation_temporality, expected_temporality as i32);
        assert_eq!(histogram.data_points.len(), 2);

        let mut durations = histogram
            .data_points
            .iter()
            .map(|point| {
                assert_eq!(point.attributes.len(), 1);
                let outcome = string_attribute(&point.attributes, "outcome").expect("outcome dimension is present");
                assert_eq!(point.count, 1);
                assert_eq!(point.explicit_bounds, DURATION_BUCKETS_SECONDS);
                assert_eq!(point.bucket_counts.len(), DURATION_BUCKETS_SECONDS.len() + 1);
                (outcome, point.sum.expect("histogram sum is present"))
            })
            .collect::<Vec<_>>();
        durations.sort_by(|left, right| left.0.cmp(right.0));
        assert_eq!(durations[0].0, "failure");
        assert!((durations[0].1 - 0.25).abs() < f64::EPSILON);
        assert_eq!(durations[1].0, "success");
        assert!((durations[1].1 - 1.25).abs() < f64::EPSILON);
    }
}
