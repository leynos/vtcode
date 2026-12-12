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
