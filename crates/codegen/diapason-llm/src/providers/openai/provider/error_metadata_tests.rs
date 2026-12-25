//! Verifies OpenAI error metadata for buffered, streaming, and fallback paths.

use super::super::types::ResponsesApiState;
use super::tests::{start_mock_server_or_skip, test_provider};
use super::*;
use crate::provider::LLMProvider;
use diapason_commons::llm::RetryHint;
use diapason_config::core::CustomProviderApiFormat;
use rstest::rstest;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn chat_completion_test_provider(base_url: &str, model: &str) -> OpenAIProvider {
    named_chat_completion_provider(("custom", "Custom"), base_url, model)
}

fn named_chat_completion_provider((key, display): (&str, &str), base_url: &str, model: &str) -> OpenAIProvider {
    OpenAIProvider::from_custom_config(
        key.to_string(),
        display.to_string(),
        Some("test-key".to_string()),
        Some(model.to_string()),
        Some(base_url.to_string()),
        None,
        None,
        None,
        None,
        None,
        Some(vec![model.to_string()]),
    )
    .with_api_format_override(Some(CustomProviderApiFormat::OpenAIChat))
}

/// Assert the header-derived fields survive while the provider body does not.
fn assert_header_fields(metadata: &provider::LLMErrorMetadata, status: u16, request_id: &str) {
    let retry = (metadata.status, metadata.retry_after.as_deref(), metadata.retry_hint);
    let expected_hint = RetryHint::Delay(Duration::from_secs(15));
    assert_eq!(retry, (Some(status), Some("15"), Some(expected_hint)));
    assert_eq!(metadata.message, None);
    let quota = metadata.rate_limit.as_ref().expect("quota metadata should be mapped");
    assert_eq!(quota.requests_limit_per_minute, Some(60));

    let serialized = serde_json::to_value(metadata).expect("metadata should serialize");
    assert_eq!(serialized.get("request_id").and_then(Value::as_str), Some(request_id));
    for leaked in ["customer-record=confidential-123", "x-ratelimit-limit-requests"] {
        assert!(!serialized.to_string().contains(leaked), "{leaked} must not be exported: {serialized}");
    }
}

fn assert_rate_limit_metadata(error: &provider::LLMError, request_id: &str) {
    let provider::LLMError::RateLimit { metadata: Some(metadata) } = error else {
        panic!("expected a rate-limit error with header metadata: {error:?}");
    };
    assert_header_fields(metadata, 429, request_id);
    let remaining = metadata
        .rate_limit
        .as_ref()
        .and_then(|quota| quota.requests_remaining_per_minute);
    assert_eq!(remaining, Some(2));
}

fn rate_limited_template() -> ResponseTemplate {
    ResponseTemplate::new(429)
        .insert_header("retry-after", "15")
        .insert_header("x-ratelimit-limit-requests", "60")
        .insert_header("x-ratelimit-remaining-requests", "2")
        .set_body_string(r#"{"error":{"message":"customer-record=confidential-123","type":"rate_limit_error"}}"#)
}

fn forbidden_quota_template() -> ResponseTemplate {
    ResponseTemplate::new(403)
        .insert_header("retry-after", "15")
        .insert_header("x-ratelimit-limit-requests", "60")
        .set_body_string(
            r#"{"error":{"message":"quota customer-record=confidential-123","type":"insufficient_quota"}}"#,
        )
}

fn assert_forbidden_auth_metadata(error: &provider::LLMError, request_id: &str) {
    match error {
        provider::LLMError::Authentication { metadata: Some(metadata), .. } => {
            assert_header_fields(metadata, 403, request_id);
        }
        other => panic!("403 must remain an authentication error despite quota text: {other:?}"),
    }
}

fn assert_header_metadata_without_provider_body(error: &provider::LLMError, request_id: &str) {
    let provider::LLMError::Provider { metadata: Some(metadata), .. } = error else {
        panic!("expected a provider error with header metadata: {error:?}");
    };
    assert_header_fields(metadata, 400, request_id);
}

#[tokio::test]
async fn responses_requests_include_client_request_id_and_debug_metadata() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = test_provider(&server.uri(), models::openai::GPT_5);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(|req: &wiremock::Request| {
            let req_id = req
                .headers
                .get("x-client-request-id")
                .and_then(|v| v.to_str().ok())
                .expect("x-client-request-id required");
            assert!(req_id.starts_with("diapason-"));
            ResponseTemplate::new(400)
                .insert_header("x-request-id", "req_123")
                .insert_header("retry-after", "15")
                .insert_header("x-ratelimit-limit-requests", "60")
                .set_body_string(
                    r#"{"error":{"message":"customer-record=confidential-123","type":"invalid_request_error","param":"text.verbosity","code":"unsupported_parameter"}}"#,
                )
        })
        .expect(1)
        .mount(&server)
        .await;
    let err = provider
        .generate(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5.to_string(),
            ..Default::default()
        })
        .await
        .expect_err("should surface error");
    assert_header_metadata_without_provider_body(&err, "req_123");
    let text = err.to_string();
    assert!(
        text.contains("request_id=req_123")
            && text.contains("client_request_id=diapason-")
            && text.contains("retry_after=15")
            && text.contains("type=invalid_request_error")
    );
}

#[derive(Clone, Copy)]
enum ResponsesStreamErrorPath {
    Legacy,
    Normalized,
}

impl ResponsesStreamErrorPath {
    const fn request_id(self) -> &'static str {
        match self {
            Self::Legacy => "req_stream_123",
            Self::Normalized => "req_normalized_123",
        }
    }

    const fn panic_message(self) -> &'static str {
        match self {
            Self::Legacy => "stream should surface the HTTP error",
            Self::Normalized => "normalized stream should surface the HTTP error",
        }
    }
}

fn provider_error_template() -> ResponseTemplate {
    ResponseTemplate::new(400)
        .insert_header("retry-after", "15")
        .insert_header("x-ratelimit-limit-requests", "60")
        .set_body_string(r#"{"error":{"message":"customer-record=confidential-123"}}"#)
}

async fn assert_responses_stream_error(
    error_path: ResponsesStreamErrorPath,
    respond: fn() -> ResponseTemplate,
    assert_error: fn(&provider::LLMError, &str),
) {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = test_provider(&server.uri(), models::openai::GPT_5);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(respond().insert_header("x-request-id", error_path.request_id()))
        .expect(1)
        .mount(&server)
        .await;

    let request = provider::LLMRequest {
        messages: vec![provider::Message::user("Hello".to_string())].into(),
        model: models::openai::GPT_5.to_string(),
        ..Default::default()
    };
    let error = match error_path {
        ResponsesStreamErrorPath::Legacy => match provider.stream(request).await {
            Err(error) => error,
            Ok(_) => panic!("{}", error_path.panic_message()),
        },
        ResponsesStreamErrorPath::Normalized => match provider.stream_normalized(request).await {
            Err(error) => error,
            Ok(_) => panic!("{}", error_path.panic_message()),
        },
    };

    assert_error(&error, error_path.request_id());
}

#[rstest]
#[case::legacy(ResponsesStreamErrorPath::Legacy)]
#[case::normalized(ResponsesStreamErrorPath::Normalized)]
#[tokio::test]
async fn responses_stream_errors_keep_header_metadata_without_provider_body(
    #[case] error_path: ResponsesStreamErrorPath,
) {
    assert_responses_stream_error(error_path, provider_error_template, assert_header_metadata_without_provider_body)
        .await;
}

#[tokio::test]
async fn chat_buffered_and_stream_errors_keep_header_metadata_without_provider_body() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = chat_completion_test_provider(&server.uri(), models::openai::GPT_5_6);
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(400)
                .insert_header("x-request-id", "req_chat_123")
                .insert_header("retry-after", "15")
                .insert_header("x-ratelimit-limit-requests", "60")
                .set_body_string(r#"{"error":{"message":"customer-record=confidential-123"}}"#),
        )
        .expect(2)
        .mount(&server)
        .await;
    let request = provider::LLMRequest {
        messages: vec![provider::Message::user("Hello".to_string())].into(),
        model: models::openai::GPT_5_6.to_string(),
        ..Default::default()
    };

    let buffered_error = provider.generate(request.clone()).await.expect_err("chat generate should fail");
    assert_header_metadata_without_provider_body(&buffered_error, "req_chat_123");

    let stream_error = match provider.stream(request).await {
        Err(error) => error,
        Ok(_) => panic!("chat stream should fail"),
    };
    assert_header_metadata_without_provider_body(&stream_error, "req_chat_123");
}

#[tokio::test]
async fn responses_fallback_reports_terminal_chat_header_metadata() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let model = models::openai::GPT_5_6;
    let provider = test_provider(&server.uri(), model);
    assert_eq!(provider.responses_api_state(model), ResponsesApiState::Allowed);
    assert!(provider.allows_chat_completions_fallback());
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(ResponseTemplate::new(404).set_body_string("Responses API is not supported"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(400)
                .insert_header("x-request-id", "req_fallback_chat_123")
                .insert_header("retry-after", "15")
                .insert_header("x-ratelimit-limit-requests", "60")
                .set_body_string(r#"{"error":{"message":"customer-record=confidential-123"}}"#),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = provider
        .generate(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: model.to_string(),
            ..Default::default()
        })
        .await
        .expect_err("terminal Chat fallback error should surface");

    assert_header_metadata_without_provider_body(&error, "req_fallback_chat_123");
}

/// Buffered Responses failures keep their classification and mapped headers.
#[rstest]
#[case::rate_limited(rate_limited_template, assert_rate_limit_metadata)]
#[case::forbidden_quota_text_stays_authentication(forbidden_quota_template, assert_forbidden_auth_metadata)]
#[tokio::test]
async fn responses_buffered_errors_keep_header_metadata(
    #[case] respond: fn() -> ResponseTemplate,
    #[case] assert_error: fn(&provider::LLMError, &str),
) {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = test_provider(&server.uri(), models::openai::GPT_5);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(respond().insert_header("x-request-id", "req_buffered"))
        .expect(1)
        .mount(&server)
        .await;

    let error = provider
        .generate(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5.to_string(),
            ..Default::default()
        })
        .await
        .expect_err("the buffered failure should surface");
    assert_error(&error, "req_buffered");
}

#[rstest]
#[case::legacy(ResponsesStreamErrorPath::Legacy)]
#[case::normalized(ResponsesStreamErrorPath::Normalized)]
#[tokio::test]
async fn responses_stream_forbidden_quota_text_stays_authentication(#[case] error_path: ResponsesStreamErrorPath) {
    assert_responses_stream_error(error_path, forbidden_quota_template, assert_forbidden_auth_metadata).await;
}

#[rstest]
#[case::legacy(ResponsesStreamErrorPath::Legacy)]
#[case::normalized(ResponsesStreamErrorPath::Normalized)]
#[tokio::test]
async fn responses_stream_rate_limit_errors_keep_mapped_quota_metadata(#[case] error_path: ResponsesStreamErrorPath) {
    assert_responses_stream_error(error_path, rate_limited_template, assert_rate_limit_metadata).await;
}

#[tokio::test]
async fn chat_rate_limit_errors_keep_mapped_quota_metadata() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = chat_completion_test_provider(&server.uri(), models::openai::GPT_5_6);
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(rate_limited_template().insert_header("x-request-id", "req_chat_rate_limited"))
        .expect(2)
        .mount(&server)
        .await;
    let request = provider::LLMRequest {
        messages: vec![provider::Message::user("Hello".to_string())].into(),
        model: models::openai::GPT_5_6.to_string(),
        ..Default::default()
    };

    let buffered_error = provider.generate(request.clone()).await.expect_err("chat generate should fail");
    assert_rate_limit_metadata(&buffered_error, "req_chat_rate_limited");

    let stream_error = match provider.stream(request).await {
        Err(error) => error,
        Ok(_) => panic!("chat stream should fail"),
    };
    assert_rate_limit_metadata(&stream_error, "req_chat_rate_limited");
}

#[rstest]
#[case::key_selects_the_mapping("fireworks", "Production", Some(6_000))]
#[case::display_name_is_only_a_label("custom", "Fireworks", None)]
#[tokio::test]
async fn default_header_mappings_follow_the_provider_key(
    #[case] key: &str,
    #[case] display: &str,
    #[case] expected_prompt_limit: Option<u64>,
) {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let model = models::openai::GPT_5_6;
    let provider = named_chat_completion_provider((key, display), &server.uri(), model);
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(rate_limited_template().insert_header("x-ratelimit-limit-tokens-prompt", "6000"))
        .expect(1)
        .mount(&server)
        .await;

    let error = provider
        .generate(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: model.to_string(),
            ..Default::default()
        })
        .await
        .expect_err("chat generate should fail");

    let provider::LLMError::RateLimit { metadata: Some(metadata) } = &error else {
        panic!("expected a rate-limit error with header metadata: {error:?}");
    };
    let serialized = serde_json::to_value(metadata).expect("metadata should serialize");
    let label = serialized.get("provider").and_then(Value::as_str);
    assert_eq!(label, Some(display), "diagnostics keep the display name");
    let prompt_limit = metadata
        .rate_limit
        .as_ref()
        .and_then(|quota| quota.prompt_tokens_limit_per_second);
    assert_eq!(prompt_limit, expected_prompt_limit);
}

#[tokio::test]
async fn model_fallback_reports_terminal_rate_limit() {
    let server = MockServer::start().await;
    let model = models::openai::GPT_5_MINI;
    let provider = test_provider(&server.uri(), model);
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({"model":model})))
        .respond_with(ResponseTemplate::new(404).set_body_string("model_not_found"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({"model":models::openai::GPT_5})))
        .respond_with(rate_limited_template().insert_header("x-request-id", "req_model_fallback"))
        .expect(1)
        .mount(&server)
        .await;
    let error = provider
        .generate(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: model.to_string(),
            ..Default::default()
        })
        .await
        .expect_err("model fallback must report its own quota failure");
    assert_rate_limit_metadata(&error, "req_model_fallback");
}
