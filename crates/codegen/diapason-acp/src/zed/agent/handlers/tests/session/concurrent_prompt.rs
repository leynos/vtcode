//! Proves queued ACP steering prompts serialize and append history only after gate acquisition.
use super::*;
use tokio::sync::Notify;

struct BlockingPromptProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LLMProvider for BlockingPromptProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn stream(&self, _request: LLMRequest) -> Result<LLMStream, LLMError> {
        let call_index = self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        // Hold only the first turn open. A queued steer reaches the provider
        // after the gate is released, so it must not block here as well.
        if call_index == 0 {
            self.release.notified().await;
        }
        let response = LLMResponse::new("wire-model", format!("wire response {call_index}"));
        Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed { response: Box::new(response) })])))
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        panic!("blocking prompt test must use streaming")
    }
}

#[tokio::test]
async fn concurrent_prompt_is_serialized_over_official_acp_transport() {
    let _history_test_guard = lock_history_test_guard().await;
    let session_dir = TempDir::new().expect("temporary ACP session archive directory");
    let _session_dir_guard = EnvGuard::set(SESSION_DIR_ENV, session_dir.path());
    let _test_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let provider_started = Arc::clone(&started);
    let provider_release = Arc::clone(&release);
    let provider_calls = Arc::clone(&calls);
    let _factory_guard = PromptProviderFactoryGuard::install(
        "wire-test",
        Arc::new(move || {
            Box::new(BlockingPromptProvider {
                started: Arc::clone(&provider_started),
                release: Arc::clone(&provider_release),
                calls: Arc::clone(&provider_calls),
            })
        }),
    );
    let workspace = TempDir::new().expect("wire test workspace");
    let agent = Arc::new(build_wire_test_agent(workspace.path()).await);
    let inspected_agent = Arc::clone(&agent);
    let (agent_channel, client_channel) = Channel::duplex();

    let agent_connection = install_handlers(Agent.builder().name("diapason-prompt-race-test"), Arc::clone(&agent))
        .connect_with(agent_channel, {
            let agent = Arc::clone(&agent);
            async move |cx: ConnectionTo<Client>| {
                agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
                std::future::pending::<agent_client_protocol::Result<()>>().await
            }
        });
    let agent_task = tokio::spawn(agent_connection);
    let wait_for_provider = Arc::clone(&started);
    let unblock_provider = Arc::clone(&release);
    let gate_agent = Arc::clone(&inspected_agent);
    let gate_calls = Arc::clone(&calls);
    let client_connection = Client
        .builder()
        .connect_with(client_channel, async move |cx: ConnectionTo<Agent>| {
            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx
                .send_request(NewSessionRequest::new(workspace.path().to_path_buf()))
                .block_task()
                .await?;
            let first = cx
                .send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![acp::ContentBlock::Text(acp::TextContent::new("first prompt"))],
                ))
                .block_task();
            tokio::pin!(first);
            tokio::select! {
                () = wait_for_provider.notified() => {}
                response = &mut first => panic!("first prompt completed before provider blockage: {response:?}"),
            }

            // Poll once so the steer frame is written while the first turn
            // still holds the session gate.
            let mut second = Box::pin(
                cx.send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![acp::ContentBlock::Text(acp::TextContent::new("second prompt"))],
                ))
                .block_task(),
            );
            let _first_poll =
                std::future::poll_fn(|poll_cx| std::task::Poll::Ready(Future::poll(second.as_mut(), poll_cx))).await;
            // Wait until the steer has been admitted and is queued on the gate
            // before releasing the first turn. The provider must still be on
            // its first call here, and the `EndTurn` assertions below prove the
            // steer was serialized behind that turn.
            wait_for_gate_waiters(&gate_agent, &session.session_id, 1).await;
            assert_eq!(
                gate_calls.load(Ordering::SeqCst),
                1,
                "a queued steer must not reach the provider while the first turn holds the gate"
            );
            let queued_session = gate_agent
                .session_handle(&session.session_id)
                .expect("look up ACP session")
                .expect("ACP session exists");
            let queued_user_messages = queued_session
                .data
                .lock()
                .expect("wire session data")
                .thread
                .messages()
                .into_iter()
                .filter(|message| message.role == diapason_core::llm::provider::MessageRole::User)
                .count();
            assert_eq!(
                queued_user_messages, 1,
                "a queued steer must not append its user message before it holds the gate"
            );

            unblock_provider.notify_one();
            let first_response = first.await?;
            let second_response = second.await?;
            assert_eq!(first_response.stop_reason, acp::StopReason::EndTurn);
            assert_eq!(
                second_response.stop_reason,
                acp::StopReason::EndTurn,
                "a steer queued during an active turn must still receive a response"
            );
            Ok(())
        });

    tokio::time::timeout(Duration::from_secs(5), client_connection)
        .await
        .expect("client connection should finish")
        .expect("prompt race protocol flow should succeed");
    agent_task.abort();
    drop(agent_task.await);

    assert_eq!(calls.load(Ordering::SeqCst), 2, "each prompt must reach the provider once");
    let sessions = inspected_agent.sessions.lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions.values().next().expect("wire session should remain attached");
    let messages = session.data.lock().expect("wire session data").thread.messages();
    let user_messages = messages
        .into_iter()
        .filter(|message| message.role == diapason_core::llm::provider::MessageRole::User)
        .count();
    assert_eq!(user_messages, 2, "both serialized prompts must persist their user message");
}
