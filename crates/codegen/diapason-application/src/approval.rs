//! The host captures the invocation before consulting a permission handler.
//! Only an affirmative decision returns to the granting port. On refusal,
//! cancellation or an unavailable handler the host drops the pending request.

use serde_json::Value;

/// The exact invocation presented for review, before any user interaction.
pub struct ApprovalRequest<'a> {
    /// Registry-visible tool name.
    pub name: &'a str,
    /// Canonical arguments the reviewer will see.
    pub args: &'a Value,
    /// Stable identity of this call within the current session.
    pub call_id: &'a str,
}

/// A positive decision must identify both the captured request and the final
/// arguments. It cannot substitute a new request after a prompt has returned.
pub struct ApprovalGrant<'a, Pending> {
    /// Opaque evidence retained across the interaction.
    pub pending: &'a Pending,
    /// Effective arguments to compare with the captured invocation.
    pub args: &'a Value,
}

/// Application boundary between the permission handler and its issuing owner.
/// Implementations must reject stale, foreign or already consumed evidence.
pub trait ApprovalInteraction {
    /// Workspace and policy context supplied by the host.
    type Context;
    /// A single-use request bound to this owner and context.
    type Pending;
    /// Capture or verification failure. A failure never allows dispatch.
    type Error;

    /// Capture the invocation before waiting for an external decision.
    fn request(
        &self,
        context: &Self::Context,
        request: ApprovalRequest<'_>,
    ) -> impl Future<Output = Result<Self::Pending, Self::Error>> + Send;

    /// Verify and consume the original request for this one call.
    fn grant(
        &self,
        context: &Self::Context,
        decision: ApprovalGrant<'_, Self::Pending>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Re-evaluate a hook rewrite under the original captured state. A change
    /// in the required review must never inherit the original grant.
    fn grant_rewrite(
        &self,
        context: &Self::Context,
        decision: ApprovalGrant<'_, Self::Pending>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
