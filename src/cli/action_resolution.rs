use crate::startup::StartupContext;
use anyhow::Result;
use diapason_core::cli::args::{AskCommandOptions, Cli, Commands};

use super::adapters::ask_options;

#[derive(Debug, Clone)]
pub(crate) enum ResolvedCliAction {
    Ask {
        prompt: Option<String>,
        options: AskCommandOptions,
    },
    FullAuto {
        prompt: String,
    },
    Command(Commands),
}

pub(crate) fn resolve_action(
    args: &Cli,
    startup: &StartupContext,
    print_mode: Option<String>,
) -> Result<ResolvedCliAction> {
    if let Some(prompt) = print_mode {
        return Ok(ResolvedCliAction::Ask {
            prompt: Some(prompt),
            options: ask_options(args, None, startup.skip_confirmations),
        });
    }

    if let Some(prompt) = startup.automation_prompt.clone() {
        return Ok(ResolvedCliAction::FullAuto { prompt });
    }

    let command = args
        .command
        .clone()
        .ok_or_else(|| anyhow::anyhow!("No task selected. Use diapason ask, exec or acp standard."))?;
    Ok(ResolvedCliAction::Command(command))
}

pub(crate) fn reject_retired_session(args: &Cli) -> Result<()> {
    if matches!(args.command, Some(Commands::Chat | Commands::ChatVerbose)) {
        anyhow::bail!(
            "Terminal chat has been removed. Use diapason ask for a question, diapason exec for a task or diapason acp standard for an editor session."
        );
    }
    if matches!(args.command, Some(Commands::Continue))
        || args.resume_session.is_some()
        || args.continue_latest
        || args.fork_session.is_some()
        || args.summarize
        || args.session_id.is_some()
    {
        anyhow::bail!(
            "The interactive session picker has been removed. For saved exec tasks use diapason exec resume SESSION_ID PROMPT or diapason exec resume --last PROMPT. Add --fork for a full history copy."
        );
    }
    if args.all
        && !matches!(
            args.command,
            Some(Commands::Exec {
                command: Some(diapason_core::cli::args::ExecSubcommand::Resume(_)),
                ..
            })
        )
    {
        anyhow::bail!("Use --all with diapason exec resume --last.");
    }
    Ok(())
}
