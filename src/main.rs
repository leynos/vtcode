//! Diapason - Research-preview Rust coding agent
//!
//! Thin binary entry point that delegates to modular CLI handlers.
#![allow(
    clippy::blocks_in_conditions,
    clippy::expect_used,
    clippy::filter_next,
    clippy::large_futures,
    clippy::uninlined_format_args,
    clippy::unwrap_used,
    reason = "The CLI preserves compatibility with existing diagnostics while the workspace migration addresses actionable lint families."
)]
#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
#![expect(
    unused_results,
    clippy::let_underscore_must_use,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "CLI startup and compatibility modules retain established builder, parser, and best-effort I/O patterns while they are migrated incrementally."
)]
#![recursion_limit = "256"]

use anyhow::{Context, Result};

mod allocator;

use clap::FromArgMatches;
use colorchoice::ColorChoice as GlobalColourChoice;
use diapason_commons::colour_policy;
use diapason_commons::{DiapasonPaths, env_lock};
use diapason_core::cli::args::Cli;
use diapason_core::config::api_keys::load_dotenv;
use diapason_ui::tui::panic_hook;

mod agent;
mod cli; // local CLI handlers in src/cli // agent runloops (single-agent only)
mod codex_app_server;
mod main_helpers;
mod process_hardening;
mod startup;
mod updater;
#[cfg(feature = "webmcp")]
mod webmcp_session;

use main_helpers::{
    build_augmented_cli_command, configure_debug_session_routing, configure_runtime_relaunch_context,
    debug_runtime_flag_enabled, initialize_default_error_tracing, initialize_tracing, initialize_tracing_from_config,
    perform_queued_runtime_relaunch, resolve_runtime_colour_policy, resolve_startup_context, try_enhance_clap_error,
};

struct PreparedRun {
    observation: startup::observation::Launch,
    args: Cli,
    startup: startup::StartupContext,
    print_mode: Option<String>,
    runtime_worker_threads: usize,
    runtime_worker_threads_source: startup::runtime::WorkerThreadSource,
}

fn main() -> std::process::ExitCode {
    // Apply process hardening before any other operations.
    // This disables core dumps, caps RLIMIT_STACK (defence-in-depth complement
    // to Rust's built-in stack clash protection — see rustc exploit-mitigations
    // docs), removes dangerous env vars, and prevents ptrace attach.
    process_hardening::pre_main_hardening();

    // The hardening layer caps RLIMIT_STACK at 8 MiB (only when unlimited).
    // The spawned thread below uses 16 MiB — this is safe because
    // RLIMIT_STACK only constrains the main thread's stack on Linux/macOS;
    // thread stacks allocated via pthread_attr_setstacksize come from the
    // heap and are unaffected by the rlimit.
    const MAIN_THREAD_STACK_BYTES: usize = 16 * 1024 * 1024;

    let handle = match std::thread::Builder::new()
        .name("diapason-main".to_string())
        .stack_size(MAIN_THREAD_STACK_BYTES)
        .spawn(bootstrap_main)
    {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("Error: failed to spawn diapason main thread: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };

    match handle.join() {
        Ok(Ok(_)) => std::process::ExitCode::SUCCESS,
        Ok(Err(err)) => {
            panic_hook::print_error_report(err);
            // Fallback if print_error_report was a no-op (non-TUI run that
            // still touched raw mode via palette probe).
            let _ = panic_hook::restore_tui();
            let _ = std::io::Write::flush(&mut std::io::stderr());
            std::process::ExitCode::FAILURE
        }
        Err(_) => {
            let _ = panic_hook::restore_tui();
            eprintln!("Error: diapason main thread panicked");
            let _ = std::io::Write::flush(&mut std::io::stderr());
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
fn remove_runtime_env_var(key: &str) {
    // Delegates to the process-wide env lock so this mutation cannot race with any
    // other Diapason env mutator, even though it runs on the dedicated main thread
    // before any worker threads exist.
    env_lock::remove_var(key);
}

fn bootstrap_main() -> Result<()> {
    // Capture the launcher-owned override before an optional dotenv load can
    // introduce a repository-local value for the runtime's resource budget.
    let trusted_worker_threads = std::env::var_os(startup::runtime::TOKIO_WORKER_THREADS_ENV);
    diapason_commons::validate_workspace_dir_override()?;
    // This must run before tracing initialization so early CLI/config phases
    // can be captured when DIAPASON_STARTUP_TRACE=1.
    diapason_commons::startup_trace::initialize();
    let bootstrap_start = std::time::Instant::now();
    let bootstrap_phase = diapason_commons::startup_trace::phase_started();
    let launch_argv = std::env::args_os().collect::<Vec<_>>();
    let launch_cwd = std::env::current_dir().context("failed to resolve current directory")?;
    configure_runtime_relaunch_context(launch_argv, launch_cwd);

    // Mark this process as Diapason for HuggingFace agent harness detection.
    // `huggingface_hub` reads this to attribute Hub traffic to Diapason in the
    // public agent usage dataset.  Set early via env_lock before worker threads
    // exist so the mutex acquisition is uncontended.
    {
        let _env_guard = env_lock::lock();
        _env_guard.set_var("DIAPASON", "1");
    }

    // Suppress macOS malloc warnings that appear as stderr output
    // IMPORTANT: Remove the variables rather than setting to "0"
    // Setting to "0" triggers macOS to output "can't turn off malloc stack logging"
    // which corrupts the TUI display
    #[cfg(target_os = "macos")]
    {
        for key in [
            "MallocStackLogging",
            "MallocStackLoggingDirectory",
            "MallocScribble",
            "MallocGuardEdges",
            "MallocCheckHeapStart",
            "MallocCheckHeapEach",
            "MallocCheckHeapAbort",
            "MallocCheckHeapSleep",
            "MallocErrorAbort",
            "MallocCorruptionAbort",
            "MallocStackLoggingNoCompact",
            "MallocDoNotProtectSentinel",
            "MallocQuiet",
        ] {
            remove_runtime_env_var(key);
        }
    }

    panic_hook::set_app_metadata(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_AUTHORS"),
        Some(env!("CARGO_PKG_REPOSITORY")),
    );
    panic_hook::init_panic_hook();
    diapason_commons::startup_trace::record_milestone("hardening_ready");

    if diapason_core::maybe_run_zsh_exec_wrapper_mode()? {
        return Ok(());
    }

    let cli_start = std::time::Instant::now();
    let cli_phase = diapason_commons::startup_trace::phase_started();
    let mut command = build_augmented_cli_command();
    let matches = match command.try_get_matches_from_mut(std::env::args_os()) {
        Ok(m) => m,
        Err(err) => {
            let err_text = err.to_string();
            if let Some(enhanced) = try_enhance_clap_error(&err_text) {
                eprintln!("{enhanced}");
                std::process::exit(1);
            }
            err.exit();
        }
    };
    tracing::debug!(target = "diapason.startup", elapsed_ms = cli_start.elapsed().as_millis() as u64, "cli parsed");
    let args = Cli::from_arg_matches(&matches)?;
    let no_otel = matches.get_flag("no_otel");
    if let Some(diapason_core::cli::args::Commands::Telemetry { command }) = &args.command {
        startup::telemetry::inspect(&args, command, no_otel)?;
        return Ok(());
    }
    // Usage is offline. Preserve explicit one-shot and session requests.
    if args.command.is_none()
        && !args.ide
        && args.print.is_none()
        && args.full_auto.is_none()
        && args.resume_session.is_none()
        && !args.continue_latest
        && args.fork_session.is_none()
    {
        command.print_help().context("failed to write command usage")?;
        return Ok(());
    }
    startup::ensure_webmcp_feature_available(matches!(
        args.command.as_ref(),
        Some(
            diapason_core::cli::args::Commands::Webmcp { .. }
                | diapason_core::cli::args::Commands::Exec { webmcp_origin: Some(_), .. }
        )
    ))?;
    diapason_commons::startup_trace::record_phase("cli_parsing", cli_phase);
    let observation = startup::observation::Launch::capture(no_otel);
    startup::observation::Launch::clear_exporter_environment();

    run_command(args, observation, trusted_worker_threads, bootstrap_start, bootstrap_phase)
}

// The profiling guard owns a listener and writes a report at shutdown.
// Start it only after offline exits, before workspace dotenv can configure it.
#[cfg_attr(feature = "profiling", hotpath::main)]
fn run_command(
    args: Cli,
    observation: startup::observation::Launch,
    trusted_worker_threads: Option<std::ffi::OsString>,
    bootstrap_start: std::time::Instant,
    bootstrap_phase: Option<std::time::Instant>,
) -> Result<()> {
    let startup_policy = startup::command_startup_policy(&args);
    panic_hook::set_debug_mode(args.debug);
    let colour_eyre_enabled = debug_runtime_flag_enabled(args.debug, "DIAPASON_COLOR_EYRE");
    panic_hook::set_colour_eyre_enabled(colour_eyre_enabled);
    let tui_log_capture_enabled = debug_runtime_flag_enabled(args.debug, "DIAPASON_TUI_LOGS");
    diapason_ui::tui::log::set_tui_log_capture_enabled(tui_log_capture_enabled);

    // A repository dotenv file must not redirect the trust store used to
    // authorize a browser listener. Pairing requires launcher credentials.
    let paired_exec =
        matches!(args.command, Some(diapason_core::cli::args::Commands::Exec { webmcp_origin: Some(_), .. }));
    if startup_policy.load_dotenv() && !paired_exec {
        let environment_phase = diapason_commons::startup_trace::phase_started();
        if startup_policy.load_dotenv()
            && let Err(_err) = load_dotenv()
            && !args.quiet
        {}

        startup::observation::Launch::clear_exporter_environment();
        diapason_commons::startup_trace::record_phase("dotenv", environment_phase);
    }

    if args.print.is_some() && args.command.is_some() {
        anyhow::bail!("The --print/-p flag cannot be combined with subcommands. Use print mode without a subcommand.");
    }

    let print_mode = args.print.clone().map(main_helpers::build_print_prompt).transpose()?;
    let colour_policy = resolve_runtime_colour_policy(&args);
    colour_policy::set_colour_output_policy(colour_policy);

    args.colour.write_global();
    if !colour_policy.enabled {
        GlobalColourChoice::Never.write_global();
    }

    // Build the multi-threaded runtime once; it serves both the startup context
    // resolution and the main agent run loop.  Previously a single-threaded
    // runtime was created here and a second multi-threaded one later in main(),
    // which duplicated thread-pool and I/O-driver setup.
    let runtime_phase = diapason_commons::startup_trace::phase_started();
    let worker_threads = startup::runtime::resolve_worker_threads(
        trusted_worker_threads.as_deref(),
        std::thread::available_parallelism().unwrap_or(std::num::NonZeroUsize::MIN),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads.worker_threads)
        .enable_all()
        .build()
        .context("failed to build Tokio runtime")?;
    let effective_worker_threads = runtime.metrics().num_workers();
    diapason_commons::startup_trace::record_phase("runtime_creation", runtime_phase);
    tracing::debug!(
        target = "diapason.startup",
        elapsed_ms = bootstrap_start.elapsed().as_millis() as u64,
        "runtime ready"
    );

    #[cfg(feature = "profiling")]
    hotpath::tokio_runtime!(runtime.handle());

    // Start the terminal palette probe early for interactive sessions.
    // It runs on a blocking thread and overlaps with startup-context
    // resolution (config loading, auth probing, theme determination), so
    // its 15–200 ms cost is hidden from the user-visible critical path.
    // The agent loop awaits the result before crossterm sets up the
    // terminal to avoid a termios race.
    //
    // Only pre-start for commands that actually enter the agent run loop;
    // one-shot commands (`ask`, `exec`, `schema`, `--print`, …) would
    // otherwise pay ~200 ms at exit while the runtime drop waits for the
    // unused blocking task to finish.
    if startup_policy.run_terminal_probe() {
        agent::probe::start_terminal_palette_probe(runtime.handle());
    }

    let startup = match runtime.block_on(resolve_startup_context(&args)).and_then(|startup| {
        let _workspace_data_dir = diapason_commons::workspace_data_dir(&startup.workspace)?;
        Ok(startup)
    }) {
        Ok(startup) => startup,
        Err(error) => {
            // The interactive palette probe runs concurrently with startup
            // resolution. Finish it before returning an error so its raw-mode
            // guard restores the TTY and no delayed terminal replies are
            // printed by the user's shell after Diapason exits.
            if startup_policy.run_terminal_probe() {
                runtime.block_on(agent::probe::finish_terminal_palette_probe());
            }
            return Err(error);
        }
    };
    diapason_commons::startup_trace::record_milestone("dispatch_ready");
    diapason_commons::startup_trace::record_phase("bootstrap", bootstrap_phase);
    // For one-shot commands this is the last startup boundary before dispatch;
    // interactive sessions publish the more useful first_ui_render milestone.
    if !startup_policy.runs_interactive_session() {
        diapason_commons::startup_trace::record_milestone("short_lived_command_ready");
    }
    tracing::debug!(
        target = "diapason.startup",
        elapsed_ms = bootstrap_start.elapsed().as_millis() as u64,
        "bootstrap ready"
    );

    runtime.block_on(run(PreparedRun {
        observation,
        args,
        startup,
        print_mode,
        runtime_worker_threads: effective_worker_threads,
        runtime_worker_threads_source: worker_threads.source,
    }))
}

async fn run(prepared: PreparedRun) -> Result<()> {
    let PreparedRun {
        observation,
        args,
        startup,
        print_mode,
        runtime_worker_threads,
        runtime_worker_threads_source,
    } = prepared;
    let startup_policy = startup::command_startup_policy(&args);

    configure_debug_session_routing(&args, &startup, &print_mode).await;

    // Initialize tracing based on both RUST_LOG env var and config
    let env_tracing_initialized = initialize_tracing().await.unwrap_or_default();

    if startup.config.debug.enable_tracing
        && !env_tracing_initialized
        && let Err(err) = initialize_tracing_from_config(&startup.config)
    {
        tracing::warn!(error = %err, "failed to initialize tracing from config");
    } else if !env_tracing_initialized && !startup.config.debug.enable_tracing {
        // Always collect ERROR-level logs into the session archive for post-mortem debugging
        if let Err(err) = initialize_default_error_tracing() {
            eprintln!("warning: failed to initialize default error tracing: {err}");
        }
    }

    tracing::info!(
        target = "diapason.startup",
        effective_worker_threads = runtime_worker_threads,
        worker_threads_source = runtime_worker_threads_source.as_str(),
        "Tokio runtime worker budget"
    );

    // Sync global diagnostics flag so TuiLogLayer respects ui.show_diagnostics_in_transcript
    panic_hook::set_show_diagnostics(startup.config.ui.show_diagnostics_in_transcript);

    // Preflight update check — always fetches from GitHub (force fetch).
    // Spawned as a background task so network I/O never blocks startup.
    // The result is consumed later (after dispatch) via get_preflight_notice().
    // Updates are best-effort maintenance. Starting this only for interactive
    // sessions avoids spawning work for metadata and one-shot commands.
    if startup_policy.run_interactive_maintenance() {
        tokio::spawn(updater::run_preflight_check());
    }

    // Clean up old spooled large output files (>24h) at startup to prevent
    // unbounded growth. Deferred to a blocking task so a cold cache does not
    // block first user I/O on the critical startup path.
    if startup_policy.run_interactive_maintenance()
        && let Ok(paths) = DiapasonPaths::resolve()
        && let Ok(tmp_dir) = paths.cache_path("large-output")
    {
        tokio::task::spawn_blocking(move || {
            if let Err(err) = agent::runloop::tool_output::large_output::cleanup_old_temp_spools(
                &tmp_dir, 86400, // 24 hours
            ) {
                tracing::debug!(error = %err, "Failed to clean old temp spool dirs");
            }
        });
    }

    use diapason_core::cli::args::Commands;
    let one_shot = print_mode.is_some()
        || startup.automation_prompt.is_some()
        || matches!(args.command, Some(Commands::Ask { .. } | Commands::Exec { .. } | Commands::Review(_)));
    let telemetry = if one_shot {
        observation
            .runtime(startup.telemetry_settings.as_ref())
            .unwrap_or_else(|_redacted| {
                eprintln!("warning: telemetry initialization failed");
                None
            })
    } else {
        None
    };
    let dispatch = cli::dispatch(&args, &startup, print_mode);
    let dispatch_result = match telemetry {
        Some(runtime) => runtime.run(dispatch).await,
        None => dispatch.await,
    };
    perform_queued_runtime_relaunch();
    diapason_core::utils::trace_writer::flush_trace_log();
    dispatch_result?;

    Ok(())
}
