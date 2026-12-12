//! End-to-end transport coverage of the Responses metrics exports.
use super::*;
use diapason_llm::provider::LLMProvider;

/// Build the OpenAI provider the transport tests drive. WebSocket mode is
/// on, so a handshake failure exercises the real HTTP fallback branch.
fn transport_test_provider(base_url: String) -> diapason_llm::providers::openai::OpenAIProvider {
    diapason_llm::providers::openai::OpenAIProvider::from_config(
        Some("test-key".to_string()),
        None,
        Some("gpt-5.6".to_string()),
        Some(base_url),
        None,
        None,
        None,
        Some(diapason_config::core::OpenAIConfig { websocket_mode: true, ..Default::default() }),
        None,
    )
}

fn transport_test_request() -> diapason_llm::provider::LLMRequest {
    diapason_llm::provider::LLMRequest {
        model: "gpt-5.6".to_string(),
        messages: vec![diapason_llm::provider::Message::user("hello".to_string())].into(),
        ..Default::default()
    }
}

/// Serve one non-streaming completion. Fixture startup errors must fail the test.
async fn start_http_responses_server() -> wiremock::MockServer {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/responses"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "resp_http_fallback",
            "object": "response",
            "model": "gpt-5.6",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "http fallback ok" }]
            }],
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        })))
        .mount(&server)
        .await;
    server
}

/// Assert one recovery counter advanced in the collector, the JSON summary,
/// the Prometheus export and the collector's own tracing record.
fn assert_counter_reached_every_export(
    collector: &MetricsCollector,
    before: ResponsesStreamMetrics,
    field: fn(&ResponsesStreamMetrics) -> u64,
    json_field: &str,
) {
    let baseline = field(&before);
    let after = collector.get_responses_stream_metrics();
    assert!(
        field(&after) > baseline,
        "the transport failure must reach the registry-owned collector through {json_field}"
    );

    let json = collector.export_json().expect("metrics export must serialize");
    let exported = json
        .get("responses_stream")
        .and_then(|responses| responses.get(json_field))
        .and_then(serde_json::Value::as_u64)
        .expect("the JSON summary must carry the recovery counter");
    assert!(
        exported > baseline,
        "the JSON summary must carry the advanced {json_field}: {exported} did not advance past {baseline}"
    );

    let prometheus = collector.export_prometheus();
    let rendered = prometheus_sample(&prometheus, &format!("diapason_responses_{json_field}"));
    assert!(
        rendered > baseline,
        "the Prometheus export must carry the advanced {json_field}: {rendered} did not advance past {baseline}"
    );

    let captured = CaptureWriter::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || collector.emit_responses_stream_metrics());
    let output = String::from_utf8(captured.0.lock().expect("capture lock").clone()).expect("captured output is UTF-8");
    let traced = rendered_counter(&output, json_field);
    assert!(
        traced > baseline,
        "the tracing record must carry the advanced {json_field}: {traced} did not advance past {baseline}"
    );
}

/// A real WebSocket handshake failure must fall back to HTTP, and the
/// fallback must reach the registry-owned collector and every export.
#[tokio::test]
#[serial_test::serial(responses_stream_counters)]
async fn transport_http_fallback_reaches_the_registry_exports() {
    let server = start_http_responses_server().await;
    let provider = transport_test_provider(format!("{}/v1", server.uri()));
    let collector = MetricsCollector::new();
    let before = collector.get_responses_stream_metrics();

    let response = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        LLMProvider::generate(&provider, transport_test_request()),
    )
    .await
    .expect("the fallback must not hang")
    .expect("the HTTP fallback must complete the turn");
    assert_eq!(response.content.as_deref(), Some("http fallback ok"));

    assert_counter_reached_every_export(
        &collector,
        before,
        |metrics| metrics.websocket_http_fallback_total,
        "websocket_http_fallback_total",
    );
}

/// A post-output WebSocket failure must record a replay prohibition through
/// the real orchestration and reach the same export boundaries.
#[tokio::test]
#[serial_test::serial(responses_stream_counters)]
async fn transport_replay_prohibition_reaches_the_registry_exports() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(listener) => listener,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(err) => panic!("fixture listener should bind: {err}"),
    };
    let port = listener.local_addr().expect("fixture listener has an address").port();
    let fixture = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("fixture accepts a connection");
        let mut socket = tokio_tungstenite::accept_async(stream)
            .await
            .expect("fixture handshake completes");
        socket
            .next()
            .await
            .expect("fixture client sends a frame")
            .expect("frame is not an error");
        socket
            .send(WsMessage::Text(
                serde_json::json!({"type": "response.output_text.delta", "delta": "partial"})
                    .to_string()
                    .into(),
            ))
            .await
            .expect("fixture publishes partial output");
        socket
            .send(WsMessage::Close(None))
            .await
            .expect("fixture closes after partial output");
    });

    let provider = transport_test_provider(format!("http://127.0.0.1:{port}/v1"));
    let collector = MetricsCollector::new();
    let before = collector.get_responses_stream_metrics();

    let error = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        LLMProvider::generate(&provider, transport_test_request()),
    )
    .await
    .expect("the partial stream must not hang")
    .expect_err("partial output is not replayable");
    assert!(
        error.to_string().contains("automatic replay is disabled"),
        "the failure must be the output-started error: {error:?}"
    );
    fixture.await.expect("fixture server completes");

    assert_counter_reached_every_export(
        &collector,
        before,
        |metrics| metrics.websocket_replay_prohibited_total,
        "websocket_replay_prohibited_total",
    );
}
