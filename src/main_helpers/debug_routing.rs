use crate::startup::StartupContext;
use diapason_core::cli::args::{Cli, Commands, ExecSubcommand};
use diapason_core::utils::session_archive::{
    generate_session_archive_identifier, history_persistence_enabled, reserve_session_archive_identifier,
};

use super::{build_command_debug_session_id, configure_runtime_debug_context};

fn resolve_mode_hint(args: &Cli, startup: &StartupContext, print_mode: &Option<String>) -> &'static str {
    if print_mode.is_some() {
        "ask"
    } else if startup.automation_prompt.is_some() {
        "auto"
    } else {
        match args.command {
            Some(Commands::Ask { .. }) => "ask",
            Some(Commands::Exec { .. }) => "exec",
            Some(Commands::Review(_)) => "review",
            Some(Commands::Schema { .. }) => "schema",
            Some(Commands::Benchmark { .. }) => "benchmark",
            Some(Commands::Analyse { .. }) => "analyse",
            Some(Commands::Notify { .. }) => "notify",
            Some(Commands::AgentClientProtocol { .. }) => "acp",
            Some(Commands::AppServer { .. }) => "app-server",
            Some(_) => "command",
            None => "ide",
        }
    }
}

fn workspace_archive_label(workspace: &std::path::Path) -> String {
    workspace
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "workspace".to_string())
}

async fn reserve_fresh_archive_session_id(startup: &StartupContext) -> Option<String> {
    let workspace_label = workspace_archive_label(startup.workspace.as_path());
    if history_persistence_enabled() {
        reserve_session_archive_identifier(&workspace_label, None).await.ok()
    } else {
        Some(generate_session_archive_identifier(&workspace_label, None))
    }
}

async fn resolve_archive_session_id(args: &Cli, startup: &StartupContext) -> Option<String> {
    match &args.command {
        Some(Commands::Exec { command: Some(ExecSubcommand::Resume(resume)), .. }) => {
            if resume.fork {
                reserve_fresh_archive_session_id(startup).await
            } else if resume.last {
                startup.latest_exec_id.clone()
            } else {
                resume.session_or_prompt.clone()
            }
        }
        Some(Commands::Exec { .. }) | Some(Commands::Review(_)) => reserve_fresh_archive_session_id(startup).await,
        _ => None,
    }
}

pub(crate) async fn configure_debug_session_routing(args: &Cli, startup: &StartupContext, print_mode: &Option<String>) {
    let command_debug_session_id = build_command_debug_session_id(resolve_mode_hint(args, startup, print_mode));

    if let Some(session_id) = resolve_archive_session_id(args, startup).await {
        configure_runtime_debug_context(session_id.clone(), Some(session_id));
    } else {
        configure_runtime_debug_context(command_debug_session_id, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::test_support::temp_user_stores;
    use clap::Parser;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{LazyLock, Mutex};

    use diapason_config::core::PromptCachingConfig;
    use diapason_config::types::{
        AgentConfig as StartupAgentConfig, ModelSelectionSource, ReasoningEffortLevel, UiSurfacePreference,
    };
    use diapason_core::config::loader::DiapasonConfig;

    use crate::main_helpers::runtime_archive_session_id;

    static DEBUG_ROUTING_TEST_GUARD: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn startup_agent_config() -> StartupAgentConfig {
        StartupAgentConfig {
            model: diapason_core::config::constants::models::openai::GPT_5.to_string(),
            api_key: "test-key".to_string(),
            provider: "openai".to_string(),
            api_key_env: "OPENAI_API_KEY".to_string(),
            workspace: PathBuf::from("."),
            verbose: false,
            quiet: false,
            theme: String::default(),
            reasoning_effort: ReasoningEffortLevel::default(),
            ui_surface: UiSurfacePreference::default(),
            prompt_cache: PromptCachingConfig::default(),
            model_source: ModelSelectionSource::WorkspaceConfig,
            custom_api_keys: BTreeMap::new(),
            checkpointing_enabled: true,
            checkpointing_storage_dir: None,
            checkpointing_max_snapshots: 50,
            checkpointing_max_age_days: Some(30),
            max_conversation_turns: 1000,
            model_behaviour: None,
            openai_chatgpt_auth: None,
        }
    }

    #[test]
    fn configure_debug_session_routing_reuses_exec_resume_identifier() {
        let _guard = DEBUG_ROUTING_TEST_GUARD.lock().expect("debug routing guard");

        let args = Cli::parse_from(["diapason", "exec", "resume", "session-456", "continue"]);
        let (_user_dirs, stores) = temp_user_stores();
        let startup = StartupContext {
            telemetry_settings: None,
            workspace: PathBuf::from("."),
            agent_config: startup_agent_config(),
            config: DiapasonConfig::default(),
            skip_confirmations: false,
            full_auto_requested: false,
            automation_prompt: None,
            primary_agent_explicitly_configured: false,
            latest_exec_id: None,
            stores,
        };

        configure_runtime_debug_context("seed".to_string(), Some("seed".to_string()));
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(configure_debug_session_routing(&args, &startup, &None));

        assert_eq!(runtime_archive_session_id().as_deref(), Some("session-456"));
    }
}
