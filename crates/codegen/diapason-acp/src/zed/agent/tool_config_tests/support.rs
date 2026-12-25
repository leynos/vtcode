//! Shared setup helpers for Zed ACP tool configuration tests.
use super::super::{ZedAgent, ZedAgentSetup};
use crate::zed::agent::test_support::NoOpWorkspaceTrustSynchronizer;
use crate::zed::helpers::PrimaryAgentCatalogue;
use diapason_config::auth::AuthCredentialsStoreMode;
use diapason_config::{SubagentDiscoveryInput, discover_subagents};
use diapason_core::config::core::PromptCachingConfig;
use diapason_core::config::types::{
    AgentConfig as CoreAgentConfig, ModelSelectionSource, ReasoningEffortLevel, UiSurfacePreference,
};
use diapason_core::config::{AgentClientProtocolZedConfig, CommandsConfig, DiapasonConfig, ToolsConfig};
use diapason_core::core::agent::snapshots::{DEFAULT_CHECKPOINTS_ENABLED, DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_SNAPSHOTS};
use diapason_core::llm::provider::ToolDefinition;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub(super) async fn build_agent(workspace: &Path) -> ZedAgent {
    build_agent_with_tools_config(workspace, ToolsConfig::default()).await
}

pub(super) async fn build_agent_with_tools_config(workspace: &Path, tools_config: ToolsConfig) -> ZedAgent {
    build_agent_with_config(workspace, tools_config, None).await
}

pub(super) async fn build_agent_with_config(
    workspace: &Path,
    tools_config: ToolsConfig,
    vt_cfg: Option<&DiapasonConfig>,
) -> ZedAgent {
    let core_config = core_agent_config(workspace);

    let mut zed_config = AgentClientProtocolZedConfig::default();
    zed_config.tools.list_files = true;
    zed_config.tools.read_file = false;

    let mut discovery_input = SubagentDiscoveryInput::new(workspace.to_path_buf());
    discovery_input.include_user_agents = false;
    let discovered = discover_subagents(&discovery_input).expect("discover primary agents");
    let primary_agents = PrimaryAgentCatalogue::from_specs_with_default(&discovered.effective, "duck");

    Box::pin(ZedAgent::new(ZedAgentSetup {
        config: core_config,
        credential_storage_mode: AuthCredentialsStoreMode::default(),
        zed_config,
        tools_config,
        commands_config: CommandsConfig::default(),
        custom_providers: &[],
        provider_timeouts: diapason_config::TimeoutsConfig::default(),
        system_prompt: String::new(),
        title: Some("Zed".to_string()),
        primary_agents,
        skip_confirmations: false,
        vt_config: vt_cfg,
        audit_logger: None,
        workspace_trust_synchronizer: Arc::new(NoOpWorkspaceTrustSynchronizer),
        user_store: None,
    }))
    .await
    .expect("build test ACP agent")
}

pub(super) fn core_agent_config(workspace: &Path) -> CoreAgentConfig {
    CoreAgentConfig {
        model: "test-model".to_string(),
        api_key: String::new(),
        provider: "test-provider".to_string(),
        api_key_env: "TEST_API_KEY".to_string(),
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
    }
}

pub(super) fn definition_names(definitions: Vec<ToolDefinition>) -> Vec<String> {
    definitions
        .into_iter()
        .map(|definition| definition.function_name().to_string())
        .collect()
}
