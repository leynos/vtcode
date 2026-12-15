//! Reasoning-event handling for the Responses stream decoder.

use super::super::streaming::OpenAIStreamTelemetry;
use crate::provider;
use crate::providers::shared::{StreamAssemblyError, StreamTelemetry};
use serde_json::Value;
use std::borrow::Cow;

pub(super) struct ResponsesReasoningContext<'a> {
    pub(super) retain_reasoning: bool,
    pub(super) aggregator: &'a mut crate::providers::shared::StreamAggregator,
    pub(super) telemetry: &'a OpenAIStreamTelemetry,
}

fn optional_string_field(payload: &Value, field: &'static str) -> Result<Option<String>, provider::LLMError> {
    match payload.get(field) {
        Some(value) => value.as_str().map(|value| Some(value.to_string())).ok_or_else(|| {
            StreamAssemblyError::InvalidPayload(format!("field `{field}` in stream payload must be a string"))
                .into_llm_error("OpenAI")
        }),
        None => Ok(None),
    }
}

pub(super) fn response_reasoning_event(
    event_type: &str,
    payload: &Value,
    context: ResponsesReasoningContext<'_>,
) -> Result<Option<provider::LLMStreamEvent>, provider::LLMError> {
    let reasoning: Option<Cow<'_, str>> = match event_type {
        "response.reasoning_text.delta"
        | "response.reasoning_summary_text.delta"
        | "response.reasoning_content.delta" => Some(Cow::Borrowed(
            payload
                .get("delta")
                .and_then(Value::as_str)
                .ok_or_else(|| StreamAssemblyError::MissingField("delta").into_llm_error("OpenAI"))?,
        )),
        "response.reasoning_text.done" => optional_string_field(payload, "text")?
            .or(optional_string_field(payload, "delta")?)
            .map(Cow::Owned),
        _ => return Ok(None),
    };
    if !context.retain_reasoning {
        return Ok(None);
    }
    let Some(reasoning) = reasoning else {
        return Ok(None);
    };
    let Some(delta) = context.aggregator.handle_reasoning(reasoning.as_ref()) else {
        return Ok(None);
    };

    context.telemetry.on_reasoning_delta(&delta);
    Ok(Some(provider::LLMStreamEvent::Reasoning { delta }))
}
