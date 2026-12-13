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
            "exec_command" | "mcp__healthy__search" | "mcp__denied__search" | "mcp__hidden__search" => {
                Ok(name.to_string())
            }
            _ => Err(crate::tools::handlers::ToolCallError::respond("tool unavailable")),
        }
    }

    async fn descriptors(
        &self,
        _config: crate::tools::handlers::SessionToolsConfig,
    ) -> Vec<crate::tools::consumer_ports::ToolDescriptor> {
        ["exec_command", "mcp__healthy__search", "mcp__denied__search"]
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

    async fn discoverable_descriptors(
        &self,
        config: crate::tools::handlers::SessionToolsConfig,
    ) -> Vec<crate::tools::consumer_ports::ToolDescriptor> {
        let mut visible = self.descriptors(config).await;
        visible.push(crate::tools::consumer_ports::ToolDescriptor::basic(
            "mcp__hidden__search".into(),
            "hidden".into(),
            serde_json::json!({"type":"object"}),
        ));
        visible
    }
}

#[tokio::test]
async fn profile_hidden_tool_is_discoverable_and_resolvable_without_advertisement() {
    use crate::tools::consumer_ports::ToolCatalogue;
    use crate::tools::handlers::{SessionSurface, SessionToolsConfig, ToolModelCapabilities};
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        crate::config::types::CapabilityLevel::CodeSearch,
        crate::config::ToolDocumentationMode::Full,
        ToolModelCapabilities { supports_apply_patch_tool: true },
    );
    let hidden = "mcp__hidden__search";
    let catalogue: &dyn ToolCatalogue = &FakeCatalogue;
    assert!(
        !catalogue
            .descriptors(config.clone())
            .await
            .iter()
            .any(|tool| tool.name == hidden)
    );
    assert!(
        catalogue
            .discoverable_descriptors(config)
            .await
            .iter()
            .any(|tool| tool.name == hidden)
    );
    assert_eq!(resolve_registered_tool(catalogue, hidden).as_deref(), Some(hidden));
}

#[test]
fn runner_name_resolution_accepts_partial_catalogue_without_registry() {
    let catalogue = FakeCatalogue;
    assert_eq!(resolve_registered_tool(&catalogue, "exec_command").as_deref(), Some("exec_command"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__healthy__search").as_deref(), Some("mcp__healthy__search"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__stalled__search"), None);
}

use crate::permissions::ResolvedPermissionDecision as Permission;
use crate::tool_policy::ToolPolicy;

#[rstest::rstest]
#[case::ordinary_prompt(Permission::Auto, false, ToolPolicy::Prompt, ToolPolicy::Prompt)]
#[case::permission_review(Permission::Ask, false, ToolPolicy::Allow, ToolPolicy::Prompt)]
#[case::permission_denial(Permission::Deny, false, ToolPolicy::Prompt, ToolPolicy::Deny)]
#[case::registry_denial(Permission::Ask, false, ToolPolicy::Deny, ToolPolicy::Deny)]
#[case::full_auto_denial(Permission::Auto, true, ToolPolicy::Allow, ToolPolicy::Deny)]
fn policy_denials_take_precedence_over_review(
    #[case] permission: Permission,
    #[case] outside_allowlist: bool,
    #[case] policy: ToolPolicy,
    #[case] expected: ToolPolicy,
) {
    let request = super::RunnerPolicyRequest { name: "exec_command", permission, shell: None };
    assert_eq!(request.resolve(policy, outside_allowlist), expected);
}

#[derive(Default)]
struct FakeExecutor {
    next_id: AtomicUsize,
    pending: parking_lot::Mutex<Vec<PreparedToolCall>>,
    executed: parking_lot::Mutex<Vec<String>>,
}

impl crate::tools::consumer_ports::ToolAdmission for FakeExecutor {
    type Admitted = PreparedToolCall;

    fn admit_public(&self, name: &str, args: &serde_json::Value) -> anyhow::Result<Self::Admitted> {
        anyhow::ensure!(args["cmd"] != "rejected", "fixture refused admission");
        let mut effective = args.clone();
        effective["fixture_admission"] = self.next_id.fetch_add(1, Ordering::SeqCst).into();
        let prepared = PreparedToolCall::new(name.to_string(), false, false, effective);
        self.pending.lock().push(prepared.clone());
        Ok(prepared)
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
        let mut pending = self.pending.lock();
        let index = pending
            .iter()
            .position(|call| {
                call.canonical_name == admitted.canonical_name && call.effective_args == admitted.effective_args
            })
            .expect("execution must consume an outstanding admission with identical arguments");
        pending.swap_remove(index);
        self.executed.lock().push(admitted.canonical_name.clone());
        crate::tools::registry::ToolExecutionOutcome::success(
            admitted.canonical_name.clone(),
            1,
            serde_json::json!({"exit_code": 1, "output": "fixture tool output"}),
        )
    }
}

#[tokio::test]
async fn runner_execution_budget_seam_accepts_fake_without_registry() {
    let executor = FakeExecutor::default();
    use crate::tools::consumer_ports::ToolAdmission;
    let admit = || {
        executor
            .admit_public("exec_command", &serde_json::json!({"cmd": "exit 1"}))
            .expect("admit")
    };
    let prepared = admit();
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2);
    let outcome = execute_admitted_with_budget(&executor, &prepared, policy, 1)
        .await
        .expect("fake responds within application time budget");
    assert_eq!(outcome.result.expect("transport succeeded")["exit_code"], 1);

    let prepared = admit();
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
    let ports = RunnerToolPorts::new(Arc::new(FakeCatalogue), Arc::new(FakeExecutor::default()));
    assert_eq!(ports.resolve_public_name("mcp__healthy__search").as_deref(), Some("mcp__healthy__search"));
    assert_eq!(ports.resolve_public_name("mcp__stalled__search"), None);
    let prepared = ports
        .admit_public("exec_command", &serde_json::json!({"cmd": "exit 1"}))
        .expect("admission");
    let policy = crate::tools::registry::ExecutionPolicySnapshot::default().with_max_retries(2);
    let outcome = ports.execute_budgeted(&prepared, policy, 0).await.expect("fake execution");
    assert_eq!(outcome.result.expect("transport succeeded")["exit_code"], 1);
}

#[derive(Default)]
struct FakeToolHost {
    allowlist: parking_lot::Mutex<Option<Vec<String>>>,
    shell_checks: AtomicUsize,
    verifications: AtomicUsize,
}

#[async_trait::async_trait]
impl super::super::tool_dependencies::RunnerToolPolicy for FakeToolHost {
    async fn decide(&self, request: super::RunnerPolicyRequest<'_>) -> anyhow::Result<ToolPolicy> {
        let policy = match request.name {
            "exec_command" | "mcp__healthy__search" => ToolPolicy::Allow,
            _ => ToolPolicy::Deny,
        };
        let outside_allowlist = self
            .allowlist
            .lock()
            .as_ref()
            .is_some_and(|allowed| !allowed.iter().any(|name| name == request.name));
        if let Some(shell) = &request.shell {
            anyhow::ensure!(shell.command == "pwd", "unexpected fixture command");
            self.shell_checks.fetch_add(1, Ordering::SeqCst);
        }
        Ok(request.resolve(policy, outside_allowlist))
    }

    async fn current_full_auto_allowlist(&self) -> Option<Vec<String>> {
        self.allowlist.lock().clone()
    }

    async fn enable_full_auto_permission_for_session(
        &self,
        allowed: &[String],
        _config: crate::tools::handlers::SessionToolsConfig,
    ) {
        *self.allowlist.lock() = Some(allowed.to_vec());
    }
}

#[async_trait::async_trait]
impl super::super::tool_dependencies::RunnerToolSession for FakeToolHost {
    async fn initialize(&self) -> anyhow::Result<()> {
        Ok(())
    }

    fn begin_task(&self, session_id: &str, task_id: &str) {
        assert_eq!(session_id, "runner-port-injection");
        assert_eq!(task_id, "exec-task");
    }

    fn clear_task(&self) {}

    fn set_planning(&self, _active: bool) {
        panic!("fixture runs outside planning mode");
    }

    fn attach_subagents(&self, _controller: Arc<crate::subagents::SubagentController>) {
        panic!("fixture runs without subagents");
    }

    async fn available_tools(&self) -> Vec<String> {
        panic!("fixture runs without review tool discovery");
    }

    fn is_mutating_tool(&self, _name: &str) -> bool {
        panic!("fixture runs without review tool discovery");
    }
}

impl super::super::tool_dependencies::RunnerObservations for FakeToolHost {
    fn record_sdk_tool_definition_tokens(&self, _tokens: u64) {}

    fn record_retry_attempt(&self) {}

    fn record_retry_success(&self) {}

    fn record_retry_exhausted(&self) {}

    fn circuit_diagnostics(&self, _tool_name: &str) -> Option<crate::tools::circuit_breaker::ToolCircuitDiagnostics> {
        None
    }

    fn record_circuit_transition(
        &self,
        _recovery: &parking_lot::Mutex<crate::core::agent::error_recovery::ErrorRecoveryState>,
        _tool_name: &str,
        _before: &crate::tools::circuit_breaker::ToolCircuitDiagnostics,
    ) {
        panic!("fixture has no circuit diagnostics to compare");
    }
}

#[async_trait::async_trait]
impl super::super::tool_dependencies::RunnerVerification for FakeToolHost {
    async fn verify(&self, request: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        assert_eq!(request["action"], "run");
        assert_eq!(request["command"], "pwd");
        self.verifications.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::json!({"exit_code": 0, "output": "fixture verification output"}))
    }
}

#[tokio::test]
async fn runner_live_tool_path_uses_injected_consumer_ports() {
    use super::super::tests::{
        QueuedProvider, RecordingQueuedProvider, harness_events, seed_tracker, task, text_response, tool_call_response,
        workspace_root,
    };
    use super::super::tool_dependencies::RunnerToolDependencies;
    use super::super::{AgentRunner, AgentType, RunnerAdapters, RunnerSettings, ThreadBootstrap};
    use crate::config::models::ModelId;
    use crate::core::agent::task::TaskOutcome;
    use crate::exec::events::HarnessEventKind;
    use crate::llm::client::ProviderClientAdapter;
    use crate::llm::provider::MessageRole;
    use diapason_config::core::agent::HarnessOrchestrationMode;
    use serde_json::json;

    let temp = tempfile::TempDir::new().expect("temp dir");
    let workspace = workspace_root(&temp);
    seed_tracker(&workspace, json!([{"description": "Verify", "status": "completed", "verify": ["pwd"]}])).await;

    let mut config = crate::config::DiapasonConfig::default();
    config.agent.harness.max_tool_retries = 2;
    config.agent.harness.orchestration_mode = HarnessOrchestrationMode::Single;
    config.automation.full_auto.max_turns = 4;
    let host = Arc::new(FakeToolHost::default());
    let executor = Arc::new(FakeExecutor::default());
    let mut denied = tool_call_response("mcp__denied__search", json!({}));
    denied.tool_calls.as_mut().expect("denied call")[0].id = "denied".to_string();
    let provider = RecordingQueuedProvider::new(vec![
        denied,
        tool_call_response("exec_command", json!({"cmd": "pwd"})),
        text_response("The task is complete."),
    ]);
    let recorded = provider.clone();
    let model = ModelId::default();
    let adapters = RunnerAdapters {
        client: Box::new(ProviderClientAdapter::new(Box::new(QueuedProvider::new(Vec::new())), model.to_string())),
        provider_client: Box::new(provider),
        tools: RunnerToolDependencies {
            ports: RunnerToolPorts::new(Arc::new(FakeCatalogue), executor.clone()),
            policy: host.clone(),
            session: host.clone(),
            verification: host.clone(),
            planning: crate::tools::handlers::PlanningWorkflowState::new(workspace.clone()),
            catalogue: Arc::new(crate::tools::registry::SessionToolCatalogueState::new()),
            observations: host.clone(),
        },
        registration_registry: Box::new(|| panic!("fixture has no registry")),
    };
    let mut runner = Box::pin(AgentRunner::new_internal(
        AgentType::Single,
        model,
        "fixture-key".to_string(),
        workspace,
        "runner-port-injection".to_string(),
        RunnerSettings::default(),
        None,
        ThreadBootstrap::new(None),
        Some(config),
        None,
        Some(adapters),
    ))
    .await
    .expect("construct registry-free runner");
    runner.set_quiet(true);
    runner
        .enable_full_auto(&["exec_command".to_string(), "mcp__denied__search".to_string()])
        .await;

    let result = Box::pin(runner.execute_task(&task("Tool ports", "exec-task"), &[]))
        .await
        .expect("run fake-backed task");
    assert_eq!(result.outcome, TaskOutcome::Success);
    let refused = runner.execute_tool_internal("exec_command", &json!({"cmd": "rejected"})).await;
    assert!(refused.is_err());
    assert_eq!(executor.next_id.load(Ordering::SeqCst), 1);
    assert!(executor.pending.lock().is_empty());
    assert_eq!(executor.executed.lock().as_slice(), ["exec_command"]);
    assert_eq!(host.shell_checks.load(Ordering::SeqCst), 1);
    assert_eq!(host.verifications.load(Ordering::SeqCst), 1);
    assert!(harness_events(&result).contains(&HarnessEventKind::VerificationPassed));

    let requests = recorded.recorded_requests();
    assert_eq!(requests.len(), 3);
    let tools = requests[0].tools.as_ref().expect("published tool definitions");
    assert!(tools.iter().any(|tool| tool.function_name() == "exec_command"));
    assert!(!tools.iter().any(|tool| tool.function_name() == "mcp__denied__search"));
    assert!(requests[2].messages.iter().any(|message| {
        message.role == MessageRole::Tool
            && message.tool_call_id.as_deref() == Some("call-1")
            && message.content.as_text().contains("fixture tool output")
    }));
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
