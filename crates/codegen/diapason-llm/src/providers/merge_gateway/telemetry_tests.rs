//! Exercise native Responses dispatch through a loopback metrics collector.

use super::MergeGatewayProvider;
use crate::provider::{LLMProvider, LLMRequest, Message, NormalizedStreamEvent};
use diapason_config::constants::models;
use diapason_telemetry::{
    Inference, InferenceResult, MetricOptions, TelemetryRuntime,
    transport::{Signal, Transport},
};
use futures::StreamExt;
use opentelemetry_proto::tonic::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    common::v1::any_value,
    metrics::v1::{metric::Data, number_data_point},
};
use prost::Message as _;
use rstest::rstest;
use serde_json::{Value, json};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const MODEL: &str = models::merge_gateway::XAI_GROK_4_6;
const FINAL_TEXT: &str = "response canary";

fn native_response(text: &str, input: u64, output: u64) -> Value {
    json!({
        "id": "resp_123",
        "object": "response",
        "model": MODEL,
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": text}],
            "finish_reason": "stop"
        }],
        "usage": {
            "input_tokens": input,
            "output_tokens": output,
            "total_tokens": input + output,
            "cost": 0.01
        }
    })
}

fn cumulative_stream() -> String {
    let first = native_response("response", 5, 1);
    let selected = native_response(FINAL_TEXT, 12, 4);
    format!(
        "event: response.stream\ndata: {first}\n\n\
         event: response.stream\ndata: {selected}\n\n\
         event: response.done\ndata: {selected}\n\n"
    )
}

#[rstest]
#[case::buffered(
    ResponseTemplate::new(200).set_body_json(native_response(FINAL_TEXT, 12, 4)),
    false, 12, Some(4)
)]
#[case::cumulative_stream(
    ResponseTemplate::new(200).set_body_raw(cumulative_stream(), "text/event-stream"),
    true, 12, Some(4)
)]
#[case::replaced_snapshot_then_sentinel(
    ResponseTemplate::new(200).set_body_raw(format!(
        "event: response.stream\ndata: {}\n\nevent: response.stream\ndata: {}\n\ndata: [DONE]\n\n",
        native_response("discarded draft", 40, 20),
        native_response(FINAL_TEXT, 12, 4),
    ), "text/event-stream"),
    true, 12, Some(4)
)]
#[case::stream_error_with_partial_input(
    ResponseTemplate::new(200).set_body_raw(format!(
        "event: response.stream\ndata: {}\n\nevent: response.failed\ndata: {}\n\n",
        native_response("discarded draft", 40, 20),
        json!({"error":{"message":"error canary"},"response":{"usage":{"input_tokens":7}}}),
    ), "text/event-stream"),
    true, 7, None
)]
#[case::failed_with_partial_input(
    ResponseTemplate::new(400).set_body_json(json!({
        "error": {"message": "error canary"},
        "usage": {"input_tokens": 7}
    })),
    false, 7, None
)]
#[tokio::test]
async fn native_responses_count_one_attempt_and_selected_usage(
    #[case] reply: ResponseTemplate,
    #[case] stream: bool,
    #[case] input: i64,
    #[case] output: Option<i64>,
) -> anyhow::Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(reply)
        .expect(1)
        .mount(&server)
        .await;
    let sink = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/metrics"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&sink)
        .await;

    let provider = MergeGatewayProvider::new_with_client(
        "test-key".into(),
        MODEL.into(),
        reqwest::Client::builder().no_proxy().build()?,
        server.uri(),
        Default::default(),
    );
    let request = LLMRequest {
        model: MODEL.into(),
        messages: vec![Message::user("prompt canary".to_owned())].into(),
        stream,
        ..Default::default()
    };
    let runtime = TelemetryRuntime {
        service_name: "merge-gateway-test".into(),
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
            let inference = Inference::start(provider.name(), MODEL);
            let scope = inference.attempts();
            if stream {
                let mut events = scope.run(provider.stream_normalized(request)).await?;
                let mut completions = 0;
                let mut failures = 0;
                while let Some(event) = events.next().await {
                    match event {
                        Ok(NormalizedStreamEvent::Done { response }) => {
                            assert_eq!(response.content.as_deref(), Some(FINAL_TEXT));
                            completions += 1;
                        }
                        Err(error) => {
                            assert!(error.to_string().contains("error canary"), "{error}");
                            failures += 1;
                        }
                        Ok(_) => {}
                    }
                }
                assert_eq!((completions, failures), if output.is_some() { (1, 0) } else { (0, 1) });
            } else {
                let result = scope.run(provider.generate(request)).await;
                if output.is_some() {
                    assert_eq!(result?.content.as_deref(), Some(FINAL_TEXT));
                } else {
                    assert!(
                        result
                            .expect_err("native request should fail")
                            .to_string()
                            .contains("error canary")
                    );
                }
            }
            inference.finish(if output.is_some() {
                InferenceResult::Complete
            } else {
                InferenceResult::Failed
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
    let data = |name: &str| {
        metrics
            .iter()
            .find(|metric| metric.name == name)
            .and_then(|metric| metric.data.as_ref())
    };

    let Some(Data::Histogram(attempts)) = data("diapason.operation.duration") else {
        panic!("missing attempt duration")
    };
    assert_eq!(attempts.data_points.iter().map(|point| point.count).sum::<u64>(), 1);
    for (direction, expected) in [("input", Some(input)), ("output", output)] {
        let metric = data(&format!("gen_ai.client.inference.usage.{direction}_tokens"));
        if let Some(expected) = expected {
            let Some(Data::Sum(sum)) = metric else {
                panic!("missing {direction} token counter")
            };
            assert_eq!(sum.data_points.len(), 1);
            assert_eq!(sum.data_points[0].value, Some(number_data_point::Value::AsInt(expected)));
        } else {
            assert!(metric.is_none());
        }
        let histogram = data(&format!("gen_ai.client.inference.operation.{direction}_tokens"));
        assert_eq!(matches!(histogram, Some(Data::Histogram(_))), output.is_some());
    }

    let unknown = data("diapason.usage.unknown");
    if output.is_some() {
        assert!(unknown.is_none());
    } else {
        let Some(Data::Sum(sum)) = unknown else {
            panic!("missing unknown usage counter")
        };
        assert_eq!(sum.data_points.len(), 1);
        let point = &sum.data_points[0];
        assert_eq!(point.value, Some(number_data_point::Value::AsInt(1)));
        let reason = point
            .attributes
            .iter()
            .find(|attribute| attribute.key == "reason")
            .and_then(|attribute| attribute.value.as_ref())
            .and_then(|value| value.value.as_ref());
        assert_eq!(reason, Some(&any_value::Value::StringValue("partial".into())));
    }
    Ok(())
}
