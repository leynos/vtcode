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

use crate::providers::merge_gateway::MergeGatewayProvider;
use diapason_config::TimeoutsConfig;
use diapason_config::constants::models;
use reqwest::Client as HttpClient;
use serde_json::Value;

fn test_provider(base_url: &str) -> MergeGatewayProvider {
    MergeGatewayProvider::new_with_client(
        "test-key".to_string(),
        models::merge_gateway::DEFAULT_ROUTING.to_string(),
        HttpClient::new(),
        base_url.to_string(),
        TimeoutsConfig::default(),
    )
}

fn sse(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {}\n\n", serde_json::to_string(&data).expect("event payload"))
}

fn sse_data(data: Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(&data).expect("event payload"))
}
