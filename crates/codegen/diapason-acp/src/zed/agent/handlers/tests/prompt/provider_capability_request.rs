//! Exercise capability snapshots through the retained ACP request path.
use super::*;
use tokio::sync::{Barrier, Notify};

struct Overlap {
    first_captured: Notify,
    both_captured: Barrier,
}

struct RequestCapabilityProvider {
    tools: bool,
    reasoning_effort: bool,
    overlap: Option<Arc<Overlap>>,
    requests: Arc<Mutex<Vec<LLMRequest>>>,
}

#[async_trait]
impl LLMProvider for RequestCapabilityProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn supports_tools(&self, _model: &str) -> bool {
        self.tools
    }

    fn supports_reasoning_effort(&self, _model: &str) -> bool {
        self.reasoning_effort
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, request: LLMRequest) -> Result<LLMResponse, LLMError> {
        self.requests.lock().expect("captured requests").push(request);
        if let Some(overlap) = &self.overlap {
            overlap.first_captured.notify_one();
            let _leader = overlap.both_captured.wait().await;
        }
        Ok(LLMResponse::new("wire-model", "Finished."))
    }
}

async fn captured_acp_request(tools: bool, overlap: Option<Arc<Overlap>>) -> LLMRequest {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let factory_requests = Arc::clone(&requests);
    let _factory_guard = PromptProviderFactoryGuard::install(
        "wire-test",
        Arc::new(move || {
            Box::new(RequestCapabilityProvider {
                tools,
                reasoning_effort: !tools,
                overlap: overlap.clone(),
                requests: Arc::clone(&factory_requests),
            })
        }),
    );
    let workspace = TempDir::new().expect("ACP capability workspace");
    let agent = Arc::new(build_wire_test_agent(workspace.path()).await);
    let (agent_channel, client_channel) = Channel::duplex();
    let agent_connection = install_handlers(
        Agent.builder().name("diapason-capability-request-test"),
        Arc::clone(&agent),
    )
    .connect_with(agent_channel, {
        let agent = Arc::clone(&agent);
        async move |cx: ConnectionTo<Client>| {
            agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
            std::future::pending::<agent_client_protocol::Result<()>>().await
        }
    });
    let agent_task = tokio::spawn(agent_connection);
    let workspace_path = workspace.path().to_path_buf();
    let client_connection = Client
        .builder()
        .on_receive_notification(async |_notification: acp::AgentNotification, _cx| Ok(()), on_receive_notification!())
        .connect_with(client_channel, async move |cx: ConnectionTo<Agent>| {
            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx.send_request(NewSessionRequest::new(workspace_path)).block_task().await?;
            drop(
                cx.send_request(agent_client_protocol::schema::v1::SetSessionConfigOptionRequest::new(
                    session.session_id.clone(),
                    "primary_agent",
                    "plan",
                ))
                .block_task()
                .await?,
            );
            let response = cx
                .send_request(PromptRequest::new(
                    session.session_id,
                    vec![acp::ContentBlock::Text(acp::TextContent::new("Inspect the workspace"))],
                ))
                .block_task()
                .await?;
            assert_eq!(response.stop_reason, acp::StopReason::EndTurn);
            Ok(())
        });
    tokio::time::timeout(Duration::from_secs(5), client_connection)
        .await
        .expect("ACP capability prompt deadline")
        .expect("ACP capability prompt");
    agent_task.abort();
    drop(agent_task.await);
    let captured = requests.lock().expect("captured requests");
    assert_eq!(captured.len(), 1, "one provider request per prompt");
    captured[0].clone()
}

#[tokio::test]
async fn same_name_instances_shape_real_acp_requests_in_both_orders() {
    let _history_guard = lock_history_test_guard().await;
    let session_dir = TempDir::new().expect("ACP capability session directory");
    let _session_dir_guard = EnvGuard::set(SESSION_DIR_ENV, session_dir.path());
    let _provider_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;

    for first_has_tools in [true, false] {
        for tools in [first_has_tools, !first_has_tools] {
            assert_request_profile(&captured_acp_request(tools, None).await, tools);
        }
    }

    // The factory override is global. Only install the second profile after
    // the first provider has accepted its request, and hold both responses
    // until both requests have reached their respective instances.
    let overlap = Arc::new(Overlap {
        first_captured: Notify::new(),
        both_captured: Barrier::new(2),
    });
    let (with_tools, with_reasoning) = tokio::join!(captured_acp_request(true, Some(Arc::clone(&overlap))), async {
        overlap.first_captured.notified().await;
        captured_acp_request(false, Some(Arc::clone(&overlap))).await
    });
    assert_request_profile(&with_tools, true);
    assert_request_profile(&with_reasoning, false);
}

fn assert_request_profile(request: &LLMRequest, tools: bool) {
    assert_eq!(request.model, "wire-model");
    let exposed_tools = request.tools.as_deref().is_some_and(|definitions| {
        definitions
            .iter()
            .any(|definition| definition.function_name() == "exec_command")
    });
    assert_eq!(exposed_tools, tools, "tool definitions must follow this provider instance");
    if !tools {
        assert!(request.tools.as_deref().is_none_or(|definitions| definitions.is_empty()));
    }
    assert_eq!(
        matches!(&request.tool_choice, Some(diapason_core::llm::provider::ToolChoice::Auto)),
        tools,
        "tool choice must follow refreshed availability"
    );
    assert_eq!(
        request.reasoning_effort,
        (!tools).then_some(ReasoningEffortLevel::Low),
        "reasoning effort must follow this provider instance"
    );
}
