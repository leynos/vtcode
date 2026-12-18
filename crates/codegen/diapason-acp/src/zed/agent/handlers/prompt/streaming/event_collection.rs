//! Collects provider stream events and records their user-visible outcomes.
use super::*;

/// Collect events from one stream attempt until it finishes or fails.
///
/// Cancellation and deadline expiry are classified here; an event error is
/// passed to the retry policy so a transient failure can be retried.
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
                return classify_stream_poll_failure(&mut request, error).await;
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

enum StreamPollOutcome {
    Cancelled,
    Deadline(StreamTimeoutPhase),
    Item(Option<Result<LLMStreamEvent, LLMError>>),
}

/// Poll the stream until an event, cancellation, or deadline wins.
async fn poll_next_stream_event(stream: &mut LLMStream, request: &StreamCollectionRequest<'_>) -> StreamPollOutcome {
    let next_deadline = request.deadlines.next();
    tokio::select! {
        () = request.turn.session.cancellation.cancelled() => StreamPollOutcome::Cancelled,
        phase = sleep_until_stream_deadline(next_deadline) => StreamPollOutcome::Deadline(phase),
        event = poll_provider_stream(stream, request.span.clone()) => StreamPollOutcome::Item(event),
    }
}

/// Record the failed attempt and classify it for retry or terminal failure.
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

/// Apply one stream event, returning an outcome when the attempt finishes.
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

/// Record completion, publish usage, and emit any missing final output.
async fn complete_stream_response(
    request: &mut StreamCollectionRequest<'_>,
    response: LLMResponse,
) -> StreamAttemptOutcome {
    record_stream_attempt(request.span, request.started_at, "completion", None);
    if request.telemetry.first_output_at.is_none() {
        observe_response_output(request, &response);
    }
    request
        .telemetry
        .complete(&request.turn.provider_runtime, &response, request.attempt_index, false)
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

/// Observe final content and reasoning as output for telemetry.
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

/// Decide whether a failed stream attempt may be retried.
///
/// Visible partial output makes the failure terminal regardless of the retry
/// policy, because the user has already seen text that a retry would replace.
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
        retry_disposition(&policy, attempt_index, &decision)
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

/// Append a streamed text or reasoning delta and forward it to the client.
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
        acp::SessionUpdate::AgentMessageChunk(text_chunk(delta))
    };
    drop(turn.agent.send_update(&turn.args.session_id, update).await);
}

/// Emit content or reasoning the stream did not deliver as deltas.
async fn emit_response_fallback(turn: &PromptExecution, output: &mut ProviderOutput, response: &LLMResponse) {
    if output.assistant_message.is_empty()
        && let Some(content) = response.content.as_deref().filter(|content| !content.is_empty())
    {
        drop(
            turn.agent
                .send_update(
                    &turn.args.session_id,
                    acp::SessionUpdate::AgentMessageChunk(text_chunk(content.to_string())),
                )
                .await,
        );
        output.assistant_message.push_str(content);
    }
    if output.assistant_reasoning.is_empty()
        && let Some(reasoning) = response.reasoning.as_deref().filter(|reasoning| !reasoning.is_empty())
    {
        drop(
            turn.agent
                .send_update(
                    &turn.args.session_id,
                    acp::SessionUpdate::AgentThoughtChunk(text_chunk(reasoning.to_string())),
                )
                .await,
        );
        output.assistant_reasoning.push_str(reasoning);
    }
}
