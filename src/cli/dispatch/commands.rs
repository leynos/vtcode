//! Dispatches parsed CLI subcommands to their command-specific handlers.
use crate::startup::StartupContext;
use anyhow::Result;
use diapason_core::cli::args::{Cli, Commands};
use diapason_core::mcp::cli::handle_mcp_command;

use super::run::{
    handle_analyse_command, handle_ask_single_command, handle_chat_command, handle_resume_session_command,
};
use super::skills::dispatch_skills_command;
use crate::cli::acp::handle_acp_command_with_adapters;
use crate::cli::adapters::{ask_options, skills_options};
use crate::cli::anthropic_api::handle_anthropic_api_command;
use crate::cli::app_server::handle_app_server_command;
use crate::cli::bench_allocator::handle_bench_allocator_command;
use crate::cli::plugins::dispatch_plugins_command;
use crate::cli::session_store::handle_session_store_command;
#[cfg(feature = "webmcp")]
use crate::cli::webmcp;
use crate::cli::{
    analyse, benchmark, check, config, create_project, dependencies, exec, init, init_project, man, notify, revert,
    review, schedule, schema, secret, skills, snapshots, trajectory, update,
};
use diapason_core::core::interfaces::acp::AcpClientAdapter;

pub(crate) async fn dispatch_command_with_acp_adapters(
    args: &Cli,
    startup: &StartupContext,
    command: Commands,
    zed_adapter: &dyn AcpClientAdapter,
    standard_adapter: &dyn AcpClientAdapter,
) -> Result<()> {
    let cfg = &startup.config;
    let core_cfg = &startup.agent_config;
    let skip_confirmations = startup.skip_confirmations;
    let full_auto_requested = startup.full_auto_requested;

    // Register OpenAI-compatible custom providers for non-interactive CLI flows
    // such as `ask`, `review`, and `benchmark` before any provider is resolved.
    diapason_core::llm::factory::register_custom_providers(&cfg.custom_providers);

    match command {
        Commands::AgentClientProtocol { target } => {
            handle_acp_command_with_adapters(core_cfg, cfg, target, skip_confirmations, zed_adapter, standard_adapter)
                .await?;
        }
        Commands::ToolPolicy { command } => {
            diapason_core::cli::tool_policy_commands::handle_tool_policy_command(command).await?;
        }
        Commands::Mcp { command } => {
            handle_mcp_command(command).await?;
        }
        Commands::A2a { command } => {
            diapason_core::cli::a2a::execute_a2a_command(command).await?;
        }
        #[cfg(feature = "webmcp")]
        Commands::Webmcp { command } => {
            webmcp::handle_webmcp_command(startup, command).await?;
        }
        #[cfg(not(feature = "webmcp"))]
        Commands::Webmcp { .. } => {
            anyhow::bail!(crate::startup::WEBMCP_UNAVAILABLE);
        }
        Commands::AppServer { listen } => {
            handle_app_server_command(core_cfg, cfg, &listen).await?;
        }
        Commands::Models { command } => {
            diapason_core::cli::models_commands::handle_models_command(args, &command).await?;
        }
        Commands::Pods { command } => {
            diapason_core::cli::pods_commands::handle_pods_command(command).await?;
        }
        Commands::Continue => {
            // `continue` is normally intercepted in `resolve_action` and turned
            // into a resume-latest action. Handle it defensively here too so the
            // subcommand keeps working if the resolution path changes.
            let mode = if startup.custom_session_id.is_some() {
                crate::startup::SessionResumeMode::Fork("__latest__".to_string())
            } else {
                crate::startup::SessionResumeMode::Latest
            };
            handle_resume_session_command(
                core_cfg,
                mode,
                startup.resume_show_all,
                startup.custom_session_id.clone(),
                startup.summarize_fork,
                skip_confirmations,
            )
            .await?;
        }
        Commands::Chat | Commands::ChatVerbose => {
            handle_chat_command(
                core_cfg.clone(),
                startup.config.clone(),
                skip_confirmations,
                full_auto_requested,
                startup.primary_agent_explicitly_configured,
                startup.planning_entry_source,
            )
            .await?;
        }
        Commands::Ask { prompt, output_format } => {
            handle_ask_single_command(
                core_cfg.clone(),
                Some(cfg.clone()),
                prompt,
                ask_options(args, output_format, skip_confirmations),
            )
            .await?;
        }
        Commands::Exec {
            json,
            dry_run,
            events,
            last_message_file,
            command,
            prompt,
            webmcp_origin,
        } => {
            let command = if let Some(origin) = webmcp_origin {
                anyhow::ensure!(
                    command.is_none() && prompt.is_none(),
                    "WebMCP supplies the only prompt for a fresh exec run"
                );
                exec::ExecCommandKind::Paired { origin }
            } else {
                exec::resolve_exec_command(command, prompt, startup.latest_exec_id.as_deref())?
            };
            let options = exec::ExecCommandOptions {
                json,
                dry_run,
                events_path: events,
                last_message_file,
                command,
                primary_agent_explicitly_configured: startup.primary_agent_explicitly_configured,
            };
            exec::handle_exec_command(core_cfg, cfg, options).await?;
        }
        Commands::Schedule { command } => {
            schedule::handle_schedule_command(startup, command).await?;
        }
        Commands::BackgroundSubagent(args) => {
            crate::cli::background_subagent::handle_background_subagent_command(startup, args).await?;
        }
        Commands::Review(review) => {
            let files = review.files.iter().map(|path| path.display().to_string()).collect::<Vec<_>>();
            let spec = diapason_core::review::build_review_spec(
                review.last_diff,
                review.target.clone(),
                files,
                review.style.clone(),
            )?;
            let options = review::ReviewCommandOptions {
                json: review.json,
                events_path: review.events.clone(),
                last_message_file: review.last_message_file.clone(),
                spec,
                primary_agent_explicitly_configured: startup.primary_agent_explicitly_configured,
            };
            review::handle_review_command(core_cfg, cfg, options).await?;
        }
        Commands::Telemetry { .. } => anyhow::bail!("telemetry diagnostics require pre-runtime dispatch"),
        Commands::Schema { command } => {
            print!("{}", dispatch_schema_command(command, cfg).await?);
        }
        Commands::Analyse { analysis_type } => {
            handle_analyse_command(
                core_cfg.clone(),
                Some(cfg.clone()),
                analyse::AnalysisType::from_cli_arg(&analysis_type),
            )
            .await?;
        }
        Commands::Trajectory { file, top } => {
            trajectory::handle_trajectory_command(core_cfg, file, top).await?;
        }
        Commands::SessionStore { command } => {
            handle_session_store_command(command).await?;
        }
        Commands::Notify { title, message } => {
            notify::handle_notify_command(startup, title, message).await?;
        }
        Commands::CreateProject { name, features } => {
            create_project::handle_create_project_command(core_cfg, &name, &features).await?;
        }
        Commands::Revert { turn, partial } => {
            revert::handle_revert_command(core_cfg, turn, partial).await?;
        }
        Commands::Snapshots => {
            snapshots::handle_snapshots_command(core_cfg).await?;
        }
        Commands::CleanupSnapshots { max } => {
            snapshots::handle_cleanup_snapshots_command(core_cfg, Some(max)).await?;
        }
        Commands::Init { force } => {
            init::handle_init_command(&startup.workspace, force).await?;
        }
        Commands::Config { command, output, global } => {
            config::handle_config_command(output.as_deref(), global, command, &startup.workspace).await?;
        }
        Commands::Login { provider, device_code, from_codex } => {
            crate::cli::auth::handle_login_command(Some(cfg), &provider, device_code, from_codex).await?;
        }
        Commands::Logout { provider } => {
            crate::cli::auth::handle_logout_command(Some(cfg), &provider).await?;
        }
        Commands::Auth { provider } => {
            crate::cli::auth::handle_show_auth_command(Some(cfg), provider.as_deref()).await?;
        }
        Commands::InitProject { name, force, migrate } => {
            init_project::handle_init_project_command(name, force, migrate).await?;
        }
        Commands::Benchmark { task_file, task, output, max_tasks } => {
            let options = benchmark::BenchmarkCommandOptions { task_file, inline_task: task, output, max_tasks };
            benchmark::handle_benchmark_command(core_cfg, cfg, options, full_auto_requested).await?;
        }
        Commands::Man { command, output } => {
            man::handle_man_command(command, output).await?;
        }
        Commands::BenchAllocator(args) => {
            handle_bench_allocator_command(args).await?;
        }
        Commands::ListSkills {} => {
            let skills_options = skills_options(startup);
            skills::handle_skills_list(&skills_options).await?;
        }
        Commands::Dependencies(command) => {
            dependencies::handle_dependencies_command(command).await?;
        }
        Commands::Secret(args) => {
            let command = args.command.unwrap_or(diapason_core::cli::args::SecretSubcommand::List);
            secret::handle_secret_command(
                command,
                cfg,
                &startup.workspace,
                startup.config.agent.credential_storage_mode,
            )
            .await?;
        }
        Commands::Check { command } => {
            check::handle_check_command(&startup.workspace, command).await?;
        }
        Commands::Skills(skills_cmd) => {
            dispatch_skills_command(startup, skills_cmd).await?;
        }
        Commands::Plugins(plugins_cmd) => {
            dispatch_plugins_command(startup, plugins_cmd).await?;
        }
        Commands::AnthropicApi { port, host } => {
            handle_anthropic_api_command(core_cfg.clone(), port, host).await?;
        }
        Commands::Update {
            check,
            force,
            list,
            limit,
            pin,
            unpin,
            channel,
            show_config,
        } => {
            let options = update::UpdateCommandOptions {
                check_only: check,
                force,
                list,
                limit,
                pin,
                unpin,
                channel,
                show_config,
            };
            update::handle_update_command(options).await?;
        }
    }

    Ok(())
}

async fn dispatch_schema_command(
    command: diapason_core::cli::args::SchemaCommands,
    config: &diapason_core::config::DiapasonConfig,
) -> Result<String> {
    schema::handle_schema_command(command, config).await
}

#[cfg(test)]
mod tests {
    use super::dispatch_schema_command;
    use crate::startup::StartupContext;
    use clap::Parser;
    use diapason_commons::env_lock;
    use diapason_core::cli::args::{AgentClientProtocolTarget, Cli, Commands};
    use diapason_core::config::ToolProfile;
    use diapason_core::core::interfaces::acp::{AcpClientAdapter, AcpLaunchParams};
    use std::fs;
    use std::sync::Mutex;
    use tempfile::TempDir;

    #[derive(Default)]
    struct RecordingAdapter(Mutex<Vec<bool>>);

    #[async_trait::async_trait(?Send)]
    impl AcpClientAdapter for RecordingAdapter {
        async fn serve(&self, params: AcpLaunchParams<'_>) -> anyhow::Result<()> {
            self.0.lock().expect("recorded launches").push(params.skip_confirmations);
            Ok(())
        }
    }

    #[tokio::test]
    async fn schema_dispatch_receives_generic_profile_override_from_startup() {
        let env_guard = env_lock::lock();
        let _user_dirs =
            crate::startup::test_support::IsolatedUserDirs::redirect(&env_guard).expect("isolate the user directories");
        let temp = TempDir::new().expect("temp dir");
        fs::write(temp.path().join("config.toml"), "[workspace]\nuse_root_config = true\n")
            .expect("write isolated workspace config");
        env_guard.set_var("OPENAI_API_KEY", "test");
        // The default provider resolved from the built-in config is OpenRouter,
        // so the startup context needs its key to initialize even though this
        // test only exercises the offline schema dispatch path.
        env_guard.set_var("OPENROUTER_API_KEY", "test");
        let args = Cli::parse_from([
            "diapason",
            "--workspace",
            temp.path().to_str().expect("workspace path"),
            "-c",
            "tools.profile=advanced_diapason",
            "schema",
            "tools",
            "--format",
            "ndjson",
            "--name",
            diapason_core::config::constants::tools::CODE_SEARCH,
        ]);
        let startup = StartupContext::from_cli_args(&args).await.expect("startup context");
        let command = args.command.clone().expect("schema command");

        assert_eq!(startup.config.tools.profile, ToolProfile::AdvancedDiapason);
        let Commands::Schema { command } = command else {
            panic!("expected schema command");
        };
        let output = dispatch_schema_command(command, &startup.config)
            .await
            .expect("schema dispatch");

        assert!(output.contains("\"name\":\"code_search\""), "{output}");
    }

    #[test]
    fn parsed_acp_commands_dispatch_selected_adapter_with_startup_permission_setting() {
        let env_guard = env_lock::lock();
        let _user_dirs =
            crate::startup::test_support::IsolatedUserDirs::redirect(&env_guard).expect("isolate the user directories");
        let temp = TempDir::new().expect("isolated ACP CLI workspace");
        fs::write(temp.path().join("config.toml"), "[workspace]\nuse_root_config = true\n")
            .expect("write isolated workspace config");
        env_guard.set_var("OPENAI_API_KEY", "test");
        env_guard.set_var("OPENROUTER_API_KEY", "test");
        let workspace = temp.path().to_path_buf();

        // The full CLI dispatch future exceeds the test harness's smaller thread stack.
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("ACP CLI test runtime");

                runtime.block_on(async move {
                    for (target_name, target) in [
                        ("zed", AgentClientProtocolTarget::Zed),
                        ("standard", AgentClientProtocolTarget::Standard),
                    ] {
                        for skip_confirmations in [false, true] {
                            let mut arguments = vec![
                                "diapason".to_owned(),
                                "--workspace".to_owned(),
                                workspace.display().to_string(),
                                "-c".to_owned(),
                                "acp.enabled=true".to_owned(),
                                "-c".to_owned(),
                                "acp.zed.enabled=true".to_owned(),
                            ];
                            if skip_confirmations {
                                arguments.push("--dangerously-skip-permissions".to_owned());
                            }
                            arguments.push("acp".to_owned());
                            arguments.push(target_name.to_owned());
                            let args = Cli::try_parse_from(arguments).expect("parse ACP CLI boundary");
                            let startup = StartupContext::from_cli_args(&args).await.expect("build startup context");
                            assert_eq!(startup.skip_confirmations, skip_confirmations);
                            let zed = RecordingAdapter::default();
                            let standard = RecordingAdapter::default();

                            crate::cli::dispatch_with_acp_adapters(&args, &startup, None, &zed, &standard)
                                .await
                                .expect("dispatch parsed ACP command through CLI dispatcher");

                            let (selected, unselected) = match target {
                                AgentClientProtocolTarget::Zed => (&zed, &standard),
                                AgentClientProtocolTarget::Standard => (&standard, &zed),
                            };
                            assert_eq!(*selected.0.lock().expect("selected adapter"), vec![skip_confirmations]);
                            assert!(unselected.0.lock().expect("unselected adapter").is_empty());
                        }
                    }
                });
            })
            .expect("spawn ACP CLI test thread")
            .join()
            .expect("ACP CLI test thread");
    }
}
