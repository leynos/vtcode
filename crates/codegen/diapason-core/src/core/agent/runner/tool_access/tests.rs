//! Focused runner consumer-port and policy regressions.

use super::{
    RunnerToolPorts, execute_admitted_with_budget, resolve_registered_tool, shell_command_for_prepared,
    wall_clock_timeout_error,
};
use crate::core::agent::harness_kernel::PreparedToolCall;
use crate::retry::{RetryPolicy, RetryPolicyCoreExt};
use crate::tools::registry::{DispatchEffect, ToolErrorType};
use diapason_application::{BuiltinInvocation, CommandSource};
use diapason_commons::ErrorCategory;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct FakeCatalogue;

#[async_trait::async_trait]
impl crate::tools::consumer_ports::ToolCatalogue for FakeCatalogue {
    fn resolve_public_name(&self, name: &str) -> Result<String, crate::tools::handlers::ToolCallError> {
        match name {
            "exec_command" | "mcp__healthy__search" => Ok(name.to_string()),
            _ => Err(crate::tools::handlers::ToolCallError::respond("tool unavailable")),
        }
    }

    async fn descriptors(
        &self,
        _config: crate::tools::handlers::SessionToolsConfig,
    ) -> Vec<crate::tools::consumer_ports::ToolDescriptor> {
        ["exec_command", "mcp__healthy__search"]
            .into_iter()
            .map(|name| {
                crate::tools::consumer_ports::ToolDescriptor::basic(
                    name.to_string(),
                    "available".to_string(),
                    serde_json::json!({"type":"object"}),
                )
            })
            .collect()
    }
}

#[test]
fn runner_name_resolution_accepts_partial_catalogue_without_registry() {
    let catalogue = FakeCatalogue;
    assert_eq!(resolve_registered_tool(&catalogue, "exec_command").as_deref(), Some("exec_command"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__healthy__search").as_deref(), Some("mcp__healthy__search"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__stalled__search"), None);
}

#[derive(Default)]
struct FakeExecutor;

impl crate::tools::consumer_ports::ToolAdmission for FakeExecutor {
    type Admitted = PreparedToolCall;

    fn admit_public(&self, name: &str, args: &serde_json::Value) -> anyhow::Result<Self::Admitted> {
        Ok(PreparedToolCall::new(name.to_string(), false, false, args.clone()))
    }
}

#[async_trait::async_trait]
impl crate::tools::consumer_ports::ToolExecutor for FakeExecutor {
    async fn execute_admitted(
        &self,
        admitted: &PreparedToolCall,
        policy: crate::tools::registry::ExecutionPolicySnapshot,
    ) -> crate::tools::registry::ToolExecutionOutcome {
        assert_eq!(policy.max_retries, 2);
        crate::tools::registry::ToolExecutionOutcome::success(
            admitted.canonical_name.clone(),
            1,
            serde_json::json!({"exit_code": 1}),
        )
    }
}

#[tokio::test]
async fn runner_execution_budget_seam_accepts_fake_without_registry() {
    let executor = FakeExecutor;
    let prepared = PreparedToolCall::new("exec_command".into(), false, false, serde_json::json!({"cmd": "exit 1"}));
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2);
    let outcome = execute_admitted_with_budget(&executor, &prepared, policy, 1)
        .await
        .expect("fake responds within application time budget");
    assert_eq!(outcome.result.expect("transport succeeded")["exit_code"], 1);

    let disabled = execute_admitted_with_budget(
        &executor,
        &prepared,
        crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2),
        0,
    )
    .await
    .expect("zero disables the wall-clock budget");
    assert_eq!(disabled.result.expect("transport succeeded")["exit_code"], 1);
}

#[derive(Default)]
struct PendingExecutor {
    calls: AtomicUsize,
}

impl crate::tools::consumer_ports::ToolAdmission for PendingExecutor {
    type Admitted = PreparedToolCall;

    fn admit_public(&self, name: &str, args: &serde_json::Value) -> anyhow::Result<Self::Admitted> {
        Ok(PreparedToolCall::new(name.to_string(), false, false, args.clone()))
    }
}

#[async_trait::async_trait]
impl crate::tools::consumer_ports::ToolExecutor for PendingExecutor {
    async fn execute_admitted(
        &self,
        _admitted: &PreparedToolCall,
        _policy: crate::tools::registry::ExecutionPolicySnapshot,
    ) -> crate::tools::registry::ToolExecutionOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn runner_budget_reports_elapsed_when_executor_never_finishes() {
    let executor = PendingExecutor::default();
    let prepared = PreparedToolCall::new("exec_command".into(), false, false, serde_json::json!({}));
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default();
    let mut execution = Box::pin(execute_admitted_with_budget(&executor, &prepared, policy, 1));
    assert!(futures::poll!(execution.as_mut()).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(execution.await.is_err(), "a pending execution must hit the wall-clock budget");
    assert_eq!(executor.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn runner_budget_timeout_keeps_uncertain_effect_and_does_not_replay() {
    let executor = Arc::new(PendingExecutor::default());
    let ports = RunnerToolPorts::new(Arc::new(FakeCatalogue), executor.clone());
    let prepared = ports
        .admit_public("apply_patch", &serde_json::json!({"patch": "fixture"}))
        .expect("admission");
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2);
    let mut execution = Box::pin(ports.execute_budgeted(&prepared, policy, 1));
    assert!(
        futures::poll!(execution.as_mut()).is_pending(),
        "the fake must enter execution before time advances"
    );
    assert_eq!(executor.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    let error = execution.await.expect_err("the wall-clock budget must expire");
    assert_eq!(error.error_type, ToolErrorType::Timeout);
    assert_eq!(error.dispatch_effect, DispatchEffect::UnknownAfterDispatch);
    assert!(error.partial_state_possible);
    assert!(!error.retryable);
    assert_eq!(executor.calls.load(Ordering::SeqCst), 1, "an uncertain dispatch must not be replayed");
}

#[tokio::test]
async fn runner_ports_admit_and_execute_without_registry() {
    let ports = RunnerToolPorts::new(Arc::new(FakeCatalogue), Arc::new(FakeExecutor));
    assert_eq!(ports.resolve_public_name("mcp__healthy__search").as_deref(), Some("mcp__healthy__search"));
    assert_eq!(ports.resolve_public_name("mcp__stalled__search"), None);
    let prepared = ports
        .admit_public("exec_command", &serde_json::json!({"cmd": "exit 1"}))
        .expect("admission");
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2);
    let outcome = ports.execute_budgeted(&prepared, policy, 0).await.expect("fake execution");
    assert_eq!(outcome.result.expect("transport succeeded")["exit_code"], 1);
}

#[tokio::test]
async fn runner_live_tool_path_uses_injected_consumer_ports() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let mut config = crate::config::DiapasonConfig::default();
    config.agent.harness.max_tool_retries = 2;
    let mut runner = Box::pin(super::super::tests::make_runner(&temp, config, "runner-port-injection")).await;
    runner.tool_ports = RunnerToolPorts::new(Arc::new(FakeCatalogue), Arc::new(FakeExecutor));

    assert_eq!(runner.resolve_executable_tool_name("read_file").await, None);
    let definitions = runner.model_tools_from_catalogue(runner.session_tools_config.clone()).await;
    assert!(definitions.iter().any(|tool| tool.function_name() == "mcp__healthy__search"));
    assert!(!definitions.iter().any(|tool| tool.function_name() == "mcp__stalled__search"));
    let output = runner
        .execute_tool_internal("fixture_tool", &serde_json::json!({}))
        .await
        .expect("the fake executor supplies the result");
    assert_eq!(output["exit_code"], 1);
}

#[derive(Default)]
struct RejectingExecutor {
    admission_calls: AtomicUsize,
    execution_calls: AtomicUsize,
}

impl crate::tools::consumer_ports::ToolAdmission for RejectingExecutor {
    type Admitted = PreparedToolCall;

    fn admit_public(&self, name: &str, args: &serde_json::Value) -> anyhow::Result<Self::Admitted> {
        self.admission_calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(name, "exec_command");
        assert_eq!(args, &serde_json::json!({"cmd": "pwd"}));
        anyhow::bail!("fixture admission rejected")
    }
}

#[async_trait::async_trait]
impl crate::tools::consumer_ports::ToolExecutor for RejectingExecutor {
    async fn execute_admitted(
        &self,
        admitted: &PreparedToolCall,
        _policy: crate::tools::registry::ExecutionPolicySnapshot,
    ) -> crate::tools::registry::ToolExecutionOutcome {
        self.execution_calls.fetch_add(1, Ordering::SeqCst);
        crate::tools::registry::ToolExecutionOutcome::success(
            admitted.canonical_name.clone(),
            1,
            serde_json::json!({"unexpected_dispatch": true}),
        )
    }
}

#[tokio::test]
async fn runner_reports_admission_failure_without_dispatch() {
    let temp = tempfile::TempDir::new().expect("temp dir");
    let mut runner = Box::pin(super::super::tests::make_runner(
        &temp,
        crate::config::DiapasonConfig::default(),
        "runner-admission-rejection",
    ))
    .await;
    let executor = Arc::new(RejectingExecutor::default());
    runner.tool_ports = RunnerToolPorts::new(Arc::new(FakeCatalogue), executor.clone());

    let error = runner
        .execute_tool_internal("exec_command", &serde_json::json!({"cmd": "pwd"}))
        .await
        .expect_err("admission must fail the runner call");
    assert!(error.message.contains("fixture admission rejected"), "{error:?}");
    assert_eq!(executor.admission_calls.load(Ordering::SeqCst), 1);
    assert_eq!(executor.execution_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn outer_deadline_timeout_preserves_uncertain_effect_without_retry() {
    let error = wall_clock_timeout_error("apply_patch", 7);
    assert_eq!(error.error_type, ToolErrorType::Timeout);
    assert_eq!(error.dispatch_effect, DispatchEffect::UnknownAfterDispatch);
    assert!(error.partial_state_possible);
    assert!(!error.retryable);
    assert!(error.message.contains("7s"));
}

#[test]
fn prepared_shell_policy_sees_exact_multiline_source() {
    let source = "cat <<'EOF'\nhello world\nEOF\n";
    let mut prepared = PreparedToolCall::new(
        "exec_command".into(),
        false,
        false,
        serde_json::json!({"action":"run", "command":source}),
    );
    prepared.canonical_builtin = Some(Box::new(BuiltinInvocation::ExecCommand(CommandSource::Shell(source.into()))));
    assert_eq!(shell_command_for_prepared(&prepared).as_deref(), Some(source));
}

/// Verify that the canonical retry policy correctly identifies transient
/// errors as retryable via the `ErrorCategory` classifier.
#[test]
fn policy_retries_transient_errors() {
    let policy = RetryPolicy::new(3, Duration::from_millis(200), Duration::from_secs(2), 2.0);

    let network_err = anyhow::anyhow!("network connection dropped");
    let decision = policy.decision_for_anyhow(&network_err, 0, Some("test_tool"));
    assert!(decision.retryable, "network errors should be retryable");
    assert_eq!(decision.category, ErrorCategory::Network);

    let timeout_err = anyhow::anyhow!("operation timed out");
    let decision = policy.decision_for_anyhow(&timeout_err, 0, Some("test_tool"));
    assert!(decision.retryable, "timeout errors should be retryable");
    assert_eq!(decision.category, ErrorCategory::Timeout);

    let rate_limit_err = anyhow::anyhow!("429 Too Many Requests");
    let decision = policy.decision_for_anyhow(&rate_limit_err, 0, Some("test_tool"));
    assert!(decision.retryable, "rate limit errors should be retryable");
}

/// Verify that non-retryable errors fail fast without retry.
#[test]
fn policy_does_not_retry_permanent_errors() {
    let policy = RetryPolicy::new(3, Duration::from_millis(200), Duration::from_secs(2), 2.0);

    let policy_err = anyhow::anyhow!("tool denied by policy");
    let decision = policy.decision_for_anyhow(&policy_err, 0, Some("test_tool"));
    assert!(!decision.retryable, "policy violations should not be retryable");

    let auth_err = anyhow::anyhow!("invalid api key");
    let decision = policy.decision_for_anyhow(&auth_err, 0, Some("test_tool"));
    assert!(!decision.retryable, "authentication errors should not be retryable");

    let param_err = anyhow::anyhow!("invalid arguments: missing required field");
    let decision = policy.decision_for_anyhow(&param_err, 0, Some("test_tool"));
    assert!(!decision.retryable, "invalid parameter errors should not be retryable");
}

/// Verify that retryable decisions include backoff delays.
#[test]
fn policy_provides_backoff_delays() {
    let policy = RetryPolicy::new(3, Duration::from_millis(200), Duration::from_secs(2), 2.0);

    let err = anyhow::anyhow!("network connection dropped");

    let d0 = policy.decision_for_anyhow(&err, 0, Some("test_tool"));
    let d1 = policy.decision_for_anyhow(&err, 1, Some("test_tool"));

    assert!(d0.delay.is_some(), "first retry should have a delay");
    assert!(d1.delay.is_some(), "second retry should have a delay");
    assert!(d1.delay.unwrap_or_default() >= d0.delay.unwrap_or_default(), "backoff should increase");
}
