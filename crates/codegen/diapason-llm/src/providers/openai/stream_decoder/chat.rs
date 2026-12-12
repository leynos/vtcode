//! Chat Completions protocol decoder.
//!
//! Decodes Chat Completions SSE frames, captures usage samples, and enforces
//! the terminal-frame contract.

use super::super::streaming::OpenAIStreamTelemetry;
use super::{parse_stream_payload, streaming_network_error, strip_reasoning};
use crate::error_display;
use crate::provider;
use crate::providers::shared::{StreamTelemetry, extract_data_payload};
use async_stream::try_stream;
use futures::StreamExt;
use serde_json::Value;

/// Whether a chat frame carries the complete usage sample.
///
/// Chat streams may repeat usage on more than one frame. A later frame that
/// reports only `total_tokens` must not replace a complete earlier sample with
/// zero prompt and completion counts. An explicitly reported zero is still a
/// reported count.
fn chat_usage_is_complete(payload: &Value) -> bool {
    let Some(usage) = payload.get("usage") else {
        return false;
    };
    ["prompt_tokens", "completion_tokens", "total_tokens"]
        .iter()
        .all(|key| usage.get(*key).and_then(Value::as_u64).is_some())
}

fn capture_chat_usage(
    payload: &mut Value,
    aggregator: &mut crate::providers::shared::StreamAggregator,
    include_cached_prompt_metrics: bool,
) {
    if let Some(usage_value) = payload.get("usage") {
        crate::providers::shared::usage::openai(usage_value, include_cached_prompt_metrics);
    }
    if chat_usage_is_complete(payload)
        && let Some(usage) = crate::providers::common::parse_usage_openai_format_for(
            crate::providers::common::OpenAiUsageWireFormat::Chat,
            payload,
            include_cached_prompt_metrics,
        )
    {
        aggregator.set_usage(usage);
    }
}

fn parse_chat_stream_event(
    event: &str,
    termination: &mut ChatStreamTermination,
) -> Result<Option<Value>, provider::LLMError> {
    let Some(data_payload) = extract_data_payload(event) else {
        return Ok(None);
    };
    let trimmed_payload = data_payload.trim();
    if trimmed_payload.is_empty() {
        return Ok(None);
    }
    if trimmed_payload == "[DONE]" {
        termination.observe_done_frame();
        return Ok(None);
    }

    parse_stream_payload(trimmed_payload).map(Some)
}

pub(crate) fn create_chat_stream(
    response: reqwest::Response,
    provider_name: String,
    model: String,
    retain_reasoning: bool,
    include_cached_prompt_metrics: bool,
) -> provider::LLMStream {
    let stream = try_stream! {
        let mut body_stream = response.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        let mut offset = 0usize;
        let mut aggregator = crate::providers::shared::StreamAggregator::new(model.clone());
        let mut termination = ChatStreamTermination::default();
        let telemetry = OpenAIStreamTelemetry;

        while let Some(chunk_result) = body_stream.next().await {
            let chunk = chunk_result.map_err(|error| streaming_network_error(&provider_name, error))?;

            buf.extend_from_slice(&chunk);

            while let Some((split_idx, delimiter_len)) = crate::providers::shared::find_sse_boundary_bytes(&buf, offset) {
                let event = std::str::from_utf8(&buf[offset..split_idx]).expect("valid utf-8 stream data");
                offset = split_idx + delimiter_len;

                let Some(mut payload) = parse_chat_stream_event(event, &mut termination)? else {
                    continue;
                };
                capture_chat_usage(&mut payload, &mut aggregator, include_cached_prompt_metrics);

                if let Some(choice) = payload
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|choices| choices.first())
                {
                    if let Some(delta) = choice.get("delta") {
                        if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
                            telemetry.on_content_delta(content);
                            for event in aggregator.handle_content(content) {
                                yield event;
                            }
                        }

                        if retain_reasoning
                            && let Some(reasoning) = delta.get("reasoning_content").and_then(|v| v.as_str())
                            && let Some(delta) = aggregator.handle_reasoning(reasoning)
                        {
                            telemetry.on_reasoning_delta(&delta);
                            yield provider::LLMStreamEvent::Reasoning { delta };
                        }

                        if let Some(tool_deltas) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                            aggregator.handle_tool_calls(tool_deltas);
                            telemetry.on_tool_call_delta();
                        }
                    }

                    if let Some(reason) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                        aggregator.set_finish_reason(termination.observe_finish_reason(reason));
                    }
                }
            }

            // Drain the consumed prefix so `buf` stays bounded to the
            // unprocessed tail rather than growing for the entire stream.
            if offset > 0 {
                buf.drain(..offset);
                offset = 0;
            }
        }

        termination.ensure_terminal_frame(&provider_name)?;

        let response = aggregator.finalize();
        let response = strip_reasoning(retain_reasoning, response);
        yield provider::LLMStreamEvent::Completed { response: Box::new(response) };
    };

    Box::pin(stream)
}

#[derive(Default)]
struct ChatStreamTermination {
    terminal_frame_seen: bool,
}

impl ChatStreamTermination {
    fn observe_done_frame(&mut self) {
        self.terminal_frame_seen = true;
    }

    fn observe_finish_reason(&mut self, reason: &str) -> provider::FinishReason {
        self.terminal_frame_seen = true;
        match reason {
            "stop" => provider::FinishReason::Stop,
            "length" => provider::FinishReason::Length,
            "tool_calls" => provider::FinishReason::ToolCalls,
            "content_filter" => provider::FinishReason::ContentFilter,
            _ => provider::FinishReason::Stop,
        }
    }

    fn ensure_terminal_frame(&self, provider_name: &str) -> Result<(), provider::LLMError> {
        if self.terminal_frame_seen {
            return Ok(());
        }

        let formatted_error =
            error_display::format_llm_error(provider_name, "Streaming error: response ended before a terminal frame");
        Err(provider::LLMError::Network { message: formatted_error, metadata: None })
    }
}

#[cfg(test)]
mod chat_stream_termination_tests {
    use super::ChatStreamTermination;
    use crate::provider;

    #[test]
    fn done_frame_completes_chat_stream() {
        let mut termination = ChatStreamTermination::default();
        termination.observe_done_frame();

        assert!(termination.ensure_terminal_frame("OpenAI").is_ok());
    }

    #[test]
    fn finish_reason_completes_chat_stream_and_preserves_mapping() {
        let mut termination = ChatStreamTermination::default();

        assert!(matches!(termination.observe_finish_reason("tool_calls"), provider::FinishReason::ToolCalls));
        assert!(termination.ensure_terminal_frame("OpenAI").is_ok());
    }

    #[test]
    fn eof_without_terminal_signal_is_a_network_error() {
        let termination = ChatStreamTermination::default();

        let Err(provider::LLMError::Network { message, .. }) = termination.ensure_terminal_frame("Acme") else {
            panic!("an EOF without a terminal frame must be a network error");
        };
        assert!(message.contains("Acme"), "terminal-frame error must name the provider: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::capture_chat_usage;
    use crate::providers::shared::StreamAggregator;
    use serde_json::json;

    #[test]
    fn chat_stream_captures_nested_cached_tokens_when_metrics_enabled() {
        let mut payload = json!({
            "id": "chatcmpl-stream",
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 5,
                "total_tokens": 105,
                "prompt_tokens_details": { "cached_tokens": 40 }
            }
        });

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, true);
        let usage = aggregator.finalize().usage.expect("usage should be captured");
        assert_eq!(usage.cached_prompt_tokens, Some(40));

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, false);
        let usage = aggregator.finalize().usage.expect("usage should be captured");
        assert_eq!(usage.cached_prompt_tokens, None);
    }

    #[test]
    fn chat_stream_preserves_top_level_cache_counts() {
        let mut payload = json!({
            "id": "chatcmpl-stream-top-level",
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 5,
                "total_tokens": 105,
                "cached_prompt_tokens": 40,
                "cache_write_tokens": 15
            }
        });

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, true);
        let usage = aggregator.finalize().usage.expect("usage should be captured");
        assert_eq!(
            usage.cached_prompt_tokens,
            Some(40),
            "a top-level cached_prompt_tokens must survive the chat decoder"
        );
        assert_eq!(
            usage.cache_creation_tokens,
            Some(15),
            "a top-level cache_write_tokens must survive the chat decoder"
        );
        assert_eq!(
            usage.cache_read_tokens,
            Some(40),
            "the reported cache read count must be preserved beside the cached prompt count"
        );
    }

    #[test]
    fn chat_stream_prefers_explicit_cache_read_count() {
        let mut payload = json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 5,
                "total_tokens": 105,
                "cached_prompt_tokens": 40,
                "cache_read_tokens": 30
            }
        });

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, true);
        let usage = aggregator.finalize().usage.expect("usage should be captured");
        assert_eq!(usage.cached_prompt_tokens, Some(40));
        assert_eq!(usage.cache_read_tokens, Some(30));

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, false);
        let usage = aggregator.finalize().usage.expect("usage should be captured");
        assert_eq!(usage.cached_prompt_tokens, None);
        assert_eq!(usage.cache_read_tokens, None);
    }

    #[test]
    fn chat_stream_rejects_usage_counts_that_do_not_fit_u32() {
        let mut payload = json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 4_294_967_296u64,
                "completion_tokens": 5,
                "total_tokens": 4_294_967_301u64
            }
        });

        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        capture_chat_usage(&mut payload, &mut aggregator, false);

        assert!(
            aggregator.finalize().usage.is_none(),
            "an out-of-range sample is ignored rather than published truncated"
        );
    }

    #[test]
    fn chat_stream_keeps_complete_usage_when_a_later_frame_is_partial() {
        let mut aggregator = StreamAggregator::new("custom-model".to_string());
        let mut complete = json!({
            "choices": [],
            "usage": {"prompt_tokens": 100, "completion_tokens": 5, "total_tokens": 105}
        });
        capture_chat_usage(&mut complete, &mut aggregator, false);

        let mut partial = json!({"choices": [], "usage": {"total_tokens": 105}});
        capture_chat_usage(&mut partial, &mut aggregator, false);

        let usage = aggregator.finalize().usage.expect("complete usage retained");
        assert_eq!(usage.prompt_tokens, 100);
        assert_eq!(usage.completion_tokens, 5);
        assert_eq!(usage.total_tokens, 105);
    }
}
