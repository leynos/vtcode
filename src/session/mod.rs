//! Session selection and provider overrides for saved exec tasks.
pub(crate) mod primary;

use anyhow::{Context, Result};
use diapason_core::config::ReasoningEffortLevel;
use diapason_core::config::loader::DiapasonConfig;
use diapason_core::config::types::{AgentConfig as CoreAgentConfig, ModelSelectionSource};
use diapason_core::utils::session_archive::SessionArchiveMetadata;
/// Pin the requested archive before debug routing marks it as current.
/// A later lookup by recency would exclude the selection itself.
pub(crate) async fn latest_exec_id(
    args: &diapason_core::cli::args::Cli,
    workspace: &std::path::Path,
) -> Result<Option<String>> {
    use diapason_core::cli::args::{Commands, ExecSubcommand};
    use diapason_core::core::threads::{SessionQueryScope, list_recent_sessions_in_scope};
    let Some(Commands::Exec { command: Some(ExecSubcommand::Resume(resume)), .. }) = &args.command else {
        return Ok(None);
    };
    if !resume.last {
        return Ok(None);
    }
    anyhow::ensure!(
        resume.prompt.is_none(),
        "Exec resume --last accepts a single prompt argument. Quote multi-word prompts or pipe stdin."
    );
    let scope = if resume.all {
        SessionQueryScope::All
    } else {
        SessionQueryScope::CurrentWorkspace(workspace.to_path_buf())
    };
    let listing = list_recent_sessions_in_scope(1, &scope)
        .await?
        .into_iter()
        .next()
        .context("No archived exec sessions were found.")?;
    Ok(Some(listing.identifier()))
}

pub(crate) fn apply_runtime_overrides(vt_cfg: Option<&mut DiapasonConfig>, runtime_cfg: &CoreAgentConfig) {
    if let Some(cfg) = vt_cfg {
        cfg.agent.provider = runtime_cfg.provider.clone();
        cfg.agent.reasoning_effort = runtime_cfg.reasoning_effort;
        cfg.agent.theme = runtime_cfg.theme.clone();

        if matches!(runtime_cfg.model_source, ModelSelectionSource::CliOverride) {
            cfg.agent.default_model = runtime_cfg.model.clone();
        }
    }
}

pub(crate) fn apply_persisted_resume_metadata(
    runtime_cfg: &mut CoreAgentConfig,
    metadata: Option<&SessionArchiveMetadata>,
) {
    let Some(metadata) = metadata else {
        return;
    };

    if matches!(runtime_cfg.model_source, ModelSelectionSource::CliOverride) {
        return;
    }

    let persisted_model = metadata.model.trim();
    if persisted_model.is_empty() {
        return;
    }

    runtime_cfg.model = persisted_model.to_owned();
    if !metadata.provider.trim().is_empty() {
        runtime_cfg.provider = metadata.provider.clone();
    }
    if let Some(reasoning_effort) = ReasoningEffortLevel::parse(&metadata.reasoning_effort) {
        runtime_cfg.reasoning_effort = reasoning_effort;
    }
    runtime_cfg.model_source = ModelSelectionSource::CliOverride;
}

#[cfg(test)]
mod tests {
    use super::*;
    use diapason_core::config::core::PromptCachingConfig;
    use diapason_core::config::models::Provider;
    use diapason_core::config::types::{ReasoningEffortLevel, UiSurfacePreference};
    use diapason_core::core::agent::snapshots::{
        DEFAULT_CHECKPOINTS_ENABLED, DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_SNAPSHOTS,
    };
    use std::collections::BTreeMap;

    #[test]
    fn cli_model_override_updates_default_model() {
        const OVERRIDE_MODEL: &str = "override-model";

        let mut vt_cfg = DiapasonConfig::default();
        vt_cfg.agent.default_model = "config-model".to_string();

        // Cache the current directory to avoid repeated calls
        let current_dir = std::env::current_dir().unwrap();
        let runtime_cfg = CoreAgentConfig {
            model: OVERRIDE_MODEL.to_string(),
            api_key: String::new(),
            provider: "cli-provider".to_string(),
            api_key_env: Provider::Gemini.default_api_key_env().to_string(),
            workspace: current_dir.clone(),
            verbose: false,
            quiet: false,
            theme: String::new(),
            reasoning_effort: ReasoningEffortLevel::default(),
            ui_surface: UiSurfacePreference::default(),
            prompt_cache: PromptCachingConfig::default(),
            model_source: ModelSelectionSource::CliOverride,
            custom_api_keys: BTreeMap::new(),
            checkpointing_enabled: DEFAULT_CHECKPOINTS_ENABLED,
            checkpointing_storage_dir: None,
            checkpointing_max_snapshots: DEFAULT_MAX_SNAPSHOTS,
            checkpointing_max_age_days: Some(DEFAULT_MAX_AGE_DAYS),
            max_conversation_turns: 1000,
            model_behaviour: None,
            openai_chatgpt_auth: None,
        };

        apply_runtime_overrides(Some(&mut vt_cfg), &runtime_cfg);

        assert_eq!(vt_cfg.agent.default_model, OVERRIDE_MODEL);
        assert_eq!(vt_cfg.agent.provider, "cli-provider");
    }

    #[test]
    fn workspace_config_preserves_default_model() {
        let mut vt_cfg = DiapasonConfig::default();
        vt_cfg.agent.default_model = "config-model".to_string();

        // Cache the current directory to avoid repeated calls
        let current_dir = std::env::current_dir().unwrap();
        let runtime_cfg = CoreAgentConfig {
            model: "config-standard".to_string(),
            api_key: String::new(),
            provider: "config-provider".to_string(),
            api_key_env: Provider::Gemini.default_api_key_env().to_string(),
            workspace: current_dir.clone(),
            verbose: false,
            quiet: false,
            theme: String::new(),
            reasoning_effort: ReasoningEffortLevel::default(),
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

        apply_runtime_overrides(Some(&mut vt_cfg), &runtime_cfg);

        assert_eq!(vt_cfg.agent.default_model, "config-model");
        assert_eq!(vt_cfg.agent.provider, "config-provider");
    }

    #[test]
    fn persisted_resume_metadata_reuses_model_and_reasoning_effort() {
        let mut runtime_cfg = CoreAgentConfig {
            model: "current-model".to_string(),
            api_key: String::new(),
            provider: "current-provider".to_string(),
            api_key_env: Provider::Gemini.default_api_key_env().to_string(),
            workspace: std::env::current_dir().unwrap(),
            verbose: false,
            quiet: false,
            theme: String::new(),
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
        let metadata = SessionArchiveMetadata::new(
            "workspace",
            "/tmp/workspace",
            "persisted-model",
            "persisted-provider",
            "theme",
            "high",
        );

        apply_persisted_resume_metadata(&mut runtime_cfg, Some(&metadata));

        assert_eq!(runtime_cfg.model, "persisted-model");
        assert_eq!(runtime_cfg.provider, "persisted-provider");
        assert_eq!(runtime_cfg.reasoning_effort, ReasoningEffortLevel::High);
        assert_eq!(runtime_cfg.model_source, ModelSelectionSource::CliOverride);
    }

    #[test]
    fn persisted_resume_metadata_does_not_override_explicit_model_selection() {
        let mut runtime_cfg = CoreAgentConfig {
            model: "explicit-model".to_string(),
            api_key: String::new(),
            provider: "explicit-provider".to_string(),
            api_key_env: Provider::Gemini.default_api_key_env().to_string(),
            workspace: std::env::current_dir().unwrap(),
            verbose: false,
            quiet: false,
            theme: String::new(),
            reasoning_effort: ReasoningEffortLevel::Low,
            ui_surface: UiSurfacePreference::default(),
            prompt_cache: PromptCachingConfig::default(),
            model_source: ModelSelectionSource::CliOverride,
            custom_api_keys: BTreeMap::new(),
            checkpointing_enabled: DEFAULT_CHECKPOINTS_ENABLED,
            checkpointing_storage_dir: None,
            checkpointing_max_snapshots: DEFAULT_MAX_SNAPSHOTS,
            checkpointing_max_age_days: Some(DEFAULT_MAX_AGE_DAYS),
            max_conversation_turns: 1000,
            model_behaviour: None,
            openai_chatgpt_auth: None,
        };
        let metadata = SessionArchiveMetadata::new(
            "workspace",
            "/tmp/workspace",
            "persisted-model",
            "persisted-provider",
            "theme",
            "high",
        );

        apply_persisted_resume_metadata(&mut runtime_cfg, Some(&metadata));

        assert_eq!(runtime_cfg.model, "explicit-model");
        assert_eq!(runtime_cfg.provider, "explicit-provider");
        assert_eq!(runtime_cfg.reasoning_effort, ReasoningEffortLevel::Low);
        assert_eq!(runtime_cfg.model_source, ModelSelectionSource::CliOverride);
    }
}
