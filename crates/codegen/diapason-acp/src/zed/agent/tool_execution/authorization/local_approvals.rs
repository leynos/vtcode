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
