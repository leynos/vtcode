//! Safety checks for Diapason operations
//!
//! This module provides safety validations for potentially expensive
//! or resource-intensive operations to ensure user control and efficiency.

use crate::config::models::ModelId;
use crate::utils::colours::style;
use anyhow::Result;

/// Execution mode used by safety recommendations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    /// One agent using the decision ledger.
    SingleCoder,
}

/// Safety validation utilities for Diapason operations
pub struct SafetyValidator;

impl SafetyValidator {
    /// Require the caller to authorize cost-sensitive model use. Core never
    /// consumes stdin, which may carry ACP requests or the task itself.
    pub fn validate_model_usage(
        requested_model: &str,
        _task_description: Option<&str>,
        skip_confirmations: bool,
    ) -> Result<String> {
        use crate::config::constants::models;
        let requires_confirmation = requested_model == models::GEMINI_3_7_FLASH;
        anyhow::ensure!(
            skip_confirmations || !requires_confirmation,
            "model selection requires explicit confirmation from the caller"
        );
        Ok(requested_model.to_owned())
    }

    /// Validate agent mode selection based on task complexity and user preferences
    /// Returns the recommended agent mode with user confirmation if needed
    pub fn validate_agent_mode(_task_description: &str, _skip_confirmations: bool) -> Result<AgentMode> {
        // Always use single-agent mode
        eprintln!("{}", style("Using single-agent mode with Decision Ledger").green());
        Ok(AgentMode::SingleCoder)
    }

    /// Check if a model switch is safe and cost-effective
    pub fn is_model_switch_safe(from_model: &str, to_model: &str) -> bool {
        use std::str::FromStr;
        let from_id = ModelId::from_str(from_model).ok();
        let to_id = ModelId::from_str(to_model).ok();

        match (from_id, to_id) {
            (Some(from), Some(to)) => {
                // Switching to Pro model requires confirmation
                !matches!(to, ModelId::Gemini37Flash) || matches!(from, ModelId::Gemini37Flash)
            }
            _ => true, // Unknown models are allowed
        }
    }

    /// Display safety recommendations for the current configuration
    pub fn display_safety_recommendations(model: &str, agent_mode: &AgentMode, task_description: Option<&str>) {
        eprintln!("{}", style(" Safety Configuration Summary").cyan().bold());
        eprintln!("Model: {}", style(model).green());
        eprintln!("Agent Mode: {}", style(format!("{agent_mode:?}")).green());

        if let Some(task) = task_description {
            eprintln!("Task: {}", style(task).cyan());
        }

        eprintln!();

        // Model-specific recommendations
        use crate::config::constants::models;
        match model {
            s if s == models::google::GEMINI_3_FLASH_PREVIEW => {
                eprintln!("{}", style("[FAST] Using balanced model:").green());
                eprintln!("• Good quality responses");
                eprintln!("• Reasonable cost");
                eprintln!("• Fast response times");
            }
            s if s == models::google::GEMINI_3_7_FLASH => {
                eprintln!("{}", style("Using most capable model:").cyan());
                eprintln!("• Highest quality responses");
                eprintln!("• Higher cost per token");
                eprintln!("• Slower response times");
            }
            _ => {}
        }

        // Agent mode recommendations
        match agent_mode {
            AgentMode::SingleCoder => {
                eprintln!("{}", style("Single-Agent System:").cyan());
                eprintln!("• Streamlined execution");
                eprintln!("• Decision Ledger tracking");
                eprintln!("• Lower API costs");
                eprintln!("• Faster task completion");
                eprintln!("• Best for most development tasks");
            }
        }

        eprintln!();
    }

    /// Validate resource usage and warn about potential costs
    pub fn validate_resource_usage(
        model: &str,
        _agent_mode: &AgentMode,
        estimated_tokens: Option<usize>,
    ) -> Result<bool> {
        use crate::config::constants::models;
        let mut warnings = Vec::new();

        // Check for expensive model usage
        if model == models::google::GEMINI_3_7_FLASH {
            warnings.push("Using most expensive model (Gemini 3 Pro)");
        }

        // Single-agent mode uses standard resource usage

        // Check for high token usage
        if let Some(tokens) = estimated_tokens
            && tokens > 10000
        {
            warnings.push("High token usage estimated (>10k tokens)");
        }

        if !warnings.is_empty() {
            eprintln!("{}", style(" Resource Usage Warning").red().bold());
            for warning in &warnings {
                eprintln!("• {warning}");
            }
            eprintln!();

            // Only the invoking client can obtain explicit approval.
            return Ok(false);
        }

        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentMode, SafetyValidator};
    use crate::config::constants::models::google::GEMINI_3_7_FLASH;

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn sensitive_model_requires_caller_authorization(#[case] authorized: bool) {
        let result = SafetyValidator::validate_model_usage(GEMINI_3_7_FLASH, None, authorized);
        assert_eq!(result.is_ok(), authorized);
    }

    #[rstest::rstest]
    #[case(10_000, true)]
    #[case(10_001, false)]
    fn resource_warnings_require_client_approval(#[case] tokens: usize, #[case] allowed: bool) -> anyhow::Result<()> {
        assert_eq!(SafetyValidator::validate_resource_usage("other", &AgentMode::SingleCoder, Some(tokens))?, allowed);
        Ok(())
    }
}
