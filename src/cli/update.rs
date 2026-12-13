use crate::updater::{InstallOutcome, UpdateExecutionStrategy, UpdateInfo, Updater};
use anstream::println;
use anyhow::{Context, Result, anyhow};
use diapason_commons::colours::style;
use diapason_config::update::{ReleaseChannel, UpdateConfig};
use std::env;
use std::io::{self, IsTerminal};
use std::process::Command;

/// Options for the update command
#[derive(Debug, Clone)]
pub struct UpdateCommandOptions {
    /// Check for updates without installing
    pub check_only: bool,
    /// Force reinstall latest version
    pub force: bool,
    /// List available versions
    pub list: bool,
    /// Number of versions to list
    pub limit: usize,
    /// Pin to a specific version
    pub pin: Option<String>,
    /// Unpin version
    pub unpin: bool,
    /// Set release channel
    pub channel: Option<String>,
    /// Show update configuration
    pub show_config: bool,
}

/// Handle the update command
pub async fn handle_update_command(options: UpdateCommandOptions) -> Result<()> {
    let current_version = env!("CARGO_PKG_VERSION");

    // Handle configuration operations first (don't need updater)
    if options.show_config {
        return handle_show_config();
    }

    if options.unpin {
        return handle_unpin();
    }

    if let Some(channel) = options.channel {
        return handle_set_channel(channel);
    }

    if options.list {
        return handle_list_versions(options.limit).await;
    }

    if let Some(version_str) = options.pin {
        return handle_pin_version(version_str);
    }

    println!("{} Diapason v{}", style("Checking for updates...").cyan(), current_version);

    let mut updater = Updater::new(current_version).context("Failed to initialize updater")?;

    // Show pin status
    if let Some(pinned) = updater.pinned_version() {
        println!("{} Version pinned to {} (use --unpin to remove)", style("ℹ").blue(), style(pinned).cyan());
    }

    match updater.check_for_updates().await {
        Ok(Some(update_info)) => handle_update_available(&updater, &update_info, options).await,
        Ok(None) => {
            println!("{} You're already on the latest version (v{})", style("✓").green(), current_version);
            println!("{} diapason init   # scaffold project if needed", style("→").cyan());

            if options.force {
                println!("{} Force mode enabled, attempting reinstall...", style("→").cyan());
                install_update(&updater, true).await?;
            }

            Ok(())
        }
        Err(err) => {
            tracing::error!("Failed to check for updates: {:#}", err);
            Err(err)
        }
    }
}

/// Show current update configuration
fn handle_show_config() -> Result<()> {
    let config = UpdateConfig::load().unwrap_or_default();

    println!("{}", style("Update Configuration").bold());
    println!("{} Config file: {}", style("→").cyan(), UpdateConfig::config_path()?.display());
    println!();
    println!("{} Channel: {}", style("→").cyan(), style(&config.channel).green());
    println!(
        "{} Pinned: {}",
        style("→").cyan(),
        if let Some(pin) = config.pinned_version() {
            let reason = config
                .pin
                .as_ref()
                .and_then(|p| p.reason.as_deref())
                .unwrap_or("no reason specified");
            format!("{} ({})", style(pin).cyan(), reason)
        } else {
            "No".to_string()
        }
    );
    println!("{} Check interval: {} hours", style("→").cyan(), config.check_interval_hours);
    println!("{} Download timeout: {} seconds", style("→").cyan(), config.download_timeout_secs);

    Ok(())
}

/// Unpin version
fn handle_unpin() -> Result<()> {
    let current_version = env!("CARGO_PKG_VERSION");
    let mut updater = Updater::new(current_version)?;

    if !updater.is_pinned() {
        println!("{} Version is not pinned", style("ℹ").blue());
        return Ok(());
    }

    let pinned = updater
        .pinned_version()
        .ok_or_else(|| {
            anyhow!("is_pinned() returned true but pinned_version() returned None — updater state is inconsistent")
        })?
        .clone();
    updater.unpin_version()?;

    println!("{} Unpinned from v{}", style("✓").green(), pinned);
    println!(
        "{} You will now receive updates from the {} channel",
        style("→").cyan(),
        style(&updater.config().channel).green()
    );

    Ok(())
}

/// Set release channel
fn handle_set_channel(channel_str: String) -> Result<()> {
    let channel = match channel_str.to_lowercase().as_str() {
        "stable" => ReleaseChannel::Stable,
        "beta" => ReleaseChannel::Beta,
        "nightly" => ReleaseChannel::Nightly,
        _ => {
            anyhow::bail!("Invalid channel '{channel_str}'. Must be one of: stable, beta, nightly");
        }
    };

    let mut config = UpdateConfig::load().unwrap_or_default();
    config.channel = channel.clone();
    config.save()?;

    println!("{} Release channel set to {}", style("✓").green(), style(&channel).green());
    println!("{} Future updates will follow the {} channel", style("→").cyan(), style(&channel).green());

    Ok(())
}

/// List available versions
async fn handle_list_versions(limit: usize) -> Result<()> {
    let current_version = env!("CARGO_PKG_VERSION");
    let updater = Updater::new(current_version)?;

    println!("{} Fetching available versions...", style("→").cyan());

    let versions = updater.list_versions(limit).await?;

    println!();
    println!("{}", style("Available Versions").bold());
    println!("{}", "─".repeat(60));

    for (i, version_info) in versions.iter().enumerate() {
        let is_current = version_info.version == *updater.current_version();
        let marker = if is_current {
            style("●").green()
        } else if version_info.is_prerelease {
            style("○").yellow()
        } else {
            style("○")
        };

        let prerelease_tag = if version_info.is_prerelease {
            style(" (pre-release)").yellow().to_string()
        } else {
            "".to_string()
        };

        println!(
            "{} {:<12} {}{}",
            marker,
            format!("v{}", version_info.version),
            style(&version_info.tag).dim(),
            prerelease_tag
        );

        if let Some(published) = &version_info.published_at {
            println!("   {}", style(format!("Published: {published}")).dim());
        }

        if i < versions.len() - 1 {
            println!();
        }
    }

    println!("{}", "─".repeat(60));
    println!("{} Current version: v{}", style("→").cyan(), style(current_version).green());
    println!("{} Use --pin VERSION to pin to a specific version", style("→").cyan());

    Ok(())
}

/// Pin to a specific version
fn handle_pin_version(version_str: String) -> Result<()> {
    let version =
        semver::Version::parse(&version_str).with_context(|| format!("Invalid version format: {version_str}"))?;

    let current_version = env!("CARGO_PKG_VERSION");
    let mut updater = Updater::new(current_version)?;

    updater.pin_version(version.clone(), None, false)?;

    println!("{} Pinned to v{}", style("✓").green(), version);
    println!("{} Auto-updates disabled until unpinned", style("→").cyan());
    println!("{} Use --unpin to remove version pin", style("→").cyan());

    Ok(())
}

/// Handle when an update is available
async fn handle_update_available(updater: &Updater, update: &UpdateInfo, options: UpdateCommandOptions) -> Result<()> {
    println!("\n{} New version available: v{}", style("●").cyan(), update.version);

    println!("\n{}", style("Release notes:").bold());
    println!("{}", update.release_notes);

    if options.check_only {
        let guidance = updater.update_guidance();
        println!("\n{} Update command: {}", style("→").cyan(), style(guidance.command()).green());
        println!("{} Release page: {}", style("→").cyan(), style(Updater::release_url(&update.version)).cyan());
        return Ok(());
    }

    let proceed = io::stdin().is_terminal()
        && io::stderr().is_terminal()
        && dialoguer::Confirm::new()
            .with_prompt(format!("Install Diapason v{} now? This will replace the current binary.", update.version))
            .default(false)
            .interact()
            .context("Failed to read confirmation input")?;

    if !proceed {
        println!("{} Update cancelled.", style("✗").yellow());
        println!("{} You can run this again with `diapason update`.", style("→").cyan());
        return Ok(());
    }

    install_update(updater, options.force).await
}

fn run_update_command(command: &str, strategy: UpdateExecutionStrategy) -> Result<std::process::ExitStatus> {
    let mut cmd = match strategy {
        UpdateExecutionStrategy::Shell => {
            #[cfg(target_os = "windows")]
            {
                let mut c = Command::new("cmd");
                c.arg("/C").arg(command);
                c
            }
            #[cfg(not(target_os = "windows"))]
            {
                let mut c = Command::new("/bin/sh");
                c.arg("-lc").arg(command);
                c
            }
        }
        UpdateExecutionStrategy::PowerShell => {
            let mut c = if cfg!(target_os = "windows") {
                Command::new("powershell")
            } else {
                Command::new("pwsh")
            };
            c.arg("-NoLogo").arg("-NoProfile").arg("-Command").arg(command);
            c
        }
    };

    cmd.status().with_context(|| format!("failed to run update command: {command}"))
}

async fn install_update(updater: &Updater, force: bool) -> Result<()> {
    let guidance = updater.update_guidance();
    if guidance.source.is_managed() {
        println!("{} Managed install detected ({}).", style("!").yellow(), guidance.source.label());
        println!("{} Running: {}", style("→").cyan(), style(guidance.command()).green());

        // `run_update_command` shells out and blocks until the package
        // manager exits; run it off the async executor so it cannot stall
        // Tokio workers. See `# Blocking` docs in `src/agent/runloop/git.rs`.
        let display_command = guidance.action.display_command.to_string();
        let execution = guidance.action.execution;
        let status = tokio::task::spawn_blocking(move || run_update_command(&display_command, execution))
            .await
            .context("update command task panicked")?
            .with_context(|| format!("failed to run update command for {}", guidance.source.label()))?;

        if status.success() {
            println!("{} Update command completed successfully!", style("✓").green());
            println!("\n{} Restart Diapason to use the new version", style("→").cyan());
            println!("{} diapason init   # scaffold project if needed", style("→").cyan());
            println!("{} diapason --help # list available commands", style("→").cyan());
        } else {
            let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".to_string());
            println!("{} Update command exited with status: {}", style("!").yellow(), code);
            println!("{} You may need to run the command manually.", style("→").cyan());
        }

        return Ok(());
    }

    println!("\n{} Installing update...", style("→").cyan());

    match updater.install_update(force).await? {
        InstallOutcome::Updated(version) => {
            println!("{} {} installed successfully!", style("✓").green(), style(version).bold());
            println!("\n{} Restart Diapason to use the new version", style("→").cyan());
            println!("{} diapason init   # scaffold project if needed", style("→").cyan());
            println!("{} diapason --help # list available commands", style("→").cyan());
        }
        InstallOutcome::UpToDate(version) => {
            println!("{} Already up to date ({})", style("✓").green(), style(version).bold());
        }
    }

    Ok(())
}
