//! Carries canonical built-in invocations from preparation through registry policy and dispatch.
//!
//! The request binds compatibility arguments to one typed operation; the
//! exclusive `ToolExecutionOutcome` reports transport success or failure while
//! keeping process, child-task and dispatch-effect status distinct.

use serde_json::Value;
use std::time::Duration;

use super::ToolExecutionError;

/// Controls how unified exec calls should settle before returning to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecSettlementMode {
    /// Return on the first yield boundary and require explicit follow-up poll/continue calls.
    #[default]
    Manual,
    /// Keep polling pipe-backed sessions until they reach a terminal state.
    SettleNonInteractive,
}

impl ExecSettlementMode {
    #[must_use]
    pub fn settle_noninteractive(self) -> bool {
        matches!(self, Self::SettleNonInteractive)
    }
}

/// Runtime execution policy snapshot for a single tool call.
#[derive(Debug, Clone)]
pub struct ExecutionPolicySnapshot {
    /// Maximum retry attempts after the initial attempt.
    pub max_retries: usize,
    /// Base exponential backoff delay.
    pub retry_base_delay: Duration,
    /// Maximum retry backoff delay.
    pub retry_max_delay: Duration,
    /// Retry backoff multiplier.
    pub retry_multiplier: f64,
    /// Retry jitter ratio in [0.0, 1.0].
    pub retry_jitter: f64,
    /// When true, caller already ran preflight validation.
    pub prevalidated: bool,
    /// Optional invocation id for cross-surface correlation.
    pub invocation_id: Option<String>,
    /// How command_session should settle before returning.
    pub exec_settlement_mode: ExecSettlementMode,
    /// Whether caller already completed safety gateway admission.
    pub safety_prevalidated: bool,
}

impl Default for ExecutionPolicySnapshot {
    fn default() -> Self {
        Self {
            max_retries: 0,
            retry_base_delay: Duration::from_millis(200),
            retry_max_delay: Duration::from_secs(2),
            retry_multiplier: 2.0,
            retry_jitter: 0.0,
            prevalidated: false,
            invocation_id: None,
            exec_settlement_mode: ExecSettlementMode::Manual,
            safety_prevalidated: false,
        }
    }
}

impl ExecutionPolicySnapshot {
    #[must_use]
    pub fn with_max_retries(mut self, max_retries: usize) -> Self {
        self.max_retries = max_retries;
        self
    }

    #[must_use]
    pub fn with_prevalidated(mut self, prevalidated: bool) -> Self {
        self.prevalidated = prevalidated;
        self
    }

    #[must_use]
    pub fn with_invocation_id(mut self, invocation_id: Option<String>) -> Self {
        self.invocation_id = invocation_id;
        self
    }

    #[must_use]
    pub fn with_exec_settlement_mode(mut self, mode: ExecSettlementMode) -> Self {
        self.exec_settlement_mode = mode;
        self
    }

    #[must_use]
    pub fn with_safety_prevalidated(mut self, safety_prevalidated: bool) -> Self {
        self.safety_prevalidated = safety_prevalidated;
        self
    }
}

/// Public compatibility request. Built-ins are decoded into application-owned
/// operations at the registry entrypoint before safety checks or dispatch.
#[derive(Debug, Clone)]
pub struct ToolExecutionRequest {
    pub tool_name: String,
    pub args: Value,
    /// Retained application operation after admission. Raw callers decode once
    /// at the registry entrypoint; prepared callers supply this value.
    pub(super) canonical_builtin: Option<diapason_application::BuiltinInvocation>,
    pub policy: ExecutionPolicySnapshot,
}

impl ToolExecutionRequest {
    #[must_use]
    pub fn new(tool_name: impl Into<String>, args: Value) -> Self {
        Self {
            tool_name: tool_name.into(),
            args,
            canonical_builtin: None,
            policy: ExecutionPolicySnapshot::default(),
        }
    }

    /// Build an execution request from the exact invocation admitted by preflight.
    #[must_use]
    pub fn from_prepared(prepared: &crate::core::agent::tool_batching::PreparedToolCall) -> Self {
        Self {
            tool_name: prepared.canonical_name.clone(),
            args: prepared.effective_args.clone(),
            canonical_builtin: prepared.canonical_builtin.as_deref().cloned(),
            policy: ExecutionPolicySnapshot::default(),
        }
    }

    #[must_use]
    pub fn with_policy(mut self, policy: ExecutionPolicySnapshot) -> Self {
        self.policy = policy;
        self
    }

    #[must_use]
    pub(super) fn with_canonical_builtin(mut self, builtin: Option<diapason_application::BuiltinInvocation>) -> Self {
        self.canonical_builtin = builtin;
        self
    }
}

/// Canonical execution result for shared runtime adapters.
#[derive(Debug, Clone)]
pub struct ToolExecutionOutcome {
    pub tool_name: String,
    pub attempts: u32,
    /// Transport outcome. Process exit and child completion live inside the
    /// successful tool payload and must not be inferred from this variant.
    pub result: Result<Value, ToolExecutionError>,
}

impl ToolExecutionOutcome {
    #[must_use]
    pub fn success(tool_name: impl Into<String>, attempts: u32, output: Value) -> Self {
        Self {
            tool_name: tool_name.into(),
            attempts,
            result: Ok(output),
        }
    }

    #[must_use]
    pub fn failure(tool_name: impl Into<String>, attempts: u32, error: ToolExecutionError) -> Self {
        Self {
            tool_name: tool_name.into(),
            attempts,
            result: Err(error),
        }
    }

    #[must_use]
    pub fn is_success(&self) -> bool {
        self.result.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolExecutionError, ToolExecutionOutcome, ToolExecutionRequest};
    use crate::core::agent::tool_batching::PreparedToolCall;
    use crate::tools::registry::ToolErrorType;
    use serde_json::json;

    #[test]
    fn prepared_request_retains_admitted_operation_without_redecoding_aliases() {
        let admitted = diapason_application::decode_builtin("exec_command", &json!({"cmd": "printf one"}))
            .expect("decode admitted invocation")
            .expect("built-in invocation");
        let mut prepared = PreparedToolCall::new(
            "exec_command".to_string(),
            false,
            false,
            json!({"action": "run", "command": "printf one"}),
        );
        prepared.canonical_builtin = Some(Box::new(admitted.clone()));
        let request = ToolExecutionRequest::from_prepared(&prepared);
        assert_eq!(request.canonical_builtin, Some(admitted));
        assert_eq!(request.tool_name, "exec_command");
        assert_eq!(request.args, prepared.effective_args);
    }

    #[test]
    fn transport_result_does_not_infer_process_success() {
        let exited = ToolExecutionOutcome::success("exec_command", 1, json!({"exit_code": 1}));
        assert!(exited.is_success());
        assert_eq!(exited.result.unwrap()["exit_code"], 1);

        let failed = ToolExecutionOutcome::failure(
            "exec_command",
            1,
            ToolExecutionError::new("exec_command", ToolErrorType::ExecutionError, "transport failed"),
        );
        assert!(!failed.is_success());
        assert!(failed.result.is_err());
    }
}
