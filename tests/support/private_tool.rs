//! Trusted integration-test dispatch for model-hidden builtins.

use diapason_core::tools::registry::{
    ApprovalPort, ExecSettlementMode, ExecutionPolicySnapshot, ToolExecutionRequest, ToolRegistry,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::LazyLock;

static APPROVAL_PORT: LazyLock<ApprovalPort> = LazyLock::new(Default::default);

pub async fn registry(root: PathBuf) -> ToolRegistry {
    APPROVAL_PORT.registry(root).await
}

pub async fn execute(registry: &ToolRegistry, name: &str, args: Value) -> anyhow::Result<Value> {
    let call_id = uuid::Uuid::new_v4().to_string();
    let pending = registry.begin_approval(name, &args, &call_id).await?;
    APPROVAL_PORT.approve(registry, &pending, &args).await?;
    let policy = ExecutionPolicySnapshot::default()
        .with_invocation_id(Some(call_id))
        .with_exec_settlement_mode(ExecSettlementMode::Manual);
    registry
        .execute_harness_tool_request(ToolExecutionRequest::new(name, args).with_policy(policy))
        .await
        .result
        .map_err(Into::into)
}
