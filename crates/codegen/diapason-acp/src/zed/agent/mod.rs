//! Builds the Zed ACP agent state and shared session services used by request handlers.
use crate::acp;
use crate::audit::AcpAuditLogger;
use crate::permissions::AcpPermissionPrompter;
use crate::tooling::AcpToolRegistry;
use crate::zed::connection::ConnectionHandle;
use crate::zed::provider_runtime::ProviderRuntimeRegistry;
use anyhow::Context;
use diapason_config::TimeoutsConfig;
use diapason_config::auth::AuthCredentialsStoreMode;
use diapason_config::core::CustomProviderConfig;
use diapason_core::config::types::AgentConfig as CoreAgentConfig;
use diapason_core::config::{AgentClientProtocolZedConfig, CommandsConfig, DiapasonConfig, ToolsConfig};
use diapason_core::core::threads::ThreadManager;
use diapason_core::hooks::HookMessage;
use diapason_core::subagents::SubagentController;
use diapason_core::tools::file_ops::FileOpsTool;
use diapason_core::tools::registry::ToolRegistry as CoreToolRegistry;
use hashbrown::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::helpers::PrimaryAgentCatalogue;
use super::types::SessionHandle;
use crate::zed::constants::SESSION_WORKSPACE_RUNTIME_UNAVAILABLE_FAILURE;

mod optional_setup;
mod publication_clock;
mod redaction;
mod session_workspace;
use optional_setup::{
    AcpMcpClientAttacher, AcpSubagentControllerAttacher, AcpSubagentControllerSetup, DefaultAcpMcpClientAttacher,
    DefaultAcpSubagentControllerAttacher, OptionalSetupFailure, OptionalSetupOutcome, OptionalWorkspaceSetupOutcomes,
    configure_acp_tool_call_limits, effective_acp_mcp_config, effective_acp_subagent_concurrency,
    report_optional_workspace_setup_outcomes,
};
pub(super) use session_workspace::{SessionWorkspaceLease, SessionWorkspaceRuntime};
use session_workspace::{
    SessionWorkspaceRuntimeConfig, WorkspaceRuntimeCache, WorkspaceSetupPorts, build_launch_workspace_runtime,
};

fn warn_hook_message(hook_event: &'static str, message: &HookMessage) {
    tracing::warn!(
        hook_event,
        level = ?message.level,
        message_bytes = message.text.len(),
        "ACP hook emitted a message"
    );
}

fn warn_hook_block_reason(hook_event: &'static str, reason: &str) {
    tracing::warn!(hook_event, reason_bytes = reason.len(), "ACP hook blocked an operation");
}

/// Record a suppressed ACP failure with fixed fields only.
///
/// ACP clients only ever see the closed-set `operation`/`error_category`
/// reason codes, because the underlying error may embed workspace paths,
/// provider payloads, hook text, archive contents, transport URLs, secrets or
/// personal data. Those values are untrusted, and no redaction of free text can
/// be shown to remove all of them, so the error's rendering is never written to
/// a log at any level. Operators get the fixed operation and category, the size
/// of the outer message, and a bounded digest that groups repeated identical
/// failures without retaining their content.
fn log_suppressed_error(error: &impl std::fmt::Display, operation: &'static str, error_category: &'static str) {
    let detail = format!("{error:#}");
    tracing::debug!(
        operation,
        error_category,
        error_bytes = error.to_string().len(),
        detail_correlation = %redaction::detail_correlation(&detail),
        "Suppressed ACP failure"
    );
}

fn warn_workspace_mcp_shutdown_failure(error: &anyhow::Error) {
    let error_chain_depth = error.chain().count();
    tracing::warn!(
        error_category = "mcp_client_shutdown",
        error_chain_depth,
        "Failed to shut down ACP workspace MCP client"
    );
}

/// Record why a session's workspace runtime could not be read and return a
/// fixed client-facing failure.
///
/// `SessionHandle::workspace_runtime` fails only when the session data lock is
/// poisoned. Its context names the runtime operation and its sources may embed
/// workload detail, so the log carries the chain depth only while the chain
/// itself stays at the `debug` level used for suppressed ACP failures.
fn report_session_runtime_failure(error: &anyhow::Error) -> String {
    log_suppressed_error(error, "session_workspace_runtime_read", "session_lock_unavailable");
    tracing::warn!(
        operation = "session_workspace_runtime_read",
        component = "session_workspace_runtime",
        outcome = "failed",
        error_category = "session_lock_unavailable",
        error_chain_depth = error.chain().count(),
        "Failed to read the ACP session workspace runtime"
    );
    SESSION_WORKSPACE_RUNTIME_UNAVAILABLE_FAILURE.to_string()
}

mod compaction;
pub(crate) mod handlers;
mod lody;
mod lody_activity;
mod lody_management;
mod lody_notice;
mod lody_rate_limits;
#[cfg(test)]
mod lody_tests;
mod lody_usage;
mod prompt;
mod provider_telemetry;
mod read_certification;
mod serialized_size;
mod session_state;
mod task_lifecycle;
mod task_progress;
#[cfg(test)]
mod test_log_capture;
#[cfg(test)]
#[path = "test_setters.rs"]
mod test_setters;
#[cfg(test)]
pub(crate) mod test_support;
mod tool_config;
#[cfg(test)]
mod tool_config_tests;
mod tool_execution;
mod tool_execution_local;
mod tool_execution_output;
mod tool_recovery;
mod updates;

#[cfg(test)]
#[path = "acp_logging_tests.rs"]
mod acp_logging_tests;

/// SACP-style agent bridge. `Send + Sync` so it can be moved into SACP
/// `cx.spawn` tasks and held inside the global connection registry.
pub(crate) struct ZedAgent {
    config: CoreAgentConfig,
    credential_storage_mode: AuthCredentialsStoreMode,
    system_prompt: String,
    sessions: Arc<Mutex<HashMap<acp::SessionId, SessionHandle>>>,
    /// Serializes archive attach/repair for each session independently.
    resume_locks: Mutex<HashMap<acp::SessionId, Arc<tokio::sync::Mutex<()>>>>,
    next_session_id: AtomicU64,
    acp_tool_registry: Arc<AcpToolRegistry>,
    permission_prompter: Arc<dyn AcpPermissionPrompter + Send + Sync>,
    local_tool_registry: CoreToolRegistry,
    file_ops_tool: Option<FileOpsTool>,
    thread_manager: ThreadManager,
    client_capabilities: Arc<Mutex<Option<acp::ClientCapabilities>>>,
    client: Arc<Mutex<Option<Arc<ConnectionHandle>>>>,
    title: Option<String>,
    primary_agents: PrimaryAgentCatalogue,
    tool_loop_limit: usize,
    tool_call_delay: Option<Duration>,
    provider_runtime: ProviderRuntimeRegistry,
    provider_timeouts: TimeoutsConfig,
    vt_config: Option<Box<DiapasonConfig>>,
    audit_logger: Option<Arc<AcpAuditLogger>>,
    workspace_runtime_config: SessionWorkspaceRuntimeConfig,
    workspace_setup_ports: WorkspaceSetupPorts,
    workspace_policy: super::AcpWorkspacePolicy,
    launch_workspace_runtime: Arc<SessionWorkspaceRuntime>,
    workspace_runtimes: tokio::sync::Mutex<WorkspaceRuntimeCache<SessionWorkspaceRuntime>>,
    workspace_trust_synchronizer: crate::workspace::SharedWorkspaceTrustSynchronizer,
    /// Recorder for provider rate-limit notice publication outcomes.
    notice_recorder: Arc<dyn crate::metrics::PublicationRecorder>,
    /// Recorder for compaction activity-update publication outcomes.
    compaction_update_recorder: Arc<dyn crate::metrics::PublicationRecorder>,
    /// Recorder for automatic compaction outcomes.
    compaction_recorder: Arc<dyn crate::metrics::CompactionRecorder>,
    /// Identity and clock source for published compaction activities.
    compaction_activity_source: Arc<dyn compaction::CompactionActivitySource>,
    /// Identity source for each prompt's cumulative Lody usage scope.
    usage_scope_source: Arc<dyn lody_usage::UsageScopeSource>,
    /// Clock source for the duration of an ACP publication send.
    publication_clock: Arc<dyn publication_clock::PublicationClock>,
}

pub(crate) struct ZedAgentSetup<'a> {
    pub(crate) config: CoreAgentConfig,
    pub(crate) credential_storage_mode: AuthCredentialsStoreMode,
    pub(crate) zed_config: AgentClientProtocolZedConfig,
    pub(crate) tools_config: ToolsConfig,
    pub(crate) commands_config: CommandsConfig,
    pub(crate) custom_providers: &'a [CustomProviderConfig],
    pub(crate) provider_timeouts: TimeoutsConfig,
    pub(crate) system_prompt: String,
    pub(crate) title: Option<String>,
    pub(crate) primary_agents: PrimaryAgentCatalogue,
    pub(crate) skip_confirmations: bool,
    pub(crate) vt_config: Option<&'a DiapasonConfig>,
    pub(crate) audit_logger: Option<Arc<AcpAuditLogger>>,
    /// Records trust for each session workspace.
    ///
    /// The caller must choose one: the default implementation writes to the
    /// `config.toml` of its store, which for a launch is the user's own.
    pub(crate) workspace_trust_synchronizer: crate::workspace::SharedWorkspaceTrustSynchronizer,
    /// Store that holds lifecycle-hook approvals. `None` restores no approval,
    /// so workspace hooks stay gated.
    pub(crate) user_store: Option<diapason_core::utils::dot_config::DotManager>,
}

impl ZedAgent {
    pub(crate) async fn new(mut setup: ZedAgentSetup<'_>) -> anyhow::Result<Self> {
        if let Ok(workspace_root) = diapason_commons::canonicalize(&setup.config.workspace) {
            setup.config.workspace = workspace_root;
        }
        let tool_loop_limit = setup.tools_config.max_tool_loops;
        let tool_call_delay = setup.tools_config.tool_call_delay();
        let workspace_runtime_config = SessionWorkspaceRuntimeConfig {
            zed_config: setup.zed_config.clone(),
            tools_config: setup.tools_config.clone(),
            commands_config: setup.commands_config.clone(),
            custom_providers: setup.custom_providers.to_vec(),
            skip_confirmations: setup.skip_confirmations,
            user_store: setup.user_store.clone(),
        };
        let workspace_policy =
            super::AcpWorkspacePolicy::new(&setup.config.workspace, &setup.zed_config.allowed_workspace_roots)
                .await
                .context("building ACP allowed-workspace policy")?;
        let launch_setup_ports = WorkspaceSetupPorts::default();
        let launch_runtime = Arc::new(build_launch_workspace_runtime(&setup, &launch_setup_ports).await?);
        let provider_metrics = launch_runtime.local_tool_registry.metrics_collector();
        // Every session workspace registry shares the launch registry's
        // collector, which is the agent-wide recovery snapshot.
        let workspace_setup_ports = launch_setup_ports.with_metrics(Arc::clone(&provider_metrics));
        let mut workspace_runtimes = WorkspaceRuntimeCache::new(Arc::clone(&provider_metrics));
        if let Ok(canonical_workspace) = diapason_commons::canonicalize(&launch_runtime.workspace_root) {
            workspace_runtimes.remember_runtime(canonical_workspace, &launch_runtime);
        }
        Ok(Self {
            config: setup.config,
            credential_storage_mode: setup.credential_storage_mode,
            system_prompt: setup.system_prompt,
            sessions: Arc::new(Mutex::new(HashMap::with_capacity(10))),
            resume_locks: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(0),
            acp_tool_registry: Arc::clone(&launch_runtime.acp_tool_registry),
            permission_prompter: Arc::clone(&launch_runtime.permission_prompter),
            local_tool_registry: launch_runtime.local_tool_registry.clone(),
            file_ops_tool: launch_runtime.file_ops_tool.clone(),
            thread_manager: ThreadManager::new(),
            client_capabilities: Arc::new(Mutex::new(None)),
            client: Arc::new(Mutex::new(None)),
            title: setup.title,
            primary_agents: setup.primary_agents,
            tool_loop_limit,
            tool_call_delay,
            provider_runtime: ProviderRuntimeRegistry::new(
                setup.custom_providers,
                &setup.provider_timeouts,
                provider_metrics,
            ),
            provider_timeouts: setup.provider_timeouts,
            vt_config: setup.vt_config.cloned().map(Box::new),
            audit_logger: setup.audit_logger,
            workspace_runtime_config,
            workspace_setup_ports,
            workspace_policy,
            launch_workspace_runtime: Arc::clone(&launch_runtime),
            workspace_runtimes: tokio::sync::Mutex::new(workspace_runtimes),
            workspace_trust_synchronizer: setup.workspace_trust_synchronizer,
            notice_recorder: crate::metrics::notice_recorder(),
            compaction_update_recorder: crate::metrics::compaction_update_recorder(),
            compaction_recorder: crate::metrics::compaction_recorder(),
            compaction_activity_source: compaction::compaction_activity_source(),
            usage_scope_source: lody_usage::usage_scope_source(),
            publication_clock: publication_clock::publication_clock(),
        })
    }

    /// Metrics collector that receives bounded ACP recovery counters.
    ///
    /// Recovery events are agent-scoped rather than workspace-scoped, so a
    /// session that never opened a workspace runtime still reports them.
    pub(super) fn recovery_metrics(&self) -> Arc<diapason_core::metrics::MetricsCollector> {
        self.local_tool_registry.metrics_collector()
    }

    /// Return the per-session archive attach/repair lock, creating it on first use.
    ///
    /// The map guard is dropped before the caller awaits the returned lock, so
    /// no [`std::sync::MutexGuard`] is ever held across an await.
    fn resume_lock(&self, session_id: &acp::SessionId) -> anyhow::Result<Arc<tokio::sync::Mutex<()>>> {
        let mut locks = self
            .resume_locks
            .lock()
            .map_err(|error| crate::zed::types::lock_poison_error("acquiring ACP session resume lock", error))?;
        Ok(Arc::clone(
            locks
                .entry(session_id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        ))
    }

    fn session_subagent_controller(&self, session: &SessionHandle) -> anyhow::Result<Option<Arc<SubagentController>>> {
        let workspace_runtime = session
            .workspace_runtime()
            .context("reading ACP session workspace runtime for subagent controller")?;
        Ok(match workspace_runtime {
            Some(_) => session
                .data
                .lock()
                .map_err(|error| super::types::lock_poison_error("reading session subagent controller", error))?
                .subagent_controller
                .clone(),
            None => self.local_tool_registry.subagent_controller(),
        })
    }

    /// Attach the live SACP `cx` handle. Called once after the SACP
    /// connection has been opened.
    pub(crate) fn attach_client(&self, client: Arc<ConnectionHandle>) {
        if let Ok(mut guard) = self.client.lock() {
            *guard = Some(client);
        }
    }

    /// Borrow the SACP `cx` handle, if one is attached.
    fn client(&self) -> Option<Arc<ConnectionHandle>> {
        self.client.lock().unwrap_or_else(|e| e.into_inner()).as_ref().cloned()
    }

    /// Optional human-readable title used during `initialize`.
    fn title(&self) -> Option<String> {
        self.title.clone()
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::{configure_acp_tool_call_limits, effective_acp_mcp_config, effective_acp_subagent_concurrency};
    use diapason_config::mcp::{McpProviderConfig, McpStdioServerConfig, McpTransportConfig};
    use diapason_core::config::DiapasonConfig;
    use diapason_core::tools::ToolRegistry;
    use std::path::PathBuf;

    #[test]
    fn provider_limit_reserves_one_request_for_the_parent() {
        assert_eq!(effective_acp_subagent_concurrency(3, Some(3)), Some(2));
        assert_eq!(effective_acp_subagent_concurrency(3, Some(6)), Some(3));
        assert_eq!(effective_acp_subagent_concurrency(3, None), Some(3));
    }

    #[test]
    fn single_request_provider_capacity_disables_acp_subagents() {
        assert_eq!(effective_acp_subagent_concurrency(3, Some(1)), None);
    }

    #[tokio::test]
    async fn acp_applies_unlimited_harness_tool_call_budgets() {
        let registry = ToolRegistry::new(PathBuf::from("/tmp/diapason-acp-tool-limit-test")).await;
        let mut config = DiapasonConfig::default();
        config.agent.harness.max_tool_calls_per_turn = 0;
        config.agent.harness.max_tool_calls_per_session = Some(0);

        configure_acp_tool_call_limits(&registry, Some(&config));

        assert_eq!(registry.safety_gateway().max_per_session(), 0);
    }

    #[test]
    fn acp_mcp_config_preserves_configured_and_plugin_providers() {
        let mut config = DiapasonConfig::default();
        config.mcp.providers.push(McpProviderConfig {
            name: "configured".to_string(),
            transport: McpTransportConfig::Stdio(McpStdioServerConfig::default()),
            ..McpProviderConfig::default()
        });
        let plugin = McpProviderConfig {
            name: "plugin".to_string(),
            transport: McpTransportConfig::Stdio(McpStdioServerConfig::default()),
            ..McpProviderConfig::default()
        };

        let effective = effective_acp_mcp_config(&config, [plugin]);
        let names = effective
            .providers
            .iter()
            .map(|provider| provider.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["configured", "plugin"]);
    }
}
