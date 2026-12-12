//! A registry's constructing application owns the approval interaction.
//! Borrowing a registry grants no power to resolve its prompts.
use super::{ToolRegistry, admission::ApprovalBinding};
use crate::tools::safety_gateway::SafetyContext;
use anyhow::{Result, anyhow, ensure};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

/// Keep this capability private to the application's permission handler.
#[derive(Default)]
pub struct ApprovalPort(Arc<()>);

/// State captured before asking the permission handler. Dropping it denies
/// the request. Only the owning port can finish it, at most once.
pub struct PendingApproval {
    gateway: Weak<super::policy::ToolPolicyGateway>,
    binding: Mutex<Option<ApprovalBinding>>,
}

impl PendingApproval {
    /// A named gateway review needs an explicit permission decision.
    pub fn requires_safety_review(&self) -> Result<bool> {
        Ok(self
            .binding
            .lock()
            .map_err(|_poison| anyhow!("approval state unavailable"))?
            .as_ref()
            .is_some_and(|binding| binding.review.is_some()))
    }
}

impl ApprovalPort {
    /// Construct a workspace registry bound to this interaction owner.
    pub async fn registry(&self, root: PathBuf) -> ToolRegistry {
        let mut registry = ToolRegistry::new(root).await;
        registry.approval_owner = Arc::downgrade(&self.0);
        registry
    }

    /// Deliver the decision for the same invocation the user reviewed.
    pub async fn approve(&self, registry: &ToolRegistry, pending: &PendingApproval, args: &Value) -> Result<()> {
        ensure!(
            registry.approval_owner.ptr_eq(&Arc::downgrade(&self.0))
                && pending.gateway.ptr_eq(&Arc::downgrade(&registry.policy_gateway)),
            "approval belongs to a different interaction or registry"
        );
        let binding = pending
            .binding
            .lock()
            .map_err(|_poison| anyhow!("approval state unavailable"))?
            .take()
            .ok_or_else(|| anyhow!("approval already consumed"))?;
        let current = registry.review_binding(&binding.name, args, &binding.invocation_id).await?;
        ensure!(binding == current, "invocation changed during approval");
        registry.policy_gateway.preapprove_bound(binding).await;
        Ok(())
    }

    /// Approve a hook rewrite only under the state captured before interaction.
    /// A newly introduced safety review needs a new permission decision.
    pub async fn approve_rewritten(
        &self,
        registry: &ToolRegistry,
        pending: &PendingApproval,
        args: &Value,
    ) -> Result<()> {
        ensure!(
            registry.approval_owner.ptr_eq(&Arc::downgrade(&self.0))
                && pending.gateway.ptr_eq(&Arc::downgrade(&registry.policy_gateway)),
            "approval belongs to a different interaction or registry"
        );
        let original = pending
            .binding
            .lock()
            .map_err(|_poison| anyhow!("approval state unavailable"))?
            .take()
            .ok_or_else(|| anyhow!("approval already consumed"))?;
        let current_original = registry
            .review_binding(&original.name, &original.args, &original.invocation_id)
            .await?;
        ensure!(original == current_original, "invocation changed during approval");
        let rewritten = registry.review_binding(&original.name, args, &original.invocation_id).await?;
        ensure!(
            original.session == rewritten.session
                && original.workspace == rewritten.workspace
                && original.policy_generation == rewritten.policy_generation
                && original.sandbox_profile == rewritten.sandbox_profile
                && original.review == rewritten.review,
            "rewritten invocation requires a new permission decision"
        );
        registry.policy_gateway.preapprove_bound(rewritten).await;
        Ok(())
    }
}

impl ToolRegistry {
    /// Snapshot the invocation and all policy state before interaction.
    pub async fn begin_approval(&self, name: &str, args: &Value, call_id: &str) -> Result<PendingApproval> {
        Ok(PendingApproval {
            gateway: Arc::downgrade(&self.policy_gateway),
            binding: Mutex::new(Some(self.review_binding(name, args, call_id).await?)),
        })
    }

    pub(super) async fn review_binding(&self, name: &str, args: &Value, call_id: &str) -> Result<ApprovalBinding> {
        let mut binding = self.approval_binding(name, args, call_id)?;
        let context = SafetyContext::new(binding.session.clone());
        binding.review = self
            .safety_gateway
            .invocation_review(&context, &binding.name, &binding.args, &binding.invocation_id)
            .await;
        Ok(binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::constants::tools;
    use serde_json::json;

    #[tokio::test]
    async fn rewritten_approval_retains_the_original_policy_generation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let owner = ApprovalPort::default();
        let registry = owner.registry(directory.path().to_path_buf()).await;
        let original = json!({"query":"needle"});
        let rewritten = json!({"query":"other"});
        let accepted = registry.begin_approval(tools::CODE_SEARCH, &original, "accepted").await?;
        owner.approve_rewritten(&registry, &accepted, &rewritten).await?;
        let binding = registry.review_binding(tools::CODE_SEARCH, &rewritten, "accepted").await?;
        assert!(registry.policy_gateway.take_preapproved(&binding).await);

        let stale = registry.begin_approval(tools::CODE_SEARCH, &original, "stale").await?;
        registry.policy_gateway.set_enforce_safe_mode_prompts(true);
        assert!(owner.approve_rewritten(&registry, &stale, &rewritten).await.is_err());
        let binding = registry.review_binding(tools::CODE_SEARCH, &rewritten, "stale").await?;
        assert!(!registry.policy_gateway.take_preapproved(&binding).await);
        Ok(())
    }

    #[tokio::test]
    async fn approvals_require_the_constructing_port_and_the_original_request() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let owner = ApprovalPort::default();
        let registry = owner.registry(directory.path().to_path_buf()).await;
        let args = json!({"query":"needle"});
        let first = registry.begin_approval(tools::CODE_SEARCH, &args, "first").await?;
        assert!(ApprovalPort::default().approve(&registry, &first, &args).await.is_err());
        owner.approve(&registry, &first, &args).await?;
        assert!(owner.approve(&registry, &first, &args).await.is_err());

        let second = registry.begin_approval(tools::CODE_SEARCH, &args, "second").await?;
        assert!(owner.approve(&registry, &second, &json!({"query":"other"})).await.is_err());
        assert!(owner.approve(&registry, &second, &args).await.is_err());
        Ok(())
    }
}
