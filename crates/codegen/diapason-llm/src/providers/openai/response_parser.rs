//! Chat Completions response parsing for OpenAI-compatible APIs.

use crate::error_display;
use crate::provider;
use crate::providers::common::parse_reasoning_tokens_from_usage;
use crate::providers::extract_reasoning_trace;
use crate::providers::shared::parse_cache_write_tokens_from_usage;
use crate::providers::shared::parse_openai_tool_calls;
use serde_json::Value;

pub(crate) fn parse_chat_response(
    response_json: Value,
    model: String,
    include_cached_prompt_tokens: bool,
) -> Result<provider::LLMResponse, provider::LLMError> {
    let choices = response_json.get("choices").and_then(|c| c.as_array()).ok_or_else(|| {
        let formatted_error = error_display::format_llm_error("OpenAI", "Invalid response format: missing choices");
        provider::LLMError::Provider { message: formatted_error, metadata: None }
    })?;

    if choices.is_empty() {
        let formatted_error = error_display::format_llm_error("OpenAI", "No choices in response");
        return Err(provider::LLMError::Provider { message: formatted_error, metadata: None });
    }

    let choice = &choices[0];
    let message = choice.get("message").ok_or_else(|| {
        let formatted_error = error_display::format_llm_error("OpenAI", "Invalid response format: missing message");
        provider::LLMError::Provider { message: formatted_error, metadata: None }
    })?;

    let content = match message.get("content") {
        Some(Value::String(text)) => Some(text.to_string()),
        Some(Value::Array(parts)) => {
            let text = parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("");
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    };

    let tool_calls = message
        .get("tool_calls")
        .and_then(|tc| tc.as_array())
        .map(|calls| parse_openai_tool_calls(calls))
        .filter(|calls| !calls.is_empty());

    let reasoning = message
        .get("reasoning_content")
        .and_then(extract_reasoning_trace)
        .or_else(|| message.get("reasoning").and_then(extract_reasoning_trace))
        .or_else(|| choice.get("reasoning_content").and_then(extract_reasoning_trace))
        .or_else(|| choice.get("reasoning").and_then(extract_reasoning_trace))
        .or_else(|| {
            content.as_ref().and_then(|c| {
                let (reasoning_parts, _) = crate::utils::extract_reasoning_content(c);
                if reasoning_parts.is_empty() {
                    None
                } else {
                    Some(reasoning_parts.join("\n\n"))
                }
            })
        });

    let finish_reason = choice
        .get("finish_reason")
        .and_then(|fr| fr.as_str())
        .map(|fr| match fr {
            "stop" => provider::FinishReason::Stop,
            "length" => provider::FinishReason::Length,
            "tool_calls" => provider::FinishReason::ToolCalls,
            "content_filter" => provider::FinishReason::ContentFilter,
            other => provider::FinishReason::Error(other.to_string()),
        })
        .unwrap_or(provider::FinishReason::Stop);

    Ok(provider::LLMResponse {
        content,
        tool_calls,
        model,
        usage: response_json.get("usage").map(|usage_value| {
            crate::providers::shared::usage::openai(usage_value, include_cached_prompt_tokens);
            // One parser owns the shape list, so this path cannot drop a cache
            // count the streaming decoder understands.
            let cached_prompt_tokens = crate::providers::shared::parse_cached_prompt_tokens_from_usage(
                usage_value,
                include_cached_prompt_tokens,
            );
            let cache_creation_tokens = parse_cache_write_tokens_from_usage(usage_value, include_cached_prompt_tokens);

            provider::Usage {
                prompt_tokens: usage_value
                    .get("prompt_tokens")
                    .and_then(|pt| pt.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                completion_tokens: usage_value
                    .get("completion_tokens")
                    .and_then(|ct| ct.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                reasoning_output_tokens: parse_reasoning_tokens_from_usage(usage_value),
                total_tokens: usage_value
                    .get("total_tokens")
                    .and_then(|tt| tt.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                cached_prompt_tokens,
                cache_creation_tokens,
                cache_read_tokens: cached_prompt_tokens,
                iterations: None,
            }
        }),
        finish_reason,
        reasoning,
        reasoning_details: None,
        tool_references: Vec::new(),
        request_id: None,
        organization_id: None,
        compaction: None,
    })
}

#[cfg(test)]
mod tests {
    //! Covers the OpenAI-compatible chat response parser.
    //!
    //! Providers nest their usage detail differently, so these tests pin the
    //! fields the parser lifts into the normalized usage contract.

    use super::parse_chat_response;
    use serde_json::json;

    #[test]
    fn parse_chat_response_preserves_nested_reasoning_token_usage() {
        let parsed = parse_chat_response(
            json!({
                "choices": [{
                    "message": {"content": "answer"},
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 10,
                    "completion_tokens": 8,
                    "total_tokens": 18,
                    "completion_tokens_details": {"reasoning_tokens": 3}
                }
            }),
            "baseten-model".to_string(),
            false,
        )
        .expect("chat response should parse");

        assert_eq!(parsed.usage.and_then(|usage| usage.reasoning_output_tokens), Some(3));
    }
}
