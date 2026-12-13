//! Canonical public tool catalogue accessors for ToolRegistry.

use crate::config::ToolDocumentationMode;
use crate::config::types::CapabilityLevel;
use crate::llm::provider::{FunctionDefinition, ToolDefinition};
use crate::llm::providers::gemini::wire::FunctionDeclaration;
use crate::subagents::is_subagent_tool;
use crate::tools::consumer_ports::ToolDescriptor;
use crate::tools::handlers::{
    SessionSurface, SessionToolCatalogue, SessionToolsConfig, ToolCallError, ToolModelCapabilities, ToolSchemaEntry,
};

use super::ToolRegistry;

impl ToolRegistry {
    pub(super) async fn rebuild_tool_assembly(&self) {
        let registrations = self.inventory.registrations_snapshot();
        let next = super::assembly::ToolAssembly::from_registrations(registrations);
        *self.tool_assembly.write().unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    }

    /// Public tool names exposed on `surface` at `capability_level`, dropping
    /// subagent tools when no subagent controller is registered.
    pub async fn public_tool_names(&self, surface: SessionSurface, capability_level: CapabilityLevel) -> Vec<String> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut names = assembly.catalogue().public_tool_names(
            SessionToolsConfig::full_public(
                surface,
                capability_level,
                ToolDocumentationMode::Full,
                ToolModelCapabilities::default(),
            )
            .with_tool_profile(
                *self
                    .active_tool_profile
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .with_planning_active(self.is_planning_active()),
        );
        if !self.has_subagent_controller() {
            names.retain(|name| !is_subagent_tool(name));
        }
        names
    }

    /// Schema entries for the catalogue under `config`, excluding subagent
    /// tools when no subagent controller is registered.
    pub async fn schema_entries(&self, config: SessionToolsConfig) -> Vec<ToolSchemaEntry> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries = assembly.catalogue().schema_entries(config);
        if !self.has_subagent_controller() {
            entries.retain(|entry| !is_subagent_tool(entry.name.as_str()));
        }
        entries
    }

    pub(crate) fn registry_model_catalogue(
        &self,
        config: SessionToolsConfig,
    ) -> crate::tools::handlers::session_tool_catalogue::ModelCatalogue {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        assembly.catalogue().model_catalogue(config, self.has_subagent_controller())
    }

    /// Metadata view for currently visible or later-selectable public tools.
    /// MCP registration identity is retained as provenance; execution still
    /// passes through the normal registry admission gateway.
    pub async fn catalogue_descriptors(
        &self,
        config: SessionToolsConfig,
        discover_profile_hidden: bool,
    ) -> Vec<ToolDescriptor> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut descriptors = assembly.catalogue().descriptors(config, discover_profile_hidden);
        if !self.has_subagent_controller() {
            descriptors.retain(|entry| !is_subagent_tool(entry.name.as_str()));
        }
        descriptors
    }

    /// Provider function declarations for the catalogue under `config`,
    /// excluding subagent tools when no subagent controller is registered.
    #[deprecated(note = "Read catalogue_descriptors and project through the Gemini adapter")]
    pub async fn function_declarations(&self, config: SessionToolsConfig) -> Vec<FunctionDeclaration> {
        gemini_function_declarations(self.catalogue_descriptors(config, false).await)
    }

    /// Model-facing tool definitions for the catalogue under `config`,
    /// excluding subagent tools when no subagent controller is registered.
    pub async fn model_tools(&self, config: SessionToolsConfig) -> Vec<ToolDefinition> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut tools = assembly.catalogue().model_tools(config);
        if !self.has_subagent_controller() {
            tools.retain(|entry| !is_subagent_tool(entry.function_name()));
        }
        tools
    }

    /// Schema entry for a public tool name, or `None` when it is unknown or a
    /// subagent tool without a registered controller.
    pub async fn schema_for_public_name(&self, name: &str, config: SessionToolsConfig) -> Option<ToolSchemaEntry> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.has_subagent_controller() && is_subagent_tool(name) {
            return None;
        }
        assembly.catalogue().schema_for_name(name, config)
    }

    pub(crate) fn resolve_public_tool_name_sync(&self, name: &str) -> Result<String, ToolCallError> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        assembly
            .resolve_public_tool(name)
            .map(|resolution| resolution.registration_name().to_string())
    }

    pub(super) fn resolve_public_tool(
        &self,
        name: &str,
    ) -> Result<super::assembly::PublicToolResolution, ToolCallError> {
        let assembly = self.tool_assembly.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        assembly.resolve_public_tool(name)
    }

    pub(crate) fn resolve_public_tool_name(&self, name: &str) -> Result<String, ToolCallError> {
        self.resolve_public_tool_name_sync(name)
    }
}

impl SessionToolCatalogue {
    /// Returns Gemini function declarations for all visible tools.
    #[deprecated(note = "Read descriptors and project through the Gemini adapter")]
    pub fn function_declarations(&self, config: SessionToolsConfig) -> Vec<FunctionDeclaration> {
        gemini_function_declarations(self.descriptors(config, false))
    }
}

pub(super) fn gemini_function_declarations(descriptors: Vec<ToolDescriptor>) -> Vec<FunctionDeclaration> {
    descriptors
        .into_iter()
        .map(|entry| {
            FunctionDeclaration::from(FunctionDefinition {
                name: entry.name,
                description: entry.description,
                parameters: entry.parameters,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::assembly::public_tool_name_candidates;

    #[test]
    fn public_tool_name_candidates_keep_lowercase_human_label() {
        let candidates = public_tool_name_candidates("Exec code");
        assert!(candidates.iter().any(|candidate| candidate == "exec code"));
        assert!(candidates.iter().any(|candidate| candidate == "exec_code"));
    }

    #[test]
    fn public_tool_name_candidates_strip_tool_prefixes() {
        let candidates = public_tool_name_candidates("functions.read_file");
        assert!(candidates.iter().any(|candidate| candidate == "read_file"));
    }
}
