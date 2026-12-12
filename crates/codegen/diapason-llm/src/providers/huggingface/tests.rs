//! Regression tests for the Hugging Face provider.

use super::HuggingFaceProvider;
use crate::provider::{LLMRequest, Message, ToolDefinition};
use crate::providers::common::{is_minimax_m2_model, normalize_reasoning_detail_object};
use serde_json::json;
use std::sync::Arc;

#[test]
fn minimax_model_detection_handles_variants() {
    assert!(is_minimax_m2_model("MiniMaxAI/MiniMax-M2.5:novita"));
    assert!(is_minimax_m2_model("minimax-m2.5"));
    assert!(!is_minimax_m2_model("deepseek-r1"));
}

#[test]
fn normalize_reasoning_detail_decodes_stringified_object() {
    let parsed = normalize_reasoning_detail_object(&json!("{\"type\":\"reasoning.text\",\"text\":\"step\"}"))
        .expect("expected a parsed reasoning detail object");
    assert!(parsed.is_object());
    assert_eq!(parsed["type"], "reasoning.text");
}

#[test]
fn serialize_messages_normalizes_minimax_reasoning_details() {
    let provider = HuggingFaceProvider::with_model("test-key".to_string(), "MiniMaxAI/MiniMax-M2.5:novita".to_string());
    let request = LLMRequest {
        model: "MiniMaxAI/MiniMax-M2.5:novita".to_string(),
        messages: vec![
            Message::assistant("answer".to_string())
                .with_reasoning_details(Some(vec![json!("{\"type\":\"reasoning.text\",\"text\":\"chain\"}")])),
        ]
        .into(),
        ..Default::default()
    };

    let messages = provider
        .serialize_messages_huggingface_chat(&request)
        .expect("message serialization should succeed");
    assert!(messages[0]["reasoning_details"].is_array());
    assert!(messages[0]["reasoning_details"][0].is_object());
}

#[test]
fn serialize_messages_rehydrates_glm_interleaved_history_into_content() {
    let provider = HuggingFaceProvider::with_model("test-key".to_string(), "zai-org/GLM-5.1:novita".into());
    let request = LLMRequest {
        model: "zai-org/GLM-5.1:novita".to_string(),
        messages: vec![Message::assistant("done".to_string()).with_reasoning(Some("trace".to_string()))].into(),
        ..Default::default()
    };

    let messages = provider
        .serialize_messages_huggingface_chat(&request)
        .expect("message serialization should succeed");

    assert_eq!(messages[0]["content"], json!("<think>trace</think>done"));
}

#[test]
fn normalize_step35_flash_provider_suffix() {
    let provider = HuggingFaceProvider::with_model("test-key".to_string(), "stepfun-ai/Step-3.5-Flash".to_string());

    let normalized = provider
        .normalize_model_id("stepfun-ai/Step-3.5-Flash")
        .expect("normalization should succeed");
    assert_eq!(normalized, "stepfun-ai/Step-3.5-Flash:featherless-ai".to_string());

    let normalized_legacy = provider
        .normalize_model_id("stepfun-ai/Step-3.5-Flash:fastest")
        .expect("legacy suffix normalization should succeed");
    assert_eq!(normalized_legacy, "stepfun-ai/Step-3.5-Flash:featherless-ai".to_string());
}

#[test]
fn format_for_chat_completions_keeps_apply_patch_as_function_tool() {
    let provider =
        HuggingFaceProvider::with_model("test-key".to_string(), "Qwen/Qwen3-Coder-480B-A35B-Instruct".to_string());
    let request = LLMRequest {
        model: "Qwen/Qwen3-Coder-480B-A35B-Instruct".to_string(),
        messages: vec![Message::user("apply a patch".to_string())].into(),
        tools: Some(Arc::new(vec![ToolDefinition::apply_patch("Apply patches".to_string())])),
        ..Default::default()
    };

    let payload = provider
        .format_for_chat_completions(&request)
        .expect("payload should serialize");

    assert_eq!(payload["tools"][0]["type"], "function");
    assert_eq!(payload["tools"][0]["function"]["name"], "apply_patch");
}

/// A reported reasoning count must survive the Responses-format response
/// parser.
#[test]
fn responses_api_usage_keeps_reported_reasoning_tokens() {
    let payload = json!({
        "output": [{
            "type": "message",
            "content": [{"type": "output_text", "text": "hi"}]
        }],
        "usage": {
            "input_tokens": 8,
            "output_tokens": 6,
            "total_tokens": 14,
            "output_tokens_details": {"reasoning_tokens": 2}
        }
    });

    let response = HuggingFaceProvider::parse_responses_api_format(&payload, "model-a".to_string())
        .expect("responses format should parse");
    let usage = response.usage.expect("usage should be present");
    assert_eq!(usage.reasoning_output_tokens, Some(2));
}

/// A streamed chat request must ask for the usage sample; an
/// OpenAI-compatible stream reports none unless `stream_options.include_usage`
/// is set.
#[test]
fn format_for_chat_completions_requests_stream_usage_only_when_streaming() {
    let provider = HuggingFaceProvider::with_model("test-key".to_string(), "deepseek-ai/DeepSeek-V3".to_string());
    let streaming = LLMRequest {
        model: "deepseek-ai/DeepSeek-V3".to_string(),
        messages: vec![Message::user("hello".to_string())].into(),
        stream: true,
        ..Default::default()
    };
    let streaming_payload = provider
        .format_for_chat_completions(&streaming)
        .expect("streaming payload should serialize");
    assert_eq!(streaming_payload["stream_options"]["include_usage"], json!(true));

    let buffered = LLMRequest { stream: false, ..streaming };
    let buffered_payload = provider
        .format_for_chat_completions(&buffered)
        .expect("buffered payload should serialize");
    assert!(
        buffered_payload.get("stream_options").is_none(),
        "a non-streaming request has no stream options to send"
    );
}

/// An explicit `usage: null` reports nothing, so it must not become a
/// zero-valued sample.
#[test]
fn responses_api_null_usage_reports_no_usage() {
    let payload = json!({
        "output": [{
            "type": "message",
            "content": [{"type": "output_text", "text": "hi"}]
        }],
        "usage": null
    });

    let response = HuggingFaceProvider::parse_responses_api_format(&payload, "model-a".to_string())
        .expect("responses format should parse");
    assert!(response.usage.is_none(), "a null usage sample reports no usage");
}

#[path = "tests/stream.rs"]
mod stream;
