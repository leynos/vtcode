//! Stream transport regressions for the Hugging Face provider.

use super::super::HuggingFaceProvider;
use crate::provider::{LLMProvider, LLMRequest, LLMStreamEvent, Message};
use futures::StreamExt;
use rstest::{fixture, rstest};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A mock origin and a provider whose chat-completions endpoint it serves.
///
/// Every stream test uses the same key, model, and endpoint; only the SSE
/// frames and assertions differ.
struct StreamHarness {
    server: MockServer,
    provider: HuggingFaceProvider,
}

/// Start a mock origin and point the stream-test provider at it.
#[fixture]
async fn stream_harness() -> StreamHarness {
    let server = MockServer::start().await;
    let provider = HuggingFaceProvider::from_config(
        Some("test-key".to_string()),
        Some("deepseek-ai/DeepSeek-V3".to_string()),
        Some(server.uri()),
        None,
        None,
        None,
        None,
    );
    StreamHarness { server, provider }
}

/// A reported reasoning count must survive the chat-completions stream.
#[rstest]
#[tokio::test]
async fn chat_stream_keeps_reported_reasoning_tokens(#[future] stream_harness: StreamHarness) {
    let StreamHarness { server, provider } = stream_harness.await;

    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "hi"}}]})),
        format!(
            "data: {}\n\n",
            json!({
                "choices": [{"delta": {}, "finish_reason": "stop"}],
                "usage": {
                    "prompt_tokens": 9,
                    "completion_tokens": 6,
                    "total_tokens": 15,
                    "completion_tokens_details": {"reasoning_tokens": 4}
                }
            })
        ),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider
        .stream(LLMRequest {
            model: "deepseek-ai/DeepSeek-V3".to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut completed = None;
    while let Some(event) = stream.next().await {
        if let LLMStreamEvent::Completed { response } = event.expect("stream event") {
            completed = Some(response);
        }
    }

    let usage = completed.expect("a completed event").usage.expect("completed usage");
    assert_eq!(usage.reasoning_output_tokens, Some(4));
}

/// A `usage: null` stream frame must not fabricate a sample when the provider
/// reported none.
#[rstest]
#[tokio::test]
async fn chat_stream_ignores_null_usage_frames(#[future] stream_harness: StreamHarness) {
    let StreamHarness { server, provider } = stream_harness.await;

    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "hi"}}]})),
        format!("data: {}\n\n", json!({"choices": [], "usage": null})),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let completed = collect_completed(provider).await;
    assert!(completed.usage.is_none(), "a null usage frame reports no usage");
}

/// A later `usage: null` frame must not replace counts reported earlier.
#[rstest]
#[tokio::test]
async fn chat_stream_keeps_reported_usage_when_a_later_frame_reports_null(#[future] stream_harness: StreamHarness) {
    let StreamHarness { server, provider } = stream_harness.await;

    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "hi"}}]})),
        format!(
            "data: {}\n\n",
            json!({
                "choices": [],
                "usage": {"prompt_tokens": 9, "completion_tokens": 6, "total_tokens": 15}
            })
        ),
        format!("data: {}\n\n", json!({"choices": [], "usage": null})),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let completed = collect_completed(provider).await;
    let usage = completed.usage.expect("the reported sample must survive the null frame");
    assert_eq!(usage.prompt_tokens, 9);
    assert_eq!(usage.completion_tokens, 6);
}

/// Drive one chat stream to completion and return the completed response.
async fn collect_completed(provider: HuggingFaceProvider) -> crate::provider::LLMResponse {
    let mut stream = provider
        .stream(LLMRequest {
            model: "deepseek-ai/DeepSeek-V3".to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut completed = None;
    while let Some(event) = stream.next().await {
        if let LLMStreamEvent::Completed { response } = event.expect("stream event") {
            completed = Some(*response);
        }
    }

    completed.expect("a completed event")
}

/// Usage may arrive after the frame that carries the finish reason.
#[rstest]
#[tokio::test]
async fn chat_stream_captures_usage_from_a_frame_after_the_finish_reason(#[future] stream_harness: StreamHarness) {
    let StreamHarness { server, provider } = stream_harness.await;

    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "hi"}}]})),
        format!("data: {}\n\n", json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
        format!(
            "data: {}\n\n",
            json!({
                "choices": [],
                "usage": {
                    "prompt_tokens": 9,
                    "completion_tokens": 6,
                    "total_tokens": 15,
                    "completion_tokens_details": {"reasoning_tokens": 4}
                }
            })
        ),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider
        .stream(LLMRequest {
            model: "deepseek-ai/DeepSeek-V3".to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut completed = None;
    while let Some(event) = stream.next().await {
        if let LLMStreamEvent::Completed { response } = event.expect("stream event") {
            completed = Some(response);
        }
    }

    let usage = completed.expect("a completed event").usage.expect("completed usage");
    assert_eq!(usage.completion_tokens, 6);
    assert_eq!(usage.reasoning_output_tokens, Some(4));
}

/// A single SSE frame below the 128,000-byte buffer limit still streams.
///
/// The reader refuses a frame only when the unprocessed buffer exceeds the
/// limit, so the boundary must accept a large-but-legal frame and deliver its
/// content intact.
#[rstest]
#[tokio::test]
async fn chat_stream_accepts_a_frame_below_the_buffer_limit(#[future] stream_harness: StreamHarness) {
    const CONTENT_LEN: usize = 120_000;
    let StreamHarness { server, provider } = stream_harness.await;

    let content = "a".repeat(CONTENT_LEN);
    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": content}}]})),
        format!("data: {}\n\n", json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    assert!(body.len() < 128_000, "the fixture must stay below the buffer limit, got {} bytes", body.len());

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider
        .stream(LLMRequest {
            model: "deepseek-ai/DeepSeek-V3".to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut text = String::new();
    let mut completed = None;
    while let Some(event) = stream.next().await {
        match event.expect("a below-limit frame must not fail the stream") {
            LLMStreamEvent::Token { delta } => text.push_str(&delta),
            LLMStreamEvent::Completed { response } => completed = Some(response),
            _ => {}
        }
    }

    assert_eq!(text.len(), CONTENT_LEN);
    assert_eq!(completed.expect("a completed event").content.as_deref().map(str::len), Some(CONTENT_LEN));
}

/// A frame above the 128,000-byte limit fails the stream instead of growing.
#[rstest]
#[tokio::test]
async fn chat_stream_rejects_a_frame_above_the_buffer_limit(#[future] stream_harness: StreamHarness) {
    const CONTENT_LEN: usize = 130_000;
    let StreamHarness { server, provider } = stream_harness.await;

    let body = [
        format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "a".repeat(CONTENT_LEN)}}]})),
        format!("data: {}\n\n", json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    assert!(body.len() > 128_000, "the fixture must exceed the buffer limit, got {} bytes", body.len());

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider
        .stream(LLMRequest {
            model: "deepseek-ai/DeepSeek-V3".to_string(),
            messages: vec![Message::user("hello".to_string())].into(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut error = None;
    while let Some(event) = stream.next().await {
        if let Err(err) = event {
            error = Some(err);
            break;
        }
    }

    let error = error.expect("an over-limit frame must fail the stream");
    assert!(
        error.to_string().contains("Stream buffer exceeded maximum size (128KB)"),
        "the failure must name the buffer limit, got {error}"
    );
}
