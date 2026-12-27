//! Interactive session dispatch.
use crate::session::{ResumeSession, SessionContinuation, apply_resume_runtime_overrides, prepare_session_vt_config};
use anyhow::Result;
use diapason_core::config::loader::DiapasonConfig;
use diapason_core::config::types::AgentConfig as CoreAgentConfig;
use diapason_core::core::interfaces::session::PlanningEntrySource;
use diapason_core::core::interfaces::{SessionRuntime, SessionRuntimeParams};

#[cfg_attr(feature = "profiling", hotpath::measure)]
pub(crate) async fn run_single_agent_loop(
    config: &CoreAgentConfig,
    initial_vt_cfg: Option<DiapasonConfig>,
    skip_confirmations: bool,
    full_auto: bool,
    primary_agent_explicitly_configured: bool,
    planning_entry_source: PlanningEntrySource,
    resume: Option<SessionContinuation>,
) -> Result<()> {
    let mut runtime_cfg = config.clone();
    if let Some(resume_session) = resume.as_ref() {
        apply_resume_runtime_overrides(&mut runtime_cfg, resume_session);
    }
    let vt_cfg = prepare_session_vt_config(initial_vt_cfg, &runtime_cfg, resume.as_ref());

    let runtime = if runtime_cfg
        .provider
        .eq_ignore_ascii_case(crate::codex_app_server::CODEX_PROVIDER)
    {
        EitherRuntime::Codex(crate::codex_app_server::CodexSessionRuntime)
    } else {
        EitherRuntime::Unified(crate::agent::runloop::unified::UnifiedSessionRuntime)
    };
    let mut steering_receiver = None;
    let params = SessionRuntimeParams::new(
        &runtime_cfg,
        vt_cfg,
        skip_confirmations,
        full_auto,
        primary_agent_explicitly_configured,
        planning_entry_source,
        resume,
        &mut steering_receiver,
    );
    runtime.run_session(params).await
}

enum EitherRuntime {
    Unified(crate::agent::runloop::unified::UnifiedSessionRuntime),
    Codex(crate::codex_app_server::CodexSessionRuntime),
}

impl EitherRuntime {
    async fn run_session(self, params: SessionRuntimeParams<'_, ResumeSession>) -> Result<()> {
        match self {
            Self::Unified(runtime) => runtime.run_session(params).await,
            Self::Codex(runtime) => runtime.run_session(params).await,
        }
    }
}
