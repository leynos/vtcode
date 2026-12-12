//! Streaming, retry, and token-refresh request tests.

use super::*;

mod token_refresh;

#[tokio::test]
async fn chatgpt_backend_uses_oauth_access_token_and_account_header() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let provider = OpenAIProvider::new_with_client(
        "api-key".to_string(),
        Some(sample_chatgpt_auth_handle()),
        models::openai::GPT_5.to_string(),
        reqwest::Client::builder().no_proxy().build().expect("test client"),
        chatgpt_mock_base_url(&server),
        TimeoutsConfig::default(),
    );
    assert!(matches!(
        provider.backend_setup.kind(),
        OpenAIBackendKind::ChatGptSubscription(ChatGptSubscriptionAuthSource::RigChatGpt)
    ));

    let auth = provider.request_auth_from_session(OpenAIChatGptSession {
        openai_api_key: "exchanged-api-key".to_string(),
        id_token: "id-token".to_string(),
        access_token: "oauth-access".to_string(),
        refresh_token: "refresh-token".to_string(),
        account_id: Some("acc_123".to_string()),
        email: Some("test@example.com".to_string()),
        plan: Some("plus".to_string()),
        obtained_at: 1,
        refreshed_at: 1,
        expires_at: None,
    });
    assert_eq!(auth.bearer_token, "oauth-access");
    assert_eq!(auth.chatgpt_account_id.as_deref(), Some("acc_123"));

    let request = provider
        .authorize_with_api_key(provider.http_client.get("http://example.com"), &auth)
        .build()
        .expect("request should build");
    assert_eq!(request.headers().get("authorization").and_then(|v| v.to_str().ok()), Some("Bearer oauth-access"));
    assert_eq!(request.headers().get("ChatGPT-Account-Id").and_then(|v| v.to_str().ok()), Some("acc_123"));
}

#[tokio::test]
async fn api_key_responses_stream_sends_metadata_and_preserves_usage() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let captured = Arc::new(Mutex::new(None::<Value>));
    let captured_for_mock = Arc::clone(&captured);
    let stream_body = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello from api key stream\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_api_stream\",\"output\":[],\"usage\":{\"input_tokens\":21,\"output_tokens\":6,\"total_tokens\":27,\"input_tokens_details\":{\"cached_tokens\":8}}}}\n\n",
    );

    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).expect("valid json");
            *captured_for_mock.lock().expect("not poisoned") = Some(json!({
                "body": body,
                "beta": req.headers.get("openai-beta").and_then(|v| v.to_str().ok()),
                "client_request_id": req.headers.get("x-client-request-id").and_then(|v| v.to_str().ok()),
                "turn_metadata": req.headers.get("x-turn-metadata").and_then(|v| v.to_str().ok()),
            }));
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream_body)
        })
        .expect(1)
        .mount(&server)
        .await;

    let sink = Arc::new(RecordingResponsesSink::default());
    let provider = OpenAIProvider::new_with_client(
        "test-key".to_string(),
        None,
        models::openai::GPT_5.to_string(),
        reqwest::Client::builder().no_proxy().build().expect("test client"),
        native_openai_mock_base_url(&server),
        TimeoutsConfig::default(),
    )
    .with_responses_telemetry(sink.clone());

    let mut stream = provider
        .stream(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5.to_string(),
            response_store: Some(true),
            metadata: Some(json!({"commit": "abc123"})),
            ..Default::default()
        })
        .await
        .expect("stream should start");
    let mut text = String::new();
    let mut completed = None;
    while let Some(event) = stream.next().await {
        match event.expect("stream event should parse") {
            provider::LLMStreamEvent::Token { delta } => text.push_str(&delta),
            provider::LLMStreamEvent::Completed { response } => {
                completed = Some(*response);
                break;
            }
            provider::LLMStreamEvent::Reasoning { .. }
            | provider::LLMStreamEvent::ReasoningSignature { .. }
            | provider::LLMStreamEvent::ReasoningStage { .. }
            | provider::LLMStreamEvent::ToolCallStart { .. }
            | provider::LLMStreamEvent::ToolCallDelta { .. } => {}
        }
    }

    let response = completed.expect("completion event should be emitted");
    assert_eq!(text, "hello from api key stream");
    assert_eq!(response.content.as_deref(), Some("hello from api key stream"));
    assert_eq!(response.request_id.as_deref(), Some("resp_api_stream"));
    let usage = response.usage.expect("final usage should be preserved");
    assert_eq!(usage.prompt_tokens, 21);
    assert_eq!(usage.completion_tokens, 6);
    assert_eq!(usage.total_tokens, 27);
    assert_eq!(usage.cached_prompt_tokens, None);

    assert_eq!(
        sink.observations.lock().expect("sink mutex should lock").as_slice(),
        &[crate::providers::shared::ResponsesObservation {
            path: crate::providers::shared::ResponsesStreamPath::Legacy,
            provider: "OpenAI".to_string(),
            outcome: crate::providers::shared::ResponsesStreamOutcome::Completed,
        }],
    );

    let captured = captured.lock().expect("not poisoned").clone().expect("request captured");
    assert_eq!(captured.get("beta").and_then(Value::as_str), Some("responses=v1"));
    assert!(
        captured
            .get("client_request_id")
            .and_then(Value::as_str)
            .is_some_and(|value| value.starts_with("diapason-"))
    );
    assert_eq!(captured.get("turn_metadata").and_then(Value::as_str), Some(r#"{"commit":"abc123"}"#));
    let payload = captured.get("body").expect("body captured");
    assert_eq!(payload.get("stream").and_then(Value::as_bool), Some(true));
    assert_eq!(payload.get("store").and_then(Value::as_bool), Some(false));
    assert_ne!(payload.get("include").and_then(Value::as_array), Some(&vec![json!("reasoning.encrypted_content")]));
}

#[tokio::test]
async fn normalized_responses_stream_uses_provider_sink() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"created_at\":1,\"status\":\"completed\",\"error\":null,\"incomplete_details\":null,\"instructions\":null,\"max_output_tokens\":null,\"model\":\"gpt-5\",\"usage\":null,\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}],\"tools\":[]}}\n\n",
                ),
        )
        .expect(1)
        .mount(&server)
        .await;
    let sink = Arc::new(RecordingResponsesSink::default());
    let provider = OpenAIProvider::new_with_client(
        "test-key".to_string(),
        None,
        models::openai::GPT_5.to_string(),
        reqwest::Client::builder().no_proxy().build().expect("test client"),
        native_openai_mock_base_url(&server),
        TimeoutsConfig::default(),
    )
    .with_responses_telemetry(sink.clone());
    let mut stream = provider
        .stream_normalized(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5.to_string(),
            ..Default::default()
        })
        .await
        .expect("normalized stream should start");
    while let Some(event) = stream.next().await {
        event.expect("normalized stream event should parse");
    }
    assert_eq!(
        sink.observations.lock().expect("sink mutex should lock").as_slice(),
        &[crate::providers::shared::ResponsesObservation {
            path: crate::providers::shared::ResponsesStreamPath::Shared,
            provider: "OpenAI".to_string(),
            outcome: crate::providers::shared::ResponsesStreamOutcome::Completed,
        }],
    );
}

#[tokio::test]
async fn normalized_friendli_remap_obeys_exact_model_profile() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let fixture = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/friendli/issue35/function-response.sse"),
    )
    .expect("sanitized Friendli fixture");
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(fixture),
        )
        .expect(2)
        .mount(&server)
        .await;

    let profiled = "zai-org/GLM-5.3-Flash";
    let unprofiled = "friendli-unprofiled";
    let mut config = CustomProviderConfig {
        name: "friendli-fixture".into(),
        display_name: "Friendli fixture".into(),
        base_url: server.uri(),
        api_format: CustomProviderApiFormat::OpenAIResponses,
        model: profiled.into(),
        models: vec![profiled.into(), unprofiled.into()],
        responses_allow_function_call_id_remap: Some(true),
        ..Default::default()
    };
    config.profiles.insert(
        profiled.into(),
        CustomProviderProfileConfig {
            responses_allow_function_call_id_remap: Some(false),
            ..Default::default()
        },
    );
    let provider = OpenAIProvider::from_custom_config(
        config.name.clone(),
        config.display_name.clone(),
        Some("synthetic-key".into()),
        Some(profiled.into()),
        Some(config.base_url.clone()),
        None,
        None,
        None,
        None,
        None,
        Some(config.models.clone()),
    )
    .with_custom_provider_config(config)
    .with_api_format_override(Some(CustomProviderApiFormat::OpenAIResponses));

    assert!(!provider.allows_responses_function_call_id_remap(profiled));
    assert!(provider.allows_responses_function_call_id_remap(unprofiled));
    for (model, should_remap) in [(profiled, false), (unprofiled, true)] {
        let mut stream = provider
            .stream_normalized(provider::LLMRequest {
                messages: vec![provider::Message::user("Call fixture_echo with text OK".into())].into(),
                model: model.into(),
                ..Default::default()
            })
            .await
            .expect("normalized fixture stream starts");
        let mut final_id = None;
        let mut error = None;
        while let Some(event) = stream.next().await {
            match event {
                Ok(NormalizedStreamEvent::Done { response }) => {
                    final_id = response
                        .tool_calls
                        .as_deref()
                        .and_then(|calls| calls.first())
                        .map(|call| call.id.clone());
                }
                Ok(_) => {}
                Err(failure) => {
                    error = Some(failure.to_string());
                    break;
                }
            }
        }
        if should_remap {
            assert_eq!(final_id.as_deref(), Some("chatcmpl-tool-aec11d97912311ee"));
            assert!(error.is_none());
        } else {
            assert!(final_id.is_none());
            assert!(
                error
                    .as_deref()
                    .is_some_and(|message| message.contains("completed response omitted a streamed tool call"))
            );
        }
    }
}

#[tokio::test]
async fn chatgpt_responses_stream_accepts_empty_final_output_after_text_delta() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let captured = Arc::new(Mutex::new(None::<Value>));
    let captured_for_mock = Arc::clone(&captured);
    let stream_body = concat!(
        "data: {\"type\":\"response.queued\",\"response\":{\"id\":\"resp_chatgpt_stream\",\"status\":\"queued\"}}\n\n",
        "data: {\"type\":\"response.file_search_call.searching\",\"item_id\":\"fs_1\",\"output_index\":0}\n\n",
        "data: {\"type\":\"response.code_interpreter_call_code.delta\",\"item_id\":\"ci_1\",\"output_index\":1,\"sequence_number\":1,\"delta\":\"print(1)\"}\n\n",
        "data: {\"type\":\"response.mcp_call_arguments.delta\",\"item_id\":\"mcp_1\",\"call_id\":\"call_mcp\",\"output_index\":2,\"sequence_number\":2,\"delta\":\"{\\\"query\\\":\\\"diapason\\\"}\"}\n\n",
        "data: {\"type\":\"response.image_generation_call.partial_image\",\"item_id\":\"img_1\",\"output_index\":3,\"sequence_number\":3,\"partial_image_b64\":\"ZmFrZQ==\"}\n\n",
        "data: {\"type\":\"response.custom_tool_call_input.done\",\"item_id\":\"custom_1\",\"call_id\":\"call_custom\",\"output_index\":4,\"sequence_number\":4,\"input\":\"{\\\"cmd\\\":\\\"test\\\"}\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello from stream\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_chatgpt_stream\",\"output\":[],\"usage\":{\"input_tokens\":13,\"output_tokens\":4,\"total_tokens\":17}}}\n\n",
    );

    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).expect("valid json");
            *captured_for_mock.lock().expect("not poisoned") = Some(json!({
                "body": body,
                "account": req.headers.get("chatgpt-account-id").and_then(|v| v.to_str().ok()),
                "originator": req.headers.get("originator").and_then(|v| v.to_str().ok()),
                "beta": req.headers.get("openai-beta").and_then(|v| v.to_str().ok()),
                "has_session_id": req.headers.contains_key("session_id"),
            }));
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream_body)
        })
        .expect(1)
        .mount(&server)
        .await;

    let provider = OpenAIProvider::new_with_client(
        String::new(),
        Some(sample_chatgpt_auth_handle()),
        models::openai::GPT_5_6_SOL.to_string(),
        reqwest::Client::builder().no_proxy().build().expect("test client"),
        chatgpt_mock_base_url(&server),
        TimeoutsConfig::default(),
    );

    let mut stream = provider
        .stream(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5_6_SOL.to_string(),
            ..Default::default()
        })
        .await
        .expect("stream should start");
    let mut text = String::new();
    let mut completed = None;
    while let Some(event) = stream.next().await {
        match event.expect("stream event should parse") {
            provider::LLMStreamEvent::Token { delta } => text.push_str(&delta),
            provider::LLMStreamEvent::Completed { response } => {
                completed = Some(*response);
                break;
            }
            provider::LLMStreamEvent::Reasoning { .. }
            | provider::LLMStreamEvent::ReasoningSignature { .. }
            | provider::LLMStreamEvent::ReasoningStage { .. }
            | provider::LLMStreamEvent::ToolCallStart { .. }
            | provider::LLMStreamEvent::ToolCallDelta { .. } => {}
        }
    }

    let response = completed.expect("completion event should be emitted");
    assert_eq!(text, "hello from stream");
    assert_eq!(response.content.as_deref(), Some("hello from stream"));
    assert_eq!(response.request_id.as_deref(), Some("resp_chatgpt_stream"));
    let usage = response.usage.expect("final usage should be preserved");
    assert_eq!(usage.prompt_tokens, 13);
    assert_eq!(usage.completion_tokens, 4);
    assert_eq!(usage.total_tokens, 17);

    let payload = captured.lock().expect("not poisoned").clone().expect("payload captured");
    assert_eq!(payload.get("account").and_then(Value::as_str), Some("acc_123"));
    assert_eq!(payload.get("originator").and_then(Value::as_str), Some("codex_cli_rs"));
    assert_eq!(payload.get("beta").and_then(Value::as_str), Some("responses=v1"));
    assert_eq!(
        payload.get("has_session_id").and_then(Value::as_bool),
        Some(false),
        "ChatGPT Responses requests must not include a session_id header"
    );
    let payload = payload.get("body").expect("body captured");
    assert_eq!(payload.get("store").and_then(Value::as_bool), Some(false));
    assert_eq!(payload.get("include").and_then(Value::as_array), Some(&vec![json!("reasoning.encrypted_content")]));
}

/// A `custom_tool_call_input.done` frame with no input must fail closed.
///
/// An empty snapshot is a prefix of any accumulated input, so the reconciler
/// accepts it as unchanged and marks the input complete. Adopting that track
/// would turn the partial streamed text into an executable call once the
/// completed response carries an empty `output`.
#[tokio::test]
async fn responses_stream_rejects_custom_tool_input_done_without_input() {
    let Some(server) = start_mock_server_or_skip().await else {
        return;
    };
    let stream_body = concat!(
        "data: {\"type\":\"response.output_item.added\",\"sequence_number\":1,\"item_id\":\"ct_1\",\"output_index\":0,\"item\":{\"type\":\"custom_tool_call\",\"id\":\"ct_1\",\"call_id\":\"call_patch_1\",\"name\":\"apply_patch\",\"input\":\"\",\"status\":\"in_progress\"}}\n\n",
        "data: {\"type\":\"response.custom_tool_call_input.delta\",\"sequence_number\":2,\"item_id\":\"ct_1\",\"call_id\":\"call_patch_1\",\"output_index\":0,\"delta\":\"*** Begin\"}\n\n",
        "data: {\"type\":\"response.custom_tool_call_input.done\",\"sequence_number\":3,\"item_id\":\"ct_1\",\"call_id\":\"call_patch_1\",\"output_index\":0}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_missing_input\",\"output\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}\n\n",
    );

    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream_body),
        )
        .mount(&server)
        .await;

    let provider = OpenAIProvider::new_with_client(
        String::new(),
        Some(sample_chatgpt_auth_handle()),
        models::openai::GPT_5_6_SOL.to_string(),
        reqwest::Client::builder().no_proxy().build().expect("test client"),
        chatgpt_mock_base_url(&server),
        TimeoutsConfig::default(),
    );

    let mut stream = provider
        .stream(provider::LLMRequest {
            messages: vec![provider::Message::user("Hello".to_string())].into(),
            model: models::openai::GPT_5_6_SOL.to_string(),
            ..Default::default()
        })
        .await
        .expect("stream should start");

    let mut saw_partial_delta = false;
    let error = loop {
        match stream.next().await {
            Some(Ok(provider::LLMStreamEvent::ToolCallDelta { delta, .. })) => {
                assert_eq!(delta, "*** Begin", "the partial delta is progress only");
                saw_partial_delta = true;
            }
            Some(Ok(provider::LLMStreamEvent::Completed { .. })) => {
                panic!("a custom-tool-input frame without input must not complete the stream");
            }
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("the stream must reject the frame instead of ending cleanly"),
        }
    };

    assert!(saw_partial_delta, "precondition: the partial input reached the stream");
    assert!(error.to_string().contains("input"), "the rejection must name the missing field: {error}");
}
