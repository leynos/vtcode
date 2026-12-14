//! Private dispatch admission contract. It does not make policy decisions.

use super::{ToolRegistry, execution_kernel};
use crate::tool_policy::{ToolExecutionDecision, ToolPolicy};
use crate::tools::invocation::ToolInvocationId;
use anyhow::{Context, Result, anyhow};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PolicyFault {
    Load,
    Evaluation,
    Schema,
    Timeout,
}

/// A policy revision reader can fail independently of the legacy gateway.
/// The adapter reports faults; only the gateway and existing permission flow
/// can authorize an invocation.
pub(super) trait PolicyRevisionSource {
    fn revision(&self) -> std::result::Result<Option<u64>, PolicyFault>;
}

pub(super) fn policy_revision(source: &impl PolicyRevisionSource) -> Result<Option<u64>> {
    source
        .revision()
        .map_err(|fault| anyhow!("policy {fault:?} fault blocks execution"))
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct AdmissionBinding {
    pub name: String,
    pub args: Value,
    pub invocation_id: String,
    pub session: String,
    pub workspace: String,
    pub policy_generation: Option<u64>,
    /// Whether the existing one-shot policy preapproval was consumed for this dispatch.
    pub approval_consumed: bool,
    pub sandbox_profile: Value,
}

/// Preparation freezes the environment, but never grants permission.
#[derive(Debug, Clone)]
pub(crate) struct PreparationBinding {
    gateway: std::sync::Weak<super::policy::ToolPolicyGateway>,
    invocation_id: String,
    session: String,
    workspace: std::path::PathBuf,
    generation: Option<u64>,
    sandbox: Value,
}

impl PreparationBinding {
    pub(super) fn capture(registry: &ToolRegistry, call_id: Option<&str>) -> Result<Self> {
        Ok(Self {
            gateway: std::sync::Arc::downgrade(&registry.policy_gateway),
            invocation_id: call_id.map(ToolInvocationId::from_call_id).unwrap_or_default().to_string(),
            session: registry.harness_context_snapshot().session_id,
            workspace: registry.inventory.workspace_root().to_path_buf(),
            generation: registry.admission_policy_revision()?,
            sandbox: serde_json::to_value(registry.sandbox_config()).context("serialize prepared sandbox")?,
        })
    }

    pub(super) fn accept_policy_promotion(&mut self, previous: u64) -> Result<()> {
        anyhow::ensure!(self.generation == Some(previous), "prepared invocation is stale after policy promotion");
        self.generation = Some(previous.wrapping_add(1));
        Ok(())
    }

    pub(super) fn validate(&self, registry: &ToolRegistry) -> Result<&str> {
        anyhow::ensure!(
            self.gateway.ptr_eq(&std::sync::Arc::downgrade(&registry.policy_gateway))
                && self.session == registry.harness_context_snapshot().session_id
                && &self.workspace == registry.inventory.workspace_root()
                && self.generation == registry.admission_policy_revision()?
                && self.sandbox
                    == serde_json::to_value(registry.sandbox_config()).context("serialize current sandbox")?,
            "prepared invocation is stale or belongs to a different registry"
        );
        Ok(&self.invocation_id)
    }
}

/// One-shot permission-flow approval, stored until the matching invocation
/// reaches registry policy evaluation. Persistent grants are held elsewhere.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ApprovalBinding {
    pub review: Option<String>,
    pub name: String,
    pub args: Value,
    pub invocation_id: String,
    pub session: String,
    pub workspace: String,
    pub policy_generation: Option<u64>,
    pub sandbox_profile: Value,
}

/// Issued only after final argument preflight, gateway admission and permission
/// checks. A value cannot be cloned or consumed for another binding.
pub(super) struct DispatchAdmission {
    binding: AdmissionBinding,
    consumed: bool,
}

impl DispatchAdmission {
    pub(super) fn issue(binding: AdmissionBinding) -> Self {
        Self { binding, consumed: false }
    }

    pub(super) fn consume(&mut self, current: &AdmissionBinding) -> Result<()> {
        if self.consumed || self.binding != *current {
            return Err(anyhow!("dispatch admission is stale, mismatched or already consumed"));
        }
        self.consumed = true;
        Ok(())
    }
}

/// Carries the original permission evidence through constraints and middleware.
pub(super) struct InvocationPermission {
    pub(super) decision: ToolExecutionDecision,
    invocation_id: String,
    generation: Option<u64>,
    approved: Option<ApprovalBinding>,
}

impl ToolRegistry {
    pub(super) fn admission_policy_revision(&self) -> Result<Option<u64>> {
        // Command configuration is published to several adapters before its
        // revision advances. Take the matching read lock to capture settled state.
        let _commands = self.shell_policy.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        policy_revision(self.policy_gateway.as_ref())
    }

    pub(super) async fn check_invocation_permission(
        &self,
        tool_name: &str,
        args: &Value,
        call_id: Option<&str>,
    ) -> Result<InvocationPermission> {
        let generation = self.admission_policy_revision()?;
        // An approval only discharges a prompt. It never overrides an explicit
        // current denial, including an action-qualified denial.
        let qualified_policy_name = crate::tools::tool_intent::action_qualified_policy_name(tool_name, Some(args));
        let denied = self.policy_gateway.get_tool_policy(tool_name).await == ToolPolicy::Deny
            || if let Some(qualified) = qualified_policy_name {
                self.policy_gateway.get_tool_policy(qualified).await == ToolPolicy::Deny
            } else {
                false
            };
        if denied {
            return Err(anyhow!("Tool '{tool_name}' denied by current policy"));
        }

        let invocation_id = call_id.map(ToolInvocationId::from_call_id).unwrap_or_default().to_string();
        let approved = if let Some(id) = call_id {
            let binding = self.review_binding(tool_name, args, id).await?;
            self.policy_gateway.take_preapproved(&binding).await.then_some(binding)
        } else {
            None
        };
        let decision = if approved.is_some() {
            ToolExecutionDecision::Allowed
        } else {
            self.policy_gateway.should_execute_tool(tool_name).await?
        };
        Ok(InvocationPermission { decision, invocation_id, generation, approved })
    }

    pub(super) async fn admit_final_invocation(
        &self,
        tool_name: &str,
        args: &Value,
        permission: InvocationPermission,
    ) -> Result<()> {
        // The final constrained payload is the only payload eligible for admission.
        // Recheck schema/path/command preflight even when an earlier stage prepared it.
        let mut final_validation_args = args.clone();
        // The constraint layer may add this response-only annotation. It is
        // not part of the tool schema or the invocation's authority.
        if let Some(object) = final_validation_args.as_object_mut() {
            object.remove("_policy_note");
        }
        execution_kernel::preflight_validate_resolved_call(self, tool_name, &final_validation_args)
            .with_context(|| format!("final preflight failed for '{tool_name}'"))?;
        let invocation_id = permission.invocation_id;
        if let Some(approved) = &permission.approved {
            let current = self.review_binding(tool_name, &final_validation_args, &invocation_id).await?;
            if approved != &current {
                return Err(anyhow!("final invocation no longer matches the consumed approval"));
            }
        }
        let binding_now = || -> Result<AdmissionBinding> {
            Ok(AdmissionBinding {
                name: tool_name.to_owned(),
                args: args.clone(),
                invocation_id: invocation_id.clone(),
                session: self.harness_context_snapshot().session_id,
                workspace: self.inventory.workspace_root().display().to_string(),
                policy_generation: self.admission_policy_revision()?,
                approval_consumed: permission.approved.is_some(),
                sandbox_profile: serde_json::to_value(self.sandbox_config())
                    .context("serialize sandbox profile for admission")?,
            })
        };
        // The gateway is authoritative. A missing revision means there is no
        // reusable policy evidence, so the gateway check is mandatory here.
        let before = binding_now()?;
        if before.policy_generation != permission.generation {
            return Err(anyhow!("policy changed between permission check and dispatch"));
        }
        if self.policy_gateway.is_denied_in_full_auto(tool_name).await {
            return Err(anyhow!("Tool '{tool_name}' is not permitted while full-auto permission review is active")
                .context("tool denied by full-auto allowlist"));
        }
        if let Some(error) = self
            .check_safety_for_request(
                tool_name,
                args,
                Some(invocation_id.clone()),
                permission.approved.as_ref().and_then(|binding| binding.review.as_deref()),
            )
            .await
        {
            super::execution_facade::record_typed_failure(&error);
            return Err(anyhow!(error).context("safety gateway denied final invocation"));
        }
        // Never transfer an earlier approval to a different binding, even if
        // the current gateway would independently allow the changed request.
        let mut admission = DispatchAdmission::issue(before);
        admission.consume(&binding_now()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FaultingRevision(PolicyFault);
    impl PolicyRevisionSource for FaultingRevision {
        fn revision(&self) -> std::result::Result<Option<u64>, PolicyFault> {
            Err(self.0)
        }
    }

    #[test]
    fn r6_faults_block_before_dispatch() {
        for fault in [
            PolicyFault::Load,
            PolicyFault::Evaluation,
            PolicyFault::Schema,
            PolicyFault::Timeout,
        ] {
            assert!(policy_revision(&FaultingRevision(fault)).is_err(), "{fault:?}");
        }
    }

    #[tokio::test]
    async fn final_admission_rechecks_full_auto_after_early_allowlist_read() -> Result<()> {
        use crate::config::constants::tools;
        use crate::config::{ToolDocumentationMode, types::CapabilityLevel};
        use crate::tools::handlers::{SessionSurface, SessionToolsConfig, ToolModelCapabilities};
        use tokio::sync::oneshot;

        let directory = tempfile::tempdir()?;
        let registry = ToolRegistry::new(directory.path().to_path_buf()).await;
        registry.set_tool_policy(tools::CODE_SEARCH, ToolPolicy::Allow).await?;
        let (checked_tx, checked_rx) = oneshot::channel();
        let (changed_tx, changed_rx) = oneshot::channel();
        let dispatch = async {
            assert!(!registry.policy_gateway.is_denied_in_full_auto(tools::CODE_SEARCH).await);
            checked_tx.send(()).expect("record the early dispatch check");
            changed_rx
                .await
                .expect("let the policy update finish before permission capture");
            let args = json!({"query": "needle"});
            let permission = registry.check_invocation_permission(tools::CODE_SEARCH, &args, None).await?;
            assert!(permission.decision.is_allowed(), "the ordinary tool policy still allows the call");
            let error = registry
                .admit_final_invocation(tools::CODE_SEARCH, &args, permission)
                .await
                .expect_err("the newly restricted allowlist must win at dispatch");
            assert!(error.to_string().contains("tool denied by full-auto allowlist"));
            Ok(())
        };
        let update = async {
            checked_rx.await.expect("wait for dispatch's early check");
            registry
                .policy_gateway
                .enable_full_auto_permission(
                    &[tools::READ_FILE.to_owned()],
                    &[],
                    SessionToolsConfig::full_public(
                        SessionSurface::Interactive,
                        CapabilityLevel::CodeSearch,
                        ToolDocumentationMode::Full,
                        ToolModelCapabilities::default(),
                    ),
                )
                .await;
            changed_tx.send(()).expect("release dispatch after the policy update");
        };
        let (result, ()) = tokio::join!(dispatch, update);
        result
    }

    fn binding() -> AdmissionBinding {
        AdmissionBinding {
            name: "read_file".into(),
            args: json!({"path":"a"}),
            invocation_id: "call-1".into(),
            session: "session-a".into(),
            workspace: "/work/a".into(),
            policy_generation: Some(3),
            approval_consumed: true,
            sandbox_profile: json!({"enabled":true}),
        }
    }

    #[test]
    fn admission_binds_every_execution_dimension_and_is_single_use() {
        let expected = binding();
        let mutations: [fn(&mut AdmissionBinding); 8] = [
            |b| b.name = "write_file".into(),
            |b| b.args = json!({"path":"b"}),
            |b| b.invocation_id = "call-2".into(),
            |b| b.session = "session-b".into(),
            |b| b.workspace = "/work/b".into(),
            |b| b.policy_generation = Some(4),
            |b| b.approval_consumed = false,
            |b| b.sandbox_profile = json!({"enabled":false}),
        ];
        for mutate in mutations {
            let mut changed = expected.clone();
            mutate(&mut changed);
            assert!(DispatchAdmission::issue(expected.clone()).consume(&changed).is_err());
        }
        let mut admitted = DispatchAdmission::issue(expected.clone());
        assert!(admitted.consume(&expected).is_ok());
        assert!(admitted.consume(&expected).is_err());
    }
}
