//! Narrow consumer views over the existing tool registry gateway.
//!
//! The registry remains the adapter. A consumer cannot execute a raw request
//! through these ports: admission must produce a prepared call first.

use crate::core::agent::harness_kernel::PreparedToolCall;
use crate::tools::handlers::session_tool_catalogue::ModelCatalogue;
use crate::tools::handlers::{SessionToolsConfig, ToolCallError};
use crate::tools::registry::{ExecutionPolicySnapshot, ToolExecutionOutcome, ToolRegistry};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

/// Provider-neutral metadata for a currently visible tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDescriptor {
    /// Public tool name.
    pub name: String,
    /// Human-facing description.
    pub description: String,
    /// JSON schema for arguments.
    pub parameters: Value,
    /// Backing registration identity; MCP discovery never authorizes launch.
    pub registration_name: String,
    /// Origin of the descriptor.
    pub source: ToolDescriptorSource,
    /// Model-facing tool kind before provider projection.
    pub kind: ToolDescriptorKind,
    /// Optional discovery namespace, including MCP server provenance.
    pub namespace: Option<ToolDescriptorNamespace>,
    /// Whether policy permits this entry to be deferred by a provider adapter.
    pub defer_eligible: bool,
}

/// Provider-neutral origin of a catalogue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDescriptorSource {
    Builtin,
    Mcp,
    Dynamic,
}

/// Provider-neutral model-facing shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDescriptorKind {
    Function,
    ApplyPatch,
}

/// Grouping metadata used for later explicit tool selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDescriptorNamespace {
    pub name: String,
    pub description: String,
}

impl ToolDescriptor {
    /// Construct a simple descriptor for a catalogue without infrastructure metadata.
    pub fn basic(name: String, description: String, parameters: Value) -> Self {
        Self {
            registration_name: name.clone(),
            name,
            description,
            parameters,
            source: ToolDescriptorSource::Builtin,
            kind: ToolDescriptorKind::Function,
            namespace: None,
            defer_eligible: false,
        }
    }
}

/// Resolve public names and read cheap metadata without constructing handlers.
#[async_trait]
pub trait ToolCatalogue: Send + Sync {
    /// Return the canonical name of a currently registered public tool.
    fn resolve_public_name(&self, name: &str) -> std::result::Result<String, ToolCallError>;

    /// Return the available metadata for this session surface.
    async fn descriptors(&self, config: SessionToolsConfig) -> Vec<ToolDescriptor>;

    /// Capture the inputs for one model projection, including its visibility policy.
    async fn model_catalogue(&self, config: SessionToolsConfig) -> ModelCatalogue {
        ModelCatalogue::new(self.descriptors(config.clone()).await, config)
    }

    /// Discover entries that can be selected later, including those hidden by
    /// the current profile. This metadata grants no execution permission.
    async fn discoverable_descriptors(&self, config: SessionToolsConfig) -> Vec<ToolDescriptor> {
        self.descriptors(config).await
    }
}

/// Admit a public request through the registry's existing safety gateway.
///
/// The registry adapter uses its prepared-call value; the associated type keeps
/// the consumer signature compatible with #44's opaque prepared-call fields.
pub trait ToolAdmission: Send + Sync {
    /// Opaque value issued by the admission gateway.
    type Admitted: Send + Sync;

    /// Validate and prepare one invocation; no tool runs at this step.
    fn admit_public(&self, name: &str, args: &Value) -> Result<Self::Admitted>;

    /// Bind a call to its protocol identity. Stateless fakes can use the
    /// ordinary path when their admitted value carries no identity.
    fn admit_public_with_id(&self, name: &str, args: &Value, _id: &str) -> Result<Self::Admitted> {
        self.admit_public(name, args)
    }
}

/// Execute an already admitted invocation and return its transport outcome.
///
/// Turn transitions, cancellation, and provider retry remain with the caller.
///
/// A registry executor requires the value returned by admission. Raw model
/// arguments cannot stand in for that evidence.
///
/// ```compile_fail,E0308
/// use diapason_core::tools::{consumer_ports::ToolExecutor, registry::ToolRegistry};
/// async fn dispatch(registry: &ToolRegistry, raw: serde_json::Value) {
///     registry.execute_admitted(&raw, Default::default()).await;
/// }
/// ```
#[async_trait]
pub trait ToolExecutor: ToolAdmission {
    /// Run the admitted call through the existing gateway.
    async fn execute_admitted(
        &self,
        admitted: &Self::Admitted,
        policy: ExecutionPolicySnapshot,
    ) -> ToolExecutionOutcome;
}

#[async_trait]
impl ToolCatalogue for ToolRegistry {
    fn resolve_public_name(&self, name: &str) -> std::result::Result<String, ToolCallError> {
        self.resolve_public_tool_name(name)
    }

    async fn descriptors(&self, config: SessionToolsConfig) -> Vec<ToolDescriptor> {
        self.catalogue_descriptors(config, false).await
    }

    async fn model_catalogue(&self, config: SessionToolsConfig) -> ModelCatalogue {
        self.registry_model_catalogue(config)
    }

    async fn discoverable_descriptors(&self, config: SessionToolsConfig) -> Vec<ToolDescriptor> {
        self.catalogue_descriptors(config, true).await
    }
}

impl ToolAdmission for ToolRegistry {
    type Admitted = PreparedToolCall;

    fn admit_public(&self, name: &str, args: &Value) -> Result<Self::Admitted> {
        self.admit_public_tool_call(name, args)
    }

    fn admit_public_with_id(&self, name: &str, args: &Value, id: &str) -> Result<Self::Admitted> {
        self.admit_public_tool_call_with_id(name, args, Some(id))
    }
}

#[async_trait]
impl ToolExecutor for ToolRegistry {
    async fn execute_admitted(
        &self,
        prepared: &PreparedToolCall,
        policy: ExecutionPolicySnapshot,
    ) -> ToolExecutionOutcome {
        self.execute_prepared_public_tool_request(prepared, policy).await
    }
}
