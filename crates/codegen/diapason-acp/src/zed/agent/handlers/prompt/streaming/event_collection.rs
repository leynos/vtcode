//! Collects provider stream events and records their user-visible outcomes.
use super::*;

/// Collects provider stream events until the stream finishes, fails or is
/// cancelled.
pub(super) async fn collect_stream_events(
    stream: &mut LLMStream,
    request: StreamCollectionRequest<'_>,
) -> StreamAttemptOutcome {
    let mut request = request;
    loop {
        match poll_next_stream_event(stream, &request).await {
            StreamPollOutcome::Cancelled => {
                let updates = request
                    .previews
                    .finish(acp::ToolCallStatus::Failed, "Input streaming was cancelled; it was not executed.");
                publish_preview_updates(
                    request.turn.agent.as_ref(),
                    &request.turn.args.session_id,
                    "cancelled",
                    updates,
                )
                .await;
                record_stream_attempt(request.span, request.started_at, "cancelled", None);
                return StreamAttemptOutcome::Cancelled;
            }
            StreamPollOutcome::Deadline(phase) => {
                let policy = request.turn.provider_runtime.deadline_policy();
                let error =
                    provider_timeout_error(request.turn.provider_runtime.provider_name(), phase, phase.timeout(policy));
                return classify_stream_poll_failure(&mut request, error).await;
            }
            StreamPollOutcome::Item(None) => {
                let error = LLMError::Network {
                    message: "provider stream ended before a completion event".to_string(),
                    metadata: None,
                };
                let outcome = classify_stream_poll_failure(&mut request, error).await;
                if is_empty_failed_stream(request.output, &outcome) {
                    warn!(
                        attempt_index = request.attempt_index,
                        "ACP provider stream ended without content after exhausting retries"
                    );
                    return StreamAttemptOutcome::EmptyResponse;
                }
                return outcome;
            }
            StreamPollOutcome::Item(Some(Err(error))) => {
                return classify_stream_poll_failure(&mut request, error).await;
            }
            StreamPollOutcome::Item(Some(Ok(event))) => {
                if let Some(outcome) = process_stream_event(event, &mut request).await {
                    return outcome;
                }
            }
        }
    }
}

/// A failed stream attempt that never showed the client any assistant text or
/// reasoning. Truncated streams are retryable; once retries are exhausted,
/// this shape must become `empty_response` rather than a generic failure
/// notice. Visible output keeps the normal failure reporting path.
fn is_empty_failed_stream(output: &ProviderOutput, outcome: &StreamAttemptOutcome) -> bool {
    !output.assistant_emitted && !output.emitted_output && matches!(outcome, StreamAttemptOutcome::Failed { .. })
}

enum StreamPollOutcome {
    Cancelled,
    Deadline(StreamTimeoutPhase),
    Item(Option<Result<LLMStreamEvent, LLMError>>),
}

/// Races the next stream event against cancellation and the phase deadline.
async fn poll_next_stream_event(stream: &mut LLMStream, request: &StreamCollectionRequest<'_>) -> StreamPollOutcome {
    let next_deadline = request.deadlines.next();
    tokio::select! {
        () = request.turn.session.cancellation.cancelled() => StreamPollOutcome::Cancelled,
        phase = sleep_until_stream_deadline(next_deadline) => StreamPollOutcome::Deadline(phase),
        event = poll_provider_stream(stream, request.span.clone()) => StreamPollOutcome::Item(event),
    }
}

/// Completes tool previews and classifies a stream poll failure.
async fn classify_stream_poll_failure(
    request: &mut StreamCollectionRequest<'_>,
    error: LLMError,
) -> StreamAttemptOutcome {
    record_stream_failure(request.span, request.started_at, &error);
    let updates = request
        .previews
        .finish(acp::ToolCallStatus::Failed, "Provider input streaming failed; it was not executed.");
    publish_preview_updates(request.turn.agent.as_ref(), &request.turn.args.session_id, "failed", updates).await;
    classify_stream_failure(StreamFailureRequest {
        turn: request.turn,
        telemetry: &mut *request.telemetry,
        output: request.output,
        attempt_index: request.attempt_index,
        error,
        backoff: &mut *request.backoff,
        retry_observed_at: request.retry_observed_at,
    })
    .await
}

/// Applies one stream event, returning a terminal attempt outcome when it
/// completes or cancels the attempt.
async fn process_stream_event(
    event: LLMStreamEvent,
    request: &mut StreamCollectionRequest<'_>,
) -> Option<StreamAttemptOutcome> {
    match event {
        LLMStreamEvent::Token { delta } => {
            append_stream_delta(StreamDeltaRequest {
                turn: request.turn,
                output: &mut *request.output,
                deadlines: &mut *request.deadlines,
                telemetry: &mut *request.telemetry,
                attempt_index: request.attempt_index,
                delta,
                reasoning: false,
            })
            .await;
            None
        }
        LLMStreamEvent::Reasoning { delta } => {
            append_stream_delta(StreamDeltaRequest {
                turn: request.turn,
                output: &mut *request.output,
                deadlines: &mut *request.deadlines,
                telemetry: &mut *request.telemetry,
                attempt_index: request.attempt_index,
                delta,
                reasoning: true,
            })
            .await;
            None
        }
        LLMStreamEvent::ReasoningStage { .. } | LLMStreamEvent::ReasoningSignature { .. } => None,
        LLMStreamEvent::ToolCallStart { call_id, name } => {
            request.output.emitted_output = true;
            request.deadlines.observe_output();
            request.telemetry.observe_output(
                &request.turn.provider_runtime,
                name.as_deref().unwrap_or(&call_id),
                request.attempt_index,
            );
            let updates = request.previews.start(call_id, name);
            publish_preview_updates(request.turn.agent.as_ref(), &request.turn.args.session_id, "start", updates).await;
            None
        }
        LLMStreamEvent::ToolCallDelta { call_id, delta } => {
            if !delta.is_empty() {
                request.output.emitted_output = true;
                request.deadlines.observe_output();
                request
                    .telemetry
                    .observe_output(&request.turn.provider_runtime, &delta, request.attempt_index);
                let updates = request.previews.push_delta(call_id, &delta);
                publish_preview_updates(request.turn.agent.as_ref(), &request.turn.args.session_id, "delta", updates)
                    .await;
            }
            None
        }
        LLMStreamEvent::Completed { response } => Some(complete_stream_response(request, *response).await),
    }
}

/// Records a completed stream and exposes any content the deltas missed.
async fn complete_stream_response(
    request: &mut StreamCollectionRequest<'_>,
    response: LLMResponse,
) -> StreamAttemptOutcome {
    record_stream_attempt(request.span, request.started_at, "completion", None);
    if !request.telemetry.has_observed_output() {
        observe_response_output(request, &response);
    }
    request
        .telemetry
        .complete(&request.turn.provider_runtime, &response, request.attempt_index)
        .await;
    let updates = request.previews.finish(
        acp::ToolCallStatus::Completed,
        "Provider input streaming completed; execution is handled separately.",
    );
    publish_preview_updates(request.turn.agent.as_ref(), &request.turn.args.session_id, "completed", updates).await;
    request.turn.agent.publish_lody_usage(
        &request.turn.args.session_id,
        &request.turn.provider_key,
        &request.turn.session_model,
        &response,
        &mut request.turn.lody_usage,
    );
    emit_response_fallback(request.turn, request.output, &response).await;
    StreamAttemptOutcome::Completed(Box::new(response))
}

/// Records completion content when no streamed delta observed output.
fn observe_response_output(request: &mut StreamCollectionRequest<'_>, response: &LLMResponse) {
    if let Some(content) = response.content.as_deref() {
        request
            .telemetry
            .observe_output(&request.turn.provider_runtime, content, request.attempt_index);
    }
    if let Some(reasoning) = response.reasoning.as_deref() {
        request
            .telemetry
            .observe_output(&request.turn.provider_runtime, reasoning, request.attempt_index);
    }
}

/// Decides whether a stream failure is retryable, terminal, or already has
/// visible output.
pub(super) async fn classify_stream_failure(request: StreamFailureRequest<'_>) -> StreamAttemptOutcome {
    let StreamFailureRequest {
        turn,
        telemetry,
        output,
        attempt_index,
        error,
        backoff,
        retry_observed_at,
    } = request;
    let policy = turn.provider_runtime.retry_policy();
    let observed_at = retry_observed_at();
    let decision = policy.decision_for_llm_error_with_backoff_at(
        &error,
        LlmRetryAttempt::new(attempt_index, observed_at),
        backoff,
    );
    let retry_delay = (!output.emitted_output && decision.retryable).then(|| {
        decision
            .delay
            .unwrap_or_else(|| policy.delay_for_attempt(AttemptIndex::new(attempt_index)))
    });
    let disposition = if output.emitted_output {
        RetryDisposition::PartialOutputVisible
    } else {
        retry_disposition(&decision)
    };
    telemetry
        .failed(GenerationFailure {
            runtime: &turn.provider_runtime,
            retry_count: attempt_index,
            retry_disposition: disposition,
            retry_delay,
            error: &error,
        })
        .await;
    if output.emitted_output || !decision.retryable {
        StreamAttemptOutcome::Failed { error, observed_at }
    } else {
        let delay = decision
            .delay
            .unwrap_or_else(|| policy.delay_for_attempt(AttemptIndex::new(attempt_index)));
        StreamAttemptOutcome::Retry { delay, error, observed_at }
    }
}

/// Sends a streamed delta to the client and records it in the turn output.
async fn append_stream_delta(request: StreamDeltaRequest<'_>) {
    let StreamDeltaRequest {
        turn,
        output,
        deadlines,
        telemetry,
        attempt_index,
        delta,
        reasoning,
    } = request;
    if delta.is_empty() {
        return;
    }
    output.emitted_output = true;
    deadlines.observe_output();
    telemetry.observe_output(&turn.provider_runtime, &delta, attempt_index);
    let update = if reasoning {
        output.assistant_reasoning.push_str(&delta);
        acp::SessionUpdate::AgentThoughtChunk(text_chunk(delta))
    } else {
        output.assistant_message.push_str(&delta);
        output.assistant_emitted = true;
        acp::SessionUpdate::AgentMessageChunk(text_chunk(delta))
    };
    report_assistant_update_send(
        turn.agent.send_update(&turn.args.session_id, update).await,
        if reasoning { "reasoning" } else { "text" },
        "delta",
    );
}

/// Report transport submission failures without including the chunk or SDK error,
/// either of which may contain conversation content. A failed notification does
/// not abort the provider turn.
fn report_assistant_update_send<E>(result: Result<(), E>, kind: &'static str, source: &'static str) {
    if result.is_err() {
        warn!(kind, source, "Failed to send ACP assistant update");
    }
}

/// Submits the synthesized limit notice and retains it in the turn history.
pub(super) async fn emit_tool_limit_notice(
    agent: &ZedAgent,
    session_id: &acp::SessionId,
    output: &mut ProviderOutput,
    message: String,
) {
    let sent = agent
        .send_update(session_id, acp::SessionUpdate::AgentMessageChunk(text_chunk(message.clone())))
        .await;
    output.assistant_emitted |= sent.is_ok();
    output.assistant_message = message;
    report_assistant_update_send(sent, "text", "tool_loop_limit");
}

/// Sends completion content or reasoning the stream never delivered as deltas.
async fn emit_response_fallback(turn: &PromptExecution, output: &mut ProviderOutput, response: &LLMResponse) {
    if output.assistant_message.is_empty()
        && let Some(content) = response.content.as_deref().filter(|content| !content.is_empty())
    {
        report_assistant_update_send(
            turn.agent
                .send_update(
                    &turn.args.session_id,
                    acp::SessionUpdate::AgentMessageChunk(text_chunk(content.to_string())),
                )
                .await,
            "text",
            "completion_fallback",
        );
        output.assistant_message.push_str(content);
        output.assistant_emitted = true;
    }
    if output.assistant_reasoning.is_empty()
        && let Some(reasoning) = response.reasoning.as_deref().filter(|reasoning| !reasoning.is_empty())
    {
        report_assistant_update_send(
            turn.agent
                .send_update(
                    &turn.args.session_id,
                    acp::SessionUpdate::AgentThoughtChunk(text_chunk(reasoning.to_string())),
                )
                .await,
            "reasoning",
            "completion_fallback",
        );
        output.assistant_reasoning.push_str(reasoning);
    }
}

#[cfg(test)]
mod tests {
    use super::{ProviderOutput, acp, emit_tool_limit_notice, report_assistant_update_send};
    use crate::zed::agent::test_log_capture::{capturing, capturing_async};
    use tracing_subscriber::filter::LevelFilter;

    #[tokio::test]
    async fn failed_streaming_limit_notice_warns_without_claiming_emission() {
        let workspace = assert_fs::TempDir::new().expect("test workspace");
        let agent = crate::zed::tests::build_agent(workspace.path()).await;
        let session_id = acp::SessionId::new("limit-notice");
        let message = "private limit notice";

        for already_emitted in [false, true] {
            let mut output = ProviderOutput::empty();
            output.assistant_emitted = already_emitted;
            let (_, events) = capturing_async(
                LevelFilter::WARN,
                emit_tool_limit_notice(&agent, &session_id, &mut output, message.to_owned()),
            )
            .await;

            assert_eq!(output.assistant_message, message);
            assert_eq!(output.assistant_emitted, already_emitted);
            assert_eq!(events.len(), 1);
            assert!(events[0].contains("Failed to send ACP assistant update"));
            assert!(events[0].contains("kind=\"text\""));
            assert!(events[0].contains("source=\"tool_loop_limit\""));
            assert!(!events[0].contains(message));
        }
    }

    #[test]
    fn assistant_update_send_failures_report_channel_without_content() {
        let private_content = "private assistant content";
        let private_error = "transport error containing private assistant content";
        let (_, events) = capturing(|| {
            for source in ["delta", "completion_fallback"] {
                for kind in ["text", "reasoning"] {
                    report_assistant_update_send(Err(private_error), kind, source);
                }
            }
            report_assistant_update_send(Ok::<(), &str>(()), "text", "delta");
        });

        assert_eq!(events.len(), 4, "each failed send must be reported once");
        for (event, (source, kind)) in events.iter().zip(
            ["delta", "completion_fallback"]
                .into_iter()
                .flat_map(|source| ["text", "reasoning"].into_iter().map(move |kind| (source, kind))),
        ) {
            assert!(event.contains("Failed to send ACP assistant update"));
            assert!(event.contains(&format!("kind=\"{kind}\"")));
            assert!(event.contains(&format!("source=\"{source}\"")));
            assert!(!event.contains(private_content));
            assert!(!event.contains(private_error));
        }
    }
}
