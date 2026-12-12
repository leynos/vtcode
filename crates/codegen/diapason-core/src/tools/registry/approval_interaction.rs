//! Adapt the application approval contract to the workspace registry.
//! The registry retains policy evidence and the issuing capability stays
//! private to the host, outside the model-facing execution interface.

use super::{ApprovalGrant, ApprovalInteraction, ApprovalPort, ApprovalRequest, PendingApproval, ToolRegistry};
use anyhow::Result;

impl ApprovalInteraction for ApprovalPort {
    type Context = ToolRegistry;
    type Pending = PendingApproval;
    type Error = anyhow::Error;

    async fn request(&self, registry: &ToolRegistry, request: ApprovalRequest<'_>) -> Result<PendingApproval> {
        registry.begin_approval(request.name, request.args, request.call_id).await
    }

    async fn grant(&self, registry: &ToolRegistry, decision: ApprovalGrant<'_, PendingApproval>) -> Result<()> {
        self.approve(registry, decision.pending, decision.args).await
    }

    async fn grant_rewrite(&self, registry: &ToolRegistry, decision: ApprovalGrant<'_, PendingApproval>) -> Result<()> {
        self.approve_rewritten(registry, decision.pending, decision.args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::constants::tools;
    use serde_json::json;

    #[tokio::test]
    async fn remembering_grants_preserves_current_call_but_policy_changes_do_not() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = ApprovalPort::default();
        let registry = owner.registry(dir.path().to_path_buf()).await;
        let args = json!({"query": "reviewed"});
        let request = |call_id| ApprovalRequest { name: tools::CODE_SEARCH, args: &args, call_id };
        let pending = owner.request(&registry, request("persist")).await?;
        registry.persist_approval_cache_key("code_search").await?;
        registry.persist_approval_cache_prefix("cargo check").await?;
        owner.grant(&registry, ApprovalGrant { pending: &pending, args: &args }).await?;
        let stale = owner.request(&registry, request("changed")).await?;
        registry
            .set_tool_policy(tools::CODE_SEARCH, crate::tool_policy::ToolPolicy::Deny)
            .await?;
        assert!(
            owner
                .grant(&registry, ApprovalGrant { pending: &stale, args: &args })
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn interaction_rejects_changed_arguments_and_consumes_the_failed_grant() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = ApprovalPort::default();
        let registry = owner.registry(dir.path().to_path_buf()).await;
        let args = json!({"query": "reviewed"});
        let pending = owner
            .request(
                &registry,
                ApprovalRequest {
                    name: tools::CODE_SEARCH,
                    args: &args,
                    call_id: "review-1",
                },
            )
            .await?;
        let changed = json!({"query": "other"});
        for candidate in [&changed, &args] {
            let decision = ApprovalGrant { pending: &pending, args: candidate };
            assert!(owner.grant(&registry, decision).await.is_err());
        }
        Ok(())
    }
}
