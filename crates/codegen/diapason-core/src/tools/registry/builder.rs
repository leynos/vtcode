//! ToolRegistry construction helpers.

use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::RwLock;

use parking_lot::Mutex;

use crate::config::{PersistentMemoryConfig, PtyConfig};
use crate::core::memory_pool::MemoryPool;
use crate::tool_policy::ToolPolicyManager;
use crate::tools::handlers::PlanningWorkflowState;
use crate::tools::output_spooler::{SpoolerConfig, ToolOutputSpooler};
use crate::tools::safety_gateway::SafetyGateway;
use diapason_config::DynamicContextConfig;
use diapason_config::loader::ConfigManager;

use super::ToolRegistry;
use super::assembly::ToolAssembly;
use super::circuit_breaker;
use super::distributed::ToolConfigSnapshot;
use super::execution_history::ToolExecutionHistory;
use super::harness::HarnessContext;
use super::inventory::ToolInventory;
use super::pack::register_builtin_packs;
use super::policy::ToolPolicyGateway;
use super::pty;
use super::resiliency::ResiliencyContext;
use super::shell_policy::ShellPolicyChecker;
use super::timeout::ToolTimeoutPolicy;

fn spooler_config_from_dynamic_context(config: &DynamicContextConfig) -> SpoolerConfig {
    SpoolerConfig {
        enabled: config.enabled,
        threshold_bytes: config.tool_output_threshold,
        max_files: config.max_spooled_files,
        max_age_secs: config.spool_max_age_secs,
        include_file_reference: true,
    }
}

#[derive(Debug, Default)]
struct WorkspaceToolConfig {
    tool: ToolConfigSnapshot,
    spooler: SpoolerConfig,
    persistent_memory: PersistentMemoryConfig,
    persistent_memory_enabled: bool,
}

/// Load the config needed by tool registration in one parse. Falls back to
/// defaults on any load/parse error so a malformed config never blocks tool
/// registration.
fn load_workspace_tool_config(workspace_root: &Path) -> WorkspaceToolConfig {
    match ConfigManager::load_from_workspace(workspace_root) {
        Ok(manager) => {
            let config = manager.config();
            let persistent_memory_enabled = config.persistent_memory_enabled();
            let mut persistent_memory = config.agent.persistent_memory.clone();
            persistent_memory.enabled = persistent_memory_enabled;
            WorkspaceToolConfig {
                tool: ToolConfigSnapshot {
                    web_search: config.tools.web_search.clone(),
                    web_fetch: config.tools.web_fetch.clone(),
                },
                spooler: spooler_config_from_dynamic_context(&config.context.dynamic),
                persistent_memory,
                persistent_memory_enabled,
            }
        }
        Err(err) => {
            tracing::warn!(
                workspace = %workspace_root.display(),
                error = %err,
                "Failed to load workspace config for tool registry; using defaults"
            );
            WorkspaceToolConfig::default()
        }
    }
}

impl ToolRegistry {
    pub fn new(workspace_root: PathBuf) -> impl Future<Output = Self> {
        Self::build(workspace_root, PtyConfig::default())
    }

    pub fn new_with_config(workspace_root: PathBuf, pty_config: PtyConfig) -> impl Future<Output = Self> {
        Self::build(workspace_root, pty_config)
    }

    /// Build a registry for offline metadata without creating a workspace policy file.
    pub fn new_for_schema(workspace_root: PathBuf) -> impl Future<Output = Self> {
        Self::build_with_policy(workspace_root, PtyConfig::default(), None, false)
    }

    pub fn new_with_custom_policy(
        workspace_root: PathBuf,
        policy_manager: ToolPolicyManager,
    ) -> impl Future<Output = Self> {
        Self::build_with_policy(workspace_root, PtyConfig::default(), Some(policy_manager), true)
    }

    pub fn new_with_custom_policy_and_config(
        workspace_root: PathBuf,
        pty_config: PtyConfig,
        policy_manager: ToolPolicyManager,
    ) -> impl Future<Output = Self> {
        Self::build_with_policy(workspace_root, pty_config, Some(policy_manager), true)
    }

    async fn build(workspace_root: PathBuf, pty_config: PtyConfig) -> Self {
        Self::build_with_policy(workspace_root, pty_config, None, true).await
    }

    /// Build the registry with an optional policy manager and policy initialization.
    async fn build_with_policy(
        workspace_root: PathBuf,
        pty_config: PtyConfig,
        policy_manager: Option<ToolPolicyManager>,
        initialize_policy: bool,
    ) -> Self {
        // Load the user-config snapshot *before* constructing the inventory so
        // `WebFetchTool`/`WebSearchTool` are built with the user's allow/block
        // lists, cooldown, and session cap rather than defaulting out. The
        // snapshot is passed explicitly to active packs; parse the workspace
        // config once because both the web tools and output spooler consume it.
        let config_workspace = workspace_root.clone();
        let workspace_config =
            match tokio::task::spawn_blocking(move || load_workspace_tool_config(&config_workspace)).await {
                Ok(config) => config,
                Err(error) => {
                    tracing::warn!(%error, "Workspace tool config task panicked; using defaults");
                    WorkspaceToolConfig::default()
                }
            };
        let WorkspaceToolConfig {
            tool: tool_config,
            spooler: spooler_config,
            persistent_memory: persistent_memory_config,
            persistent_memory_enabled,
        } = workspace_config;
        let edited_file_monitor = Arc::new(crate::tools::edited_file_monitor::EditedFileMonitor::new());
        let inventory = ToolInventory::new(workspace_root.clone(), Arc::clone(&edited_file_monitor));
        // `MetricsCollector::new` is the composition boundary that installs the
        // concrete provider admission *and* Responses sources, so this path —
        // behind every `ToolRegistry` variant, and the collector ACP exposes as
        // `recovery_metrics()` — samples the live process-wide counters rather
        // than an inert substitute. Using the admission-only test constructor
        // here previously left the Responses counters permanently zeroed.
        let metrics = Arc::new(crate::metrics::MetricsCollector::new());
        let planning_workflow_state = PlanningWorkflowState::new(workspace_root.clone()).with_metrics(metrics.clone());

        register_builtin_packs(&inventory, &planning_workflow_state, &tool_config).await;

        let pty_sessions = pty::PtySessionManager::new(workspace_root.clone(), pty_config);
        let safety_gateway = SafetyGateway::default().with_pty_manager(pty_sessions.manager().clone());
        let exec_sessions =
            crate::tools::exec_session::ExecSessionManager::new(workspace_root.clone(), pty_sessions.clone());

        let policy_gateway = match (policy_manager, initialize_policy) {
            (Some(pm), _) => ToolPolicyGateway::with_policy_manager(pm),
            (None, true) => ToolPolicyGateway::new(&workspace_root).await,
            (None, false) => ToolPolicyGateway::without_persistence(),
        };

        let optimization_config = diapason_config::OptimizationConfig::default();
        let hot_cache_size = std::num::NonZeroUsize::new(optimization_config.tool_registry.hot_cache_size)
            .unwrap_or(std::num::NonZeroUsize::MIN);
        let output_spooler = Arc::new(ToolOutputSpooler::with_config(&workspace_root, spooler_config));

        // Pre-allocate FxHashMaps with expected capacity for typical MCP tool sets.
        // Most sessions register 10-50 MCP tools; start with room for 32 to
        // avoid rehashing during initial discovery without wasting memory.
        let mcp_tool_index = rustc_hash::FxHashMap::with_capacity_and_hasher(32, rustc_hash::FxBuildHasher);
        let mcp_reverse_index = rustc_hash::FxHashMap::with_capacity_and_hasher(32, rustc_hash::FxBuildHasher);

        let registry = Self {
            inventory,
            persistent_memory_config: Arc::new(persistent_memory_config),
            persistent_memory_enabled,
            edited_file_monitor,
            no_op_patch_guard: Arc::new(Mutex::new(super::patch_guard::NoOpPatchGuard::default())),
            patch_failure_guard: Arc::new(Mutex::new(super::patch_failure_guard::PatchFailureGuard::default())),
            policy_gateway: Arc::new(policy_gateway),
            pty_sessions,
            exec_sessions,
            mcp_client: Arc::new(parking_lot::RwLock::new(None)),
            mcp_tool_index: Arc::new(tokio::sync::RwLock::new(mcp_tool_index)),
            mcp_reverse_index: Arc::new(tokio::sync::RwLock::new(mcp_reverse_index)),
            timeout_policy: Arc::new(parking_lot::RwLock::new(ToolTimeoutPolicy::default())),
            execution_history: ToolExecutionHistory::with_workspace_root(100, workspace_root.clone()),
            harness_context: HarnessContext::default(),
            resiliency: Arc::new(Mutex::new(ResiliencyContext::default())),
            mcp_circuit_breaker: Arc::new(circuit_breaker::McpCircuitBreaker::with_metrics(metrics.clone())),
            shared_circuit_breaker: Arc::new(RwLock::new(None)),
            initialized: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            tool_call_counter: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pty_poll_counter: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            metrics,
            shell_policy: Arc::new(RwLock::new(ShellPolicyChecker::new())),
            runtime_sandbox_config: Arc::new(RwLock::new(super::sandbox_facade::runtime_sandbox_config_default())),
            agent_type: Arc::new(RwLock::new("unknown".to_owned())),
            cached_available_tools: Arc::new(parking_lot::RwLock::new(None)),
            active_tool_profile: Arc::new(RwLock::new(crate::config::ToolProfile::default())),
            progress_callback: Arc::new(RwLock::new(None)),
            active_pty_sessions: Arc::new(RwLock::new(None)),

            memory_pool: Arc::new(MemoryPool::from_config(&optimization_config.memory_pool)),
            hot_tool_cache: Arc::new(parking_lot::RwLock::new(lru::LruCache::new(hot_cache_size))),
            optimization_config,
            middleware: crate::tools::tool_middleware::MiddlewareChain::new(),

            output_spooler,

            planning_workflow_state,
            planning_mode_policy_overrides: Arc::new(parking_lot::RwLock::new(None)),
            safety_gateway: Arc::new(safety_gateway),
            cgp_runtime_mode: Arc::new(RwLock::new(None)),
            tool_assembly: Arc::new(RwLock::new(ToolAssembly::empty())),
            tool_catalogue_state: Arc::new(super::tool_catalogue_facade::SessionToolCatalogueState::new()),
            subagent_controller: Arc::new(RwLock::new(None)),
            session_scheduler: Arc::new(tokio::sync::Mutex::new(crate::scheduler::SessionScheduler::new())),
            session_model_tools: Arc::new(RwLock::new(None)),
            self_ref: Arc::new(RwLock::new(None)),
        };

        registry.rebuild_tool_assembly().await;
        registry.sync_policy_catalogue().await;
        registry.initialize_resiliency_trackers();
        registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn tool_registry_uses_workspace_dynamic_context_for_output_spooler() {
        let temp = tempdir().unwrap();
        std::fs::write(
            temp.path().join("config.toml"),
            r#"[context.dynamic]
enabled = true
tool_output_threshold = 4096
max_spooled_files = 7
spool_max_age_secs = 12

[workspace]
use_root_config = true
"#,
        )
        .unwrap();

        let registry = ToolRegistry::new(temp.path().to_path_buf()).await;
        let config = registry.output_spooler().config();

        assert!(config.enabled);
        assert_eq!(config.threshold_bytes, 4096);
        assert_eq!(config.max_files, 7);
        assert_eq!(config.max_age_secs, 12);
    }

    #[tokio::test]
    async fn tool_registry_falls_back_to_default_spooler_config_on_invalid_workspace_config() {
        let temp = tempdir().unwrap();
        std::fs::write(
            temp.path().join("config.toml"),
            r#"[context.dynamic]
tool_output_threshold = "oops"
"#,
        )
        .unwrap();

        let registry = ToolRegistry::new(temp.path().to_path_buf()).await;
        let config = registry.output_spooler().config();

        assert!(config.enabled);
        assert_eq!(config.threshold_bytes, DynamicContextConfig::default().tool_output_threshold);
        assert_eq!(config.max_files, SpoolerConfig::default().max_files);
        assert_eq!(config.max_age_secs, SpoolerConfig::default().max_age_secs);
    }

    #[tokio::test]
    async fn tool_registry_captures_effective_memory_config() {
        let temp = tempdir().expect("workspace");
        std::fs::write(
            temp.path().join("config.toml"),
            "[features]\nmemories = true\n\n[agent.persistent_memory]\nenabled = true\n\n[workspace]\nuse_root_config = true\n",
        )
        .expect("workspace config");

        let snapshot = load_workspace_tool_config(temp.path());
        assert!(snapshot.persistent_memory_enabled);
        assert!(snapshot.persistent_memory.enabled);

        let registry = ToolRegistry::new(temp.path().to_path_buf()).await;
        assert!(registry.persistent_memory_enabled);
        assert!(registry.persistent_memory_config.enabled);
    }

    #[tokio::test]
    async fn schema_registry_does_not_create_workspace_policy() {
        let temp = tempdir().expect("workspace");

        let _registry = ToolRegistry::new_for_schema(temp.path().to_path_buf()).await;

        assert!(!temp.path().join(diapason_commons::workspace_dir_name()).exists());
    }

    /// Production composition must install the live provider admission source,
    /// not an inert one. The registry is the single construction path for every
    /// production collector, so its admission sample must track the real
    /// process-wide provider counters.
    #[tokio::test]
    async fn registry_metrics_sample_the_live_provider_admission_counters() {
        let temp = tempdir().expect("workspace");
        let registry = ToolRegistry::new(temp.path().to_path_buf()).await;
        let collector = registry.metrics_collector();

        let expected = diapason_llm::providers::custom_provider_admission_metrics();
        let exported = collector.get_provider_request_metrics();

        assert_eq!(
            exported.custom_provider_queue_depth, expected.queue_depth,
            "the registry collector must sample the live provider queue depth"
        );
        assert_eq!(
            exported.custom_provider_in_flight, expected.in_flight,
            "the registry collector must sample the live provider in-flight count"
        );
        assert_eq!(exported.custom_provider_queue_waits, expected.queue_waits);
        assert_eq!(exported.custom_provider_queue_wait_ms, expected.queue_wait_ms);
        assert_eq!(exported.custom_provider_queue_timeouts, expected.queue_timeouts);

        // A collector built through `new()` must agree with the registry's, which
        // proves neither path substitutes a permanently zero snapshot.
        let direct = crate::metrics::MetricsCollector::new().get_provider_request_metrics();
        assert_eq!(direct.custom_provider_queue_waits, exported.custom_provider_queue_waits);
    }

    /// The ACP agent emits its Responses counters from this registry collector
    /// (`ZedAgent::recovery_metrics`). A sample taken here must therefore carry
    /// a terminal outcome recorded through the production sink; the
    /// admission-only constructor would have exported zeros forever.
    #[tokio::test]
    #[serial_test::serial(responses_stream_counters)]
    async fn registry_metrics_sample_the_live_responses_stream_counters() {
        use diapason_llm::providers::shared::{
            ResponsesObservation, ResponsesStreamOutcome, ResponsesStreamPath, process_responses_recovery_telemetry,
            process_responses_telemetry, responses_stream_metrics, responses_websocket_metrics,
        };

        let temp = tempdir().expect("workspace");
        let registry = ToolRegistry::new(temp.path().to_path_buf()).await;
        let collector = registry.metrics_collector();
        let recovery_before = responses_websocket_metrics();
        let recovery_telemetry = process_responses_recovery_telemetry();

        let path = ResponsesStreamPath::Legacy;
        let outcome = ResponsesStreamOutcome::TransportFailure;
        let before = responses_total(&collector.get_responses_stream_metrics(), path, outcome);

        process_responses_telemetry().record(&ResponsesObservation {
            path,
            provider: "registry-live-probe".to_string(),
            outcome,
        });

        let after = responses_total(&collector.get_responses_stream_metrics(), path, outcome);
        assert!(after > before, "the registry collector must observe the recorded outcome");

        // The registry sample tracks the provider counters exactly, and the
        // WebSocket recovery values are the live ones rather than constants.
        let provider = responses_stream_metrics();
        let provider_total = provider
            .iter()
            .find(|metric| metric.path == path && metric.outcome == outcome)
            .map_or(0, |metric| metric.total);
        assert_eq!(after, provider_total, "registry sample must equal the live provider counter");

        // Trigger both recovery paths through the production sink, so the
        // registry assertions cannot pass on counters that are permanently
        // zero. Reading the live sample immediately afterwards keeps the
        // comparison robust against other tests in the same process.
        recovery_telemetry.replay_prohibited();
        recovery_telemetry.http_fallback();

        let exported = collector.get_responses_stream_metrics();
        let websocket = responses_websocket_metrics();
        assert!(
            exported.websocket_replay_prohibited_total > recovery_before.replay_prohibited_total,
            "the registry collector must observe the recorded replay prohibition"
        );
        assert!(
            exported.websocket_http_fallback_total > recovery_before.http_fallback_total,
            "the registry collector must observe the recorded HTTP fallback"
        );
        assert_eq!(
            exported.websocket_replay_prohibited_total, websocket.replay_prohibited_total,
            "registry must sample the live replay-prohibited counter"
        );
        assert_eq!(
            exported.websocket_http_fallback_total, websocket.http_fallback_total,
            "registry must sample the live HTTP fallback counter"
        );
    }

    /// Terminal count for one `(path, outcome)` pair, or zero when unrecorded.
    fn responses_total(
        metrics: &crate::metrics::ResponsesStreamMetrics,
        path: diapason_llm::providers::shared::ResponsesStreamPath,
        outcome: diapason_llm::providers::shared::ResponsesStreamOutcome,
    ) -> u64 {
        metrics
            .outcomes
            .iter()
            .find(|metric| metric.path == path.as_str() && metric.outcome == outcome.as_str())
            .map_or(0, |metric| metric.total)
    }
}
