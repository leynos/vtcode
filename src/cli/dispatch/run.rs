use anyhow::Result;
use diapason_core::cli::args::AskCommandOptions;
use diapason_core::config::loader::DiapasonConfig;
use diapason_core::config::types::AgentConfig as CoreAgentConfig;

use crate::cli::analyse;

pub(crate) async fn handle_ask_single_command(
    core_cfg: CoreAgentConfig,
    vt_cfg: Option<DiapasonConfig>,
    prompt: Option<String>,
    options: AskCommandOptions,
) -> Result<()> {
    let prompt_vec = prompt.into_iter().collect::<Vec<_>>();
    if core_cfg.provider.eq_ignore_ascii_case(crate::codex_app_server::CODEX_PROVIDER) {
        crate::codex_app_server::handle_codex_ask_command(core_cfg, prompt_vec, vt_cfg.as_ref(), options).await
    } else {
        diapason_core::commands::ask::handle_ask_command(core_cfg, prompt_vec, options).await
    }
}

pub(super) async fn handle_analyse_command(
    core_cfg: CoreAgentConfig,
    vt_cfg: Option<DiapasonConfig>,
    analysis_type: analyse::AnalysisType,
) -> Result<()> {
    if core_cfg.provider.eq_ignore_ascii_case(crate::codex_app_server::CODEX_PROVIDER) {
        let prompt = codex_analyse_prompt(&analysis_type);
        let completed = crate::codex_app_server::run_codex_noninteractive(
            &core_cfg,
            vt_cfg.as_ref(),
            crate::codex_app_server::CodexNonInteractiveRun {
                prompt,
                read_only: true,
                skip_confirmations: true,
                ephemeral: true,
                resume_thread_id: None,
                seed_messages: Vec::new(),
                review_target: None,
            },
        )
        .await?;
        println!("{}", completed.output);
        return Ok(());
    }

    diapason_core::commands::analyse::handle_analyse_command(
        core_cfg,
        analysis_type.default_depth().to_string(),
        "text".to_string(),
    )
    .await
}

fn codex_analyse_prompt(analysis_type: &analyse::AnalysisType) -> String {
    let focus = match analysis_type {
        analyse::AnalysisType::Full => {
            "architecture, main subsystems, risks, and the most important next investigation areas"
        }
        analyse::AnalysisType::Structure => {
            "project structure, entrypoints, crate/module boundaries, and code organization"
        }
        analyse::AnalysisType::Security => {
            "security-relevant trust boundaries, dangerous operations, auth, and likely security gaps"
        }
        analyse::AnalysisType::Performance => {
            "performance-sensitive paths, avoidable work, I/O hotspots, and likely bottlenecks"
        }
        analyse::AnalysisType::Dependencies => {
            "dependency shape, integration boundaries, and notable external coupling"
        }
        analyse::AnalysisType::Complexity => {
            "complex control flow, high-risk modules, and areas likely to be hard to change safely"
        }
    };

    format!(
        "Analyse the current workspace with read-only permissions. Focus on {focus}. Ground the answer in the repository, include concise file references when useful, and do not modify files or request additional user input."
    )
}
