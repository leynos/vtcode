//! Bind the application approval interaction to the same session as dispatch.
//! Only the session composition site can construct the adapter. Tool handlers
//! receive a request and grant interface without registry management methods.

use anyhow::Result;
use async_trait::async_trait;
use diapason_core::tools::registry::{
    ApprovalGrant, ApprovalInteraction, ApprovalRequest, PendingApproval, ToolRegistry,
};

use crate::zed::agent::APPROVAL_PORT;

#[async_trait]
pub(in crate::zed::agent::tool_execution) trait LocalApprovals: Sync {
    async fn request(&self, request: ApprovalRequest<'_>) -> Result<PendingApproval>;
    async fn grant(&self, grant: ApprovalGrant<'_, PendingApproval>) -> Result<()>;
    async fn grant_rewrite(&self, grant: ApprovalGrant<'_, PendingApproval>) -> Result<()>;
}

pub(super) struct SessionApprovals<'a>(pub(super) &'a ToolRegistry);

#[async_trait]
impl LocalApprovals for SessionApprovals<'_> {
    async fn request(&self, request: ApprovalRequest<'_>) -> Result<PendingApproval> {
        APPROVAL_PORT.request(self.0, request).await
    }

    async fn grant(&self, grant: ApprovalGrant<'_, PendingApproval>) -> Result<()> {
        APPROVAL_PORT.grant(self.0, grant).await
    }

    async fn grant_rewrite(&self, grant: ApprovalGrant<'_, PendingApproval>) -> Result<()> {
        APPROVAL_PORT.grant_rewrite(self.0, grant).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use diapason_core::config::constants::tools;
    use serde_json::json;

    #[rstest::rstest]
    #[case::unchanged(false)]
    #[case::rewritten(true)]
    #[tokio::test]
    async fn local_approval_can_only_be_granted_by_its_session_registry(#[case] rewrite: bool) -> Result<()> {
        let first_workspace = TempDir::new()?;
        let second_workspace = TempDir::new()?;
        let first_registry = APPROVAL_PORT.registry(first_workspace.path().to_path_buf()).await;
        let second_registry = APPROVAL_PORT.registry(second_workspace.path().to_path_buf()).await;
        let first = SessionApprovals(&first_registry);
        let second = SessionApprovals(&second_registry);

        // Duplicated call IDs and original arguments cannot make the two
        // session tickets interchangeable.
        let original = json!({"query": "before"});
        let rewritten = json!({"query": "after"});
        let request = || ApprovalRequest {
            name: tools::CODE_SEARCH,
            args: &original,
            call_id: "same-call-id",
        };
        let first_ticket = first.request(request()).await?;
        let second_ticket = second.request(request()).await?;
        let args = if rewrite { &rewritten } else { &original };
        let grant = |pending| ApprovalGrant { pending, args };

        for (other, owner, ticket) in [(&second, &first, &first_ticket), (&first, &second, &second_ticket)] {
            let rejected = if rewrite {
                other.grant_rewrite(grant(ticket)).await
            } else {
                other.grant(grant(ticket)).await
            };
            let error = rejected.expect_err("another session must not grant this ticket");
            assert!(error.to_string().contains("different interaction or registry"));
            if rewrite {
                owner.grant_rewrite(grant(ticket)).await?;
            } else {
                owner.grant(grant(ticket)).await?;
            }
        }
        Ok(())
    }
}
