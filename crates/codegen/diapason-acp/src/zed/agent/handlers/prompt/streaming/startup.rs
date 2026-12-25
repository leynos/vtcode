//! Construct the streaming request and instrument the provider startup deadline.
//!
//! `handlers/prompt/streaming.rs` calls this module to open each stream attempt,
//! then hands the open stream to its sibling `event_collection`.
use super::*;

pub(super) struct StreamStartRequest<'a> {
    pub(super) turn: &'a PromptExecution,
    pub(super) request: &'a LLMRequest,
    pub(super) deadline_policy: ProviderDeadlinePolicy,
    pub(super) deadlines: &'a mut StreamDeadlineTracker,
    pub(super) span: &'a Span,
    pub(super) started_at: Instant,
}

pub(super) enum StreamStartError {
    Cancelled,
    Failed(LLMError),
}

/// Build a streaming request from the turn's current state.
pub(super) fn streaming_request(turn: &PromptExecution) -> LLMRequest {
    LLMRequest {
        messages: Arc::new(turn.tool_state.messages.clone()),
        model: turn.session_model.clone(),
        stream: true,
        tools: turn.tool_state.tool_definitions.clone(),
        tool_choice: turn.agent.tool_choice(turn.tool_state.tools_allowed),
        reasoning_effort: turn.reasoning_effort,
        ..Default::default()
    }
}

pub(super) async fn start_provider_stream(request: StreamStartRequest<'_>) -> Result<LLMStream, StreamStartError> {
    let StreamStartRequest {
        turn,
        request,
        deadline_policy,
        deadlines,
        span,
        started_at,
    } = request;
    let next_deadline = deadlines.next();
    let stream_result = tokio::select! {
        () = turn.session.cancellation.cancelled() => {
            record_stream_attempt(span, started_at, "cancelled", None);
            return Err(StreamStartError::Cancelled);
        }
        phase = sleep_until_stream_deadline(next_deadline) => {
            Err(provider_timeout_error(
                turn.provider_runtime.provider_name(),
                phase,
                phase.timeout(deadline_policy),
            ))
        }
        result = turn.provider.stream(request.clone()).instrument(span.clone()) => result,
    };
    stream_result.map_err(StreamStartError::Failed)
}

/// Instrumentation span for one provider stream attempt.
pub(super) fn stream_attempt_span(provider_runtime: &ProviderRequestRuntime, attempt_index: u32) -> Span {
    tracing::info_span!(
        "acp_provider_stream_attempt",
        operation = "provider_stream_attempt",
        provider_class = provider_runtime.provider_class().as_str(),
        attempt = attempt_index,
        outcome = tracing::field::Empty,
        status = tracing::field::Empty,
        elapsed_ms = tracing::field::Empty,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zed::agent::handlers::tests::provider_runtime_fixtures::{TraceCapture, retry_runtime};
    use tracing_subscriber::Registry;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn stream_attempt_span_uses_bounded_provider_class() {
        let capture = TraceCapture::default();
        let subscriber = Registry::default().with(capture.clone());
        tracing::subscriber::with_default(subscriber, || {
            let _span = stream_attempt_span(&retry_runtime(), 2);
        });

        let captured = capture.0.lock().expect("trace capture lock").join("\n");
        let span_line = captured
            .lines()
            .find(|line| line.starts_with("span=acp_provider_stream_attempt"))
            .expect("the stream attempt span should be captured");
        assert!(span_line.contains("operation=\"provider_stream_attempt\""));
        assert!(span_line.contains("provider_class=\"custom\""));
        assert!(span_line.contains("attempt=2"));
        assert!(
            !span_line.contains("provider=\"retry-test\""),
            "stream attempt spans must not record the raw provider name"
        );
    }
}
