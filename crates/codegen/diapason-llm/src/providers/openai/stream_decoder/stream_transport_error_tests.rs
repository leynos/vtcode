//! Transport-level regression tests for the OpenAI stream decoders.
//!
//! These tests drive a real socket so a post-header disconnect reaches the
//! reqwest error-classification path instead of a mocked byte stream.

use super::{create_chat_stream, create_responses_stream};
use crate::provider::{self, LLMError};
use crate::providers::shared::{
    ResponsesObservation, ResponsesStreamOutcome, ResponsesStreamPath, ResponsesTelemetrySink,
    process_responses_telemetry,
};
use futures::StreamExt;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CUSTOM_PROVIDER: &str = "Example Gateway";

#[derive(Debug, Default)]
struct TestSink {
    observations: Mutex<Vec<ResponsesObservation>>,
}

impl ResponsesTelemetrySink for TestSink {
    fn record(&self, observation: &ResponsesObservation) {
        self.observations.lock().expect("test sink lock").push(observation.clone());
    }
}

async fn response_with_truncated_body(event: &'static str) -> reqwest::Response {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("test server should bind");
    let address = listener.local_addr().expect("test server address should be available");

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("test request should connect");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let bytes_read = socket.read(&mut buffer).await.expect("request should be readable");
            assert_ne!(bytes_read, 0, "request should include HTTP headers");
            request.extend_from_slice(&buffer[..bytes_read]);
        }

        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n",
            )
            .await
            .expect("response headers should be writable");
        socket.write_all(event.as_bytes()).await.expect("event should be writable");
        socket.flush().await.expect("event should flush");
        socket.shutdown().await.expect("connection should close after a truncated body");
    });

    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("test HTTP client should build")
        .get(format!("http://{address}/stream"))
        .send()
        .await
        .expect("headers should arrive before the truncated body")
}

async fn response_with_complete_body(body: &'static str) -> reqwest::Response {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("test server should bind");
    let address = listener.local_addr().expect("test server address should be available");
    let content_length = body.len();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("test request should connect");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let bytes_read = socket.read(&mut buffer).await.expect("request should be readable");
            assert_ne!(bytes_read, 0, "request should include HTTP headers");
            request.extend_from_slice(&buffer[..bytes_read]);
        }

        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
        );
        socket
            .write_all(headers.as_bytes())
            .await
            .expect("response headers should be writable");
        socket.write_all(body.as_bytes()).await.expect("body should be writable");
        socket.flush().await.expect("body should flush");
        socket.shutdown().await.expect("connection should close after a complete body");
    });

    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("test HTTP client should build")
        .get(format!("http://{address}/stream"))
        .send()
        .await
        .expect("complete response body should arrive")
}

async fn assert_custom_provider_body_error(stream: provider::LLMStream) {
    let events = stream.collect::<Vec<_>>().await;
    assert!(
        events
            .iter()
            .any(|event| { matches!(event, Ok(provider::LLMStreamEvent::Token { delta }) if delta == "partial") })
    );

    let error = events
        .into_iter()
        .find_map(Result::err)
        .expect("truncated response body should fail the stream");
    match error {
        LLMError::Network { message, metadata } => {
            let metadata = metadata.expect("reqwest transport error should include metadata");
            assert_eq!(metadata.code.as_deref(), Some("reqwest_decode_error"));
            let serialized = serde_json::to_value(metadata.as_ref()).expect("metadata should serialize");
            assert_eq!(serialized["provider"], CUSTOM_PROVIDER);
            assert!(message.contains(CUSTOM_PROVIDER), "display label missing from {message}");
        }
        other => panic!("expected a network error, got {other:?}"),
    }
}

#[tokio::test]
async fn chat_stream_classifies_post_header_disconnect_for_custom_provider() {
    let response =
        response_with_truncated_body("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").await;
    let stream = create_chat_stream(response, CUSTOM_PROVIDER.to_owned(), "custom-model".to_owned(), false, false);

    assert_custom_provider_body_error(stream).await;
}

#[tokio::test]
async fn responses_stream_classifies_post_header_disconnect_for_custom_provider() {
    let response =
        response_with_truncated_body("data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n").await;
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        process_responses_telemetry(),
    );

    assert_custom_provider_body_error(stream).await;
}

/// Prove the legacy path records one bounded transport outcome on failure.
#[tokio::test]
async fn responses_stream_records_transport_outcome_for_truncated_body() {
    let response = response_with_truncated_body(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"sensitive provider detail\"}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "truncated body must fail the stream");

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::TransportFailure);
    assert!(!format!("{observations:?}").contains("sensitive provider detail"));
}

/// Prove the legacy path records one provider-failure outcome for `response.failed`.
#[tokio::test]
async fn responses_stream_records_provider_failure_outcome_for_response_failed() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"sensitive provider detail\"}}}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "response.failed must fail the stream");

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ProviderFailure);
    assert!(!format!("{observations:?}").contains("sensitive provider detail"));
}

/// Prove the legacy path records one malformed-event outcome for an unknown event.
#[tokio::test]
async fn responses_stream_records_malformed_outcome_for_unknown_event() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.unexpected.event\",\"delta\":\"sensitive provider detail\"}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "an unknown event must fail the stream");

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::MalformedEvent);
    assert!(!format!("{observations:?}").contains("sensitive provider detail"));
}

/// Prove a divergent reasoning snapshot is a reconciliation failure on the
/// legacy path, not a malformed frame, and is recorded exactly once.
#[tokio::test]
async fn responses_stream_records_reconciliation_outcome_for_divergent_reasoning_snapshot() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.reasoning_text.delta\",\"sequence_number\":1,\"item_id\":\"reasoning_1\",\"output_index\":0,\"delta\":\"streamed prefix\"}\n\ndata: {\"type\":\"response.reasoning_text.done\",\"sequence_number\":2,\"item_id\":\"reasoning_1\",\"output_index\":0,\"text\":\"different snapshot\"}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        true,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "a divergent snapshot must fail the stream");

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ReconciliationFailed);
    assert!(!format!("{observations:?}").contains("streamed prefix"));
}

/// Prove a malformed reasoning frame stays distinct from a reconciliation
/// failure on the legacy path.
#[tokio::test]
async fn responses_stream_keeps_malformed_reasoning_frames_distinct() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.reasoning_text.delta\",\"sequence_number\":1,\"item_id\":\"reasoning_1\",\"output_index\":0,\"detail\":\"sensitive provider detail\"}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        true,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "a reasoning delta without text must fail");

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::MalformedEvent);
    assert!(!format!("{observations:?}").contains("sensitive provider detail"));
}

/// Prove a bridging alias that matches two custom-call tracks is rejected
/// before it can assign input, and that later frames never run.
#[tokio::test]
async fn responses_stream_rejects_bridging_custom_call_aliases_before_assignment() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.custom_tool_call_input.delta\",\"sequence_number\":1,\"call_id\":\"call_a\",\"delta\":\"first\"}\n\ndata: {\"type\":\"response.custom_tool_call_input.delta\",\"sequence_number\":2,\"item_id\":\"item_b\",\"delta\":\"second\"}\n\ndata: {\"type\":\"response.custom_tool_call_input.delta\",\"sequence_number\":3,\"item_id\":\"item_b\",\"call_id\":\"call_a\",\"delta\":\"bridge\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":4,\"delta\":\"after the rejection\"}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(events.iter().any(Result::is_err), "a bridging alias must fail the stream");
    assert!(
        !events.iter().any(|event| format!("{event:?}").contains("after the rejection")),
        "frames after the rejection must not be processed"
    );

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ToolCallReconciliationFailed);
    assert!(!format!("{observations:?}").contains("bridge"));
}

/// Prove a message-only completion that omits an announced custom call
/// fails the legacy stream even when the streamed input is only a partial
/// prefix, and that no `Completed` event is emitted.
#[tokio::test]
async fn responses_stream_rejects_message_only_completion_that_omits_partial_custom_input() {
    let response = response_with_complete_body(
        "data: {\"type\":\"response.output_item.added\",\"sequence_number\":1,\"output_index\":0,\"item\":{\"type\":\"custom_tool_call\",\"id\":\"item_patch_1\",\"call_id\":\"call_patch_1\",\"name\":\"apply_patch\"}}\n\ndata: {\"type\":\"response.custom_tool_call_input.delta\",\"sequence_number\":2,\"item_id\":\"item_patch_1\",\"call_id\":\"call_patch_1\",\"output_index\":0,\"delta\":\"*** Begin\"}\n\ndata: {\"type\":\"response.completed\",\"sequence_number\":3,\"response\":{\"id\":\"resp_partial_custom\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"answered without the tool\"}]}]}}\n\n",
    )
    .await;
    let sink = Arc::new(TestSink::default());
    let stream = create_responses_stream(
        response,
        CUSTOM_PROVIDER.to_owned(),
        "custom-model".to_owned(),
        false,
        false,
        false,
        sink.clone(),
    );

    let events = stream.collect::<Vec<_>>().await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            Err(LLMError::Provider { message, .. })
                if message.contains("completed response omitted a streamed tool call")
        )),
        "the omission must fail the stream: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Ok(provider::LLMStreamEvent::Completed { .. }))),
        "an omitted streamed call must not complete: {events:?}"
    );

    let observations = sink.observations.lock().expect("test sink lock").clone();
    assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
    assert_eq!(observations[0].path, ResponsesStreamPath::Legacy);
    assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ToolCallReconciliationFailed);
    assert!(!format!("{observations:?}").contains("*** Begin"));
}
