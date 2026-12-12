//! Tool snapshot construction for the agent runner.
//!
//! Assembles the session tool configuration and builds the exposed tool
//! definitions passed to the provider, keeping mode projections stable.

use super::AgentRunner;
use crate::config::types::CapabilityLevel;
use crate::core::agent::harness_kernel::SessionToolCatalogueSnapshot;
use crate::llm::provider::{LLMRequest, ToolDefinition};
use crate::tools::handlers::session_tool_catalogue::project_model_tools;
use crate::tools::handlers::{SessionSurface, SessionToolsConfig, ToolModelCapabilities};
use anyhow::{Result, anyhow};
use hashbrown::HashSet;

impl AgentRunner {
    pub(super) async fn model_tools_from_catalogue(&self, config: SessionToolsConfig) -> Vec<ToolDefinition> {
        project_model_tools(self.tool_ports.descriptors(config.clone()).await, config)
    }

    fn session_tools_config_for_snapshot(
        &self,
        planning_active: bool,
        request_user_input_enabled: bool,
    ) -> SessionToolsConfig {
        SessionToolsConfig {
            surface: SessionSurface::AgentRunner,
            capability_level: CapabilityLevel::CodeSearch,
            documentation_mode: self.config().agent.tool_documentation_mode,
            planning_active,
            request_user_input_enabled,
            model_capabilities: ToolModelCapabilities::for_model_name(&self.model),
            deferred_tool_policy: crate::tools::handlers::deferred_tool_policy_for_runtime(
                crate::llm::factory::infer_provider(Some(&self.config().agent.provider), &self.model),
                self.provider_client.supports_responses_compaction(&self.model),
                Some(self.config()),
            ),
            anthropic_native_memory_enabled: crate::tools::handlers::anthropic_native_memory_enabled_for_runtime(
                crate::llm::factory::infer_provider(Some(&self.config().agent.provider), &self.model),
                &self.model,
                Some(self.config()),
            ),
            tool_profile: self.config().tools.profile,
        }
    }

    /// Build the tool snapshot exposed to the provider, retaining both the
    /// planning and normal projections so definitions stay stable across mode
    /// transitions.
    async fn build_exposed_tool_snapshot(&self) -> Result<SessionToolCatalogueSnapshot> {
        let planning_active = self.tool_registry.is_planning_active();
        let request_user_input_enabled = false;
        // Keep definitions stable across runtime mode transitions by retaining
        // both projections. Use the planning projection first so multi-action
        // schemas stay masked to their planning-safe shape when a tool exists
        // in both modes. Active names still follow the current profile, mode,
        // permissions, and allow-list.
        let planning_config = self.session_tools_config_for_snapshot(true, true);
        let mut definitions = self.model_tools_from_catalogue(planning_config).await;
        let mut definition_names: HashSet<String> =
            definitions.iter().map(|tool| tool.function_name().to_string()).collect();
        let normal_config = self.session_tools_config_for_snapshot(false, true);
        for tool in self.model_tools_from_catalogue(normal_config).await {
            if definition_names.insert(tool.function_name().to_string()) {
                definitions.push(tool);
            }
        }
        let runtime_config = self.session_tools_config_for_snapshot(planning_active, false);
        let runtime_tools = self.model_tools_from_catalogue(runtime_config).await;
        if let Some(runtime_task_tracker) = runtime_tools
            .iter()
            .find(|tool| tool.function_name() == crate::config::constants::tools::TASK_TRACKER)
        {
            if let Some(existing) = definitions
                .iter_mut()
                .find(|tool| tool.function_name() == crate::config::constants::tools::TASK_TRACKER)
            {
                *existing = runtime_task_tracker.clone();
            } else {
                definitions.push(runtime_task_tracker.clone());
            }
        }
        let mut runtime_tool_names: HashSet<String> =
            runtime_tools.into_iter().map(|tool| tool.function_name().to_string()).collect();
        if let Some(full_auto_allowlist) = self.tool_registry.current_full_auto_allowlist().await {
            runtime_tool_names.extend(full_auto_allowlist);
        }
        let supports_active_name_restriction = self.provider_client.supports_native_allowed_tools(&self.model);
        let mut active_tool_names = Vec::new();
        let mut exposed_definitions = Vec::new();
        for tool in definitions {
            let tool_name = tool.function_name().to_string();
            if !self.is_tool_permitted_for_advertisement(tool_name.as_str()).await {
                continue;
            }
            let active = runtime_tool_names.contains(&tool_name) && self.is_tool_exposed(tool_name.as_str()).await;
            if active {
                active_tool_names.push(tool_name);
            }
            if supports_active_name_restriction || active {
                exposed_definitions.push(tool);
            }
        }

        Ok(self
            .tool_registry
            .tool_catalogue_state()
            .snapshot_for_stable_defs_with_active_names(
                exposed_definitions,
                active_tool_names,
                planning_active,
                request_user_input_enabled,
            ))
    }

    async fn build_exposed_tool_definitions(&self) -> Result<Vec<ToolDefinition>> {
        let snapshot = self.build_exposed_tool_snapshot().await?;
        let active_tool_names: HashSet<&str> = snapshot.active_tool_names.iter().map(String::as_str).collect();
        Ok(snapshot
            .snapshot
            .as_ref()
            .map(|defs| {
                defs.iter()
                    .filter(|tool| active_tool_names.contains(tool.function_name()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Build universal ToolDefinitions for the current agent.
    pub(crate) async fn build_universal_tools(&self) -> Result<Vec<ToolDefinition>> {
        if let Some(definitions) = self.tool_definitions_override.read().clone() {
            return Ok(definitions);
        }
        self.build_exposed_tool_definitions().await
    }

    /// Build a tool snapshot that honours an explicit definition override
    /// before falling back to the provider-exposed snapshot.
    pub(crate) async fn build_universal_tool_snapshot(&self) -> Result<SessionToolCatalogueSnapshot> {
        if let Some(definitions) = self.tool_definitions_override.read().clone() {
            return Ok(self.tool_registry.tool_catalogue_state().snapshot_for_defs(
                definitions,
                self.tool_registry.is_planning_active(),
                false,
            ));
        }
        self.build_exposed_tool_snapshot().await
    }

    /// Validate LLM request before sending to provider.
    ///
    /// Cheap pre-flight gate: catches malformed requests (empty system prompt,
    /// no messages, duplicate tool names, or required schema fields missing
    /// from properties) before paying for an API round-trip. Borrows-only;
    /// no allocations beyond the pre-sized name set.
    ///
    /// # Errors
    ///
    /// Returns the first invariant violation encountered.
    pub(super) fn validate_llm_request(&self, request: &LLMRequest) -> Result<()> {
        if request.system_prompt.as_ref().is_none_or(|s| s.trim().is_empty()) {
            return Err(anyhow!("system prompt cannot be empty"));
        }
        if request.messages.is_empty() {
            return Err(anyhow!("message history cannot be empty"));
        }
        if request.model.trim().is_empty() {
            return Err(anyhow!("model identifier cannot be empty"));
        }

        if let Some(tools) = request.tools.as_deref() {
            let mut seen: HashSet<&str> = HashSet::with_capacity(tools.len());
            for tool in tools {
                validate_tool_definition(tool, &mut seen)?;
            }
        }

        Ok(())
    }
}

/// Validate a single tool definition for schema correctness.
///
/// Borrows the tool name into `seen` to detect duplicates without cloning.
fn validate_tool_definition<'a>(tool: &'a ToolDefinition, seen: &mut HashSet<&'a str>) -> Result<()> {
    let Some(func) = tool.function.as_ref() else {
        return Ok(());
    };

    let name = func.name.as_str();
    if name.trim().is_empty() {
        return Err(anyhow!("tool function name cannot be empty"));
    }
    if !seen.insert(name) {
        return Err(anyhow!("duplicate tool name: {name}"));
    }

    if let Some(obj) = func.parameters.as_object()
        && let Some(required_arr) = obj.get("required").and_then(|v| v.as_array())
        && let Some(props) = obj.get("properties").and_then(|p| p.as_object())
    {
        for req in required_arr.iter().filter_map(|v| v.as_str()) {
            if !props.contains_key(req) {
                return Err(anyhow!("tool '{name}' has required field '{req}' not in properties"));
            }
        }
    }
    Ok(())
}
