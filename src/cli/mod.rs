//! Defines CLI startup dispatch and groups command handlers and their supporting modules.
use anyhow::Result;

use crate::startup::StartupContext;
use diapason::acp::{StandardAcpAdapter, ZedAcpAdapter};
use diapason_core::cli::args::Cli;
use diapason_core::core::interfaces::acp::AcpClientAdapter;

mod acp;
mod action_resolution;
mod adapters;
mod anthropic_api;
mod app_server;
pub(crate) mod auth;
mod auto;
mod background_subagent;
mod check;
mod checkpoints;
mod config;
mod create_project;
mod dispatch;
mod full_auto_primary_agent;
mod init;
mod init_project;
mod man;
mod messages;
mod notify;
mod session_store;
pub(crate) mod skills_index;
mod snapshots;
mod trajectory;
#[cfg(feature = "webmcp")]
mod webmcp;

pub mod analyse;
pub mod bench_allocator;
pub mod benchmark;
pub mod dependencies;
pub mod exec;
pub mod plugins;
pub mod review;
pub mod schema;
pub mod secret;
pub mod skills;
pub mod skills_ref;
pub mod update;

mod revert;
mod schedule;

use action_resolution::ResolvedCliAction;
pub(crate) use action_resolution::reject_retired_session;
use dispatch::handle_ask_single_command;

pub(crate) use action_resolution::resolve_action;

/// Skills command options
#[derive(Debug)]
pub struct SkillsCommandOptions {
    pub workspace: std::path::PathBuf,
}

pub async fn dispatch(args: &Cli, startup: &StartupContext, print_mode: Option<String>) -> Result<()> {
    dispatch_with_acp_adapters(args, startup, print_mode, &ZedAcpAdapter, &StandardAcpAdapter).await
}

async fn dispatch_with_acp_adapters(
    args: &Cli,
    startup: &StartupContext,
    print_mode: Option<String>,
    zed_adapter: &dyn AcpClientAdapter,
    standard_adapter: &dyn AcpClientAdapter,
) -> Result<()> {
    let core_cfg = &startup.agent_config;

    if args.ide
        && args.command.is_none()
        && let Some(ide_target) = crate::main_helpers::detect_available_ide()?
    {
        acp::handle_acp_command(startup, ide_target).await?;
        return Ok(());
    }

    match resolve_action(args, startup, print_mode)? {
        ResolvedCliAction::Ask { prompt, options } => {
            handle_ask_single_command(core_cfg.clone(), Some(startup.config.clone()), prompt, options).await?;
        }
        ResolvedCliAction::FullAuto { prompt } => {
            auto::handle_auto_task_command(startup, &prompt).await?;
        }
        ResolvedCliAction::Command(command) => {
            dispatch::dispatch_command_with_acp_adapters(args, startup, command, zed_adapter, standard_adapter).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ResolvedCliAction, resolve_action};
    use crate::startup::StartupContext;
    use crate::startup::test_support::temp_user_stores;
    use clap::Parser;
    use diapason_core::cli::args::{Cli, Commands};
    use diapason_core::config::core::PromptCachingConfig;
    use diapason_core::config::loader::DiapasonConfig;
    use diapason_core::config::models::Provider;
    use diapason_core::config::types::{
        AgentConfig as CoreAgentConfig, ModelSelectionSource, ReasoningEffortLevel, UiSurfacePreference,
    };
    use diapason_core::core::agent::snapshots::{
        DEFAULT_CHECKPOINTS_ENABLED, DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_SNAPSHOTS,
    };
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn runtime_config() -> CoreAgentConfig {
        CoreAgentConfig {
            model: diapason_core::config::constants::models::google::GEMINI_3_FLASH_PREVIEW.to_string(),
            api_key: "test-key".to_string(),
            provider: "gemini".to_string(),
            api_key_env: Provider::Gemini.default_api_key_env().to_string(),
            workspace: std::env::current_dir().expect("current_dir"),
            verbose: false,
            quiet: false,
            theme: String::default(),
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
        }
    }

    fn parse_cli(args: &[&str]) -> Cli {
        Cli::parse_from(args)
    }

    /// The guard keeps the context's user directories until the test ends.
    fn startup_context() -> (TempDir, StartupContext) {
        let (user_dirs, stores) = temp_user_stores();
        let startup = StartupContext {
            telemetry_settings: None,
            workspace: PathBuf::from("."),
            config: DiapasonConfig::default(),
            agent_config: runtime_config(),
            skip_confirmations: false,
            full_auto_requested: false,
            automation_prompt: None,
            primary_agent_explicitly_configured: false,
            latest_exec_id: None,
            stores,
        };
        (user_dirs, startup)
    }

    #[test]
    fn resolve_action_prefers_print_mode() {
        let args = parse_cli(&["diapason", "models", "list"]);
        let (_user_dirs, mut startup) = startup_context();
        startup.automation_prompt = Some("auto prompt".to_string());

        let action =
            resolve_action(&args, &startup, Some("summarize this".to_string())).expect("print mode should resolve");

        match action {
            ResolvedCliAction::Ask { prompt, .. } => {
                assert_eq!(
                    prompt,
                    Some(crate::main_helpers::build_print_prompt("summarize this".to_string()).expect("print prompt"))
                );
            }
            other => panic!("expected ask action, got {other:?}"),
        }
    }

    #[test]
    fn resolve_action_prefers_auto_over_command() {
        let args = parse_cli(&["diapason", "models", "list"]);
        let (_user_dirs, mut startup) = startup_context();
        startup.automation_prompt = Some("auto prompt".to_string());

        let action = resolve_action(&args, &startup, None).expect("auto should resolve");

        match action {
            ResolvedCliAction::FullAuto { prompt } => assert_eq!(prompt, "auto prompt"),
            other => panic!("expected full-auto action, got {other:?}"),
        }
    }

    #[test]
    fn resolve_action_returns_command_when_explicit_subcommand_exists() {
        let args = parse_cli(&["diapason", "models", "list"]);
        let (_user_dirs, startup) = startup_context();

        let action = resolve_action(&args, &startup, None).expect("command should resolve");

        match action {
            ResolvedCliAction::Command(Commands::Models { .. }) => {}
            other => panic!("expected models command action, got {other:?}"),
        }
    }

    #[rstest::rstest]
    fn missing_command_cannot_launch_chat() {
        let (_user_dirs, startup) = startup_context();
        assert!(resolve_action(&parse_cli(&["diapason"]), &startup, None).is_err());
    }
}
