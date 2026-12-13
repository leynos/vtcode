//! Session-scoped tool services supplied to the runner by its host.

use super::tool_access::RunnerToolPorts;
use crate::metrics::MetricsCollector;
use crate::subagents::SubagentController;
use crate::tool_policy::ToolPolicy;
use crate::tools::ToolRegistry;
use crate::tools::circuit_breaker::CircuitBreaker;
use crate::tools::handlers::{PlanningWorkflowState, SessionToolsConfig};
use crate::tools::registry::SessionToolCatalogueState;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

#[async_trait]
pub(super) trait RunnerToolPolicy: Send + Sync {
    async fn get_tool_policy(&self, name: &str) -> ToolPolicy;
    async fn current_full_auto_allowlist(&self) -> Option<Vec<String>>;
    async fn is_denied_in_full_auto(&self, name: &str) -> bool;
    async fn enable_full_auto_permission_for_session(&self, allowed: &[String], config: SessionToolsConfig);
    fn check_shell_policy(&self, command: &str, deny_regex: &[String], deny_glob: &[String]) -> Result<()>;
}

#[async_trait]
impl RunnerToolPolicy for ToolRegistry {
    async fn get_tool_policy(&self, name: &str) -> ToolPolicy {
        ToolRegistry::get_tool_policy(self, name).await
    }

    async fn current_full_auto_allowlist(&self) -> Option<Vec<String>> {
        ToolRegistry::current_full_auto_allowlist(self).await
    }

    async fn is_denied_in_full_auto(&self, name: &str) -> bool {
        ToolRegistry::is_denied_in_full_auto(self, name).await
    }

    async fn enable_full_auto_permission_for_session(&self, allowed: &[String], config: SessionToolsConfig) {
        ToolRegistry::enable_full_auto_permission_for_session(self, allowed, config).await;
    }

    fn check_shell_policy(&self, command: &str, deny_regex: &[String], deny_glob: &[String]) -> Result<()> {
        ToolRegistry::check_shell_policy(self, command, deny_regex, deny_glob)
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
    fn shared_circuit_breaker(&self) -> Option<Arc<CircuitBreaker>>;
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

    fn shared_circuit_breaker(&self) -> Option<Arc<CircuitBreaker>> {
        ToolRegistry::shared_circuit_breaker(self)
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
    pub(super) metrics: Arc<MetricsCollector>,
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
            metrics: registry.metrics_collector(),
        }
    }
}
