//! Collects provider stream events and records their user-visible outcomes.
use super::*;
use diapason_core::retry::RetryPolicy;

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
                record_stream_attempt(request.span, request.started_at, "cancelled", None);
                return StreamAttemptOutcome::Cancelled;
            }
            StreamPollOutcome::Deadline(phase) => {
                let policy = request.turn.provider_runtime.deadline_policy();
                let error =
                    provider_timeout_error(request.turn.provider_runtime.provider_name(), phase, phase.timeout(policy));
                return resolve_stream_poll_failure(&mut request, error).await;
            }
            StreamPollOutcome::Item(None) => {
                let error = LLMError::Network {
                    message: "provider stream ended before a completion event".to_string(),
                    metadata: None,
                };
                return resolve_stream_poll_failure(&mut request, error).await;
            }
            StreamPollOutcome::Item(Some(Err(error))) => {
                return resolve_stream_poll_failure(&mut request, error).await;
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

/// Record the failed attempt and resolve it to a retry or terminal failure.
async fn resolve_stream_poll_failure(
    request: &mut StreamCollectionRequest<'_>,
    error: LLMError,
) -> StreamAttemptOutcome {
    record_stream_failure(request.span, request.started_at, &error);
    resolve_stream_failure(StreamFailureRequest {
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

/// Observe a failed stream attempt, record its telemetry and resolve its outcome.
pub(super) async fn resolve_stream_failure(request: StreamFailureRequest<'_>) -> StreamAttemptOutcome {
    let StreamFailureRequest {
        turn,
        telemetry,
        output,
        attempt_index,
        error,
        backoff,
        retry_observed_at,
    } = request;
    let observed_at = retry_observed_at();
    let classification = classify_stream_failure(
        &turn.provider_runtime.retry_policy(),
        StreamFailure {
            error: &error,
            attempt: LlmRetryAttempt::new(attempt_index, observed_at),
            output_visible: output.emitted_output,
        },
        backoff,
    );
    telemetry
        .failed(GenerationFailure {
            runtime: &turn.provider_runtime,
            retry_count: attempt_index,
            retry_disposition: classification.disposition,
            retry_delay: classification.retry_delay,
            error: &error,
        })
        .await;
    match classification.retry_delay {
        Some(delay) => StreamAttemptOutcome::Retry { delay, error, observed_at },
        None => StreamAttemptOutcome::Failed { error, observed_at },
    }
}

/// One failed stream attempt, as the retry classification sees it.
struct StreamFailure<'a> {
    error: &'a LLMError,
    attempt: LlmRetryAttempt,
    output_visible: bool,
}

/// How a failed stream attempt was classified; `retry_delay` is set only when
/// the attempt will be retried.
struct StreamFailureClassification {
    disposition: RetryDisposition,
    retry_delay: Option<Duration>,
}

/// Decide whether a failed stream attempt may be retried.
///
/// Visible partial output makes the failure terminal regardless of the retry
/// policy, because the user has already seen text that a retry would replace.
/// The only state touched is the caller's `backoff`, which retains any provider
/// floor.
fn classify_stream_failure(
    policy: &RetryPolicy,
    failure: StreamFailure<'_>,
    backoff: &mut RetryBackoff,
) -> StreamFailureClassification {
    let StreamFailure { error, attempt, output_visible } = failure;
    let decision = policy.decision_for_llm_error_with_backoff_at(error, attempt, backoff);
    if output_visible {
        return StreamFailureClassification {
            disposition: RetryDisposition::PartialOutputVisible,
            retry_delay: None,
        };
    }
    let retry_delay = decision
        .retryable
        .then(|| decision.delay.unwrap_or_else(|| policy.delay_for_attempt(attempt.index())));
    StreamFailureClassification {
        disposition: retry_disposition(policy, attempt.index().get(), &decision),
        retry_delay,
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

#[cfg(test)]
mod tests;
