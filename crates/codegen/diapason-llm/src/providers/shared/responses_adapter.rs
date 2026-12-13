//! Shared Responses stream adapter boundary.
//!
//! Core keeps this adapter because the runtime consumes provider-agnostic
//! `NormalizedStreamEvent`s for OpenAI Responses-style streams used outside
//! the native OpenAI provider. Request construction, HTTP clients, replay, and
//! ChatGPT-specific policy live in `diapason-llm::providers::openai`.

use crate::provider::LLMError;
use crate::providers::shared::StreamAssemblyError;
use crate::providers::shared::responses_reconciler::{
    ReasoningChannel, ResponsesItemIdentity, ResponsesStreamReconciler,
};
use anyhow::Context;
use rig::providers::openai::responses_api::Output as RigResponsesOutput;
use rig::providers::openai::responses_api::streaming::{
    ItemChunkKind as RigResponsesItemChunkKind, ResponseChunkKind as RigResponsesChunkKind,
    StreamingCompletionChunk as RigResponsesStreamingChunk,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ResponsesStreamEvent {
    Lifecycle {
        kind: ResponsesLifecycleEvent,
        sequence_number: Option<u64>,
    },
    TextDelta {
        delta: String,
        sequence_number: Option<u64>,
    },
    RefusalDelta {
        delta: String,
        sequence_number: Option<u64>,
    },
    ReasoningDelta {
        delta: String,
        item_id: Option<String>,
        output_index: Option<usize>,
        sub_index: Option<usize>,
        reasoning_channel: ReasoningChannel,
        sequence_number: Option<u64>,
    },
    ReasoningDone {
        text: String,
        item_id: Option<String>,
        output_index: Option<usize>,
        sub_index: Option<usize>,
        reasoning_channel: ReasoningChannel,
        sequence_number: Option<u64>,
    },
    FunctionCallNameDelta {
        call_id: String,
        item_id: Option<String>,
        name: String,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
    },
    FunctionCallArgumentsDelta {
        call_id: String,
        item_id: Option<String>,
        delta: String,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
    },
    FunctionCallArgumentsDone {
        call_id: Option<String>,
        item_id: Option<String>,
        arguments: Option<String>,
        sequence_number: Option<u64>,
    },
    CompletedToolCall {
        call_id: String,
        item_id: Option<String>,
        name: String,
        arguments: String,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
        item_done: bool,
    },
    CustomToolCall {
        item_id: Option<String>,
        call_id: Option<String>,
        name: Option<String>,
        input: Option<String>,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
        /// Whether the frame was a completed item snapshot (`output_item.done`).
        input_complete: bool,
    },
    CustomToolCallInputDelta {
        item_id: Option<String>,
        call_id: Option<String>,
        delta: String,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
    },
    CustomToolCallInputDone {
        item_id: Option<String>,
        call_id: Option<String>,
        input: String,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
    },
    CompletedResponse {
        response: Value,
        sequence_number: Option<u64>,
    },
    ProviderValueBearingRigGap {
        event_type: String,
        item_id: Option<String>,
        call_id: Option<String>,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
        payload: Value,
    },
    Error {
        message: String,
        sequence_number: Option<u64>,
    },
    Unknown {
        sequence_number: Option<u64>,
    },
}

struct ReasoningEventIdentity {
    item_identity: ResponsesItemIdentity,
    reasoning_channel: ReasoningChannel,
}

impl ReasoningEventIdentity {
    /// Build the identity used to correlate one reasoning part across events.
    fn new(
        item_id: Option<String>,
        output_index: Option<usize>,
        sub_index: Option<usize>,
        reasoning_channel: ReasoningChannel,
    ) -> Self {
        Self {
            item_identity: ResponsesItemIdentity::new(item_id, None, output_index)
                .with_sub_index(sub_index)
                .with_reasoning_channel(reasoning_channel),
            reasoning_channel,
        }
    }
}

impl ResponsesStreamEvent {
    /// Return the wire sequence number carried by an event, when it has one.
    pub(crate) fn sequence_number(&self) -> Option<u64> {
        match self {
            Self::Lifecycle { sequence_number, .. }
            | Self::TextDelta { sequence_number, .. }
            | Self::RefusalDelta { sequence_number, .. }
            | Self::ReasoningDelta { sequence_number, .. }
            | Self::ReasoningDone { sequence_number, .. }
            | Self::FunctionCallNameDelta { sequence_number, .. }
            | Self::FunctionCallArgumentsDelta { sequence_number, .. }
            | Self::FunctionCallArgumentsDone { sequence_number, .. }
            | Self::CompletedToolCall { sequence_number, .. }
            | Self::CustomToolCall { sequence_number, .. }
            | Self::CustomToolCallInputDelta { sequence_number, .. }
            | Self::CustomToolCallInputDone { sequence_number, .. }
            | Self::CompletedResponse { sequence_number, .. }
            | Self::ProviderValueBearingRigGap { sequence_number, .. }
            | Self::Error { sequence_number, .. }
            | Self::Unknown { sequence_number } => *sequence_number,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponsesStreamEventPolicy {
    RigSupportedTyped,
    DiapasonOverlayConversion,
    DocumentedStatusMarkerNoop,
    DocumentedValueBearingRigGap,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponsesLifecycleEvent {
    Created,
    InProgress,
}

#[derive(Debug, Deserialize)]
struct ResponsesSequenceHeader {
    sequence_number: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ResponsesEventHeader<'a> {
    sequence_number: Option<u64>,
    #[serde(rename = "type")]
    event_type: Option<&'a str>,
    #[serde(borrow)]
    call_id: Option<&'a str>,
}

pub(crate) struct ResponsesStreamAdapter;

impl ResponsesStreamAdapter {
    #[cfg(test)]
    fn parse_sse_data(data: &str) -> Result<ResponsesStreamEvent, LLMError> {
        Self::parse_sse_data_for_provider("OpenAI", data)
    }

    #[cfg(test)]
    pub(crate) fn parse_sse_data_for_provider(
        provider_name: &str,
        data: &str,
    ) -> Result<ResponsesStreamEvent, LLMError> {
        Self::parse_ordered(provider_name, data, |_| false)
    }

    pub(crate) fn parse_ordered(
        provider_name: &str,
        data: &str,
        ignores: impl FnOnce(Option<u64>) -> bool,
    ) -> Result<ResponsesStreamEvent, LLMError> {
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Ok(ResponsesStreamEvent::Unknown { sequence_number: None });
        }

        let sequence_header: ResponsesSequenceHeader = serde_json::from_str(trimmed)
            .map_err(|err| StreamAssemblyError::InvalidPayload(err.to_string()).into_llm_error(provider_name))?;
        if ignores(sequence_header.sequence_number) {
            return Ok(ResponsesStreamEvent::Unknown { sequence_number: sequence_header.sequence_number });
        }
        let header: ResponsesEventHeader<'_> = serde_json::from_str(trimmed)
            .map_err(|err| StreamAssemblyError::InvalidPayload(err.to_string()).into_llm_error(provider_name))?;
        let event_type = header.event_type.ok_or_else(|| {
            StreamAssemblyError::InvalidPayload("missing Responses stream event type".to_string())
                .into_llm_error(provider_name)
        })?;

        if event_type == "error" {
            let raw_payload = parse_raw_payload(provider_name, trimmed)?;
            return Ok(ResponsesStreamEvent::Error {
                message: response_error_message(&raw_payload)
                    .unwrap_or_else(|| "Unknown error from Responses API".to_string()),
                sequence_number: raw_payload.get("sequence_number").and_then(Value::as_u64),
            });
        }

        if matches!(event_type, "response.reasoning_summary_text.done" | "response.function_call_arguments.done") {
            return adapt_overlay_conversion(provider_name, &parse_raw_payload(provider_name, trimmed)?);
        }
        let policy = response_stream_event_policy_for_type(event_type);
        if policy == ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop {
            let raw_payload = parse_raw_payload(provider_name, trimmed)?;
            return Ok(ResponsesStreamEvent::Unknown {
                sequence_number: raw_payload.get("sequence_number").and_then(Value::as_u64),
            });
        }

        let parsed = match serde_json::from_str::<RigResponsesStreamingChunk>(trimmed) {
            Ok(parsed) => parsed,
            Err(err) if policy == ResponsesStreamEventPolicy::RigSupportedTyped => {
                let raw_payload = parse_raw_payload(provider_name, trimmed)?;
                if let Some(event) = adapt_rig_supported_envelope_fallback(&raw_payload) {
                    return Ok(event);
                }
                return Err(StreamAssemblyError::InvalidPayload(err.to_string()).into_llm_error(provider_name));
            }
            Err(_) => return adapt_policy_payload(provider_name, parse_raw_payload(provider_name, trimmed)?),
        };

        Self::adapt_rig_chunk(provider_name, parsed, header.call_id, trimmed)
    }

    fn adapt_rig_chunk(
        provider_name: &str,
        chunk: RigResponsesStreamingChunk,
        call_id: Option<&str>,
        raw_data: &str,
    ) -> Result<ResponsesStreamEvent, LLMError> {
        match chunk {
            RigResponsesStreamingChunk::Response(response_chunk) => {
                let kind = response_chunk.kind;
                let sequence_number = Some(response_chunk.sequence_number);
                match kind {
                    RigResponsesChunkKind::ResponseCreated => Ok(ResponsesStreamEvent::Lifecycle {
                        kind: ResponsesLifecycleEvent::Created,
                        sequence_number,
                    }),
                    RigResponsesChunkKind::ResponseInProgress => Ok(ResponsesStreamEvent::Lifecycle {
                        kind: ResponsesLifecycleEvent::InProgress,
                        sequence_number,
                    }),
                    RigResponsesChunkKind::ResponseCompleted => {
                        let raw_payload = parse_raw_payload(provider_name, raw_data)?;
                        Ok(ResponsesStreamEvent::CompletedResponse {
                            response: raw_payload.get("response").cloned().unwrap_or(Value::Null),
                            sequence_number,
                        })
                    }
                    RigResponsesChunkKind::ResponseFailed | RigResponsesChunkKind::ResponseIncomplete => {
                        let raw_payload = parse_raw_payload(provider_name, raw_data)?;
                        Ok(ResponsesStreamEvent::Error {
                            message: response_error_message(&raw_payload)
                                .unwrap_or_else(|| "Unknown error from Responses API".to_string()),
                            sequence_number,
                        })
                    }
                }
            }
            RigResponsesStreamingChunk::Delta(item_chunk) => {
                let output_index = usize::try_from(item_chunk.output_index).ok();
                let item_id = item_chunk.item_id;
                match item_chunk.data {
                    RigResponsesItemChunkKind::OutputTextDelta(delta) => Ok(ResponsesStreamEvent::TextDelta {
                        delta: delta.delta,
                        sequence_number: Some(delta.sequence_number),
                    }),
                    RigResponsesItemChunkKind::RefusalDelta(delta) => Ok(ResponsesStreamEvent::RefusalDelta {
                        delta: delta.delta,
                        sequence_number: Some(delta.sequence_number),
                    }),
                    RigResponsesItemChunkKind::ReasoningSummaryTextDelta(delta) => Ok(reasoning_delta_event(
                        delta.delta,
                        reasoning_identity(
                            item_id,
                            output_index,
                            usize::try_from(delta.summary_index).ok(),
                            ReasoningChannel::Summary,
                        ),
                        Some(delta.sequence_number),
                    )),
                    RigResponsesItemChunkKind::ReasoningSummaryTextDone(done) => Ok(reasoning_done_event(
                        done.delta,
                        reasoning_identity(
                            item_id,
                            output_index,
                            usize::try_from(done.summary_index).ok(),
                            ReasoningChannel::Summary,
                        ),
                        Some(done.sequence_number),
                    )),
                    RigResponsesItemChunkKind::ReasoningTextDelta(delta) => Ok(reasoning_delta_event(
                        delta.delta,
                        reasoning_identity(
                            item_id,
                            output_index,
                            delta.content_index.and_then(|value| usize::try_from(value).ok()),
                            ReasoningChannel::Raw,
                        ),
                        Some(delta.sequence_number),
                    )),
                    RigResponsesItemChunkKind::OutputItemAdded(output) => adapt_output_item(
                        provider_name,
                        output.item,
                        output_index,
                        Some(output.sequence_number),
                        false,
                        raw_data,
                    ),
                    RigResponsesItemChunkKind::OutputItemDone(output) => adapt_output_item(
                        provider_name,
                        output.item,
                        output_index,
                        Some(output.sequence_number),
                        true,
                        raw_data,
                    ),
                    RigResponsesItemChunkKind::FunctionCallArgsDelta(delta) => {
                        let call_id = call_id.map(ToOwned::to_owned).or_else(|| item_id.clone()).unwrap_or_default();

                        Ok(ResponsesStreamEvent::FunctionCallArgumentsDelta {
                            call_id,
                            item_id,
                            delta: delta.delta,
                            output_index,
                            sequence_number: Some(delta.sequence_number),
                        })
                    }
                    _ => adapt_policy_payload(provider_name, parse_raw_payload(provider_name, raw_data)?),
                }
            }
        }
    }
}

fn parse_raw_payload(provider_name: &str, data: &str) -> Result<Value, LLMError> {
    serde_json::from_str(data)
        .map_err(|err| StreamAssemblyError::InvalidPayload(err.to_string()).into_llm_error(provider_name))
}

fn adapt_output_item(
    provider_name: &str,
    item: RigResponsesOutput,
    output_index: Option<usize>,
    sequence_number: Option<u64>,
    item_done: bool,
    raw_data: &str,
) -> Result<ResponsesStreamEvent, LLMError> {
    match item {
        RigResponsesOutput::FunctionCall(function_call) => {
            let item_id = Some(function_call.id);
            let call_id = function_call.call_id;
            if function_call.status == rig::providers::openai::responses_api::ToolStatus::Completed {
                let arguments = if item_done {
                    // Compare the original snapshot bytes with streamed deltas.
                    let payload = parse_raw_payload(provider_name, raw_data)?;
                    payload
                        .get("item")
                        .and_then(|item| optional_owned_string(item, "arguments"))
                        .unwrap_or_default()
                } else {
                    serde_json::to_string(&function_call.arguments).map_err(|err| {
                        StreamAssemblyError::InvalidPayload(err.to_string()).into_llm_error(provider_name)
                    })?
                };

                Ok(ResponsesStreamEvent::CompletedToolCall {
                    call_id,
                    item_id,
                    name: function_call.name,
                    arguments,
                    output_index,
                    sequence_number,
                    item_done,
                })
            } else {
                Ok(ResponsesStreamEvent::FunctionCallNameDelta {
                    call_id,
                    item_id,
                    name: function_call.name,
                    output_index,
                    sequence_number,
                })
            }
        }
        RigResponsesOutput::Unknown(_) => {
            let raw_payload = parse_raw_payload(provider_name, raw_data)?;
            adapt_rig_gap_output_item_envelope(&raw_payload).ok_or_else(|| {
                StreamAssemblyError::InvalidPayload(
                    "Rig returned an unknown Responses output item without eligible raw fallback evidence".to_string(),
                )
                .into_llm_error(provider_name)
            })
        }
        _ => Ok(ResponsesStreamEvent::Unknown { sequence_number }),
    }
}

fn adapt_policy_payload(provider_name: &str, payload: Value) -> Result<ResponsesStreamEvent, LLMError> {
    let policy = response_stream_event_policy(&payload).map_err(|err| err.into_llm_error(provider_name))?;

    match policy {
        ResponsesStreamEventPolicy::DiapasonOverlayConversion => adapt_overlay_conversion(provider_name, &payload),
        ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop => Ok(ResponsesStreamEvent::Unknown {
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        ResponsesStreamEventPolicy::DocumentedValueBearingRigGap => adapt_value_bearing_rig_gap(provider_name, payload),
        ResponsesStreamEventPolicy::Unsupported => Err(StreamAssemblyError::InvalidPayload(format!(
            "unsupported Responses stream event type `{}`",
            payload.get("type").and_then(Value::as_str).unwrap_or("<missing>")
        ))
        .into_llm_error(provider_name)),
        ResponsesStreamEventPolicy::RigSupportedTyped => Err(StreamAssemblyError::InvalidPayload(format!(
            "Rig-supported Responses stream event `{}` reached overlay fallback",
            payload.get("type").and_then(Value::as_str).unwrap_or("<missing>")
        ))
        .into_llm_error(provider_name)),
    }
}

/// Adapt a value-bearing event that the rig overlay does not model.
fn adapt_value_bearing_rig_gap(provider_name: &str, payload: Value) -> Result<ResponsesStreamEvent, LLMError> {
    let event_type = payload.get("type").and_then(Value::as_str).unwrap_or_default();

    match event_type {
        "response.custom_tool_call_input.delta" => Ok(ResponsesStreamEvent::CustomToolCallInputDelta {
            item_id: optional_owned_string(&payload, "item_id"),
            call_id: optional_owned_string(&payload, "call_id"),
            delta: required_string_field(provider_name, &payload, "delta")?,
            output_index: optional_output_index(&payload),
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        "response.custom_tool_call_input.done" => Ok(ResponsesStreamEvent::CustomToolCallInputDone {
            item_id: optional_owned_string(&payload, "item_id"),
            call_id: optional_owned_string(&payload, "call_id"),
            input: optional_string_field(provider_name, &payload, "input")?
                .or(optional_string_field(provider_name, &payload, "delta")?)
                .ok_or_else(|| StreamAssemblyError::MissingField("input").into_llm_error(provider_name))?,
            output_index: optional_output_index(&payload),
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        "response.code_interpreter_call_code.delta"
        | "response.code_interpreter_call_code.done"
        | "response.mcp_call_arguments.delta"
        | "response.mcp_call_arguments.done"
        | "response.image_generation_call.partial_image"
        | "response.output_text.annotation.added" => {
            // Diapason has no runtime surface for provider-hosted code execution,
            // provider-side MCP dispatch, partial image rendering, streamed
            // custom tool input, or streamed annotation metadata. Custom tool
            // execution is owned by the final `custom_tool_call` replay path,
            // so partial input cannot be surfaced earlier without changing
            // dispatch and permission ownership. Keep these documented
            // value-bearing payloads distinct from status no-ops and retain
            // reconciliation fields here; downstream processors intentionally
            // ignore this internal event.
            Ok(ResponsesStreamEvent::ProviderValueBearingRigGap {
                event_type: event_type.to_string(),
                item_id: payload.get("item_id").and_then(Value::as_str).map(ToOwned::to_owned),
                call_id: payload.get("call_id").and_then(Value::as_str).map(ToOwned::to_owned),
                output_index: payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .and_then(|value| usize::try_from(value).ok()),
                sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
                payload,
            })
        }
        _ => Ok(ResponsesStreamEvent::Unknown {
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
    }
}

/// Reconcile custom-call events for a probe that requires a single terminal call.
/// This does not recover executable calls from the streamed aggregate.
pub fn validate_probe_custom_call(events: &[Value], outputs: &[Value]) -> anyhow::Result<()> {
    const PROVIDER: &str = "Responses probe";
    let terminal = outputs.iter().enumerate().find(|(_, item)| item["type"] == "custom_tool_call");
    let terminal_name = terminal.and_then(|(_, item)| item["name"].as_str());
    let mut reconciler = ResponsesStreamReconciler::default();

    for event in events {
        if !reconciler.admit(event["sequence_number"].as_u64()) {
            continue;
        }
        let adapted = match event["type"].as_str() {
            Some("response.output_item.added" | "response.output_item.done")
                if event["item"]["type"] == "custom_tool_call" =>
            {
                adapt_rig_gap_output_item_envelope(event).context("invalid custom output item")?
            }
            Some("response.custom_tool_call_input.delta" | "response.custom_tool_call_input.done") => {
                adapt_value_bearing_rig_gap(PROVIDER, event.clone())?
            }
            _ => continue,
        };
        match adapted {
            ResponsesStreamEvent::CustomToolCall {
                item_id,
                call_id,
                output_index,
                name,
                input,
                input_complete,
                ..
            } => {
                anyhow::ensure!(
                    name.as_deref().is_none_or(|name| Some(name) == terminal_name),
                    "completed custom tool name contradicts streamed metadata"
                );
                reconciler
                    .capture_custom_call(
                        ResponsesItemIdentity::new(item_id, call_id, output_index),
                        name.as_deref(),
                        input.as_deref(),
                        input_complete,
                    )
                    .map_err(anyhow::Error::msg)?;
            }
            ResponsesStreamEvent::CustomToolCallInputDelta { item_id, call_id, output_index, delta, .. } => {
                reconciler
                    .custom_input_delta(ResponsesItemIdentity::new(item_id, call_id, output_index), &delta)
                    .map_err(anyhow::Error::msg)?;
            }
            ResponsesStreamEvent::CustomToolCallInputDone { item_id, call_id, output_index, input, .. } => {
                reconciler
                    .custom_input_done(ResponsesItemIdentity::new(item_id, call_id, output_index), &input)
                    .map_err(anyhow::Error::msg)?;
            }
            _ => anyhow::bail!("invalid custom tool event"),
        }
    }

    let terminal = terminal.map(|(index, item)| {
        let identity = ResponsesItemIdentity::new(
            optional_owned_string(item, "id"),
            optional_owned_string(item, "call_id"),
            Some(index),
        );
        (identity, item["input"].as_str())
    });
    reconciler.validate_probe_custom_call(terminal).map_err(anyhow::Error::msg)
}

fn adapt_rig_supported_envelope_fallback(payload: &Value) -> Option<ResponsesStreamEvent> {
    let event_type = payload.get("type").and_then(Value::as_str)?;

    match event_type {
        "response.failed" | "response.incomplete" => Some(ResponsesStreamEvent::Error {
            message: response_error_message(payload).unwrap_or_else(|| "Unknown error from Responses API".to_string()),
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        "response.created" => Some(ResponsesStreamEvent::Lifecycle {
            kind: ResponsesLifecycleEvent::Created,
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        "response.in_progress" => Some(ResponsesStreamEvent::Lifecycle {
            kind: ResponsesLifecycleEvent::InProgress,
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        "response.completed" => {
            let response = payload.get("response")?;
            // Accept any response.completed where Rig deserialization failed,
            // not just those with Rig-unknown output item types. Rig can fail
            // for missing required fields (sequence_number, object, model, etc.)
            // and the raw response is always preferable to a hard error.
            Some(ResponsesStreamEvent::CompletedResponse {
                response: response.clone(),
                sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
            })
        }
        "response.output_item.added" | "response.output_item.done" => adapt_rig_gap_output_item_envelope(payload),
        _ => None,
    }
}

fn adapt_rig_gap_output_item_envelope(payload: &Value) -> Option<ResponsesStreamEvent> {
    let event_type = payload.get("type").and_then(Value::as_str)?;
    let item = payload.get("item")?;
    if item.get("type").and_then(Value::as_str) == Some("custom_tool_call") {
        return Some(ResponsesStreamEvent::CustomToolCall {
            item_id: optional_owned_string(payload, "item_id").or_else(|| optional_owned_string(item, "id")),
            call_id: optional_owned_string(payload, "call_id").or_else(|| optional_owned_string(item, "call_id")),
            name: optional_owned_string(item, "name"),
            input: optional_owned_string(item, "input"),
            output_index: optional_output_index(payload),
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
            input_complete: event_type == "response.output_item.done",
        });
    }
    if !raw_output_item_is_rig_unknown(item) {
        return None;
    }

    // Rig 0.40 preserves unmodeled nested output items as `Output::Unknown(Value)`,
    // so the item body itself round-trips. This fallback still reconciles the
    // SSE envelope fields (item_id/call_id/output_index/sequence_number) that
    // live on the stream wrapper rather than the item, keeping downstream
    // correlation intact for provider-hosted tool/MCP/code-interpreter events
    // Diapason does not otherwise surface.
    Some(ResponsesStreamEvent::ProviderValueBearingRigGap {
        event_type: event_type.to_string(),
        item_id: payload
            .get("item_id")
            .and_then(Value::as_str)
            .or_else(|| item.get("id").and_then(Value::as_str))
            .map(ToOwned::to_owned),
        call_id: payload
            .get("call_id")
            .and_then(Value::as_str)
            .or_else(|| item.get("call_id").and_then(Value::as_str))
            .map(ToOwned::to_owned),
        output_index: payload
            .get("output_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok()),
        sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        payload: payload.clone(),
    })
}

/// Read an optional string field as an owned value.
fn optional_owned_string(payload: &Value, field: &str) -> Option<String> {
    payload.get(field).and_then(Value::as_str).map(ToOwned::to_owned)
}

/// Read `output_index` as a `usize`, ignoring unusable values.
fn optional_output_index(payload: &Value) -> Option<usize> {
    payload
        .get("output_index")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

/// Read the reasoning part index from `content_index` or `summary_index`.
fn optional_sub_index(payload: &Value) -> Option<usize> {
    payload
        .get("content_index")
        .or_else(|| payload.get("summary_index"))
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

fn raw_output_item_is_rig_unknown(item: &Value) -> bool {
    let Some(item_type) = item.get("type").and_then(Value::as_str) else {
        return false;
    };

    !is_rig_modelled_output_item_type(item_type)
}

fn is_rig_modelled_output_item_type(item_type: &str) -> bool {
    matches!(item_type, "message" | "function_call" | "reasoning")
}

/// Extract the validated text of a `reasoning_text` part.
pub(crate) fn reasoning_part_text<'a>(provider_name: &str, payload: &'a Value) -> Result<&'a str, LLMError> {
    let part = payload.get("part").and_then(Value::as_object).ok_or_else(|| {
        StreamAssemblyError::InvalidPayload("Responses reasoning part event must contain an object `part`".to_string())
            .into_llm_error(provider_name)
    })?;
    if part.get("type").and_then(Value::as_str) != Some("reasoning_text") {
        return Err(StreamAssemblyError::InvalidPayload(
            "Responses reasoning part type must be `reasoning_text`".to_string(),
        )
        .into_llm_error(provider_name));
    }
    part.get("text").and_then(Value::as_str).ok_or_else(|| {
        StreamAssemblyError::InvalidPayload("Responses reasoning part must contain string `text`".to_string())
            .into_llm_error(provider_name)
    })
}

fn adapt_overlay_conversion(provider_name: &str, payload: &Value) -> Result<ResponsesStreamEvent, LLMError> {
    match payload.get("type").and_then(Value::as_str) {
        Some("response.function_call_arguments.done") => Ok(ResponsesStreamEvent::FunctionCallArgumentsDone {
            call_id: optional_owned_string(payload, "call_id"),
            item_id: optional_owned_string(payload, "item_id"),
            arguments: optional_owned_string(payload, "arguments"),
            sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
        }),
        // Diapason overlay: Rig 0.40 models `reasoning_summary_text.delta` and
        // `reasoning_text.delta` natively (routed through the typed path), but
        // some OpenAI-compatible endpoints emit `reasoning_content.delta`, which
        // Rig does not model. `reasoning_text.delta` is retained defensively.
        Some("response.reasoning_text.delta") | Some("response.reasoning_content.delta") => Ok(reasoning_delta_event(
            required_string_field(provider_name, payload, "delta")?.to_string(),
            reasoning_identity(
                optional_owned_string(payload, "item_id"),
                optional_output_index(payload),
                optional_sub_index(payload),
                ReasoningChannel::Raw,
            ),
            payload.get("sequence_number").and_then(Value::as_u64),
        )),
        Some(kind @ ("response.reasoning_text.done" | "response.reasoning_summary_text.done")) => {
            let text = optional_string_field(provider_name, payload, "text")?;
            let delta = optional_string_field(provider_name, payload, "delta")?;
            if let Some(text) = text.or(delta) {
                Ok(reasoning_done_event(
                    text,
                    reasoning_identity(
                        optional_owned_string(payload, "item_id"),
                        optional_output_index(payload),
                        optional_sub_index(payload),
                        if kind == "response.reasoning_summary_text.done" {
                            ReasoningChannel::Summary
                        } else {
                            ReasoningChannel::Raw
                        },
                    ),
                    payload.get("sequence_number").and_then(Value::as_u64),
                ))
            } else {
                Ok(ResponsesStreamEvent::Unknown {
                    sequence_number: payload.get("sequence_number").and_then(Value::as_u64),
                })
            }
        }
        Some("response.reasoning_part.added") | Some("response.reasoning_part.done") => {
            let text = reasoning_part_text(provider_name, payload)?;
            Ok(reasoning_done_event(
                text.to_string(),
                reasoning_identity(
                    optional_owned_string(payload, "item_id"),
                    optional_output_index(payload),
                    optional_sub_index(payload),
                    ReasoningChannel::Raw,
                ),
                payload.get("sequence_number").and_then(Value::as_u64),
            ))
        }
        _ => Err(StreamAssemblyError::InvalidPayload("unsupported overlay conversion".to_string())
            .into_llm_error(provider_name)),
    }
}

/// Build a reasoning delta event from a reconciled fragment.
fn reasoning_delta_event(
    delta: String,
    identity: ReasoningEventIdentity,
    sequence_number: Option<u64>,
) -> ResponsesStreamEvent {
    ResponsesStreamEvent::ReasoningDelta {
        delta,
        item_id: identity.item_identity.item_id,
        output_index: identity.item_identity.output_index,
        sub_index: identity.item_identity.sub_index,
        reasoning_channel: identity.reasoning_channel,
        sequence_number,
    }
}

/// Build a reasoning done event from a reconciled snapshot fragment.
fn reasoning_done_event(
    text: String,
    identity: ReasoningEventIdentity,
    sequence_number: Option<u64>,
) -> ResponsesStreamEvent {
    ResponsesStreamEvent::ReasoningDone {
        text,
        item_id: identity.item_identity.item_id,
        output_index: identity.item_identity.output_index,
        sub_index: identity.item_identity.sub_index,
        reasoning_channel: identity.reasoning_channel,
        sequence_number,
    }
}

/// Build a reasoning event identity from the wire correlation fields.
fn reasoning_identity(
    item_id: Option<String>,
    output_index: Option<usize>,
    sub_index: Option<usize>,
    reasoning_channel: ReasoningChannel,
) -> ReasoningEventIdentity {
    ReasoningEventIdentity::new(item_id, output_index, sub_index, reasoning_channel)
}

fn response_stream_event_policy(payload: &Value) -> Result<ResponsesStreamEventPolicy, StreamAssemblyError> {
    let Some(event_type) = payload.get("type") else {
        return Err(StreamAssemblyError::InvalidPayload("missing Responses stream event type".to_string()));
    };
    let Some(event_type) = event_type.as_str() else {
        return Err(StreamAssemblyError::InvalidPayload("Responses stream event type must be a string".to_string()));
    };

    Ok(response_stream_event_policy_for_type(event_type))
}

fn response_stream_event_policy_for_type(event_type: &str) -> ResponsesStreamEventPolicy {
    match event_type {
        "response.created"
        | "response.in_progress"
        | "response.completed"
        | "response.failed"
        | "response.incomplete"
        | "response.output_item.added"
        | "response.output_item.done"
        | "response.output_text.delta"
        | "response.refusal.delta"
        | "response.function_call_arguments.delta"
        | "response.reasoning_summary_text.delta"
        | "response.reasoning_text.delta" => ResponsesStreamEventPolicy::RigSupportedTyped,
        "response.function_call_arguments.done"
        | "response.reasoning_text.done"
        | "response.reasoning_summary_text.done"
        | "response.reasoning_content.delta"
        | "response.reasoning_part.added"
        | "response.reasoning_part.done" => ResponsesStreamEventPolicy::DiapasonOverlayConversion,
        "response.queued"
        | "keepalive"
        | "response.content_part.added"
        | "response.content_part.done"
        | "response.output_text.done"
        | "response.refusal.done"
        | "response.reasoning_summary_part.added"
        | "response.reasoning_summary_part.done"
        | "response.file_search_call.in_progress"
        | "response.file_search_call.searching"
        | "response.file_search_call.completed"
        | "response.web_search_call.in_progress"
        | "response.web_search_call.searching"
        | "response.web_search_call.completed"
        | "response.image_generation_call.in_progress"
        | "response.image_generation_call.generating"
        | "response.image_generation_call.completed"
        | "response.mcp_call.in_progress"
        | "response.mcp_call.completed"
        | "response.mcp_list_tools.in_progress"
        | "response.mcp_list_tools.completed"
        | "response.code_interpreter_call.in_progress"
        | "response.code_interpreter_call.interpreting"
        | "response.code_interpreter_call.completed" => ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop,
        "response.code_interpreter_call_code.delta"
        | "response.code_interpreter_call_code.done"
        | "response.mcp_call_arguments.delta"
        | "response.mcp_call_arguments.done"
        | "response.image_generation_call.partial_image"
        | "response.custom_tool_call_input.delta"
        | "response.custom_tool_call_input.done"
        | "response.output_text.annotation.added" => ResponsesStreamEventPolicy::DocumentedValueBearingRigGap,
        _ => ResponsesStreamEventPolicy::Unsupported,
    }
}

fn required_string_field(provider_name: &str, payload: &Value, field: &'static str) -> Result<String, LLMError> {
    match payload.get(field) {
        Some(value) => value.as_str().map(ToOwned::to_owned).ok_or_else(|| {
            StreamAssemblyError::InvalidPayload(format!("field `{field}` in stream payload must be a string"))
                .into_llm_error(provider_name)
        }),
        None => Err(StreamAssemblyError::MissingField(field).into_llm_error(provider_name)),
    }
}

fn optional_string_field(
    provider_name: &str,
    payload: &Value,
    field: &'static str,
) -> Result<Option<String>, LLMError> {
    match payload.get(field) {
        Some(value) => value.as_str().map(|value| Some(value.to_string())).ok_or_else(|| {
            StreamAssemblyError::InvalidPayload(format!("field `{field}` in stream payload must be a string"))
                .into_llm_error(provider_name)
        }),
        None => Ok(None),
    }
}

fn response_error_message(payload: &Value) -> Option<String> {
    payload
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| {
            payload
                .get("response")
                .and_then(|response| response.get("error"))
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
}

#[cfg(test)]
mod tests {
    use super::{ReasoningChannel, ResponsesLifecycleEvent, ResponsesStreamAdapter, ResponsesStreamEvent};
    use crate::provider::LLMError;
    use serde_json::{Value, json};

    #[derive(Debug)]
    struct ProviderValueBearingRigGapFixture {
        event_type: String,
        item_id: Option<String>,
        call_id: Option<String>,
        output_index: Option<usize>,
        sequence_number: Option<u64>,
        payload: Value,
    }

    fn event_fixture(payload: Value) -> Result<ResponsesStreamEvent, LLMError> {
        ResponsesStreamAdapter::parse_sse_data(&payload.to_string())
    }

    #[test]
    fn stale_frame_skips_header_and_body_validation() {
        for payload in [
            json!({"type": "response.output_text.delta", "sequence_number": 4, "call_id": 42}),
            json!({"type": 42, "sequence_number": 3}),
            json!({"type": "response.output_text.delta", "sequence_number": 4}),
        ] {
            let event = ResponsesStreamAdapter::parse_ordered("TestProvider", &payload.to_string(), |sequence| {
                sequence.is_some_and(|number| number <= 4)
            })
            .expect("stale frame should be ignored before header or body validation");
            assert_eq!(
                event,
                ResponsesStreamEvent::Unknown {
                    sequence_number: payload["sequence_number"].as_u64()
                }
            );
        }

        for payload in [
            json!({"type": "response.output_text.delta", "sequence_number": 5, "call_id": 42}),
            json!({"type": "response.output_text.delta", "sequence_number": 5}),
        ] {
            assert!(
                ResponsesStreamAdapter::parse_ordered("TestProvider", &payload.to_string(), |_| false).is_err(),
                "fresh malformed frame must still fail"
            );
        }
    }

    #[track_caller]
    fn assert_invalid_stream_payload(err: &LLMError) {
        assert!(err.to_string().contains("invalid stream payload"), "unexpected error: {err}");
    }

    fn provider_value_bearing_rig_gap(payload: Value) -> Result<Option<ProviderValueBearingRigGapFixture>, LLMError> {
        let event = event_fixture(payload)?;
        let ResponsesStreamEvent::ProviderValueBearingRigGap {
            event_type,
            item_id,
            call_id,
            output_index,
            sequence_number,
            payload,
        } = event
        else {
            return Ok(None);
        };

        Ok(Some(ProviderValueBearingRigGapFixture {
            event_type,
            item_id,
            call_id,
            output_index,
            sequence_number,
            payload,
        }))
    }

    #[track_caller]
    fn assert_provider_value_bearing_rig_gap(
        fixture: &ProviderValueBearingRigGapFixture,
        expected_event_type: &str,
        expected_call_id: Option<&str>,
    ) {
        assert_eq!(fixture.event_type, expected_event_type);
        assert_eq!(fixture.item_id.as_deref(), Some("item_1"));
        assert_eq!(fixture.call_id.as_deref(), expected_call_id);
        assert_eq!(fixture.output_index, Some(2));
        assert_eq!(fixture.sequence_number, Some(10));
    }

    #[test]
    fn stream_event_policy_separates_rig_overlay_noop_value_and_unsupported() {
        use super::ResponsesStreamEventPolicy as Policy;

        assert_eq!(
            super::response_stream_event_policy_for_type("response.output_text.delta"),
            Policy::RigSupportedTyped
        );
        assert_eq!(
            super::response_stream_event_policy_for_type("response.reasoning_text.delta"),
            Policy::RigSupportedTyped
        );
        assert_eq!(
            super::response_stream_event_policy_for_type("response.reasoning_content.delta"),
            Policy::DiapasonOverlayConversion
        );
        assert_eq!(super::response_stream_event_policy_for_type("response.queued"), Policy::DocumentedStatusMarkerNoop);
        assert_eq!(super::response_stream_event_policy_for_type("keepalive"), Policy::DocumentedStatusMarkerNoop);

        for event_type in [
            "response.code_interpreter_call_code.delta",
            "response.code_interpreter_call_code.done",
            "response.mcp_call_arguments.delta",
            "response.mcp_call_arguments.done",
            "response.image_generation_call.partial_image",
            "response.custom_tool_call_input.delta",
            "response.custom_tool_call_input.done",
            "response.output_text.annotation.added",
            "response.reasoning_text.done",
        ] {
            assert_ne!(
                super::response_stream_event_policy_for_type(event_type),
                Policy::DocumentedStatusMarkerNoop,
                "{event_type} must not be classified as a status-only no-op"
            );
        }

        assert_eq!(
            super::response_stream_event_policy_for_type("response.code_interpreter_call_code.delta"),
            Policy::DocumentedValueBearingRigGap
        );
        assert_eq!(super::response_stream_event_policy_for_type("response.not_a_real_event"), Policy::Unsupported);
    }

    #[test]
    fn completed_response_with_custom_tool_call_uses_raw_envelope_fallback() {
        let raw_response = json!({
            "id": "resp_custom_tool",
            "object": "response",
            "created_at": 1,
            "status": "completed",
            "error": null,
            "incomplete_details": null,
            "instructions": null,
            "max_output_tokens": null,
            "model": "gpt-5",
            "usage": {
                "input_tokens": 11,
                "output_tokens": 7,
                "total_tokens": 18
            },
            "output": [{
                "type": "custom_tool_call",
                "id": "ctc_1",
                "call_id": "call_custom_1",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** End Patch\n",
                "status": "completed"
            }],
            "tools": [],
            "diapason_overlay": {"preserved": true}
        });

        let event = event_fixture(json!({
            "type": "response.completed",
            "sequence_number": 20,
            "response": raw_response.clone()
        }))
        .expect("completed response fixture should parse");

        let ResponsesStreamEvent::CompletedResponse { response, .. } = event else {
            panic!("expected completed response fallback");
        };
        assert_eq!(response, raw_response);
    }

    #[test]
    fn output_item_added_with_mcp_call_uses_raw_envelope_fallback() {
        let payload = json!({
            "type": "response.output_item.added",
            "sequence_number": 21,
            "item_id": "mcp_1",
            "output_index": 3,
            "item": {
                "type": "mcp_call",
                "id": "mcp_1",
                "call_id": "call_mcp_1",
                "server_label": "workspace",
                "name": "exec_command",
                "arguments": "{\"path\":\"src/main.rs\"}",
                "status": "in_progress"
            }
        });

        let event = event_fixture(payload.clone()).expect("MCP output item fixture should parse");
        let ResponsesStreamEvent::ProviderValueBearingRigGap {
            event_type,
            item_id,
            call_id,
            output_index,
            sequence_number,
            payload: preserved_payload,
        } = event
        else {
            panic!("expected provider value-bearing Rig-gap fallback");
        };

        assert_eq!(event_type, "response.output_item.added");
        assert_eq!(item_id.as_deref(), Some("mcp_1"));
        assert_eq!(call_id.as_deref(), Some("call_mcp_1"));
        assert_eq!(output_index, Some(3));
        assert_eq!(sequence_number, Some(21));
        assert_eq!(preserved_payload, payload);
    }

    #[test]
    fn output_item_done_with_code_interpreter_call_uses_raw_envelope_fallback() {
        let payload = json!({
            "type": "response.output_item.done",
            "sequence_number": 22,
            "item_id": "ci_1",
            "output_index": 4,
            "item": {
                "type": "code_interpreter_call",
                "id": "ci_1",
                "call_id": "call_ci_1",
                "code": "print('hello')",
                "status": "completed",
                "outputs": [{
                    "type": "logs",
                    "logs": "hello\n"
                }]
            }
        });

        let event = event_fixture(payload.clone()).expect("code interpreter output item fixture should parse");
        let ResponsesStreamEvent::ProviderValueBearingRigGap {
            event_type,
            item_id,
            call_id,
            output_index,
            sequence_number,
            payload: preserved_payload,
        } = event
        else {
            panic!("expected provider value-bearing Rig-gap fallback");
        };

        assert_eq!(event_type, "response.output_item.done");
        assert_eq!(item_id.as_deref(), Some("ci_1"));
        assert_eq!(call_id.as_deref(), Some("call_ci_1"));
        assert_eq!(output_index, Some(4));
        assert_eq!(sequence_number, Some(22));
        assert_eq!(preserved_payload, payload);
    }

    #[test]
    fn malformed_known_rig_stream_events_remain_invalid_payload() {
        let err = event_fixture(json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "sequence_number": 23,
            "delta": 42
        }))
        .expect_err("malformed output text delta fixture should be rejected");
        assert_invalid_stream_payload(&err);

        let err = event_fixture(json!({
            "type": "response.output_item.done",
            "item_id": "fc_1",
            "output_index": 0,
            "sequence_number": 24,
            "item": {
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "arguments": "{}",
                "status": "completed"
            }
        }))
        .expect_err("malformed function call fixture should be rejected");
        assert_invalid_stream_payload(&err);
    }

    #[test]
    fn raw_envelope_fallback_requires_nested_unknown_output_item_evidence() {
        for payload in [
            json!({
                "type": "response.completed",
                "sequence_number": 25,
                "output": [{
                    "type": "custom_tool_call",
                    "id": "ctc_missing_response"
                }]
            }),
            json!({
                "type": "response.output_item.added",
                "sequence_number": 26,
                "item_id": "item_missing_type",
                "output_index": 0,
                "item": {
                    "id": "item_missing_type"
                }
            }),
            json!({
                "type": "response.output_item.done",
                "sequence_number": 27,
                "item_id": "item_non_string_type",
                "output_index": 0,
                "item": {
                    "type": 42,
                    "id": "item_non_string_type"
                }
            }),
            json!({
                "type": "response.output_item.added",
                "sequence_number": 28,
                "item_id": "fc_2",
                "output_index": 0,
                "item": {
                    "type": "function_call",
                    "id": "fc_2",
                    "call_id": "call_2",
                    "arguments": "{}",
                    "status": "in_progress"
                }
            }),
        ] {
            let err = event_fixture(payload).expect_err("invalid fallback fixture should be rejected");
            assert_invalid_stream_payload(&err);
        }
    }

    #[test]
    fn documented_status_marker_noop_fixtures_do_not_emit_runtime_events() {
        for (event_type, payload) in [
            (
                "response.queued",
                json!({
                    "type": "response.queued",
                    "sequence_number": 0,
                    "response": {
                        "id": "resp_queued",
                        "status": "queued"
                    }
                }),
            ),
            (
                "response.file_search_call.in_progress",
                json!({
                    "type": "response.file_search_call.in_progress",
                    "sequence_number": 1,
                    "item_id": "fs_1",
                    "output_index": 0
                }),
            ),
            (
                "response.file_search_call.searching",
                json!({
                    "type": "response.file_search_call.searching",
                    "sequence_number": 2,
                    "item_id": "fs_1",
                    "output_index": 0
                }),
            ),
            (
                "response.file_search_call.completed",
                json!({
                    "type": "response.file_search_call.completed",
                    "sequence_number": 3,
                    "item_id": "fs_1",
                    "output_index": 0
                }),
            ),
            (
                "response.web_search_call.in_progress",
                json!({
                    "type": "response.web_search_call.in_progress",
                    "sequence_number": 4,
                    "item_id": "ws_1",
                    "output_index": 1
                }),
            ),
            (
                "response.web_search_call.searching",
                json!({
                    "type": "response.web_search_call.searching",
                    "sequence_number": 5,
                    "item_id": "ws_1",
                    "output_index": 1
                }),
            ),
            (
                "response.web_search_call.completed",
                json!({
                    "type": "response.web_search_call.completed",
                    "sequence_number": 6,
                    "item_id": "ws_1",
                    "output_index": 1
                }),
            ),
            (
                "response.image_generation_call.in_progress",
                json!({
                    "type": "response.image_generation_call.in_progress",
                    "sequence_number": 7,
                    "item_id": "ig_1",
                    "output_index": 2
                }),
            ),
            (
                "response.image_generation_call.generating",
                json!({
                    "type": "response.image_generation_call.generating",
                    "sequence_number": 8,
                    "item_id": "ig_1",
                    "output_index": 2
                }),
            ),
            (
                "response.image_generation_call.completed",
                json!({
                    "type": "response.image_generation_call.completed",
                    "sequence_number": 9,
                    "item_id": "ig_1",
                    "output_index": 2
                }),
            ),
            (
                "response.mcp_call.in_progress",
                json!({
                    "type": "response.mcp_call.in_progress",
                    "sequence_number": 10,
                    "item_id": "mcp_1",
                    "output_index": 3
                }),
            ),
            (
                "response.mcp_call.completed",
                json!({
                    "type": "response.mcp_call.completed",
                    "sequence_number": 11,
                    "item_id": "mcp_1",
                    "output_index": 3
                }),
            ),
            (
                "response.mcp_list_tools.in_progress",
                json!({
                    "type": "response.mcp_list_tools.in_progress",
                    "sequence_number": 12,
                    "item_id": "mcp_tools_1",
                    "output_index": 4
                }),
            ),
            (
                "response.mcp_list_tools.completed",
                json!({
                    "type": "response.mcp_list_tools.completed",
                    "sequence_number": 13,
                    "item_id": "mcp_tools_1",
                    "output_index": 4
                }),
            ),
            (
                "response.code_interpreter_call.in_progress",
                json!({
                    "type": "response.code_interpreter_call.in_progress",
                    "sequence_number": 14,
                    "item_id": "ci_1",
                    "output_index": 5
                }),
            ),
            (
                "response.code_interpreter_call.interpreting",
                json!({
                    "type": "response.code_interpreter_call.interpreting",
                    "sequence_number": 15,
                    "item_id": "ci_1",
                    "output_index": 5
                }),
            ),
            (
                "response.code_interpreter_call.completed",
                json!({
                    "type": "response.code_interpreter_call.completed",
                    "sequence_number": 16,
                    "item_id": "ci_1",
                    "output_index": 5
                }),
            ),
        ] {
            let sequence_number = payload["sequence_number"].as_u64().expect("sequence");
            assert_eq!(
                event_fixture(payload).expect("documented status marker fixture should parse"),
                ResponsesStreamEvent::Unknown { sequence_number: Some(sequence_number) },
                "{event_type} should be an explicit status/marker no-op"
            );
        }
    }

    #[test]
    fn value_bearing_code_interpreter_code_events_preserve_payload_identity_and_sequence() {
        let delta_fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.code_interpreter_call_code.delta",
            "sequence_number": 10,
            "item_id": "item_1",
            "call_id": "call_1",
            "output_index": 2,
            "code_index": 0,
            "delta": "print('hello')\n"
        }))
        .expect("code interpreter delta fixture should parse")
        .expect("code interpreter delta fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(
            &delta_fixture,
            "response.code_interpreter_call_code.delta",
            Some("call_1"),
        );
        let delta_payload = delta_fixture.payload;
        assert_eq!(delta_payload["delta"], "print('hello')\n");
        assert_eq!(delta_payload["code_index"], 0);

        let done_fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.code_interpreter_call_code.done",
            "sequence_number": 10,
            "item_id": "item_1",
            "output_index": 2,
            "code": "print('hello')\n"
        }))
        .expect("code interpreter done fixture should parse")
        .expect("code interpreter done fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(&done_fixture, "response.code_interpreter_call_code.done", None);
        let done_payload = done_fixture.payload;
        assert_eq!(done_payload["code"], "print('hello')\n");
    }

    #[test]
    fn value_bearing_mcp_argument_events_preserve_payload_identity_and_sequence() {
        let delta_fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.mcp_call_arguments.delta",
            "sequence_number": 10,
            "item_id": "item_1",
            "output_index": 2,
            "delta": "{\"path\":\"src"
        }))
        .expect("MCP arguments delta fixture should parse")
        .expect("MCP arguments delta fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(&delta_fixture, "response.mcp_call_arguments.delta", None);
        let delta_payload = delta_fixture.payload;
        assert_eq!(delta_payload["delta"], "{\"path\":\"src");

        let done_fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.mcp_call_arguments.done",
            "sequence_number": 10,
            "item_id": "item_1",
            "output_index": 2,
            "arguments": "{\"path\":\"src/main.rs\"}"
        }))
        .expect("MCP arguments done fixture should parse")
        .expect("MCP arguments done fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(&done_fixture, "response.mcp_call_arguments.done", None);
        let done_payload = done_fixture.payload;
        assert_eq!(done_payload["arguments"], "{\"path\":\"src/main.rs\"}");
    }

    #[test]
    fn value_bearing_image_partial_event_preserves_payload_identity_and_sequence() {
        let fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.image_generation_call.partial_image",
            "sequence_number": 10,
            "item_id": "item_1",
            "output_index": 2,
            "partial_image_index": 0,
            "partial_image_b64": "iVBORw0KGgo="
        }))
        .expect("image partial fixture should parse")
        .expect("image partial fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(&fixture, "response.image_generation_call.partial_image", None);
        let payload = fixture.payload;
        assert_eq!(payload["partial_image_index"], 0);
        assert_eq!(payload["partial_image_b64"], "iVBORw0KGgo=");
    }

    #[test]
    fn value_bearing_output_text_annotation_event_preserves_metadata_identity_and_sequence() {
        let fixture = provider_value_bearing_rig_gap(json!({
            "type": "response.output_text.annotation.added",
            "sequence_number": 10,
            "item_id": "item_1",
            "output_index": 2,
            "content_index": 0,
            "annotation_index": 0,
            "annotation": {
                "type": "text_annotation",
                "text": "see docs",
                "start": 0,
                "end": 8
            }
        }))
        .expect("output text annotation fixture should parse")
        .expect("output text annotation fixture should produce a Rig-gap event");
        assert_provider_value_bearing_rig_gap(&fixture, "response.output_text.annotation.added", None);
        let payload = fixture.payload;
        assert_eq!(payload["annotation_index"], 0);
        assert_eq!(payload["annotation"]["text"], "see docs");
    }

    /// Prove custom-tool input events expose typed reconciliation fields.
    #[test]
    fn custom_tool_input_events_have_typed_reconciliation_fields() {
        let delta = event_fixture(json!({
            "type": "response.custom_tool_call_input.delta",
            "sequence_number": 10,
            "item_id": "item_1",
            "call_id": "call_custom_1",
            "output_index": 2,
            "delta": "*** Begin"
        }))
        .expect("custom tool input delta fixture should parse");
        assert!(matches!(
            delta,
            ResponsesStreamEvent::CustomToolCallInputDelta {
                item_id: Some(item_id), call_id: Some(call_id), delta, output_index: Some(2), sequence_number: Some(10)
            } if item_id == "item_1" && call_id == "call_custom_1" && delta == "*** Begin"
        ));

        let done = event_fixture(json!({
            "type": "response.custom_tool_call_input.done",
            "sequence_number": 10,
            "item_id": "item_1",
            "call_id": "call_custom_1",
            "output_index": 2,
            "input": "*** Begin Patch\n*** End Patch\n"
        }))
        .expect("custom tool input done fixture should parse");
        assert!(matches!(
            done,
            ResponsesStreamEvent::CustomToolCallInputDone {
                item_id: Some(item_id), call_id: Some(call_id), input, output_index: Some(2), sequence_number: Some(10)
            } if item_id == "item_1" && call_id == "call_custom_1" && input == "*** Begin Patch\n*** End Patch\n"
        ));
    }

    #[test]
    fn documented_overlay_and_noop_rig_failures_do_not_become_invalid_payload() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_text.delta",
                "sequence_number": 1,
                "item_id": "rs_1",
                "output_index": 0,
                "delta": "private chain summary"
            }))
            .expect("reasoning text delta fixture should parse"),
            ResponsesStreamEvent::ReasoningDelta {
                delta: "private chain summary".to_string(),
                item_id: Some("rs_1".to_string()),
                output_index: Some(0),
                sub_index: None,
                reasoning_channel: ReasoningChannel::Raw,
                sequence_number: Some(1)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_content.delta",
                "sequence_number": 2,
                "item_id": "rs_1",
                "output_index": 0,
                "delta": "provider reasoning content"
            }))
            .expect("reasoning content delta fixture should parse"),
            ResponsesStreamEvent::ReasoningDelta {
                delta: "provider reasoning content".to_string(),
                item_id: Some("rs_1".to_string()),
                output_index: Some(0),
                sub_index: None,
                reasoning_channel: ReasoningChannel::Raw,
                sequence_number: Some(2)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_text.done",
                "sequence_number": 3,
                "item_id": "rs_1",
                "output_index": 0
            }))
            .expect("reasoning text done marker fixture should parse"),
            ResponsesStreamEvent::Unknown { sequence_number: Some(3) }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_text.done",
                "sequence_number": 4,
                "item_id": "rs_1",
                "output_index": 0,
                "text": "final reasoning text"
            }))
            .expect("reasoning text completion fixture should parse"),
            ResponsesStreamEvent::ReasoningDone {
                text: "final reasoning text".to_string(),
                item_id: Some("rs_1".to_string()),
                output_index: Some(0),
                sub_index: None,
                reasoning_channel: ReasoningChannel::Raw,
                sequence_number: Some(4)
            }
        );
    }

    /// Prove reasoning part events preserve text and reconciliation metadata.
    #[test]
    fn reasoning_part_added_and_done_preserve_text_and_reconciliation_metadata() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_part.added",
                "sequence_number": 11,
                "item_id": "reasoning_1",
                "output_index": 2,
                "content_index": 3,
                "part": {"type": "reasoning_text", "text": "bounded reasoning"}
            }))
            .expect("reasoning part added fixture should parse"),
            ResponsesStreamEvent::ReasoningDone {
                text: "bounded reasoning".to_string(),
                item_id: Some("reasoning_1".to_string()),
                output_index: Some(2),
                sub_index: Some(3),
                reasoning_channel: ReasoningChannel::Raw,
                sequence_number: Some(11),
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_part.done",
                "sequence_number": 12,
                "item_id": "reasoning_2",
                "output_index": 4,
                "content_index": 5,
                "part": {"type": "reasoning_text", "text": ""}
            }))
            .expect("reasoning part done fixture should parse"),
            ResponsesStreamEvent::ReasoningDone {
                text: String::new(),
                item_id: Some("reasoning_2".to_string()),
                output_index: Some(4),
                sub_index: Some(5),
                reasoning_channel: ReasoningChannel::Raw,
                sequence_number: Some(12),
            }
        );

        for (event_type, text) in [
            ("response.reasoning_part.added", ""),
            ("response.reasoning_part.done", "completed reasoning"),
        ] {
            assert_eq!(
                event_fixture(json!({
                    "type": event_type,
                    "part": {"type": "reasoning_text", "text": text}
                }))
                .expect("reasoning part fixture without reconciliation metadata should parse"),
                ResponsesStreamEvent::ReasoningDone {
                    text: text.to_string(),
                    item_id: None,
                    output_index: None,
                    sub_index: None,
                    reasoning_channel: ReasoningChannel::Raw,
                    sequence_number: None,
                }
            );
        }
    }

    /// Prove the summary completion overlay accepts the documented `text` field.
    #[test]
    fn reasoning_summary_text_done_accepts_text_only_snapshot() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_summary_text.done",
                "sequence_number": 19,
                "item_id": "summary_1",
                "output_index": 3,
                "summary_index": 2,
                "text": "completed summary"
            }))
            .expect("text-only reasoning summary completion should parse"),
            ResponsesStreamEvent::ReasoningDone {
                text: "completed summary".to_string(),
                item_id: Some("summary_1".to_string()),
                output_index: Some(3),
                sub_index: Some(2),
                reasoning_channel: ReasoningChannel::Summary,
                sequence_number: Some(19),
            }
        );
    }

    /// Prove malformed reasoning part events are rejected.
    #[test]
    fn malformed_reasoning_part_events_are_rejected() {
        for payload in [
            json!({"type": "response.reasoning_part.added"}),
            json!({"type": "response.reasoning_part.added", "part": null}),
            json!({"type": "response.reasoning_part.added", "part": {"type": "reasoning_text"}}),
            json!({
                "type": "response.reasoning_part.done",
                "part": {"type": "reasoning_text", "text": 42}
            }),
            json!({
                "type": "response.reasoning_part.done",
                "part": {"type": "output_text", "text": "not reasoning"}
            }),
        ] {
            assert!(ResponsesStreamAdapter::parse_sse_data(&payload.to_string()).is_err());
        }
    }

    #[test]
    fn overlay_conversion_shapes_remain_strict() {
        assert!(
            ResponsesStreamAdapter::parse_sse_data(
                &json!({
                    "type": "response.reasoning_text.delta",
                    "sequence_number": 1,
                    "delta": 42
                })
                .to_string()
            )
            .is_err()
        );

        assert!(
            ResponsesStreamAdapter::parse_sse_data(
                &json!({
                    "type": "response.not_a_real_event",
                    "sequence_number": 1
                })
                .to_string()
            )
            .is_err()
        );
    }

    /// Build the completed-response event fixture used by adapter tests.
    fn completed_response_event_fixture() -> ResponsesStreamEvent {
        event_fixture(json!({
            "type": "response.completed",
            "sequence_number": 4,
            "response": {
                "id": "resp_1",
                "object": "response",
                "created_at": 1,
                "status": "completed",
                "error": null,
                "incomplete_details": null,
                "instructions": null,
                "max_output_tokens": null,
                "model": "gpt-5",
                "usage": {
                    "input_tokens": 10,
                    "output_tokens": 5,
                    "total_tokens": 15
                },
                "output": [],
                "tools": [],
                "diapason_overlay": "preserved"
            }
        }))
        .expect("completed response fixture should parse")
    }

    #[test]
    fn stream_adapter_parses_lifecycle_text_refusal_reasoning_and_usage_fixtures() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.created",
                "sequence_number": 0,
                "response": {
                    "id": "resp_1",
                    "object": "response",
                    "created_at": 1,
                    "status": "in_progress",
                    "error": null,
                    "incomplete_details": null,
                    "instructions": null,
                    "max_output_tokens": null,
                    "model": "gpt-5",
                    "usage": null,
                    "output": [],
                    "tools": []
                }
            }))
            .expect("response created fixture should parse"),
            ResponsesStreamEvent::Lifecycle {
                kind: ResponsesLifecycleEvent::Created,
                sequence_number: Some(0)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.output_text.delta",
                "item_id": "msg_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 1,
                "delta": "hello"
            }))
            .expect("output text delta fixture should parse"),
            ResponsesStreamEvent::TextDelta {
                delta: "hello".to_string(),
                sequence_number: Some(1)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.refusal.delta",
                "item_id": "msg_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 2,
                "delta": "no"
            }))
            .expect("refusal delta fixture should parse"),
            ResponsesStreamEvent::RefusalDelta { delta: "no".to_string(), sequence_number: Some(2) }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.reasoning_summary_text.delta",
                "item_id": "rs_1",
                "output_index": 1,
                "summary_index": 0,
                "sequence_number": 3,
                "delta": "thinking"
            }))
            .expect("reasoning summary delta fixture should parse"),
            ResponsesStreamEvent::ReasoningDelta {
                delta: "thinking".to_string(),
                item_id: Some("rs_1".to_string()),
                output_index: Some(1),
                sub_index: Some(0),
                reasoning_channel: ReasoningChannel::Summary,
                sequence_number: Some(3)
            }
        );

        let completed = completed_response_event_fixture();

        let ResponsesStreamEvent::CompletedResponse { response, .. } = completed else {
            panic!("expected completed response event");
        };
        assert_eq!(response["id"], "resp_1");
        assert_eq!(response["status"], "completed");
        assert_eq!(response["usage"]["input_tokens"], 10);
        assert_eq!(response["usage"]["output_tokens"], 5);
        assert_eq!(response["usage"]["total_tokens"], 15);
        assert_eq!(response["diapason_overlay"], "preserved");
    }

    #[test]
    fn provider_error_events_surface_messages() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.failed",
                "sequence_number": 1,
                "response": {
                    "id": "resp_failed",
                    "object": "response",
                    "created_at": 1,
                    "status": "failed",
                    "error": {
                        "code": "server_error",
                        "message": "backend failed"
                    },
                    "incomplete_details": null,
                    "instructions": null,
                    "max_output_tokens": null,
                    "model": "gpt-5",
                    "usage": null,
                    "output": [],
                    "tools": []
                }
            }))
            .expect("provider failed event fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "backend failed".to_string(),
                sequence_number: Some(1)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.incomplete",
                "sequence_number": 2,
                "response": {
                    "id": "resp_incomplete",
                    "object": "response",
                    "created_at": 1,
                    "status": "incomplete",
                    "error": {
                        "code": "max_output_tokens",
                        "message": "max output tokens reached"
                    },
                    "incomplete_details": {"reason": "max_output_tokens"},
                    "instructions": null,
                    "max_output_tokens": 100,
                    "model": "gpt-5",
                    "usage": null,
                    "output": [],
                    "tools": []
                }
            }))
            .expect("provider incomplete event fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "max output tokens reached".to_string(),
                sequence_number: Some(2)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "error",
                "error": {"message": "rate limited"}
            }))
            .expect("provider error event fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "rate limited".to_string(),
                sequence_number: None
            }
        );
    }

    #[test]
    fn response_failed_minimal_gateway_frame_surfaces_backend_message() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.failed",
                "response": {
                    "id": "resp_XXX",
                    "object": "response",
                    "model": "gpt-5.6-luna",
                    "status": "failed",
                    "output": [],
                    "error": {
                        "code": "rate_limit_exceeded",
                        "message": "Concurrency limit exceeded for account, please retry later"
                    }
                }
            }))
            .expect("minimal failed response fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "Concurrency limit exceeded for account, please retry later".to_string(),
                sequence_number: None,
            }
        );
    }

    #[test]
    fn response_incomplete_minimal_frame_surfaces_backend_message() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.incomplete",
                "response": {
                    "id": "resp_incomplete",
                    "object": "response",
                    "model": "gpt-5.6-luna",
                    "status": "incomplete",
                    "output": [],
                    "error": {
                        "code": "max_output_tokens",
                        "message": "max output tokens reached"
                    }
                }
            }))
            .expect("minimal incomplete response fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "max output tokens reached".to_string(),
                sequence_number: None,
            }
        );
    }

    #[test]
    fn lifecycle_minimal_frames_surface_lifecycle_events() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.created",
                "response": {
                    "id": "resp_created",
                    "object": "response",
                    "model": "gpt-5.6-luna",
                    "status": "in_progress",
                    "output": []
                }
            }))
            .expect("minimal created response fixture should parse"),
            ResponsesStreamEvent::Lifecycle {
                kind: ResponsesLifecycleEvent::Created,
                sequence_number: None,
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.in_progress",
                "response": {
                    "id": "resp_in_progress",
                    "object": "response",
                    "model": "gpt-5.6-luna",
                    "status": "in_progress",
                    "output": []
                }
            }))
            .expect("minimal in-progress response fixture should parse"),
            ResponsesStreamEvent::Lifecycle {
                kind: ResponsesLifecycleEvent::InProgress,
                sequence_number: None,
            }
        );
    }

    #[test]
    fn response_failed_without_error_falls_back_to_unknown_message() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.failed",
                "response": {
                    "id": "resp_failed",
                    "object": "response",
                    "model": "gpt-5.6-luna",
                    "status": "failed",
                    "output": []
                }
            }))
            .expect("minimal failed response without error fixture should parse"),
            ResponsesStreamEvent::Error {
                message: "Unknown error from Responses API".to_string(),
                sequence_number: None,
            }
        );
    }

    #[test]
    fn function_call_stream_preserves_call_id_across_start_delta_and_completion() {
        assert_eq!(
            event_fixture(json!({
                "type": "response.output_item.added",
                "item_id": "fc_1",
                "output_index": 0,
                "sequence_number": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "search_workspace",
                    "arguments": "",
                    "status": "in_progress"
                }
            }))
            .expect("function call start fixture should parse"),
            ResponsesStreamEvent::FunctionCallNameDelta {
                call_id: "call_1".to_string(),
                item_id: Some("fc_1".to_string()),
                name: "search_workspace".to_string(),
                output_index: Some(0),
                sequence_number: Some(1)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 2,
                "call_id": "call_1",
                "delta": "{\"query\":\"diapason\"}"
            }))
            .expect("function call arguments delta fixture should parse"),
            ResponsesStreamEvent::FunctionCallArgumentsDelta {
                call_id: "call_1".to_string(),
                item_id: Some("fc_1".to_string()),
                delta: "{\"query\":\"diapason\"}".to_string(),
                output_index: Some(0),
                sequence_number: Some(2)
            }
        );

        assert_eq!(
            event_fixture(json!({
                "type": "response.output_item.done",
                "item_id": "fc_1",
                "output_index": 0,
                "sequence_number": 3,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "search_workspace",
                    "arguments": "{\"query\":\"diapason\"}",
                    "status": "completed"
                }
            }))
            .expect("function call completion fixture should parse"),
            ResponsesStreamEvent::CompletedToolCall {
                call_id: "call_1".to_string(),
                item_id: Some("fc_1".to_string()),
                name: "search_workspace".to_string(),
                arguments: r#"{"query":"diapason"}"#.into(),
                output_index: Some(0),
                sequence_number: Some(3),
                item_done: true,
            }
        );
    }
}
