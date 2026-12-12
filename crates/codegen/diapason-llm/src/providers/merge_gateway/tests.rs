//! Tests for the native Merge Gateway request and stream paths.

#[path = "tests/capabilities.rs"]
mod capabilities;
#[path = "tests/generate.rs"]
mod generate;
#[path = "tests/request_payload.rs"]
mod request_payload;
#[path = "tests/streaming.rs"]
mod streaming;
#[path = "tests/streaming_protocol.rs"]
mod streaming_protocol;

use crate::provider::{LLMProvider, LLMRequest, Message, NormalizedStreamEvent};
use crate::providers::merge_gateway::MergeGatewayProvider;
use diapason_config::TimeoutsConfig;
use diapason_config::constants::models;
use futures::StreamExt;
use reqwest::Client as HttpClient;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn test_provider(base_url: &str) -> MergeGatewayProvider {
    MergeGatewayProvider::new_with_client(
        "test-key".to_string(),
        models::merge_gateway::DEFAULT_ROUTING.to_string(),
        HttpClient::new(),
        base_url.to_string(),
        TimeoutsConfig::default(),
    )
}

/// Serves one SSE response and collects every normalized event it yields.
async fn collect_normalized_events(model: &str, stream_body: String) -> Vec<NormalizedStreamEvent> {
    let server = MockServer::start().await;
    let provider = test_provider(&server.uri());

    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream_body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider
        .stream_normalized(LLMRequest {
            model: model.to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("normalized stream");

    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("stream event"));
    }
    events
}

fn sse(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {}\n\n", serde_json::to_string(&data).expect("event payload"))
}

fn sse_data(data: Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(&data).expect("event payload"))
}
