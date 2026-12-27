//! Responses protocol decoder.
//!
//! Decodes Responses API SSE frames, assembles final metadata, and reconciles
//! streamed deltas with the completed response payload.

use super::super::responses_api::parse_responses_payload;
use super::super::streaming::OpenAIStreamTelemetry;
use super::responses_reasoning::{ResponsesReasoningContext, response_reasoning_event};
use super::tool_calls::ResponsesToolCallState;
use super::{parse_stream_payload, streaming_network_error, strip_reasoning};
use crate::error_display;
use crate::provider;
use crate::providers::shared::{
    ResponsesStreamEventPolicy, StreamAssemblyError, StreamTelemetry, extract_data_payload,
    response_stream_event_policy,
};
use async_stream::try_stream;
use futures::StreamExt;
use serde_json::Value;

enum ParsedResponsesSseEvent {
    Ignore,
    Done,
    Payload(Value),
}

fn parse_responses_sse_event(event: &str) -> Result<ParsedResponsesSseEvent, provider::LLMError> {
    let Some(data_payload) = extract_data_payload(event) else {
        return Ok(ParsedResponsesSseEvent::Ignore);
    };
    let trimmed_payload = data_payload.trim();
    if trimmed_payload.is_empty() {
        return Ok(ParsedResponsesSseEvent::Ignore);
    }
    if trimmed_payload == "[DONE]" {
        return Ok(ParsedResponsesSseEvent::Done);
    }

    parse_stream_payload(trimmed_payload).map(ParsedResponsesSseEvent::Payload)
}

fn streamed_response_is_usable(response: &provider::LLMResponse) -> bool {
    response.content.as_deref().is_some_and(|content| !content.is_empty())
        || response.tool_calls.as_ref().is_some_and(|tool_calls| !tool_calls.is_empty())
        || response.reasoning.as_deref().is_some_and(|reasoning| !reasoning.is_empty())
        || response.reasoning_details.as_ref().is_some_and(|details| !details.is_empty())
}

fn final_response_output_is_empty(final_response: &Value) -> bool {
    final_response
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

fn merge_final_response_metadata(
    response: &mut provider::LLMResponse,
    final_response: &Value,
    include_cached_prompt_metrics: bool,
) {
    if let Some(usage_value) = final_response.get("usage") {
        crate::providers::shared::usage::openai(usage_value, include_cached_prompt_metrics);
    }
    if let Some(usage) = crate::providers::common::parse_usage_openai_format_for(
        crate::providers::common::OpenAiUsageWireFormat::Responses,
        final_response,
        include_cached_prompt_metrics,
    ) {
        response.usage = Some(usage);
    }

    if let Some(request_id) = final_response
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| final_response.get("request_id").and_then(Value::as_str))
    {
        response.request_id = Some(request_id.to_string());
    }
}

pub(crate) fn create_responses_stream(
    response: reqwest::Response,
    provider_name: String,
    model: String,
    include_metrics: bool,
    retain_reasoning: bool,
) -> provider::LLMStream {
    let stream = try_stream! {
        let mut body_stream = response.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        let mut offset = 0usize;
        let mut aggregator = crate::providers::shared::StreamAggregator::new(model.clone());
        let mut final_response: Option<Value> = None;
        let mut done = false;
        let mut tool_call_state = ResponsesToolCallState::default();
        #[cfg(debug_assertions)]
        let mut streamed_events_counter: usize = 0;
        let telemetry = OpenAIStreamTelemetry;

        while let Some(chunk_result) = body_stream.next().await {
            let chunk = chunk_result.map_err(|error| streaming_network_error(&provider_name, error))?;

            buf.extend_from_slice(&chunk);

            while let Some((split_idx, delimiter_len)) = crate::providers::shared::find_sse_boundary_bytes(&buf, offset) {
                let event = std::str::from_utf8(&buf[offset..split_idx]).expect("valid utf-8 stream data");
                offset = split_idx + delimiter_len;
                #[cfg(debug_assertions)]
                {
                    streamed_events_counter = streamed_events_counter.saturating_add(1);
                }

                let payload = match parse_responses_sse_event(event)? {
                    ParsedResponsesSseEvent::Ignore => continue,
                    ParsedResponsesSseEvent::Done => {
                        done = true;
                        break;
                    }
                    ParsedResponsesSseEvent::Payload(payload) => payload,
                };

                let event_policy = response_stream_event_policy(&payload)
                    .map_err(|message| {
                        StreamAssemblyError::InvalidPayload(message.to_string())
                            .into_llm_error("OpenAI")
                    })?;
                let event_type = payload
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| StreamAssemblyError::MissingField("type").into_llm_error("OpenAI"))?;

                match event_policy {
                    ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop
                    | ResponsesStreamEventPolicy::DocumentedValueBearingRigGap => {
                        // Legacy `LLMStreamEvent` has no representation for
                        // provider-hosted code, provider-side MCP, partial
                        // images, streamed custom-tool input, or annotation
                        // metadata. Complete custom-tool input remains
                        // preserved by final `response.completed` replay.
                    }
                    ResponsesStreamEventPolicy::Unsupported => {
                        Err(StreamAssemblyError::InvalidPayload(format!(
                            "unsupported Responses stream event type `{event_type}`"
                        ))
                        .into_llm_error("OpenAI"))?;
                    }
                    ResponsesStreamEventPolicy::MeaningfulConversion => match event_type {
                            "response.output_text.delta" => {
                                let delta = payload
                                    .get("delta")
                                    .and_then(|value| value.as_str())
                                    .ok_or_else(|| {
                                        StreamAssemblyError::MissingField("delta")
                                            .into_llm_error("OpenAI")
                                    })?;
                                telemetry.on_content_delta(delta);

                                for event in aggregator.handle_content(delta) {
                                    yield event;
                                }
                            }
                            "response.refusal.delta" => {
                                let delta = payload
                                    .get("delta")
                                    .and_then(|value| value.as_str())
                                    .ok_or_else(|| {
                                        StreamAssemblyError::MissingField("delta")
                                            .into_llm_error("OpenAI")
                                    })?;
                                telemetry.on_content_delta(delta);
                                aggregator.content.push_str(delta);
                            }
                            "response.reasoning_text.delta"
                            | "response.reasoning_summary_text.delta"
                            | "response.reasoning_content.delta"
                            | "response.reasoning_text.done" => {
                                if let Some(event) = response_reasoning_event(event_type, &payload, ResponsesReasoningContext {
                                    retain_reasoning,
                                    aggregator: &mut aggregator,
                                    telemetry: &telemetry,
                                })? {
                                    yield event;
                                }
                            }
                            "response.output_item.added" | "response.output_item.done" => {
                                if let Some(item) = payload.get("item") {
                                    tool_call_state.capture_metadata(
                                        &mut aggregator,
                                        item,
                                        payload
                                            .get("output_index")
                                            .and_then(Value::as_u64)
                                            .map(|value| value as usize),
                                    );
                                }
                            }
                            "response.function_call_arguments.delta" => {
                                tool_call_state.handle_arguments_delta(&mut aggregator, &payload)?;
                                telemetry.on_tool_call_delta();
                            }
                            "response.completed" => {
                                if let Some(response_value) = payload.get("response") {
                                    final_response = Some(response_value.clone());
                                }
                                done = true;
                            }
                            "response.failed" | "response.incomplete" => {
                                let error_message = if let Some(err) = payload.get("response")
                                    .and_then(|r| r.get("error"))
                                {
                                    err.get("message")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("Unknown error")
                                } else {
                                    "Unknown error from Responses API"
                                };
                                let formatted_error = error_display::format_llm_error("OpenAI", error_message);
                                Err(provider::LLMError::Provider {
                                    message: formatted_error,
                                    metadata: None,
                                })?;
                            }
                            "error" => {
                                let error_message = payload
                                    .get("error")
                                    .and_then(|error| error.get("message"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("Unknown error from Responses API");
                                let formatted_error = error_display::format_llm_error("OpenAI", error_message);
                                Err(provider::LLMError::Provider {
                                    message: formatted_error,
                                    metadata: None,
                                })?;
                            }
                            _ => {
                                Err(StreamAssemblyError::InvalidPayload(format!(
                                    "unhandled Responses stream event type `{event_type}`"
                                ))
                                .into_llm_error("OpenAI"))?;
                            }
                    },
                }

                if done {
                    break;
                }
            }

            // Drain the consumed prefix so `buf` stays bounded to the
            // unprocessed tail rather than growing for the entire stream.
            if offset > 0 {
                buf.drain(..offset);
                offset = 0;
            }

            if done {
                break;
            }
        }

        let response_value = match final_response {
            Some(value) => value,
            None => {
                let formatted_error = error_display::format_llm_error(
                    "OpenAI",
                    "Stream ended without a completion event",
                );
                Err(provider::LLMError::Provider { message: formatted_error, metadata: None })?
            }
        };

        let final_aggregator_response = aggregator.finalize();
        let mut response = match parse_responses_payload(response_value.clone(), model.clone(), include_metrics) {
            Ok(response) => response,
            Err(_)
                if final_response_output_is_empty(&response_value)
                    && streamed_response_is_usable(&final_aggregator_response) =>
            {
                let mut response = final_aggregator_response.clone();
                merge_final_response_metadata(&mut response, &response_value, include_metrics);
                response
            }
            Err(err) => Err(err)?,
        };

        if response.content.is_none() {
            response.content = final_aggregator_response.content;
        } else if let (Some(c), Some(agg_c)) = (&mut response.content, final_aggregator_response.content)
            && !c.contains(&agg_c) {
                c.push_str(&agg_c);
            }

        if response.reasoning.is_none() {
            response.reasoning = final_aggregator_response.reasoning;
        }

        if response.tool_calls.is_none() {
            response.tool_calls = final_aggregator_response.tool_calls;
        }

        let response = strip_reasoning(retain_reasoning, response);
        yield provider::LLMStreamEvent::Completed { response: Box::new(response) };
    };

    Box::pin(stream)
}

#[cfg(test)]
mod tests {
    use super::{final_response_output_is_empty, merge_final_response_metadata, streamed_response_is_usable};
    use crate::provider::{LLMResponse, ToolCall};
    use serde_json::json;

    #[test]
    fn responses_final_metadata_parses_cached_prompt_tokens_when_enabled() {
        let mut response = LLMResponse::default();
        merge_final_response_metadata(
            &mut response,
            &json!({
                "id": "resp_stream",
                "usage": {
                    "input_tokens": 12,
                    "output_tokens": 5,
                    "total_tokens": 17,
                    "input_tokens_details": {
                        "cached_tokens": 9
                    }
                }
            }),
            true,
        );

        assert_eq!(response.request_id.as_deref(), Some("resp_stream"));
        let usage = response.usage.expect("usage should be populated");
        assert_eq!(usage.prompt_tokens, 12);
        assert_eq!(usage.completion_tokens, 5);
        assert_eq!(usage.total_tokens, 17);
        assert_eq!(usage.cached_prompt_tokens, Some(9));
    }

    #[test]
    fn empty_output_fallback_prefers_responses_token_counts() {
        let final_response = json!({
            "id": "resp_mixed_usage",
            "output": [],
            "usage": {
                "input_tokens": 12,
                "output_tokens": 5,
                "prompt_tokens": 0,
                "completion_tokens": 0,
                "total_tokens": 17
            }
        });
        let mut response = LLMResponse {
            content: Some("streamed text".to_string()),
            ..Default::default()
        };
        assert!(final_response_output_is_empty(&final_response));
        assert!(streamed_response_is_usable(&response));

        merge_final_response_metadata(&mut response, &final_response, false);

        let usage = response.usage.expect("fallback usage should be populated");
        assert_eq!((usage.prompt_tokens, usage.completion_tokens, usage.total_tokens), (12, 5, 17));
        assert_eq!(response.request_id.as_deref(), Some("resp_mixed_usage"));
    }

    #[test]
    fn responses_final_metadata_preserves_reasoning_tokens() {
        let mut response = LLMResponse::default();
        merge_final_response_metadata(
            &mut response,
            &json!({
                "usage": {
                    "input_tokens": 12,
                    "output_tokens": 5,
                    "total_tokens": 17,
                    "output_tokens_details": {"reasoning_tokens": 4}
                }
            }),
            false,
        );

        assert_eq!(response.usage.and_then(|usage| usage.reasoning_output_tokens), Some(4));
    }

    #[test]
    fn empty_final_response_can_use_streamed_tool_call_delta() {
        let response = LLMResponse {
            tool_calls: Some(vec![ToolCall::function(
                "call_1".to_string(),
                "search_workspace".to_string(),
                "{\"query\":\"diapason\"}".to_string(),
            )]),
            ..Default::default()
        };

        assert!(final_response_output_is_empty(&json!({"output": []})));
        assert!(streamed_response_is_usable(&response));
    }
}
