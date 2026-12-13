//! AgentRunner tool access through the consumer catalogue, admission and executor ports.
//!
//! These checks retain the registry's permission and policy gates while the
//! runner uses narrow ports for name resolution and budgeted dispatch.

use super::AgentRunner;
use super::tool_dependencies::{RunnerPolicyRequest, RunnerShellPolicy};
use crate::config::constants::tools;
use crate::core::agent::harness_kernel::PreparedToolCall;
use crate::core::agent::session::AgentSessionState;
use crate::permissions::{
    ResolvedPermissionDecision, build_advertised_permission_requests, build_permission_request,
    evaluate_effective_permissions, evaluate_permissions,
};
use crate::primary_agent::primary_agent_allows_tool;
use crate::tool_policy::ToolPolicy;
use crate::tools::consumer_ports::{ToolCatalogue, ToolExecutor};
use crate::tools::file_ops::restore_exact_text_content;
use crate::tools::handlers::SessionToolsConfig;
use crate::tools::registry::{
    DispatchEffect, ExecutionPolicySnapshot, ToolErrorType, ToolExecutionError, ToolExecutionOutcome,
};
use crate::tools::{command_args, tool_intent};
use anyhow::{Result, bail};
use diapason_application::{BuiltinInvocation, CommandSource};
use serde_json::Value;
use std::sync::Arc;
use tracing::{info, warn};

/// The runner's injectable catalogue and admitted-execution seam.
pub(super) struct RunnerToolPorts {
    // Only the registry constructor binds the gateway that independently
    // checks invocation permission before executing a prepared call.
    has_invocation_review: bool,
    catalogue: Arc<dyn ToolCatalogue>,
    executor: Arc<dyn ToolExecutor<Admitted = PreparedToolCall>>,
}

impl RunnerToolPorts {
    pub(super) fn new(
        catalogue: Arc<dyn ToolCatalogue>,
        executor: Arc<dyn ToolExecutor<Admitted = PreparedToolCall>>,
    ) -> Self {
        Self { catalogue, executor, has_invocation_review: false }
    }

    pub(super) fn from_registry(registry: &Arc<crate::tools::registry::ToolRegistry>) -> Self {
        let mut ports = Self::new(registry.clone(), registry.clone());
        ports.has_invocation_review = true;
        ports
    }

    fn resolve_public_name(&self, name: &str) -> Option<String> {
        resolve_registered_tool(self.catalogue.as_ref(), name)
    }

    fn admit_public(&self, name: &str, args: &Value) -> Result<PreparedToolCall> {
        self.executor.admit_public(name, args)
    }

    pub(super) async fn model_tools(&self, config: SessionToolsConfig) -> Vec<crate::llm::provider::ToolDefinition> {
        self.catalogue.model_catalogue(config).await.into_model_tools()
    }

    async fn execute_budgeted(
        &self,
        prepared: &PreparedToolCall,
        policy: ExecutionPolicySnapshot,
        wall_clock_secs: u64,
    ) -> std::result::Result<ToolExecutionOutcome, ToolExecutionError> {
        execute_with_harness_budget(self.executor.as_ref(), prepared, policy, wall_clock_secs).await
    }
}

fn restore_exact_file_read_output(mut output: Value) -> Value {
    let Some(obj) = output.as_object_mut() else {
        return output;
    };

    let is_text_file_read = obj
        .get("content_kind")
        .and_then(Value::as_str)
        .is_some_and(|value| value == "text")
        && obj.get("path").and_then(Value::as_str).is_some();
    if !is_text_file_read {
        return output;
    }

    let Some(content) = obj.get("content").and_then(Value::as_str) else {
        return output;
    };
    let Some(size_bytes) = obj
        .get("metadata")
        .and_then(|metadata| metadata.get("data"))
        .and_then(|data| data.get("size_bytes"))
        .and_then(Value::as_u64)
    else {
        return output;
    };

    if let Some(exact_content) = restore_exact_text_content(content, size_bytes) {
        obj.insert("content".to_string(), Value::String(exact_content));
    }

    output
}

fn shell_command_for_prepared(prepared: &PreparedToolCall) -> Option<String> {
    let resolved_tool_name = prepared.canonical_name.as_str();
    let args = &prepared.effective_args;
    if let Some(BuiltinInvocation::ExecCommand(source)) = prepared.canonical_builtin.as_deref() {
        return match source {
            CommandSource::Shell(text) => Some(text.clone()),
            CommandSource::Argv(words) => Some(shell_words::join(words)),
        };
    }
    let implicit_run = resolved_tool_name == tools::UNIFIED_EXEC && tool_intent::command_session_action(args).is_none();
    if implicit_run || tool_intent::is_command_run_tool_call(resolved_tool_name, args) {
        command_args::command_text(args).ok().flatten()
    } else {
        None
    }
}

fn resolve_registered_tool(catalogue: &(impl ToolCatalogue + ?Sized), tool_name: &str) -> Option<String> {
    catalogue.resolve_public_name(tool_name).ok()
}

async fn execute_admitted_with_budget<E: ToolExecutor<Admitted = PreparedToolCall> + ?Sized>(
    executor: &E,
    prepared: &PreparedToolCall,
    policy: ExecutionPolicySnapshot,
    wall_clock_secs: u64,
) -> std::result::Result<ToolExecutionOutcome, tokio::time::error::Elapsed> {
    if wall_clock_secs == 0 {
        return Ok(executor.execute_admitted(prepared, policy).await);
    }
    tokio::time::timeout(std::time::Duration::from_secs(wall_clock_secs), executor.execute_admitted(prepared, policy))
        .await
}

async fn execute_with_harness_budget<E: ToolExecutor<Admitted = PreparedToolCall> + ?Sized>(
    executor: &E,
    prepared: &PreparedToolCall,
    policy: ExecutionPolicySnapshot,
    wall_clock_secs: u64,
) -> std::result::Result<ToolExecutionOutcome, ToolExecutionError> {
    execute_admitted_with_budget(executor, prepared, policy, wall_clock_secs)
        .await
        .map_err(|_elapsed| wall_clock_timeout_error(&prepared.canonical_name, wall_clock_secs))
}

fn wall_clock_timeout_error(tool_name: &str, wall_clock_secs: u64) -> ToolExecutionError {
    let mut error = ToolExecutionError::new(
        tool_name.to_string(),
        ToolErrorType::Timeout,
        format!("tool execution exceeded the harness wall-clock budget of {wall_clock_secs}s"),
    )
    .with_surface("agent_runner");
    // The deadline wraps dispatch. Once it expires, the runner
    // cannot prove whether a mutating tool already caused external effects.
    error.dispatch_effect = DispatchEffect::UnknownAfterDispatch;
    error.partial_state_possible = true;
    error.retryable = false;
    error
}

impl AgentRunner {
    pub(super) async fn resolve_executable_tool_name(&self, tool_name: &str) -> Option<String> {
        let canonical_name = self.tool_ports.resolve_public_name(tool_name)?;

        self.is_tool_exposed(&canonical_name).await.then_some(canonical_name)
    }

    pub(super) fn admit_tool_call(
        &self,
        tool_name: &str,
        args: Value,
        session_state: &mut AgentSessionState,
    ) -> Result<PreparedToolCall> {
        let normalized_args = self.normalize_tool_args(tool_name, args, session_state);
        let Some(active_primary_agent) = self.active_primary_agent.as_ref() else {
            return self.tool_ports.admit_public(tool_name, &normalized_args);
        };
        let normalized_tool_name = self
            .tool_ports
            .resolve_public_name(tool_name)
            .unwrap_or_else(|| tool_name.to_string());

        if matches!(normalized_tool_name.as_str(), tools::EXEC_COMMAND | tools::APPLY_PATCH) {
            // Admission selects the command or patch that dispatch will use.
            let prepared = self.tool_ports.admit_public(tool_name, &normalized_args)?;
            self.ensure_active_primary_agent_allows_tool_call(
                active_primary_agent,
                &prepared.canonical_name,
                &prepared.effective_args,
            )?;
            return Ok(prepared);
        }

        self.ensure_active_primary_agent_allows_tool_call(
            active_primary_agent,
            &normalized_tool_name,
            &normalized_args,
        )?;
        self.tool_ports.admit_public(tool_name, &normalized_args)
    }

    fn ensure_active_primary_agent_allows_tool_call(
        &self,
        active_primary_agent: &crate::primary_agent::ActivePrimaryAgent,
        normalized_tool_name: &str,
        args: &Value,
    ) -> Result<()> {
        if !primary_agent_allows_tool(active_primary_agent, normalized_tool_name) {
            bail!(
                "Tool '{}' is not permitted by active primary agent '{}'",
                normalized_tool_name,
                active_primary_agent.identity.name
            );
        }

        let current_dir = std::env::current_dir().unwrap_or_else(|_| self._workspace.clone());
        let permission_request =
            build_permission_request(&self._workspace, &current_dir, normalized_tool_name, Some(args));
        let decision = evaluate_effective_permissions(
            &self.config().permissions,
            &active_primary_agent.permissions,
            &self._workspace,
            &current_dir,
            &permission_request,
        );

        if decision == ResolvedPermissionDecision::Deny {
            bail!(
                "Tool '{}' is denied by active primary agent '{}'",
                normalized_tool_name,
                active_primary_agent.identity.name
            );
        }

        Ok(())
    }

    /// Check if a tool is exposed to the active runtime after feature gating.
    pub(super) async fn is_tool_exposed(&self, tool_name: &str) -> bool {
        if !self.features().allows_tool_name(tool_name, self.planning.is_active(), false) {
            return false;
        }

        self.is_tool_permitted_for_advertisement(tool_name).await
    }

    /// Check policy and permission gates without applying runtime mode filtering.
    pub(super) async fn is_tool_permitted_for_advertisement(&self, tool_name: &str) -> bool {
        if let Some(active_primary_agent) = self.active_primary_agent.as_ref()
            && !primary_agent_allows_tool(active_primary_agent, tool_name)
        {
            return false;
        }

        let current_dir = std::env::current_dir().unwrap_or_else(|_| self._workspace.clone());
        if tool_name == tools::EXEC_COMMAND {
            let bash_probe_args = serde_json::json!({ "cmd": "true" });
            let bash_probe =
                build_permission_request(&self._workspace, &current_dir, tool_name, Some(&bash_probe_args));
            if evaluate_permissions(&self.config().permissions, &self._workspace, &current_dir, &bash_probe).deny {
                return false;
            }
            if let Some(active_primary_agent) = self.active_primary_agent.as_ref()
                && evaluate_effective_permissions(
                    &self.config().permissions,
                    &active_primary_agent.permissions,
                    &self._workspace,
                    &current_dir,
                    &bash_probe,
                ) == ResolvedPermissionDecision::Deny
            {
                return false;
            }
        }
        let advertised_requests = if tool_name == tools::EXEC_COMMAND {
            Vec::new()
        } else {
            build_advertised_permission_requests(&self._workspace, &current_dir, tool_name)
        };
        if advertised_requests.iter().any(|request| {
            evaluate_permissions(&self.config().permissions, &self._workspace, &current_dir, request).deny
        }) {
            return false;
        }

        if let Some(active_primary_agent) = self.active_primary_agent.as_ref() {
            let permission_denied = advertised_requests.iter().any(|permission_request| {
                evaluate_effective_permissions(
                    &self.config().permissions,
                    &active_primary_agent.permissions,
                    &self._workspace,
                    &current_dir,
                    permission_request,
                ) == ResolvedPermissionDecision::Deny
            });
            if permission_denied {
                return false;
            }
        }

        matches!(
            self.tool_policy
                .decide(RunnerPolicyRequest {
                    name: tool_name,
                    permission: ResolvedPermissionDecision::Auto,
                    shell: None,
                })
                .await,
            Ok(ToolPolicy::Allow | ToolPolicy::Prompt)
        )
    }

    /// Validate if a tool name is safe, registered, and allowed by policy
    #[inline]
    pub(super) async fn is_valid_tool(&self, tool_name: &str) -> bool {
        self.resolve_executable_tool_name(tool_name).await.is_some()
    }

    /// Execute a prepared tool call, returning `(output, attempt_count)`.
    /// The attempt count reflects retries performed inside the tool registry,
    /// so callers can emit retry/recovery observability events.
    pub(super) async fn execute_prepared_tool_internal(
        &self,
        prepared: &PreparedToolCall,
    ) -> std::result::Result<(Value, u32), ToolExecutionError> {
        let resolved_tool_name = prepared.canonical_name.as_str();
        let shell_command = shell_command_for_prepared(prepared);

        let shell = shell_command.map(|command| {
            let cfg = self.config();
            let prefix = format!("DIAPASON_{}_COMMANDS_", self.agent_type.to_string().to_uppercase());
            RunnerShellPolicy {
                command,
                deny_regex: crate::utils::merge_env_patterns(&cfg.commands.deny_regex, &format!("{prefix}DENY_REGEX")),
                deny_glob: crate::utils::merge_env_patterns(&cfg.commands.deny_glob, &format!("{prefix}DENY_GLOB")),
            }
        });
        let current_dir = std::env::current_dir().unwrap_or_else(|_| self._workspace.clone());
        let request = build_permission_request(
            &self._workspace,
            &current_dir,
            resolved_tool_name,
            Some(&prepared.effective_args),
        );
        let permission = if let Some(agent) = self.active_primary_agent.as_ref() {
            evaluate_effective_permissions(
                &self.config().permissions,
                &agent.permissions,
                &self._workspace,
                &current_dir,
                &request,
            )
        } else {
            let rules = evaluate_permissions(&self.config().permissions, &self._workspace, &current_dir, &request);
            if rules.deny {
                ResolvedPermissionDecision::Deny
            } else if rules.ask {
                ResolvedPermissionDecision::Ask
            } else {
                ResolvedPermissionDecision::Auto
            }
        };
        let decision = self
            .tool_policy
            .decide(RunnerPolicyRequest { name: resolved_tool_name, permission, shell })
            .await;
        let denied = |reason: String| {
            ToolExecutionError::policy_violation(
                resolved_tool_name.to_string(),
                format!("tool denied by policy: {reason}"),
            )
            .with_surface("agent_runner")
        };
        match decision {
            Err(error) => return Err(denied(error.to_string())),
            Ok(ToolPolicy::Deny) => return Err(denied("runner policy".into())),
            // A permission-rule prompt is independent of any ordinary registry
            // prompt. This runner has no interaction port for the former.
            Ok(ToolPolicy::Prompt) if permission == ResolvedPermissionDecision::Ask => {
                return Err(denied("explicit permission review required".into()));
            }
            Ok(ToolPolicy::Prompt) if !self.tool_ports.has_invocation_review => {
                return Err(denied("invocation review required".into()));
            }
            // Leave the ordinary registry prompt to check_invocation_permission.
            // No approval token is minted or cached by the runner.
            Ok(ToolPolicy::Prompt) => info!(target = "policy", tool = resolved_tool_name, "approval_required"),
            Ok(ToolPolicy::Allow) => {}
        }

        let mut policy =
            ExecutionPolicySnapshot::default().with_max_retries(self.config().agent.harness.max_tool_retries as usize);
        policy.retry_jitter = 0.15;

        // Enforce the harness tool wall-clock budget per call. This is the
        // single chokepoint for both parallel and sequential batch paths. On
        // elapsed, preserve uncertain dispatch effects so outer recovery does
        // not replay a potentially mutating call.
        // `0` disables the bound and preserves the previous unbounded behaviour.
        let wall_clock_secs = self.config().agent.harness.max_tool_wall_clock_secs;
        let outcome = match self.tool_ports.execute_budgeted(prepared, policy, wall_clock_secs).await {
            Ok(outcome) => outcome,
            Err(error) => {
                warn!(
                    agent = ?self.agent_type,
                    tool = resolved_tool_name,
                    budget_secs = wall_clock_secs,
                    "tool execution exceeded the harness wall-clock budget; aborting"
                );
                return Err(error);
            }
        };
        let attempts = outcome.attempts;
        match outcome.result {
            Ok(output) => Ok((restore_exact_file_read_output(output), attempts)),
            Err(error) => Err(error.with_surface("agent_runner")),
        }
    }

    /// Internal tool execution, skipping validation.
    /// Use when `is_valid_tool` has already been called by the caller.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Internal validation-bypassing path is exercised only by tests and trusted callers."
        )
    )]
    pub(super) async fn execute_tool_internal(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> std::result::Result<Value, ToolExecutionError> {
        let prepared = self.tool_ports.admit_public(tool_name, args).map_err(|error| {
            ToolExecutionError::from_anyhow(tool_name, &error, 0, false, false, Some("agent_runner"))
                .with_tool_call_context(tool_name, args)
        })?;
        self.execute_prepared_tool_internal(&prepared)
            .await
            .map(|(value, _attempts)| value)
    }
}

#[cfg(test)]
mod tests;
