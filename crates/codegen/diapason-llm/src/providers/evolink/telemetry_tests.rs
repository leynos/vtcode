//! Exercise the actual Messages dispatch through a loopback metrics collector.
use super::*;
use crate::provider::Message;
use crate::providers::shared::usage_test_support::unknown_usage_reasons;
use diapason_telemetry::{
    Inference, InferenceResult, MetricOptions, TelemetryRuntime,
    transport::{Signal, Transport},
};
use futures::StreamExt;
use opentelemetry_proto::tonic::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    metrics::v1::{metric::Data, number_data_point},
};
use prost::Message as _;
use rstest::rstest;
use serde_json::json;
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

#[rstest]
#[case::generate(false, false)]
#[case::fallback(true, false)]
#[case::failed(false, true)]
#[tokio::test]
async fn messages_counts_one_attempt_and_disjoint_cache(
    #[case] stream: bool,
    #[case] failed: bool,
) -> anyhow::Result<()> {
    let server = MockServer::start().await;
    let mut body = json!({
        "usage":{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}
    });
    if failed {
        body["error"] = json!({"message":"body canary"});
    } else {
        body["usage"]["output_tokens"] = json!(4);
        body["content"] = json!([{"type":"text","text":"body canary"}]);
        body["stop_reason"] = json!("end_turn");
    }
    Mock::given(method("POST"))
        .and(path("/messages"))
        .respond_with(ResponseTemplate::new(if failed { 400 } else { 200 }).set_body_json(body))
        .mount(&server)
        .await;
    let sink = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/metrics"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&sink)
        .await;
    let model = models::evolink::CLAUDE_SONNET_5;
    let provider = EvolinkProvider::new_with_client(
        "test-key".into(),
        model.into(),
        reqwest::Client::builder().no_proxy().build()?,
        server.uri(),
        Default::default(),
    );
    let request = LLMRequest {
        model: model.into(),
        messages: vec![Message::user("prompt canary".to_owned())].into(),
        stream,
        ..Default::default()
    };
    let runtime = TelemetryRuntime {
        service_name: "evolink-test".into(),
        traces: None,
        logs: None,
        metrics: Some(MetricOptions {
            delta: false,
            interval: Duration::from_secs(30),
            client: Transport::new(
                Signal::Metrics,
                &format!("{}/v1/metrics", sink.uri()),
                None,
                Duration::from_secs(1),
            )?,
        }),
        shutdown: Duration::from_secs(2),
    };
    runtime
        .run(async {
            let inference = Inference::start("evolink", model);
            let scope = inference.attempts();
            if stream {
                let mut events = scope.run(provider.stream(request)).await?;
                assert!(matches!(events.next().await, Some(Ok(LLMStreamEvent::Completed { .. }))));
                assert!(events.next().await.is_none());
            } else {
                let result = scope.run(LLMProvider::generate(&provider, request)).await;
                assert_eq!(result.is_err(), failed);
            }
            inference.finish(if failed {
                InferenceResult::Failed
            } else {
                InferenceResult::Complete
            });
            Ok(())
        })
        .await?;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    let requests = sink.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let bytes = requests[0].body.as_slice();
    assert!(!String::from_utf8_lossy(bytes).contains("canary"));
    let export = ExportMetricsServiceRequest::decode(bytes)?;
    let metrics = &export.resource_metrics[0].scope_metrics[0].metrics;
    let data = |name: &str| metrics.iter().find(|m| m.name == name).and_then(|m| m.data.as_ref());
    let Some(Data::Histogram(attempts)) = data("diapason.operation.duration") else {
        panic!("missing attempt duration")
    };
    assert_eq!(attempts.data_points.iter().map(|p| p.count).sum::<u64>(), 1);
    for (suffix, expected) in [
        ("input_tokens", 12),
        ("cache_read.input_tokens", 3),
        ("cache_write.input_tokens", 2),
        ("output_tokens", 4),
    ] {
        let metric = data(&format!("gen_ai.client.inference.usage.{suffix}"));
        if failed && suffix == "output_tokens" {
            assert!(metric.is_none());
            continue;
        }
        let Some(Data::Sum(sum)) = metric else {
            panic!("missing {suffix}")
        };
        assert_eq!(sum.data_points.len(), 1);
        assert_eq!(sum.data_points[0].value, Some(number_data_point::Value::AsInt(expected)));
    }
    // The adapter supplies no price, so every inference also counts as unpriced.
    let expected = if failed {
        vec!["partial", "unpriced"]
    } else {
        vec!["unpriced"]
    };
    assert_eq!(unknown_usage_reasons(data("diapason.usage.unknown")), expected);
    Ok(())
}
