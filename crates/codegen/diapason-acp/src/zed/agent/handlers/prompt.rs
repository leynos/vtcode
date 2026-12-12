//! Coordinates ACP prompt preparation, hooks, compaction, and provider-turn execution.
use super::super::tool_config::SessionToolDefinitionRequest;
use super::provider::{AttemptFailure, AttemptFailureFuture, AttemptFailureSink, IncompleteProviderTurn};
use super::*;
use checkpoint::require_session_checkpoint;

mod buffered;
mod cancelled;
mod checkpoint;
mod entry;
mod finish;
#[cfg(test)]
mod flush_tests;
#[cfg(test)]
mod gate_clock_tests;
mod input;

mod lifecycle;
mod outcome;
mod output;
#[cfg(test)]
mod prompt_outcome_tests;
mod provider_context;

mod rate_limit_sink;

mod streaming;
mod tool_round;

mod tool_state;

#[cfg(test)]
pub(crate) use cancelled::commit_cancelled_draft_for_test;
pub(super) use cancelled::{finish_cancelled_output, finish_failed_or_cancelled_output};
pub(super) use checkpoint::{persist_session_checkpoint, persist_terminal_tool_results};
#[cfg(test)]
pub(super) use entry::run_prompt;
#[cfg(test)]
pub(super) use entry::run_prompt_with_metric_sink;
pub(super) use entry::{
    gate_wait_ms, reserve_gate_and_reset_ready_prompt, run_prompt_with_admission, run_prompt_with_retry_observer,
};
pub(super) use finish::{finish_failed_output, finish_failed_provider_turn};
pub(super) use outcome::prompt_outcome;
pub(super) use output::ProviderOutput;
pub(super) use rate_limit_sink::RateLimitNoticeSink;
pub(super) use tool_round::{
    SystemToolRoundTimer, ToolRoundOutcome, ToolRoundRequest, ToolRoundTimer, execute_tool_round,
    validate_tool_call_ids,
};
pub(super) use tool_state::PromptToolState;

pub(super) struct TurnGuard {
    thread: ThreadRuntimeHandle,
}

impl TurnGuard {
    /// Starts the turn guard that rejects a concurrent turn on the thread.
    pub(super) fn begin(thread: ThreadRuntimeHandle) -> Result<Self, SdkError> {
        let _submission_id = thread.begin_turn().map_err(|error| {
            warn!(thread_id = %thread.thread_id(), prompt_outcome = "turn_in_progress_rejected", "Rejected concurrent ACP prompt");
            SdkError::internal_error().data(json!({ "reason": "turn_in_progress", "detail": error.to_string() }))
        })?;
        Ok(Self { thread })
    }
}

impl Drop for TurnGuard {
    /// Release the thread's turn slot.
    fn drop(&mut self) {
        self.thread.finish_turn();
    }
}

pub(super) struct PromptInput {
    agent: Arc<ZedAgent>,
    args: PromptRequest,
    session: SessionHandle,
    _turn_guard: TurnGuard,
    user_message: String,
}

pub(super) enum PromptInputOutcome {
    Response(PromptResponse),
    Ready(PromptInput),
}

pub(super) enum ProviderTurnOutcome {
    StopReason(acp::StopReason),
    Response(PromptResponse),
}

pub(super) struct PromptExecution {
    metric_sink: ProviderMetricSink,
    agent: Arc<ZedAgent>,
    args: PromptRequest,
    session: SessionHandle,
    _turn_guard: TurnGuard,
    provider: Box<dyn LLMProvider>,
    provider_runtime: ProviderRequestRuntime,
    /// The provider key the session selected, such as `anthropic` or a custom
    /// provider's configured name.
    ///
    /// This is not [`ProviderRequestRuntime::provider_name`]: a built-in
    /// provider shares the fallback runtime, whose name is `default`. Usage
    /// reporting resolves configuration by the selected key, so keeping the two
    /// apart stops a built-in response from inheriting the fallback label's
    /// input semantics or an unrelated custom provider's pricing.
    provider_key: String,
    session_model: String,
    lody_usage: super::super::lody_usage::LodyPromptUsage,
    reasoning_effort: Option<ReasoningEffortLevel>,
    provider_supports_tools: bool,
    allow_streaming: bool,
    tool_state: PromptToolState,
    assistant_message: String,
    assistant_reasoning: String,
    /// Whether at least one assistant `AgentMessageChunk` reached the client
    /// during this turn. Thought chunks and tool updates do not count: a turn
    /// that ends without visible assistant content is a failure, not a silent
    /// `EndTurn`.
    assistant_emitted: bool,
    provider_iteration: usize,
    stop_hook_active: bool,
    stop_hook_checked: bool,
}

/// Build the provider and tool state that will drive the prompt.
async fn initialize_prompt_execution(input: PromptInput) -> Result<PromptExecution, SdkError> {
    let provider = provider_context::create_prompt_provider_context(&input)?;
    let tool_state = provider_context::initialize_prompt_tool_state(&input, &provider).await?;
    let has_stop_hooks = input
        .session
        .has_stop_hooks()
        .map_err(|error| session_access_error(&input.args.session_id, "checking Stop hooks", error))?;
    let allow_streaming = should_allow_streaming(provider.supports_streaming, tool_state.tools_allowed, has_stop_hooks);
    let PromptInput { agent, args, session, _turn_guard, user_message: _ } = input;
    let lody_usage = super::super::lody_usage::LodyPromptUsage::new(agent.usage_scope_source.scope_id());

    Ok(PromptExecution {
        metric_sink: ProviderMetricSink::production(),
        agent,
        args,
        session,
        _turn_guard,
        provider: provider.provider,
        provider_runtime: provider.runtime,
        provider_key: provider.provider_key,
        session_model: provider.model,
        lody_usage,
        reasoning_effort: provider.reasoning_effort,
        provider_supports_tools: provider.supports_tools,
        allow_streaming,
        tool_state,
        assistant_message: String::with_capacity(4096),
        assistant_reasoning: String::with_capacity(2048),
        assistant_emitted: false,
        provider_iteration: 0,
        stop_hook_active: false,
        stop_hook_checked: false,
    })
}

pub(super) struct PromptProviderContext {
    provider: Box<dyn LLMProvider>,
    runtime: ProviderRequestRuntime,
    /// The session's selected provider key, which names the configuration a
    /// usage profile must be resolved against.
    provider_key: String,
    model: String,
    reasoning_effort: Option<ReasoningEffortLevel>,
    supports_streaming: bool,
    supports_tools: bool,
}

impl PromptExecution {
    /// Executes the provider turn and records its bounded outcome.
    ///
    /// This is the only path that labels an outcome with the provider mode;
    /// prompts that finish during admission are counted by the caller under
    /// the fixed pre-initialization mode.
    async fn run(self, retry_observed_at: &provider::RetryObservationClock<'_>) -> Result<PromptResponse, SdkError> {
        let metric_sink = self.metric_sink.clone();
        let mode = if self.allow_streaming {
            ProviderMode::Stream
        } else {
            ProviderMode::Buffered
        };
        let result = self.run_turn(retry_observed_at).await;
        metric_sink
            .record_prompt(PromptMetricObservation::Outcome { mode, outcome: prompt_outcome(&result) })
            .await;
        result
    }

    /// Drives one provider turn and finalizes its outcome.
    ///
    /// Cancellation is re-checked after the last await so a cancel that lands
    /// during finalization still answers `Cancelled`.
    async fn run_turn(
        mut self,
        retry_observed_at: &provider::RetryObservationClock<'_>,
    ) -> Result<PromptResponse, SdkError> {
        let cancellation = self.session.cancellation.clone();
        let outcome = if self.allow_streaming {
            streaming::run_streaming_provider_turn(&mut self, retry_observed_at).await
        } else {
            buffered::run_buffered_provider_turn(&mut self, retry_observed_at).await
        };
        // Include failed attempts in the process-wide Responses counters.
        self.agent.recovery_metrics().emit_responses_stream_metrics();
        let result = match outcome {
            Ok(ProviderTurnOutcome::StopReason(stop_reason)) => self.finish(stop_reason).await,
            Ok(ProviderTurnOutcome::Response(response)) => Ok(response),
            Err(error) => Err(error),
        };
        // Finalizing a turn awaits checkpoint persistence. A `session/cancel`
        // that arrives during that window must still win: ACP requires the
        // prompt to answer `Cancelled` once cancellation has been observed, so
        // re-check after the last await rather than returning a stale
        // pre-cancel result to the client and the gate. This covers outcomes
        // that never reached the cancelled path, including compaction errors
        // and failures whose notice and history were already committed.
        if cancellation.is_cancelled() {
            return Ok(PromptResponse::new(acp::StopReason::Cancelled));
        }
        result
    }
}

/// Builds the sanitized internal error for a session-state access failure.
pub(super) fn session_access_error(session_id: &acp::SessionId, operation: &str, error: impl Display) -> SdkError {
    SdkError::internal_error().data(format!("Failed to {operation} for ACP session {session_id}: {error}"))
}

/// A non-cancelled turn completed without ever sending the client assistant
/// content. Returning `EndTurn` here would acknowledge a prompt with no
/// response, so surface an explicit, sanitized failure instead.
pub(super) fn empty_response_error() -> SdkError {
    SdkError::internal_error().data(json!({
        "reason": "empty_response",
        "message": "The provider completed the turn without emitting assistant content.",
    }))
}

/// Tool execution failed before producing results. The underlying error stays
/// in logs; the client receives a stable, sanitized provider-failure shape.
pub(super) fn tool_execution_failed_error() -> SdkError {
    SdkError::internal_error().data(json!({
        "reason": "tool_execution_failed",
        "message": "Tool execution failed before producing results.",
    }))
}

/// Appends a message to durable session history, mapping storage errors to a
/// sanitized session-access failure.
pub(super) fn push_session_message(
    agent: &ZedAgent,
    session: &SessionHandle,
    session_id: &acp::SessionId,
    message: Message,
) -> Result<(), SdkError> {
    agent
        .push_message(session, message)
        .map_err(|error| session_access_error(session_id, "appending a session message", error))
}

/// Streaming is safe unless a Stop hook needs to inspect the complete draft.
/// Other lifecycle hooks do not affect whether ACP can receive streamed text.
pub(super) fn should_allow_streaming(supports_streaming: bool, _tools_allowed: bool, has_stop_hooks: bool) -> bool {
    supports_streaming && !has_stop_hooks
}

/// Buffered turns emit the completed draft as one final chunk; streaming turns
/// already sent it.
pub(super) fn should_emit_buffered_final_chunk(allow_streaming: bool) -> bool {
    !allow_streaming
}

/// Builds the assistant message that introduces a batch of tool calls.
///
/// The tool-call identifiers it carries are the join keys that interrupted
/// recovery uses to pair each placeholder with its stageable result.
pub(super) fn assistant_tool_call_message(
    content: String,
    tool_calls: Vec<diapason_core::llm::provider::ToolCall>,
    reasoning: &str,
    reasoning_details: Option<Vec<String>>,
) -> Message {
    let reasoning_details = reasoning_details.map(|details| {
        details
            .into_iter()
            .map(|detail| match serde_json::from_str::<serde_json::Value>(&detail) {
                Ok(value) if value.is_object() || value.is_array() => value,
                _ => serde_json::Value::String(detail),
            })
            .collect()
    });
    let mut message = Message::assistant_with_tools_and_reasoning(content, tool_calls, reasoning_details);
    if !reasoning.is_empty() {
        message.reasoning = Some(reasoning.to_owned());
    }
    message
}
