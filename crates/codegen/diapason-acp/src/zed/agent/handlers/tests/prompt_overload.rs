//! Saturate admission without timing a provider response.
use super::*;
use crate::zed::agent::test_support::hang_guard;
use std::time::Duration;

#[tokio::test]
async fn full_prompt_budget_preserves_cancellation_and_recovers() {
    let workspace = TempDir::new().unwrap();
    let agent = Arc::new(build_wire_test_agent(workspace.path()).await);
    let id = agent.register_session().unwrap();
    let session = agent.session_handle(&id).unwrap().unwrap();
    let budget = prompt_budget::PromptBudget::new(1, 1024);
    let request = PromptRequest::new(id.clone(), vec![acp::ContentBlock::Text(acp::TextContent::new("held"))]);
    let permit = budget.try_admit(&request).unwrap();
    let (server, client) = Channel::duplex();
    let task = tokio::spawn(
        register_prompt_handlers(Agent.builder(), agent, budget)
            .connect_with(server, async move |_cx: ConnectionTo<Client>| {
                std::future::pending::<agent_client_protocol::Result<()>>().await
            }),
    );
    let connection = Client.builder().connect_with(client, async move |cx: ConnectionTo<Agent>| {
        let error = cx.send_request(request).block_task().await.expect_err("slot reserved");
        assert_eq!(error.data.unwrap()["reason"], "prompt_capacity_exhausted");
        cx.send_notification(CancelNotification::new(id))?;
        session.cancellation.cancelled().await;
        drop(permit);
        // Reaching session lookup proves the same connection resumed admission.
        let missing = PromptRequest::new("missing", Vec::new());
        let error = cx.send_request(missing).block_task().await.expect_err("unknown session");
        assert_eq!(error.data.unwrap()["reason"], "unknown_session");
        Ok(())
    });
    let result = hang_guard(connection).await;
    task.abort();
    drop(task.await);
    result.expect("dispatch stayed responsive").expect("client completed");
}
