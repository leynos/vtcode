//! The ACP wire path must retain a task across repeated automatic compaction.

use super::*;
use crate::acp::{InitializeRequest, LoadSessionRequest, NewSessionRequest, SetSessionConfigOptionRequest};
use std::path::PathBuf;
mod assertions;
mod support;
use assertions::{
    assert_completed_compactions, assert_completed_reads, assert_generated_summary_installed,
    assert_old_continuity_budget_exceeded, assert_summary_describes_active_work,
};
use diapason_config::core::CustomProviderApiFormat;
use diapason_llm::providers::CustomProviderBackendRouter;
use serde_json::Value;
use std::path::Path;
use support::{RecordingProxyServer, RunningVidaiMock, is_summary};

const BRANCH: &str = "fix/issue-164-preserve-complete-original-task-through-repeated-local-compaction";
const ACCEPTANCE: &str = "ISSUE164_ACCEPTANCE_KEEP_THIS_EXACT_SUFFIX_7f2c6a";
const STEERING: &str = "Resume the original task; ISSUE164_STEERING_KEEP_ALL_ACCEPTANCE_CRITERIA.";

/// Buffered generation keeps the test focused on history, while delegating
/// every task and summary request to the real custom-provider HTTP adapter.
struct BufferedHttpProvider(CustomProviderBackendRouter);

#[async_trait]
impl LLMProvider for BufferedHttpProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn effective_context_size(&self, _model: &str) -> usize {
        524_288
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn validate_request(&self, request: &LLMRequest) -> Result<(), LLMError> {
        self.0.validate_request(request)
    }

    async fn generate(&self, request: LLMRequest) -> Result<LLMResponse, LLMError> {
        self.0.generate(request).await
    }
}

/// Build a task large enough to force repeated compaction, ending in a unique
/// acceptance marker that must survive every summary and reload.
fn original_task() -> String {
    let mut task = format!("Work on branch `{BRANCH}`. Preserve this complete task verbatim.\n");
    for criterion in 0..110 {
        task.push_str(&format!(
            "Acceptance criterion {criterion}: retain the original requested behaviour, inspect the relevant call path, and validate recovery of every requirement.\n"
        ));
    }
    task.push_str(&format!("Final acceptance criterion: {ACCEPTANCE}. Verify it after checkpoint and reload.\n"));
    task
}

async fn configured_agent(workspace: &Path, provider: &CustomProviderConfig) -> Arc<ZedAgent> {
    let mut agent = build_wire_test_agent_with_providers(workspace, std::slice::from_ref(provider)).await;
    let mut config = DiapasonConfig::default();
    config.agent.provider = "wire-test".to_string();
    config.agent.default_model = "wire-model".to_string();
    config.agent.harness.auto_compaction_enabled = true;
    config.agent.harness.auto_compaction_threshold_tokens = Some(12_000);
    config.custom_providers = vec![provider.clone()];
    agent.vt_config = Some(Box::new(config));
    agent.tool_loop_limit = 16;
    Arc::new(agent)
}

/// Inputs for one ACP wire turn: a fresh session or a checkpoint reload.
struct WireSessionTurn {
    workspace: PathBuf,
    loaded_session_id: Option<acp::SessionId>,
    task: String,
    session_tx: tokio::sync::oneshot::Sender<acp::SessionId>,
}

/// Drive one client-side ACP turn: initialize, create or load the session,
/// select the model, and send the prompt.
async fn drive_wire_session(cx: ConnectionTo<Agent>, turn: WireSessionTurn) -> agent_client_protocol::Result<()> {
    let WireSessionTurn { workspace, loaded_session_id, task, session_tx } = turn;
    drop(
        cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
            .block_task()
            .await?,
    );
    let session_id = if let Some(session_id) = loaded_session_id {
        drop(
            cx.send_request(LoadSessionRequest::new(session_id.clone(), workspace))
                .block_task()
                .await?,
        );
        session_id
    } else {
        cx.send_request(NewSessionRequest::new(workspace))
            .block_task()
            .await?
            .session_id
    };
    drop(
        cx.send_request(SetSessionConfigOptionRequest::new(
            session_id.clone(),
            crate::zed::helpers::SESSION_CONFIG_MODEL_ID,
            "wire-model",
        ))
        .block_task()
        .await?,
    );
    let response = cx
        .send_request(PromptRequest::new(
            session_id.clone(),
            vec![acp::ContentBlock::Text(acp::TextContent::new(task))],
        ))
        .block_task()
        .await?;
    assert_eq!(response.stop_reason, acp::StopReason::EndTurn);
    drop(session_tx.send(session_id));
    Ok(())
}

/// Run one full ACP turn over a duplex connection and collect the session id
/// and every notification the agent emitted.
async fn run_wire_turn(
    agent: Arc<ZedAgent>,
    workspace: PathBuf,
    task: String,
    loaded_session_id: Option<acp::SessionId>,
) -> (acp::SessionId, Vec<acp::AgentNotification>) {
    let (agent_channel, client_channel) = Channel::duplex();
    let agent_connection = install_handlers(Agent.builder().name("issue164-compaction"), Arc::clone(&agent))
        .connect_with(agent_channel, async move |cx: ConnectionTo<Client>| {
            agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
            std::future::pending::<agent_client_protocol::Result<()>>().await
        });
    let agent_task = tokio::spawn(agent_connection);
    let (notifications_tx, mut notifications_rx) = mpsc::unbounded_channel();
    let (session_tx, session_rx) = tokio::sync::oneshot::channel();
    let turn = WireSessionTurn { workspace, loaded_session_id, task, session_tx };
    let client_connection = Client
        .builder()
        .on_receive_notification(
            async move |notification: acp::AgentNotification, _cx| {
                drop(notifications_tx.send(notification));
                Ok(())
            },
            on_receive_notification!(),
        )
        .connect_with(client_channel, async move |cx: ConnectionTo<Agent>| drive_wire_session(cx, turn).await);
    let result = tokio::time::timeout(Duration::from_secs(40), client_connection).await;
    agent_task.abort();
    drop(agent_task.await);
    result
        .expect("ACP compaction turn timeout")
        .expect("ACP compaction protocol flow");
    let session_id = session_rx.await.expect("ACP session identifier");
    let notifications = std::iter::from_fn(|| notifications_rx.try_recv().ok()).collect();
    (session_id, notifications)
}

/// Assert the request carries the exact task text as a user message.
fn assert_complete_task(body: &Value, task: &str) {
    assert!(
        body["messages"]
            .as_array()
            .expect("HTTP messages")
            .iter()
            .any(|message| { message["role"] == "user" && message["content"].as_str() == Some(task) }),
        "the next HTTP request must contain the exact original user task, including its branch and final acceptance criterion"
    );
}

struct VidaiCompactionScenario {
    provider: CustomProviderConfig,
    requests: Arc<Mutex<Vec<Value>>>,
    workspace: TempDir,
    proxy: RecordingProxyServer,
    _provider_factory: PromptProviderFactoryGuard,
    _vidaimock: RunningVidaiMock,
}

impl VidaiCompactionScenario {
    /// Start VidaiMock, the recording proxy, and a workspace wired to the
    /// custom-provider HTTP adapter.
    async fn start() -> Self {
        let (vidaimock, upstream) = RunningVidaiMock::start().await;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let proxy = RecordingProxyServer::start(upstream, Arc::clone(&requests)).await;
        let provider = CustomProviderConfig {
            name: "wire-test".to_string(),
            display_name: "Issue164 VidaiMock".to_string(),
            base_url: proxy.url.clone(),
            api_format: CustomProviderApiFormat::OpenAIChat,
            model: "wire-model".to_string(),
            models: vec!["wire-model".to_string()],
            supports_tools: Some(true),
            request_policy: CustomProviderRequestPolicyConfig { max_retries: 0, ..Default::default() },
            ..Default::default()
        };
        let provider_factory = install_http_provider_factory(&provider);
        let workspace = TempDir::new().expect("compaction workspace");
        std::fs::write(workspace.path().join("README.md"), "# Issue164 fixture\n").expect("workspace fixture");
        Self {
            provider,
            requests,
            workspace,
            proxy,
            _provider_factory: provider_factory,
            _vidaimock: vidaimock,
        }
    }
}

/// Install a provider factory that routes the test provider through the real
/// custom-provider HTTP adapter.
fn install_http_provider_factory(provider: &CustomProviderConfig) -> PromptProviderFactoryGuard {
    let factory_config = provider.clone();
    PromptProviderFactoryGuard::install(
        "wire-test",
        Arc::new(move || {
            let config = factory_config.clone();
            let base_url = config.base_url.clone();
            Box::new(BufferedHttpProvider(CustomProviderBackendRouter::from_config(
                config,
                Some("fixture-key".to_string()),
                Some("wire-model".to_string()),
                base_url,
                None,
                None,
                None,
                None,
                None,
                None,
            )))
        }),
    )
}

/// Assert every task request keeps the complete task, each summary describes
/// the active work, and the next request installs the generated summary.
fn assert_compaction_wire_requests(captured: &[Value], task: &str) {
    for request in captured.iter().filter(|body| !is_summary(body)) {
        assert_complete_task(request, task);
    }
    let summaries = captured
        .iter()
        .enumerate()
        .filter(|(_, body)| is_summary(body))
        .collect::<Vec<_>>();
    assert!(summaries.len() >= 2, "two real HTTP summary generations are required");
    for (index, summary) in &summaries {
        assert_summary_describes_active_work(summary);
        let next = captured[index + 1..]
            .iter()
            .find(|body| !is_summary(body))
            .expect("next task HTTP request");
        assert_complete_task(next, task);
        assert_generated_summary_installed(next);
    }
    let first_summary_index = summaries[0].0;
    assert_old_continuity_budget_exceeded(&captured[first_summary_index - 1]);
}

struct SavedArchive {
    path: Option<PathBuf>,
}

impl SavedArchive {
    /// Capture the durable archive path and assert the checkpoint retains the
    /// complete task.
    fn from_session(agent: &ZedAgent, session_id: &acp::SessionId, task: &str) -> Self {
        let session = agent
            .session_handle(session_id)
            .expect("session lookup")
            .expect("checkpointed session");
        let path = session
            .data
            .lock()
            .expect("session data")
            .archive
            .as_ref()
            .expect("durable archive")
            .path()
            .to_path_buf();
        let archive = Self { path: Some(path.clone()) };
        let checkpoint: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("checkpoint bytes")).expect("checkpoint JSON");
        assert!(
            checkpoint["messages"]
                .as_array()
                .expect("checkpoint messages")
                .iter()
                .any(|message| message["content"] == task)
        );
        archive
    }

    /// Remove the archive now, disarming the drop guard.
    fn remove(mut self) {
        let path = self.path.take().expect("saved archive path");
        std::fs::remove_file(path).expect("remove test archive");
    }
}

impl Drop for SavedArchive {
    /// Best-effort cleanup of the archive when the test does not remove it.
    fn drop(&mut self) {
        if let Some(path) = self.path.as_ref() {
            drop(std::fs::remove_file(path));
        }
    }
}

/// Assert the first request after reload carries both the original task and
/// the steering message.
fn assert_resumed_request(captured: &[Value], task: &str) {
    let resumed_request = captured.iter().find(|body| !is_summary(body)).expect("resumed HTTP request");
    assert_complete_task(resumed_request, task);
    assert_complete_task(resumed_request, STEERING);
}

/// End-to-end acceptance: repeated automatic compaction and a checkpoint
/// reload must preserve the complete original task and the steering message.
#[tokio::test]
#[ignore = "requires VidaiMock 0.3.1 or 0.4.0; exercises real ACP, HTTP, automatic compaction and session/load"]
async fn vidaimock_preserves_complete_task_across_repeated_auto_compaction_and_reload() {
    let _provider_guard = PROMPT_PROVIDER_TEST_LOCK.lock().await;
    let scenario = VidaiCompactionScenario::start().await;
    let task = original_task();
    let agent = configured_agent(scenario.workspace.path(), &scenario.provider).await;
    let (session_id, notifications) =
        run_wire_turn(Arc::clone(&agent), scenario.workspace.path().to_path_buf(), task.clone(), None).await;

    assert_completed_reads(&notifications);
    assert_completed_compactions(&notifications);
    assert_compaction_wire_requests(&scenario.requests.lock().expect("HTTP requests").clone(), &task);
    let archive = SavedArchive::from_session(&agent, &session_id, &task);
    drop(agent);

    let fresh_agent = configured_agent(scenario.workspace.path(), &scenario.provider).await;
    assert!(fresh_agent.sessions.lock().expect("fresh sessions").is_empty());
    let captured_before_reload = scenario.requests.lock().expect("HTTP requests").len();
    drop(
        run_wire_turn(fresh_agent, scenario.workspace.path().to_path_buf(), STEERING.to_string(), Some(session_id))
            .await,
    );
    assert_resumed_request(&scenario.requests.lock().expect("HTTP requests")[captured_before_reload..], &task);
    archive.remove();
    scenario.proxy.finish().await;
}
