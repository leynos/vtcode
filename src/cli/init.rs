use anyhow::{Context, Result, anyhow, bail};
use diapason_core::commands::init::{
    GuidedInitAnswer, GuidedInitAnswers, GuidedInitOverwriteState, GuidedInitQuestion, GuidedInitQuestionKey,
    prepare_guided_init, render_agents_md, write_agents_file,
};
use diapason_core::config::loader::DiapasonConfig;
use diapason_core::utils::file_utils::ensure_dir_exists;
use diapason_core::utils::tty::TtyExt;
use std::io::{self, Write};
use std::path::Path;

/// Handle the init command
pub async fn handle_init_command(workspace: &Path, force: bool) -> Result<()> {
    println!("[INIT]");
    println!("  {:16} {}", "workspace", workspace.display());
    println!("  {:16} {}", "force", force);

    ensure_dir_exists(workspace).await?;

    DiapasonConfig::bootstrap_project(workspace, force).with_context(|| "failed to initialize configuration files")?;

    let plan = prepare_guided_init(workspace, force)?;
    let stdin_is_tty = io::stdin().is_tty_ext();

    if matches!(plan.overwrite_state, GuidedInitOverwriteState::Confirm) && !stdin_is_tty {
        bail!(
            "AGENTS.md already exists at {}. Re-run interactively or pass `diapason init --force` to overwrite it non-interactively.",
            plan.path.display()
        );
    }

    let should_write = match plan.overwrite_state {
        GuidedInitOverwriteState::Skip | GuidedInitOverwriteState::Force => true,
        GuidedInitOverwriteState::Confirm => prompt_overwrite_confirmation(&plan.path)?,
    };

    if should_write {
        let answers = if plan.questions.is_empty() {
            GuidedInitAnswers::default()
        } else if stdin_is_tty {
            prompt_guided_answers(&plan.questions)?
        } else {
            println!("Using inferred defaults for {} initialization question(s).", plan.questions.len());
            GuidedInitAnswers::default()
        };

        let content = render_agents_md(&plan, &answers)?;
        let overwrite_existing =
            matches!(plan.overwrite_state, GuidedInitOverwriteState::Confirm | GuidedInitOverwriteState::Force);
        let report = write_agents_file(workspace, &content, overwrite_existing)?;
        println!("  {:16} {}", "agents", report.path.display());
    } else {
        println!("Keeping existing AGENTS.md. Other workspace scaffolding still completed.");
    }

    Ok(())
}

fn prompt_overwrite_confirmation(path: &Path) -> Result<bool> {
    loop {
        print!("AGENTS.md already exists at {}. Overwrite it? [y/N]: ", path.display());
        io::stdout().flush().context("failed to flush overwrite prompt")?;

        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .context("failed to read overwrite confirmation")?;

        match input.trim().to_ascii_lowercase().as_str() {
            "" | "n" | "no" => return Ok(false),
            "y" | "yes" => return Ok(true),
            _ => println!("Enter `y` to overwrite or press Enter to keep the current file."),
        }
    }
}

fn prompt_guided_answers(questions: &[GuidedInitQuestion]) -> Result<GuidedInitAnswers> {
    let mut answers = GuidedInitAnswers::default();

    for question in questions {
        println!();
        println!("{} {}", question.header, question.prompt);

        for (index, option) in question.options.iter().enumerate() {
            println!("  {}) {}{}", index + 1, option.label, if option.recommended { " [default]" } else { "" });
            println!("     {}", option.description);
        }

        let custom_index = question.options.len() + 1;
        if question.allow_custom {
            println!("  {custom_index}) Custom");
            println!("     Type your own answer.");
        }

        let recommended_index = question
            .options
            .iter()
            .position(|option| option.recommended)
            .map(|index| index + 1);

        loop {
            print!("Select an option{}: ", recommended_index.map(|index| format!(" [{index}]")).unwrap_or_default());
            io::stdout().flush().context("failed to flush initialization prompt")?;

            let mut input = String::new();
            io::stdin()
                .read_line(&mut input)
                .context("failed to read initialization answer")?;

            let trimmed = input.trim();
            if trimmed.is_empty()
                && let Some(index) = recommended_index
                && let Some(option) = question.options.get(index - 1)
            {
                answers.insert(
                    GuidedInitAnswer::from_input(question.key, Some(&option.value), None)
                        .ok_or_else(|| anyhow!("recommended option produced empty answer"))?,
                );
                break;
            }

            if let Ok(index) = trimmed.parse::<usize>() {
                if let Some(option) = question.options.get(index.saturating_sub(1)) {
                    answers.insert(
                        GuidedInitAnswer::from_input(question.key, Some(&option.value), None)
                            .ok_or_else(|| anyhow!("selected option produced empty answer"))?,
                    );
                    break;
                }
                if question.allow_custom && index == custom_index {
                    let custom = prompt_custom_answer(question.key)?;
                    answers.insert(
                        GuidedInitAnswer::from_input(question.key, None, Some(&custom))
                            .ok_or_else(|| anyhow!("custom prompt produced empty answer"))?,
                    );
                    break;
                }
            }

            if question.allow_custom && !trimmed.is_empty() {
                answers.insert(
                    GuidedInitAnswer::from_input(question.key, None, Some(trimmed))
                        .ok_or_else(|| anyhow!("typed custom input is empty"))?,
                );
                break;
            }

            println!("Pick one of the numbered options.");
        }
    }

    Ok(answers)
}

fn prompt_custom_answer(key: GuidedInitQuestionKey) -> Result<String> {
    print!("{} [{}]: ", key.custom_label(), key.custom_placeholder());
    io::stdout().flush().context("failed to flush custom initialization prompt")?;

    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .context("failed to read custom initialization answer")?;

    let trimmed = input.trim();
    Ok(trimmed.to_string())
}
