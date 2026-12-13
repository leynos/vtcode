//! Session-scoped tool services supplied to the runner by its host.

use super::tool_access::RunnerToolPorts;
use crate::core::agent::error_recovery::ErrorRecoveryState;
use crate::subagents::SubagentController;
use crate::tool_policy::ToolPolicy;
use crate::tools::ToolRegistry;
use crate::tools::circuit_breaker::ToolCircuitDiagnostics;
use crate::tools::handlers::{PlanningWorkflowState, SessionToolsConfig};
use crate::tools::registry::SessionToolCatalogueState;
use anyhow::Result;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;

/// Inputs for one exposure or dispatch decision. Only dispatch has shell text.
pub(super) struct RunnerPolicyRequest<'a> {
    pub name: &'a str,
    pub permission: crate::permissions::ResolvedPermissionDecision,
    pub shell: Option<RunnerShellPolicy>,
}

pub(super) struct RunnerShellPolicy {
    pub command: String,
    pub deny_regex: Vec<String>,
    pub deny_glob: Vec<String>,
}

impl RunnerPolicyRequest<'_> {
    pub(super) fn resolve(&self, policy: ToolPolicy, outside_allowlist: bool) -> ToolPolicy {
        use crate::permissions::ResolvedPermissionDecision as Permission;
        match (outside_allowlist, self.permission, policy) {
            (true, _, _) | (_, Permission::Deny, _) | (_, _, ToolPolicy::Deny) => ToolPolicy::Deny,
            (_, Permission::Ask, _) | (_, _, ToolPolicy::Prompt) => ToolPolicy::Prompt,
            _ => ToolPolicy::Allow,
        }
    }
}

#[async_trait]
pub(super) trait RunnerToolPolicy: Send + Sync {
    /// Prompt is an outstanding obligation. Only the invocation-bound gateway
    /// can discharge it. Advertising a tool never approves its execution.
    async fn decide(&self, request: RunnerPolicyRequest<'_>) -> Result<ToolPolicy>;
    async fn current_full_auto_allowlist(&self) -> Option<Vec<String>>;
    async fn enable_full_auto_permission_for_session(&self, allowed: &[String], config: SessionToolsConfig);
}

#[async_trait]
impl RunnerToolPolicy for ToolRegistry {
    async fn decide(&self, request: RunnerPolicyRequest<'_>) -> Result<ToolPolicy> {
        if let Some(shell) = &request.shell {
            self.check_shell_policy(&shell.command, &shell.deny_regex, &shell.deny_glob)?;
        }
        Ok(request.resolve(self.get_tool_policy(request.name).await, self.is_denied_in_full_auto(request.name).await))
    }

    async fn current_full_auto_allowlist(&self) -> Option<Vec<String>> {
        ToolRegistry::current_full_auto_allowlist(self).await
    }

    async fn enable_full_auto_permission_for_session(&self, allowed: &[String], config: SessionToolsConfig) {
        ToolRegistry::enable_full_auto_permission_for_session(self, allowed, config).await;
    }
}

#[async_trait]
pub(super) trait RunnerToolSession: Send + Sync {
    async fn initialize(&self) -> Result<()>;
    fn begin_task(&self, session_id: &str, task_id: &str);
    fn clear_task(&self);
    fn set_planning(&self, active: bool);
    fn attach_subagents(&self, controller: Arc<SubagentController>);
    async fn available_tools(&self) -> Vec<String>;
    fn is_mutating_tool(&self, name: &str) -> bool;
}

#[async_trait]
impl RunnerToolSession for ToolRegistry {
    async fn initialize(&self) -> Result<()> {
        self.initialize_async().await
    }

    fn begin_task(&self, session_id: &str, task_id: &str) {
        self.set_harness_session(session_id);
        self.set_harness_task(Some(task_id.to_owned()));
    }

    fn clear_task(&self) {
        self.set_harness_task(None);
    }

    fn set_planning(&self, active: bool) {
        if active {
            self.enable_planning();
        } else {
            self.disable_planning();
        }
    }

    fn attach_subagents(&self, controller: Arc<SubagentController>) {
        self.set_subagent_controller(controller);
    }

    async fn available_tools(&self) -> Vec<String> {
        ToolRegistry::available_tools(self).await
    }

    fn is_mutating_tool(&self, name: &str) -> bool {
        ToolRegistry::is_mutating_tool(self, name)
    }
}

/// The runner records observations without depending on the host's collectors.
pub(super) trait RunnerObservations: Send + Sync {
    fn record_sdk_tool_definition_tokens(&self, tokens: u64);
    fn record_retry_attempt(&self);
    fn record_retry_success(&self);
    fn record_retry_exhausted(&self);
    fn circuit_diagnostics(&self, tool_name: &str) -> Option<ToolCircuitDiagnostics>;
    fn record_circuit_transition(
        &self,
        recovery: &Mutex<ErrorRecoveryState>,
        tool_name: &str,
        before: &ToolCircuitDiagnostics,
    );
}

impl RunnerObservations for ToolRegistry {
    fn record_sdk_tool_definition_tokens(&self, tokens: u64) {
        self.metrics_collector().record_sdk_tool_definition_tokens(tokens);
    }

    fn record_retry_attempt(&self) {
        self.metrics_collector().record_retry_attempt();
    }

    fn record_retry_success(&self) {
        self.metrics_collector().record_retry_success();
    }

    fn record_retry_exhausted(&self) {
        self.metrics_collector().record_retry_exhausted();
    }

    fn circuit_diagnostics(&self, tool_name: &str) -> Option<ToolCircuitDiagnostics> {
        self.shared_circuit_breaker().map(|breaker| breaker.get_diagnostics(tool_name))
    }

    fn record_circuit_transition(
        &self,
        recovery: &Mutex<ErrorRecoveryState>,
        tool_name: &str,
        before: &ToolCircuitDiagnostics,
    ) {
        if let Some(breaker) = self.shared_circuit_breaker() {
            recovery
                .lock()
                .record_circuit_transition_from_snapshot(&breaker, tool_name, before);
        }
    }
}

/// Harness verification uses the host command path, separate from public tool admission.
#[async_trait]
pub(super) trait RunnerVerification: Send + Sync {
    async fn verify(&self, request: Value) -> Result<Value>;
}

#[async_trait]
impl RunnerVerification for ToolRegistry {
    async fn verify(&self, request: Value) -> Result<Value> {
        self.execute_harness_command_session(request).await
    }
}

pub(super) struct RunnerToolDependencies {
    pub(super) ports: RunnerToolPorts,
    pub(super) policy: Arc<dyn RunnerToolPolicy>,
    pub(super) session: Arc<dyn RunnerToolSession>,
    pub(super) verification: Arc<dyn RunnerVerification>,
    pub(super) planning: PlanningWorkflowState,
    pub(super) catalogue: Arc<SessionToolCatalogueState>,
    pub(super) observations: Arc<dyn RunnerObservations>,
}

impl RunnerToolDependencies {
    pub(super) fn from_registry(registry: &Arc<ToolRegistry>) -> Self {
        Self {
            ports: RunnerToolPorts::new(registry.clone(), registry.clone()),
            policy: registry.clone(),
            session: registry.clone(),
            verification: registry.clone(),
            planning: registry.planning_workflow_state(),
            catalogue: registry.tool_catalogue_state(),
            observations: registry.clone(),
        }
    }
}
