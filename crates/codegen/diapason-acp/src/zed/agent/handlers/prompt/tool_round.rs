//! Executes one assistant tool-call round and records every result.
//!
//! The assistant message is appended before the tool calls run so an
//! interruption leaves a recoverable, unambiguous history for `tool_recovery`
//! to repair on the next session attach.

use super::*;
use super::{
    assistant_tool_call_message, checkpoint::require_terminal_tool_results, persist_session_checkpoint,
    require_session_checkpoint,
};
use crate::zed::agent::tool_recovery::{replace_thread_tool_results, stage_thread_tool_calls};
use crate::zed::types::ToolCallResult;
use diapason_core::core::threads::ThreadRuntimeHandle;
use diapason_core::durable_turn::{DurableTurn, DurableTurnError, DurableTurnPort};
use diapason_core::metrics::ToolRecoveryEvent;
use std::collections::HashSet;

/// Measures elapsed time for one tool round.
///
/// Production uses [`SystemToolRoundTimer`]; tests substitute a timer that
/// returns fixed values so the `elapsed_ms` span field is deterministic.
pub(in crate::zed::agent::handlers) trait ToolRoundTimer: Send + Sync {
    /// Marks the start of a measured tool round.
    fn start(&self) -> std::time::Instant;

    /// Returns elapsed milliseconds for a round started at `started`.
    fn elapsed_ms(&self, started: std::time::Instant) -> u64;
}

/// Production tool-round timer backed by the system clock.
pub(in crate::zed::agent::handlers) struct SystemToolRoundTimer;

impl ToolRoundTimer for SystemToolRoundTimer {
    fn start(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn elapsed_ms(&self, started: std::time::Instant) -> u64 {
        elapsed_ms(started)
    }
}

pub(in crate::zed::agent::handlers) struct ToolRoundRequest<'a> {
    pub(in crate::zed::agent::handlers) agent: &'a ZedAgent,
    pub(in crate::zed::agent::handlers) session: &'a SessionHandle,
    pub(in crate::zed::agent::handlers) session_id: &'a acp::SessionId,
    pub(in crate::zed::agent::handlers) tool_calls: &'a [LLMToolCall],
    pub(in crate::zed::agent::handlers) assistant_message: &'a str,
    pub(in crate::zed::agent::handlers) assistant_reasoning: &'a str,
    pub(in crate::zed::agent::handlers) reasoning_details: Option<Vec<String>>,
    pub(in crate::zed::agent::handlers) tool_loop_count: &'a mut usize,
    pub(in crate::zed::agent::handlers) streamed: bool,
    pub(in crate::zed::agent::handlers) timer: &'a dyn ToolRoundTimer,
}

pub(in crate::zed::agent::handlers) enum ToolRoundOutcome {
    Continue,
    Cancelled,
    LimitReached(String),
}

/// Rejects a provider batch whose tool-call IDs are not unique.
///
/// Duplicate IDs make placeholder replacement ambiguous: the second result
/// overwrites the first, leaving one placeholder unresolved, and archive repair
/// then refuses the batch. Rejecting before staging keeps history consistent.
pub(in crate::zed::agent::handlers) fn validate_tool_call_ids(tool_calls: &[LLMToolCall]) -> Result<(), SdkError> {
    let mut call_ids = HashSet::with_capacity(tool_calls.len());
    if tool_calls.iter().any(|call| !call_ids.insert(call.id.as_str())) {
        return Err(SdkError::internal_error().data("Provider returned duplicate tool-call IDs"));
    }
    Ok(())
}

/// Executes one assistant tool-call round and records every result.
///
/// The assistant message is appended before the tool calls run so an
/// interruption leaves a recoverable, unambiguous history for
/// `tool_recovery` to repair on the next session attach.
pub(in crate::zed::agent::handlers) async fn execute_tool_round(
    request: ToolRoundRequest<'_>,
) -> Result<ToolRoundOutcome, SdkError> {
    let ToolRoundRequest {
        agent,
        session,
        session_id,
        tool_calls,
        assistant_message,
        assistant_reasoning,
        reasoning_details,
        tool_loop_count,
        streamed,
        timer,
    } = request;

    if agent.tool_loop_limit_reached(*tool_loop_count) {
        return Ok(ToolRoundOutcome::LimitReached(agent.tool_loop_limit_message()));
    }
    if let Err(error) = validate_tool_call_ids(tool_calls) {
        agent
            .recovery_metrics()
            .record_tool_recovery(ToolRecoveryEvent::DuplicateToolCallBatch);
        return Err(error);
    }
    *tool_loop_count = tool_loop_count.saturating_add(1);

    let assistant_tool_message = if streamed {
        assistant_tool_call_message(
            assistant_message.to_string(),
            tool_calls.to_vec(),
            assistant_reasoning,
            reasoning_details,
        )
    } else {
        Message::assistant_with_tools(assistant_message.to_string(), tool_calls.to_vec())
    };
    let thread = session.data.lock().map_err(|_err| SdkError::internal_error())?.thread.clone();
    let tool_call_count = tool_calls.len();
    let execution_span = tracing::info_span!(
        "acp_tool_execution",
        operation = "execute_tool_round",
        tool_call_count,
        tool_loop_count = *tool_loop_count,
        outcome = tracing::field::Empty,
        finalized_tool_count = tracing::field::Empty,
        elapsed_ms = tracing::field::Empty,
    );
    let mut port = AcpDurableToolRound {
        agent,
        session,
        session_id,
        thread,
        tool_calls,
        tool_loop_count: *tool_loop_count,
        timer,
        execution_span,
        started: None,
    };
    let tool_results =
        DurableTurn::new()
            .execute(&mut port, assistant_tool_message)
            .await
            .map_err(|error| match error {
                DurableTurnError::Adapter(error) => error,
                DurableTurnError::InvalidTransition => SdkError::internal_error(),
            })?;

    // The application returns results only after the terminal read-back.
    async {
        for update in tool_results.into_iter().flat_map(|result| result.terminal_updates) {
            agent.send_update(session_id, update).await?;
        }
        Ok(if session.cancellation.is_cancelled() {
            ToolRoundOutcome::Cancelled
        } else {
            ToolRoundOutcome::Continue
        })
    }
    .instrument(port.execution_span)
    .await
}

struct AcpDurableToolRound<'a> {
    agent: &'a ZedAgent,
    session: &'a SessionHandle,
    session_id: &'a acp::SessionId,
    thread: ThreadRuntimeHandle,
    tool_calls: &'a [LLMToolCall],
    tool_loop_count: usize,
    timer: &'a dyn ToolRoundTimer,
    execution_span: tracing::Span,
    started: Option<std::time::Instant>,
}

impl AcpDurableToolRound<'_> {
    fn record_execution_outcome(&self, outcome: &'static str) {
        let _ = self.execution_span.record("outcome", outcome);
        if let Some(started) = self.started {
            let _ = self.execution_span.record("elapsed_ms", self.timer.elapsed_ms(started));
        }
    }
}

impl DurableTurnPort for AcpDurableToolRound<'_> {
    type Request = Message;
    type Outcome = Vec<ToolCallResult>;
    type Error = SdkError;

    fn stage(&mut self, assistant: Message) {
        drop(stage_thread_tool_calls(&self.thread, assistant));
        let tool_call_count = self.tool_calls.len();
        self.agent
            .recovery_metrics()
            .record_tool_recovery_events(ToolRecoveryEvent::StagedCall, tool_call_count);
        info!(session_id = %self.session_id, tool_call_count, tool_loop_count = self.tool_loop_count,
              tool_recovery_outcome = "placeholders_staged", "ACP tool recovery placeholders staged");
    }

    async fn checkpoint_staged(&mut self) -> Result<(), SdkError> {
        require_session_checkpoint(self.agent, self.session, "assistant_tool_calls_write_ahead").await
    }

    async fn dispatch(&mut self) -> Result<Self::Outcome, SdkError> {
        self.started = Some(self.timer.start());
        self.agent
            .execute_tool_calls(self.session, self.session_id, self.tool_calls)
            .instrument(self.execution_span.clone())
            .await
    }

    async fn checkpoint_interrupted(&mut self, error: &SdkError) {
        self.record_execution_outcome("execution_interrupted");
        let tool_call_count = self.tool_calls.len();
        self.agent
            .recovery_metrics()
            .record_tool_recovery_events(ToolRecoveryEvent::InterruptedCall, tool_call_count);
        // The client error may contain private details. Log a fixed category.
        warn!(parent: &self.execution_span,
              session_id = %self.session_id, tool_call_count, error_category = execution_error_category(error),
              retryable = false, tool_recovery_outcome = "execution_interrupted", "Tool execution failed");
        persist_session_checkpoint(self.agent, self.session, "interrupted_tool_results")
            .instrument(self.execution_span.clone())
            .await;
    }

    fn replace_results(&mut self, results: &Self::Outcome) {
        let finalized_tool_count = replace_thread_tool_results(&self.thread, results);
        self.agent
            .recovery_metrics()
            .record_tool_recovery_events(ToolRecoveryEvent::ReplacedCall, finalized_tool_count);
        self.record_execution_outcome("results_replaced");
        let _ = self.execution_span.record("finalized_tool_count", finalized_tool_count);
        info!(parent: &self.execution_span,
              session_id = %self.session_id, tool_call_count = self.tool_calls.len(), tool_loop_count = self.tool_loop_count,
              finalized_tool_count, tool_recovery_outcome = "results_replaced", "ACP tool recovery results replaced");
    }

    async fn checkpoint_outcome(&mut self) -> Result<(), SdkError> {
        require_terminal_tool_results(self.agent, self.session, "tool_results")
            .instrument(self.execution_span.clone())
            .await
    }
}

/// Bounded category for an ACP tool-execution failure.
///
/// The category is a fixed variant so it is safe to log and to use as a span
/// field; the raw error message is not.
fn execution_error_category(error: &SdkError) -> &'static str {
    match error.code {
        acp::ErrorCode::ParseError => "parse_error",
        acp::ErrorCode::InvalidRequest => "invalid_request",
        acp::ErrorCode::MethodNotFound => "method_not_found",
        acp::ErrorCode::InvalidParams => "invalid_params",
        acp::ErrorCode::InternalError => "internal_error",
        acp::ErrorCode::RequestCancelled => "request_cancelled",
        acp::ErrorCode::AuthRequired => "auth_required",
        acp::ErrorCode::ResourceNotFound => "resource_not_found",
        _ => "other",
    }
}

/// Elapsed milliseconds, saturating rather than wrapping.
fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
