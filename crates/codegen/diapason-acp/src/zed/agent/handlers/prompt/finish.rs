//! Checkpoints session state and commits non-cancelled provider failures.
use super::*;

pub(in crate::zed::agent::handlers) async fn finish_failed_provider_turn(
    turn: &PromptExecution,
    error: SafeProviderProjection,
) -> Result<PromptResponse, SdkError> {
    let IncompleteProviderTurn { message, visible_update, response } =
        IncompleteProviderTurn::from_failure(&turn.assistant_message, &turn.assistant_reasoning, error);
    if let Err(error) = turn
        .agent
        .send_update(&turn.args.session_id, acp::SessionUpdate::AgentMessageChunk(text_chunk(visible_update)))
        .await
    {
        warn!(
            session_id = %turn.args.session_id,
            update_kind = "agent_message_chunk",
            error = %error,
            "Failed to send assistant update to ACP client"
        );
    }
    push_session_message(&turn.agent, &turn.session, &turn.args.session_id, message)?;
    persist_session_checkpoint(&turn.agent, &turn.session, "incomplete_provider_turn").await;
    warn!(
        error_category = error.category(),
        error_status = ?error.status(),
        partial_text_bytes = turn.assistant_message.len(),
        partial_reasoning_bytes = turn.assistant_reasoning.len(),
        "ACP provider failed to complete the turn"
    );
    Ok(response)
}

pub(in crate::zed::agent::handlers) async fn finish_failed_output(
    turn: &mut PromptExecution,
    output: ProviderOutput,
    error: SafeProviderProjection,
) -> Result<ProviderTurnOutcome, SdkError> {
    output.store_in(turn);
    finish_failed_provider_turn(turn, error)
        .await
        .map(ProviderTurnOutcome::Response)
}
