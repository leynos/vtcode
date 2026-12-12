//! Tests for Responses API payload conversion and response parsing.

use crate::provider::LLMResponse;
use crate::providers::openai::types::OpenAIResponsesPayload;
use serde_json::Value;

mod parse;
mod payload;
mod usage;

fn assert_multimodal_tool_result(payload: OpenAIResponsesPayload) {
    let tool_msg = payload
        .input
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("function_call_output"))
        .expect("function_call_output should exist");
    let tool_result_content = tool_msg
        .get("output")
        .and_then(Value::as_array)
        .expect("function_call_output output should be an array");

    assert_eq!(tool_result_content.len(), 2);
    assert_eq!(tool_result_content[0]["type"], "input_text");
    assert_eq!(tool_result_content[0]["text"], "inline image note");
    assert_eq!(tool_result_content[1]["type"], "input_image");
    assert_eq!(tool_result_content[1]["image_url"], "data:image/png;base64,abc");
}

fn parsed_reasoning_details(response: &LLMResponse) -> Vec<Value> {
    response
        .reasoning_details
        .as_ref()
        .expect("reasoning details should exist")
        .iter()
        .map(|item| serde_json::from_str(item))
        .collect::<Result<Vec<_>, _>>()
        .expect("reasoning detail should be valid JSON")
}
