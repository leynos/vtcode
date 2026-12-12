//! Responses protocol decoder.
//!
//! Decodes Responses API SSE frames, assembles final metadata, and reconciles
//! streamed deltas with the completed response payload.

use super::super::responses_api::parse_responses_payload;
use super::super::streaming::OpenAIStreamTelemetry;
use super::responses_reasoning::{ResponsesReasoningContext, response_reasoning_event};
use super::tool_calls::ResponsesToolCallState;
use super::{streaming_network_error, strip_reasoning};
use crate::error_display;
use crate::provider;
use crate::providers::shared::StreamTelemetry;
use crate::providers::shared::responses_reconciler::{
    FinalInputPreference, ReasoningChannel, ResponsesItemIdentity, ResponsesStreamReconciler, ResponsesTerminalState,
    reconcile_final_input,
};
use crate::providers::shared::responses_tool_calls::{correlate_response_calls, missing_streamed_function_arguments};
use crate::providers::shared::responses_usage;
use crate::providers::shared::responses_validation;
use crate::providers::shared::responses_wire::ResponsesSseDecoder;
use crate::providers::shared::{
    ResponsesStreamEventPolicy, ResponsesStreamOutcome, ResponsesStreamPath, ResponsesTelemetrySink,
    StreamAssemblyError, ensure_streamed_custom_calls_are_accounted, observe_responses_stream,
    process_responses_telemetry, reasoning_part_text, response_stream_event_policy,
};
use async_stream::try_stream;
use futures::StreamExt;
use hashbrown::{HashMap, HashSet};
use serde_json::Value;

use crate::providers::shared::ResponsesOutcomeRecorder;
use std::sync::Arc;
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
) -> Result<(), provider::LLMError> {
    if let Some(usage) = responses_usage::parse_usage(final_response, include_cached_prompt_metrics)? {
        response.usage = Some(usage);
    }

    if let Some(request_id) = final_response
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| final_response.get("request_id").and_then(Value::as_str))
    {
        response.request_id = Some(request_id.to_string());
    }
    Ok(())
}

pub(crate) fn create_responses_stream(
    response: reqwest::Response,
    provider_name: String,
    model: String,
    include_metrics: bool,
    retain_reasoning: bool,
    allow_function_call_id_remap: bool,
    telemetry: Arc<dyn ResponsesTelemetrySink>,
) -> provider::LLMStream {
    let recorder = ResponsesOutcomeRecorder::new(ResponsesStreamPath::Legacy, provider_name.clone(), telemetry);
    let stream_recorder = Arc::clone(&recorder);
    let stream = try_stream! {
        let mut body_stream = response.bytes_stream();
        let mut decoder = ResponsesSseDecoder::default();
        let mut aggregator = crate::providers::shared::StreamAggregator::new(model.clone());
        let mut final_response: Option<Value> = None;
        let mut tool_call_state = ResponsesToolCallState::default();
        let mut reconciler = ResponsesStreamReconciler::default();
        let telemetry = OpenAIStreamTelemetry;

        while let Some(chunk_result) = body_stream.next().await {
            let chunk = chunk_result
                .map_err(|error| streaming_network_error(&provider_name, error))
                .inspect_err(|_| {
                    stream_recorder.record(ResponsesStreamOutcome::TransportFailure);
                })?;

            let data_payloads = decoder.push(&chunk);

            for data_payload in data_payloads {
                let data_payload = data_payload
                    .map_err(|error| error.into_llm_error("OpenAI"))
                    .inspect_err(|_| {
                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                    })?;
                let trimmed_payload = data_payload.trim();
                if trimmed_payload.is_empty() || trimmed_payload == "[DONE]" {
                    continue;
                }

                    let payload: Value = serde_json::from_str(trimmed_payload)
                        .map_err(|err| {
                            StreamAssemblyError::InvalidPayload(err.to_string())
                                .into_llm_error("OpenAI")
                        })
                        .inspect_err(|_| {
                            stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                        })?;
                    let sequence_number = payload.get("sequence_number").and_then(Value::as_u64);
                    if !reconciler.admit(sequence_number) {
                        continue;
                    }

                    let event_policy = response_stream_event_policy(&payload)
                        .map_err(|message| {
                            StreamAssemblyError::InvalidPayload(message.to_string())
                                .into_llm_error("OpenAI")
                        })
                        .inspect_err(|_| {
                            stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                        })?;
                    let event_type = payload
                        .get("type")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                            StreamAssemblyError::MissingField("type").into_llm_error("OpenAI")
                        })?;

                    match event_policy {
                        ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop => {
                            // Legacy `LLMStreamEvent` has no representation for
                            // provider-hosted code, provider-side MCP, partial
                            // images, or annotation metadata.
                        }
                        ResponsesStreamEventPolicy::DocumentedValueBearingRigGap => match event_type {
                            "response.custom_tool_call_input.delta" => {
                                let identity = responses_item_identity(&payload);
                                let call_id = reconciler.preview_id(&identity)
                                    .ok_or_else(|| StreamAssemblyError::InvalidPayload("custom tool input has no call id".to_string()).into_llm_error("OpenAI"))
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                    })?;
                                let delta = required_string_field(&payload, "delta").inspect_err(|_| {
                                    stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                })?;
                                let delta = reconciler
                                    .custom_input_delta(identity, delta)
                                    .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                                    })?;
                                if !delta.is_empty() {
                                    telemetry.on_tool_call_delta();
                                    yield provider::LLMStreamEvent::ToolCallDelta { call_id, delta };
                                }
                            }
                            "response.custom_tool_call_input.done" => {
                                let identity = responses_item_identity(&payload);
                                let call_id = reconciler.preview_id(&identity)
                                    .ok_or_else(|| StreamAssemblyError::InvalidPayload("custom tool input has no call id".to_string()).into_llm_error("OpenAI"))
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                    })?;
                                let input = optional_string_field(&payload, "input")
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                    })?
                                    .or(optional_string_field(&payload, "delta").inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                    })?)
                                    .ok_or_else(|| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                        StreamAssemblyError::MissingField("input").into_llm_error("OpenAI")
                                    })?;
                                let delta = reconciler
                                    .custom_input_done(identity, &input)
                                    .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                                    })?;
                                if let Some(delta) = delta
                                    && !delta.is_empty()
                                {
                                    telemetry.on_tool_call_delta();
                                    yield provider::LLMStreamEvent::ToolCallDelta { call_id, delta };
                                }
                            }
                            _ => {}
                        }
                        ResponsesStreamEventPolicy::Unsupported => {
                            stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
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
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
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
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                        StreamAssemblyError::MissingField("delta")
                                            .into_llm_error("OpenAI")
                                    })?;
                                telemetry.on_content_delta(delta);
                                aggregator.content.push_str(delta);
                            }
                            "response.reasoning_text.delta"
                            | "response.reasoning_summary_text.delta"
                            | "response.reasoning_content.delta"
                            | "response.reasoning_text.done" | "response.reasoning_summary_text.done" => {
                                if let Some(event) = response_reasoning_event(event_type, &payload, ResponsesReasoningContext {
                                    retain_reasoning,
                                    aggregator: &mut aggregator,
                                    telemetry: &telemetry,
                                    reconciler: &mut reconciler,
                                    recorder: &stream_recorder,
                                })
                                .inspect_err(|_| {
                                    stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                })? {
                                    yield event;
                                }
                            }
                            "response.reasoning_part.added" | "response.reasoning_part.done" => {
                                let text = reasoning_part_text("OpenAI", &payload).inspect_err(|_| {
                                    stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                })?;
                                let delta = reconcile_reasoning_done(&mut reconciler, &payload, event_type, text)
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
                                    })?;
                                if retain_reasoning
                                    && let Some(delta) = delta
                                    && !delta.is_empty()
                                {
                                    aggregator.reasoning.push_str(&delta);
                                    telemetry.on_reasoning_delta(&delta);
                                    yield provider::LLMStreamEvent::Reasoning { delta };
                                }
                            }
                            "response.output_item.added" | "response.output_item.done" => {
                                if let Some(item) = payload.get("item") {
                                    if item.get("type").and_then(Value::as_str) == Some("custom_tool_call") {
                                        let identity = responses_item_identity_from_item(&payload, item);
                                        let progress_call_id = reconciler.preview_id(&identity);
                                        let name = item.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
                                        reconciler
                                            .capture_custom_call(
                                                identity,
                                                name.as_deref(),
                                                item.get("input").and_then(Value::as_str),
                                                event_type == "response.output_item.done",
                                            )
                                            .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))
                                            .inspect_err(|_| {
                                                stream_recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                                            })?;
                                        if let Some(call_id) = progress_call_id {
                                            yield provider::LLMStreamEvent::ToolCallStart { call_id, name };
                                        }
                                    } else if item.get("type").and_then(Value::as_str) == Some("function_call") {
                                        let identity = responses_item_identity_from_item(&payload, item);
                                        if let Some(call_id) = identity.response_call_id().map(ToOwned::to_owned) {
                                            let name = item.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
                                            yield provider::LLMStreamEvent::ToolCallStart { call_id, name };
                                        }
                                    }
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
                                if let Some((call_id, delta)) = tool_call_state
                                    .handle_arguments_delta(&mut aggregator, &payload)
                                    .inspect_err(|_| {
                                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                    })?
                                {
                                    telemetry.on_tool_call_delta();
                                    yield provider::LLMStreamEvent::ToolCallDelta { call_id, delta };
                                }
                            }
                            "response.completed" => {
                                if let Some(response_value) = payload.get("response") {
                                    responses_validation::validate_completed_response(response_value)
                                        .inspect_err(|_| {
                                            stream_recorder.record(ResponsesStreamOutcome::FinalResponseInvalid);
                                        })?;
                                    final_response = Some(response_value.clone());
                                }
                                reconciler.mark_completed();
                            }
                            "response.failed" | "response.incomplete" => {
                                reconciler.mark_failed();
                                stream_recorder.record(ResponsesStreamOutcome::ProviderFailure);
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
                                reconciler.mark_failed();
                                stream_recorder.record(ResponsesStreamOutcome::ProviderFailure);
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
                                stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                                Err(StreamAssemblyError::InvalidPayload(format!(
                                    "unhandled Responses stream event type `{event_type}`"
                                ))
                                .into_llm_error("OpenAI"))?;
                            }
                        },
                    }
                if reconciler.terminal_state() != ResponsesTerminalState::Active {
                    break;
                }
            }

            if reconciler.terminal_state() != ResponsesTerminalState::Active {
                break;
            }
        }

        if reconciler.terminal_state() == ResponsesTerminalState::Active {
            decoder
                .finish()
                .map_err(|error| error.into_llm_error("OpenAI"))
                .inspect_err(|_| {
                    stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                })?;
        }

        reconciler.require_completed().map_err(|message| {
            stream_recorder.record(ResponsesStreamOutcome::Incomplete);
            let message = error_display::format_llm_error("OpenAI", message);
            provider::LLMError::Provider { message, metadata: None }
        })?;
        let response_value = match final_response {
            Some(value) => value,
            None => {
                stream_recorder.record(ResponsesStreamOutcome::MissingFinalResponse);
                let formatted_error = error_display::format_llm_error(
                    "OpenAI",
                    "Stream ended without a completion event",
                );
                Err(provider::LLMError::Provider { message: formatted_error, metadata: None })?
            }
        };

        let fabricated_tool_call_ids = tool_call_state.fabricated_tool_call_ids();
        let fabricated_output_indexes = tool_call_state.fabricated_call_output_indexes();
        let received_arguments = tool_call_state.received_arguments();
        let mut final_aggregator_response = aggregator.finalize();
        merge_reconciled_custom_calls(&mut final_aggregator_response, &reconciler).inspect_err(|_| {
            stream_recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
        })?;
        let mut response = match parse_responses_payload(response_value.clone(), model.clone(), include_metrics) {
            Ok(response) => response,
            Err(_)
                if final_response_output_is_empty(&response_value)
                    && streamed_response_is_usable(&final_aggregator_response) =>
            {
                final_aggregator_response.clone()
            }
            Err(err) => {
                stream_recorder.record(ResponsesStreamOutcome::FinalResponseInvalid);
                Err(err)?
            }
        };
        merge_final_response_metadata(&mut response, &response_value, include_metrics).inspect_err(|_| {
            stream_recorder.record(ResponsesStreamOutcome::MetadataInvalid);
        })?;

        if response.content.is_none() {
            response.content = final_aggregator_response.content;
        } else if let (Some(c), Some(agg_c)) = (&mut response.content, final_aggregator_response.content)
            && !c.contains(&agg_c) {
                c.push_str(&agg_c);
            }

        if response.reasoning.is_none() {
            response.reasoning = final_aggregator_response.reasoning;
        }

        let final_output_empty = final_response_output_is_empty(&response_value);
        if !final_output_empty {
            ensure_streamed_custom_calls_are_accounted(&response, &reconciler, "OpenAI").inspect_err(|_| {
                stream_recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
            })?;
        }
        reconcile_streamed_tool_calls(
            &mut response,
            final_aggregator_response.tool_calls.as_deref(),
            &fabricated_tool_call_ids,
            &fabricated_output_indexes,
            received_arguments,
            &response_value,
            final_output_empty,
            allow_function_call_id_remap,
        )
        .inspect_err(|_| {
            stream_recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
        })?;

        let response = strip_reasoning(retain_reasoning, response);
        stream_recorder.record(ResponsesStreamOutcome::Completed);
        yield provider::LLMStreamEvent::Completed { response: Box::new(response) };
    };

    Box::pin(observe_responses_stream(stream, recorder))
}

/// Classify an event as reasoning-summary or raw-reasoning output.
fn reasoning_channel_for_event(event_type: &str) -> ReasoningChannel {
    match event_type {
        "response.reasoning_summary_text.delta" | "response.reasoning_summary_text.done" => ReasoningChannel::Summary,
        _ => ReasoningChannel::Raw,
    }
}

/// Build the item identity carried by a Responses stream payload.
fn responses_item_identity(payload: &Value) -> ResponsesItemIdentity {
    ResponsesItemIdentity::new(
        payload.get("item_id").and_then(Value::as_str).map(ToOwned::to_owned),
        payload.get("call_id").and_then(Value::as_str).map(ToOwned::to_owned),
        payload
            .get("output_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok()),
    )
    .with_sub_index(
        payload
            .get("content_index")
            .or_else(|| payload.get("summary_index"))
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok()),
    )
}

/// Build the reasoning identity, including the event's reasoning channel.
fn reasoning_item_identity(payload: &Value, event_type: &str) -> ResponsesItemIdentity {
    responses_item_identity(payload).with_reasoning_channel(reasoning_channel_for_event(event_type))
}

/// Reconcile one reasoning delta, rejecting correlation conflicts.
pub(super) fn reconcile_reasoning_delta(
    reconciler: &mut ResponsesStreamReconciler,
    payload: &Value,
    event_type: &str,
    delta: &str,
) -> Result<String, provider::LLMError> {
    reconciler
        .reasoning_delta(reasoning_item_identity(payload, event_type), delta)
        .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))
}

/// Reconcile a reasoning `*.done` snapshot with already emitted deltas.
pub(super) fn reconcile_reasoning_done(
    reconciler: &mut ResponsesStreamReconciler,
    payload: &Value,
    event_type: &str,
    text: &str,
) -> Result<Option<String>, provider::LLMError> {
    reconciler
        .reasoning_done(reasoning_item_identity(payload, event_type), text)
        .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))
}

/// Merge reconciled custom-tool calls into the completed response.
fn merge_reconciled_custom_calls(
    response: &mut provider::LLMResponse,
    reconciler: &ResponsesStreamReconciler,
) -> Result<(), provider::LLMError> {
    let streamed_calls = reconciler.completed_custom_tool_calls();
    if streamed_calls.is_empty() {
        return Ok(());
    }

    let response_calls = response.tool_calls.get_or_insert_default();
    for streamed_call in streamed_calls {
        let tool_call = provider::ToolCall::custom(streamed_call.call_id, streamed_call.name, streamed_call.input);
        if let Some(existing) = response_calls.iter_mut().find(|call| call.id == tool_call.id) {
            reconcile_tool_call(existing, &tool_call, true)?;
        } else {
            response_calls.push(tool_call);
        }
    }
    Ok(())
}

/// Pair streamed tool calls with completed counterparts and reconcile them.
///
/// `final_output_empty` is the only state in which streamed tool calls may be
/// adopted wholesale. A non-empty completed output that omits them is a
/// provider contract violation, not permission to execute unconfirmed input.
fn reconcile_streamed_tool_calls(
    response: &mut provider::LLMResponse,
    streamed_calls: Option<&[provider::ToolCall]>,
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_indexes: &HashMap<String, usize>,
    received_arguments: &HashSet<String>,
    final_response: &Value,
    final_output_empty: bool,
    allow_function_call_id_remap: bool,
) -> Result<(), provider::LLMError> {
    if final_output_empty && missing_streamed_function_arguments(streamed_calls, received_arguments) {
        return Err(StreamAssemblyError::InvalidPayload(
            "completed response has no arguments for a streamed function call".to_string(),
        )
        .into_llm_error("OpenAI"));
    }
    let Some(streamed_calls) = streamed_calls.filter(|calls| !calls.is_empty()) else {
        return Ok(());
    };
    let Some(response_calls) = response.tool_calls.as_mut() else {
        if !final_output_empty {
            return Err(crate::providers::shared::tool_call_identity_mismatch_error("OpenAI"));
        }
        response.tool_calls = Some(streamed_calls.to_vec());
        return Ok(());
    };

    let correlations = correlate_response_calls(
        response_calls,
        streamed_calls,
        fabricated_tool_call_ids,
        fabricated_output_indexes,
        received_arguments,
        final_response,
        allow_function_call_id_remap,
    )
    .map_err(|message| {
        if message == "completed response omitted a streamed tool call" {
            crate::providers::shared::tool_call_identity_mismatch_error("OpenAI")
        } else {
            StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI")
        }
    })?;
    for correlation in correlations {
        let streamed_call = &streamed_calls[correlation.streamed_index];
        let final_call = &mut response_calls[correlation.final_index];
        if final_call.id == streamed_call.id || fabricated_tool_call_ids.contains(streamed_call.id.as_str()) {
            reconcile_tool_call(final_call, streamed_call, received_arguments.contains(streamed_call.id.as_str()))?;
        }
    }
    Ok(())
}

/// Reconcile one streamed tool call with its completed counterpart.
fn reconcile_tool_call(
    final_call: &mut provider::ToolCall,
    streamed_call: &provider::ToolCall,
    received_arguments: bool,
) -> Result<(), provider::LLMError> {
    if final_call.call_type != streamed_call.call_type || final_call.tool_name() != streamed_call.tool_name() {
        return Err(StreamAssemblyError::InvalidPayload(
            "completed tool metadata contradicts streamed metadata".to_string(),
        )
        .into_llm_error("OpenAI"));
    }
    if !received_arguments {
        return Ok(());
    }
    match reconcile_final_input(
        streamed_call.raw_input().unwrap_or_default(),
        final_call.raw_input().unwrap_or_default(),
    )
    .map_err(|message| StreamAssemblyError::InvalidPayload(message.to_string()).into_llm_error("OpenAI"))?
    {
        FinalInputPreference::Final => {}
        FinalInputPreference::Streamed => {
            if let Some(function) = final_call.function.as_mut() {
                function.arguments = streamed_call.raw_input().unwrap_or_default().to_owned();
            }
            if final_call.is_custom() {
                final_call.text = Some(streamed_call.raw_input().unwrap_or_default().to_owned());
            }
        }
    }
    Ok(())
}

/// Build an item identity from a payload and its nested output item.
fn responses_item_identity_from_item(payload: &Value, item: &Value) -> ResponsesItemIdentity {
    ResponsesItemIdentity::new(
        payload
            .get("item_id")
            .and_then(Value::as_str)
            .or_else(|| item.get("id").and_then(Value::as_str))
            .map(ToOwned::to_owned),
        payload
            .get("call_id")
            .and_then(Value::as_str)
            .or_else(|| item.get("call_id").and_then(Value::as_str))
            .map(ToOwned::to_owned),
        payload
            .get("output_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok()),
    )
}

/// Read a required string field, reporting its absence as an invalid payload.
fn required_string_field<'a>(payload: &'a Value, field: &'static str) -> Result<&'a str, provider::LLMError> {
    payload
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| StreamAssemblyError::MissingField(field).into_llm_error("OpenAI"))
}

pub(super) fn optional_string_field(
    payload: &Value,
    field: &'static str,
) -> Result<Option<String>, provider::LLMError> {
    match payload.get(field) {
        Some(value) => value.as_str().map(|value| Some(value.to_string())).ok_or_else(|| {
            StreamAssemblyError::InvalidPayload(format!("field `{field}` in stream payload must be a string"))
                .into_llm_error("OpenAI")
        }),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the legacy OpenAI streaming decoder.
    //!
    //! The decoder's wire loop needs a live HTTP body, so these tests pin the
    //! pure helpers it composes: usage overlays, tool-call correlation, and the
    //! rule that streamed calls are adopted only from an empty completed output.

    use super::{
        final_response_output_is_empty, merge_final_response_metadata, reconcile_streamed_tool_calls,
        streamed_response_is_usable,
    };
    use crate::provider::{LLMResponse, ToolCall};

    use hashbrown::{HashMap, HashSet};
    use serde_json::{Value, json};

    #[test]
    fn legacy_missing_arguments_use_final_but_explicit_empty_object_is_checked() {
        let streamed = vec![ToolCall::function("call_1".into(), "search".into(), "{}".into())];
        let final_call = ToolCall::function("call_1".into(), "search".into(), r#"{"query":"x"}"#.into());
        let raw = json!({"output": [{"type": "function_call", "call_id": "call_1", "name": "search"}]});
        let mut response = LLMResponse {
            tool_calls: Some(vec![final_call.clone()]),
            ..Default::default()
        };
        reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
            &raw,
            false,
            false,
        )
        .expect("missing streamed arguments should use final input");
        assert_eq!(response.tool_calls.as_ref().unwrap()[0], final_call);

        let mut response = LLMResponse {
            tool_calls: Some(vec![final_call]),
            ..Default::default()
        };
        let error = reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::from(["call_1".into()]),
            &raw,
            false,
            false,
        )
        .expect_err("explicit streamed empty object must be checked");
        assert!(error.to_string().contains("diverges from streamed prefix"));
    }

    #[test]
    fn legacy_shorter_final_input_keeps_completed_call_metadata() {
        let mut final_call = ToolCall::function_with_namespace(
            "call_final".into(),
            Some("provider_namespace".into()),
            "search".into(),
            String::new(),
        );
        final_call.thought_signature = Some("provider_signature".into());
        let mut expected = final_call.clone();
        let streamed = ToolCall::function("generated".into(), "search".into(), r#"{"query":"x"}"#.into());
        expected.function.as_mut().expect("function call").arguments =
            streamed.raw_input().expect("streamed input").into();

        super::reconcile_tool_call(&mut final_call, &streamed, true)
            .expect("streamed input should extend the completed input");
        assert_eq!(final_call, expected);
    }

    #[test]
    fn legacy_empty_output_rejects_missing_function_arguments() {
        let streamed = vec![ToolCall::function("call_1".into(), "search".into(), "{}".into())];
        let mut response = LLMResponse::default();
        let error = reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
            &json!({"output": []}),
            true,
            false,
        )
        .expect_err("missing arguments cannot become executable");
        assert!(error.to_string().contains("no arguments"));
        assert!(response.tool_calls.is_none());
    }

    #[test]
    fn legacy_idless_delta_then_provider_id_rejects_divergent_final_arguments() {
        let mut aggregator = crate::providers::shared::StreamAggregator::new("gpt-5".into());
        let mut state = super::super::tool_calls::ResponsesToolCallState::default();
        state
            .handle_arguments_delta(
                &mut aggregator,
                &json!({
                    "type": "response.function_call_arguments.delta",
                    "output_index": 0,
                    "delta": "{\"query\":\"streamed\"}"
                }),
            )
            .expect("id-less delta");
        state.capture_metadata(
            &mut aggregator,
            &json!({
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_final",
                "name": "search_workspace",
                "arguments": "",
                "status": "in_progress"
            }),
            Some(0),
        );
        let streamed = aggregator.finalize().tool_calls.expect("streamed call");
        assert_eq!(streamed[0].id, "call_final");
        assert!(state.received_arguments().contains("call_final"));

        let mut response = LLMResponse {
            tool_calls: Some(vec![ToolCall::function(
                "call_final".into(),
                "search_workspace".into(),
                r#"{"query":"different"}"#.into(),
            )]),
            ..Default::default()
        };
        let raw = json!({"output": [{
            "type": "function_call",
            "call_id": "call_final",
            "name": "search_workspace"
        }]});
        let error = reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &state.fabricated_tool_call_ids(),
            &state.fabricated_call_output_indexes(),
            state.received_arguments(),
            &raw,
            false,
            false,
        )
        .expect_err("streamed arguments must still be checked");
        assert!(error.to_string().contains("diverges from streamed prefix"));
    }

    #[test]
    fn legacy_fabricated_index_reconciles_second_same_name_call() {
        let final_calls = vec![
            ToolCall::function("call_0".into(), "search".into(), r#"{"query":"wrong"}"#.into()),
            ToolCall::function("call_1".into(), "search".into(), r#"{"query":"right"}"#.into()),
        ];
        let streamed = vec![ToolCall::function(
            "generated".into(),
            "search".into(),
            r#"{"query":"right"}"#.into(),
        )];
        let raw = json!({"output": [
            {"type": "function_call", "call_id": "call_0", "name": "search"},
            {"type": "function_call", "call_id": "call_1", "name": "search"}
        ]});
        let mut response = LLMResponse {
            tool_calls: Some(final_calls.clone()),
            ..Default::default()
        };
        reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::from(["generated".into()]),
            &HashMap::from([("generated".into(), 1)]),
            &HashSet::from(["generated".into()]),
            &raw,
            false,
            false,
        )
        .expect("wire index should select the second call");
        assert_eq!(response.tool_calls.as_ref().unwrap(), &final_calls);
    }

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
        )
        .expect("valid usage");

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

        merge_final_response_metadata(&mut response, &final_response, false).expect("valid usage");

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
        )
        .expect("valid usage");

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

    #[test]
    fn non_empty_completed_output_cannot_omit_a_streamed_tool_call() {
        let mut response = LLMResponse {
            content: Some("answered without the tool".to_string()),
            ..Default::default()
        };
        let streamed = vec![ToolCall::custom(
            "call_patch_1".to_string(),
            "apply_patch".to_string(),
            "*** Begin Patch\n*** End Patch\n".to_string(),
        )];

        let error = reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
            &Value::Null,
            false,
            false,
        )
        .expect_err("a non-empty completed output must account for streamed calls");

        assert!(error.to_string().contains("completed response omitted a streamed tool call"));
        assert!(response.tool_calls.is_none(), "unconfirmed input must not become executable");
    }

    #[test]
    fn empty_completed_output_adopts_a_streamed_tool_call() {
        let mut response = LLMResponse::default();
        let streamed = vec![ToolCall::custom(
            "call_patch_1".to_string(),
            "apply_patch".to_string(),
            "*** Begin Patch\n*** End Patch\n".to_string(),
        )];

        reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
            &Value::Null,
            true,
            false,
        )
        .expect("an empty completed output is the documented recovery case");

        assert_eq!(response.tool_calls.as_deref(), Some(streamed.as_slice()));
    }
}
