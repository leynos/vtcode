//! Shared mock providers and session setup for ACP prompt-handler tests.
use super::*;
use agent_client_protocol::schema::v1::NewSessionRequest;

mod failure_providers;

pub(super) use failure_providers::BufferedRetryableRateLimitProvider;
pub(super) use failure_providers::FailingCompactionProvider;
pub(super) use failure_providers::OverBudgetCompactionProvider;
pub(super) use failure_providers::PartialThenFailProvider;
pub(super) use failure_providers::PartialThenRateLimitProvider;
pub(super) use failure_providers::RetryableRateLimitThenAnswerProvider;

mod compaction_fixtures;

pub(super) use compaction_fixtures::{CompactThenAnswerProvider, PendingCompactionProvider};

pub(in crate::zed::agent::handlers) static PROMPT_PROVIDER_TEST_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

pub(in crate::zed::agent::handlers) struct PromptProviderFactoryGuard;

impl PromptProviderFactoryGuard {
    /// Install the factory override for the named provider until dropped.
    pub(in crate::zed::agent::handlers) fn install(provider_name: &str, factory: Arc<PromptProviderFactory>) -> Self {
        *PROMPT_PROVIDER_OVERRIDE.lock().expect("prompt provider factory lock") =
            Some(PromptProviderOverride { provider_name: provider_name.to_string(), factory });
        Self
    }
}

impl Drop for PromptProviderFactoryGuard {
    /// Remove the installed provider factory override.
    fn drop(&mut self) {
        *PROMPT_PROVIDER_OVERRIDE.lock().expect("prompt provider factory lock") = None;
    }
}

pub(super) struct FailThenSucceedProvider {
    pub(super) calls: Arc<AtomicUsize>,
}

pub(super) struct StreamToolThenAnswerProvider {
    pub(super) emit_usage: bool,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) requests: Arc<Mutex<Vec<LLMRequest>>>,
    pub(super) tool_name: &'static str,
    pub(super) tool_arguments: String,
    pub(super) additional_tool_calls: Vec<diapason_core::llm::provider::ToolCall>,
}

#[async_trait]
impl LLMProvider for StreamToolThenAnswerProvider {
    /// Return the provider name used by prompt-routing tests.
    fn name(&self) -> &str {
        "wire-test"
    }

    /// Return the models this fixture serves.
    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    /// Report that this fixture streams responses.
    fn supports_streaming(&self) -> bool {
        true
    }

    /// Report that this fixture supports tool calls.
    fn supports_tools(&self, _model: &str) -> bool {
        true
    }

    /// Accept every request.
    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    /// Emit a tool call on the first turn and a streamed answer afterwards.
    async fn stream(&self, request: LLMRequest) -> Result<LLMStream, LLMError> {
        self.requests.lock().expect("stream requests").push(request);
        let response_index = self.calls.fetch_add(1, Ordering::SeqCst);
        let events = if response_index == 0 {
            let mut tool_calls = vec![diapason_core::llm::provider::ToolCall::function(
                "call-tool".to_string(),
                self.tool_name.to_string(),
                self.tool_arguments.clone(),
            )];
            tool_calls.extend(self.additional_tool_calls.clone());
            let response = LLMResponse {
                content: Some("Checking files.".to_string()),
                reasoning: Some("I need the workspace listing.".to_string()),
                tool_calls: Some(tool_calls),
                finish_reason: diapason_core::llm::provider::FinishReason::ToolCalls,
                model: "wire-model".to_string(),
                usage: self.emit_usage.then(|| diapason_core::llm::Usage {
                    prompt_tokens: u32::try_from(100 + response_index).expect("fixture usage fits u32"),
                    completion_tokens: if response_index == 0 { 11 } else { 12 },
                    ..Default::default()
                }),
                ..LLMResponse::default()
            };
            vec![
                Ok(LLMStreamEvent::Reasoning { delta: "I need the workspace listing.".to_string() }),
                Ok(LLMStreamEvent::Token { delta: "Checking files.".to_string() }),
                Ok(LLMStreamEvent::Completed { response: Box::new(response) }),
            ]
        } else {
            let response = LLMResponse {
                content: Some("Tool complete.".to_string()),
                finish_reason: diapason_core::llm::provider::FinishReason::Stop,
                model: "wire-model".to_string(),
                usage: self.emit_usage.then(|| diapason_core::llm::Usage {
                    prompt_tokens: u32::try_from(100 + response_index).expect("fixture usage fits u32"),
                    completion_tokens: if response_index == 0 { 11 } else { 12 },
                    ..Default::default()
                }),
                ..LLMResponse::default()
            };
            vec![
                Ok(LLMStreamEvent::Token { delta: "Tool complete.".to_string() }),
                Ok(LLMStreamEvent::Completed { response: Box::new(response) }),
            ]
        };
        Ok(Box::pin(futures::stream::iter(events)))
    }

    /// Reject buffered generation, which this fixture does not exercise.
    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        Err(LLMError::InvalidRequest {
            message: "tool-enabled ACP turn used buffered generation".to_string(),
            metadata: None,
        })
    }
}

#[async_trait]
impl LLMProvider for FailThenSucceedProvider {
    /// Return the provider name used by prompt-routing tests.
    fn name(&self) -> &str {
        "wire-test"
    }

    /// Return the models this fixture serves.
    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    /// Report that this fixture uses buffered generation.
    fn supports_streaming(&self) -> bool {
        false
    }

    /// Report that this fixture does not support tools.
    fn supports_tools(&self, _model: &str) -> bool {
        false
    }

    /// Accept every request.
    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    /// Fail the first turn with ANSI-wrapped text, then answer.
    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(LLMError::InvalidRequest {
                message: "\u{1b}[31mfirst turn failed\u{1b}[0m".to_string(),
                metadata: None,
            })
        } else {
            Ok(LLMResponse::new("wire-model", "second turn succeeded"))
        }
    }
}

/// Answers through buffered generation only, reporting the configured usage.
///
/// `supports_streaming` is false, so the prompt handler takes the buffered
/// path and `generate` supplies the response whose usage must reach the ACP
/// client. A `None` usage models a provider that reports no token counts.
pub(super) struct BufferedUsageProvider {
    pub(super) usage: Option<diapason_core::llm::Usage>,
}

#[async_trait]
impl LLMProvider for BufferedUsageProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn supports_streaming(&self) -> bool {
        false
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    /// Fail the first turn with an ANSI-coloured error, then succeed.
    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let mut response = LLMResponse::new("wire-model", "buffered answer");
        response.usage = self.usage.clone();
        Ok(response)
    }
}

/// Build a wire-test agent with default options.
pub(super) async fn build_wire_test_agent(workspace: &std::path::Path) -> ZedAgent {
    build_wire_test_agent_with_options(workspace, None, None).await
}

/// Build a wire-test agent for the given workspace and options.
pub(super) async fn build_wire_test_agent_with_options(
    workspace: &std::path::Path,
    vt_config: Option<&DiapasonConfig>,
    audit_logger: Option<Arc<crate::audit::AcpAuditLogger>>,
) -> ZedAgent {
    build_wire_test_agent_with_providers_and_options(workspace, &[], vt_config, audit_logger).await
}

pub(in crate::zed::agent::handlers) async fn build_wire_test_agent_with_providers(
    workspace: &std::path::Path,
    providers: &[CustomProviderConfig],
) -> ZedAgent {
    build_wire_test_agent_with_providers_and_options(workspace, providers, None, None).await
}

/// Build a wire-test agent with explicit custom providers, config, and audit
/// logger, initializing the audit logger from config when none is supplied.
pub(super) async fn build_wire_test_agent_with_providers_and_options(
    workspace: &std::path::Path,
    providers: &[CustomProviderConfig],
    vt_config: Option<&DiapasonConfig>,
    audit_logger: Option<Arc<crate::audit::AcpAuditLogger>>,
) -> ZedAgent {
    build_wire_test_agent_with_providers_and_permission_mode(workspace, providers, vt_config, audit_logger, true).await
}

/// Keep existing wire fixtures in skip mode while allowing a test to exercise
/// the ordinary ACP permission flow.
pub(in crate::zed::agent::handlers) async fn build_wire_test_agent_with_providers_and_permission_mode(
    workspace: &std::path::Path,
    providers: &[CustomProviderConfig],
    vt_config: Option<&DiapasonConfig>,
    audit_logger: Option<Arc<crate::audit::AcpAuditLogger>>,
    skip_confirmations: bool,
) -> ZedAgent {
    let audit_logger = match (audit_logger, vt_config) {
        (Some(audit_logger), _) => Some(audit_logger),
        (None, Some(vt_config)) => crate::audit::initialize_acp_audit_logger(vt_config)
            .await
            .expect("initialize ACP audit logger from runtime config"),
        (None, None) => None,
    };
    let core_config = CoreAgentConfig {
        model: "wire-model".to_string(),
        api_key: "test-key".to_string(),
        provider: "wire-test".to_string(),
        api_key_env: "WIRE_TEST_API_KEY".to_string(),
        workspace: workspace.to_path_buf(),
        verbose: false,
        quiet: false,
        theme: "test".to_string(),
        reasoning_effort: ReasoningEffortLevel::Low,
        ui_surface: UiSurfacePreference::default(),
        prompt_cache: PromptCachingConfig::default(),
        model_source: ModelSelectionSource::WorkspaceConfig,
        custom_api_keys: BTreeMap::new(),
        checkpointing_enabled: DEFAULT_CHECKPOINTS_ENABLED,
        checkpointing_storage_dir: None,
        checkpointing_max_snapshots: DEFAULT_MAX_SNAPSHOTS,
        checkpointing_max_age_days: Some(DEFAULT_MAX_AGE_DAYS),
        max_conversation_turns: 1000,
        model_behaviour: None,
        openai_chatgpt_auth: None,
    };
    let mut discovery_input = SubagentDiscoveryInput::new(workspace.to_path_buf());
    discovery_input.include_user_agents = false;
    let discovered = diapason_config::discover_subagents(&discovery_input).expect("discover primary agents");
    let primary_agents =
        crate::zed::helpers::PrimaryAgentCatalogue::from_specs_with_default(&discovered.effective, "duck");

    let mut zed_config = AgentClientProtocolZedConfig::default();
    zed_config.allowed_workspace_roots.push(std::env::temp_dir());

    Box::pin(ZedAgent::new(ZedAgentSetup {
        config: core_config,
        credential_storage_mode: AuthCredentialsStoreMode::default(),
        zed_config,
        tools_config: ToolsConfig::default(),
        commands_config: vt_config.map(|config| config.commands.clone()).unwrap_or_default(),
        custom_providers: providers,
        provider_timeouts: diapason_config::TimeoutsConfig::default(),
        system_prompt: String::new(),
        title: Some("Wire test".to_string()),
        primary_agents,
        skip_confirmations,
        vt_config,
        audit_logger,
    }))
    .await
    .expect("build test ACP agent")
}

/// Create a session with enough historical pressure to reach summary
/// generation while keeping protected instructions inside the budget.
pub(super) async fn large_compaction_session(agent: &ZedAgent, workspace: &std::path::Path) -> SessionHandle {
    let response = agent
        .new_session(NewSessionRequest::new(workspace))
        .await
        .expect("create ACP compaction session");
    let session = agent
        .session_handle(&response.session_id)
        .expect("ACP session lookup")
        .expect("new ACP session handle");
    // Protected original/latest instructions must fit; historical observations
    // create pressure so these tests reach summary generation and ACP admission.
    for index in 0..12 {
        agent
            .push_message(&session, Message::user(format!("Inspect historical context {index}.")))
            .expect("append historical user request");
        agent
            .push_message(
                &session,
                Message::assistant(format!("Historical observation {index}: {}", "older context ".repeat(400))),
            )
            .expect("append large assistant history");
    }
    agent
        .push_message(&session, Message::user("Continue the original task using the observed context.".to_string()))
        .expect("append small active task");
    let history = session.data.lock().expect("compaction fixture history").thread.messages();
    assert!(history.iter().map(Message::estimate_tokens).sum::<usize>() > 8_192);
    let original_task = history.first().expect("original task");
    let active_task = history.last().expect("active task");
    assert!(original_task.estimate_tokens() + active_task.estimate_tokens() < 1_024);
    session
}

/// Build a config that enables or disables compaction at a one-token threshold.
pub(super) fn compaction_config(enabled: bool) -> DiapasonConfig {
    let mut config = DiapasonConfig::default();
    config.agent.harness.auto_compaction_enabled = enabled;
    config.agent.harness.auto_compaction_threshold_tokens = Some(1);
    config
}
