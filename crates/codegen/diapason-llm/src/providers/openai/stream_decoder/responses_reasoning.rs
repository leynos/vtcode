//! Reasoning-event handling for the Responses stream decoder.

use super::super::streaming::OpenAIStreamTelemetry;
use super::responses::{optional_string_field, reconcile_reasoning_delta, reconcile_reasoning_done};
use crate::provider;
use crate::providers::shared::responses_reconciler::ResponsesStreamReconciler;
use crate::providers::shared::{
    ResponsesOutcomeRecorder, ResponsesStreamOutcome, StreamAssemblyError, StreamTelemetry,
};
use serde_json::Value;
use std::borrow::Cow;

pub(super) struct ResponsesReasoningContext<'a> {
    pub(super) retain_reasoning: bool,
    pub(super) aggregator: &'a mut crate::providers::shared::StreamAggregator,
    pub(super) telemetry: &'a OpenAIStreamTelemetry,
    pub(super) reconciler: &'a mut ResponsesStreamReconciler,
    pub(super) recorder: &'a ResponsesOutcomeRecorder,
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
        "response.reasoning_text.done" | "response.reasoning_summary_text.done" => {
            optional_string_field(payload, "text")?
                .or(optional_string_field(payload, "delta")?)
                .map(Cow::Owned)
        }
        _ => return Ok(None),
    };
    let Some(reasoning) = reasoning else {
        return Ok(None);
    };
    let delta = if matches!(event_type, "response.reasoning_text.done" | "response.reasoning_summary_text.done") {
        reconcile_reasoning_done(context.reconciler, payload, event_type, reasoning.as_ref()).inspect_err(|_| {
            context.recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
        })?
    } else {
        Some(reconcile_reasoning_delta(context.reconciler, payload, event_type, reasoning.as_ref()).inspect_err(
            |_| {
                context.recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
            },
        )?)
    };
    if !context.retain_reasoning {
        return Ok(None);
    }
    let Some(delta) = delta.filter(|delta| !delta.is_empty()) else {
        return Ok(None);
    };
    context.aggregator.reasoning.push_str(&delta);
    context.telemetry.on_reasoning_delta(&delta);
    Ok(Some(provider::LLMStreamEvent::Reasoning { delta }))
}
