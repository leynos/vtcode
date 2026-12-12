//! Runs admitted tool invocations with cancellation, timeouts and typed retry effects.
//!
//! The runloop passes prepared requests to the registry and preserves its
//! structured outcome for turn handling and progress reporting.

use std::sync::Arc;
use std::time::{Duration, Instant};

use diapason_core::core::agent::tool_batching::PreparedToolCall;
use diapason_core::retry::RetryPolicy;
#[cfg(test)]
use diapason_core::retry::RetryPolicyCoreExt;
use diapason_core::tools::registry::{DispatchEffect, ToolTimeoutCategory};
use diapason_core::tools::registry::{
    ExecSettlementMode, ExecutionPolicySnapshot, ToolErrorType, ToolExecutionError, ToolExecutionRequest, ToolRegistry,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::agent::runloop::unified::progress::ProgressReporter;
use crate::agent::runloop::unified::state::CtrlCState;
use crate::agent::runloop::unified::wait_feedback::{
    WAIT_KEEPALIVE_INITIAL, WAIT_KEEPALIVE_INTERVAL, wait_keepalive_message,
};
use diapason_core::exec::cancellation;

use super::CancellationTokens;
use super::execution_helpers::process_typed_tool_success;
use super::status::ToolExecutionStatus;
use super::timeout::{TimeoutWarningGuard, create_timeout_error};
use super::{DEFAULT_TOOL_TIMEOUT, MAX_RETRY_BACKOFF, RETRY_BACKOFF_BASE};

/// The registry owns the actual command-wait deadline. The outer harness
/// timeout is only a cancellation guard, so leave room for result draining
/// and response construction after that inner deadline expires.
const LONG_RUNNING_COMMAND_OUTER_HEADROOM: Duration = Duration::from_secs(5);

#[cfg(test)]
pub(crate) async fn execute_tool_with_timeout(
    registry: &ToolRegistry,
    name: &str,
    args: Value,
    ctrl_c_state: &Arc<CtrlCState>,
    ctrl_c_notify: &Arc<tokio::sync::Notify>,
    progress_reporter: Option<&ProgressReporter>,
    max_tool_retries: usize,
) -> ToolExecutionStatus {
    let tokens = CancellationTokens {
        state: ctrl_c_state.clone(),
        notify: ctrl_c_notify.clone(),
    };
    execute_tool_with_timeout_ref_inner(registry, name, &args, &tokens, progress_reporter, max_tool_retries).await
}

#[cfg(test)]
#[allow(dead_code, reason = "Intentional compatibility, platform, or test-only suppression.")]
pub(crate) async fn execute_tool_with_timeout_ref(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    ctrl_c_state: &Arc<CtrlCState>,
    ctrl_c_notify: &Arc<tokio::sync::Notify>,
    progress_reporter: Option<&ProgressReporter>,
    max_tool_retries: usize,
) -> ToolExecutionStatus {
    let tokens = CancellationTokens {
        state: ctrl_c_state.clone(),
        notify: ctrl_c_notify.clone(),
    };
    execute_tool_with_timeout_ref_inner(registry, name, args, &tokens, progress_reporter, max_tool_retries).await
}

#[cfg(test)]
async fn execute_tool_with_timeout_ref_inner(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    tokens: &CancellationTokens,
    progress_reporter: Option<&ProgressReporter>,
    max_tool_retries: usize,
) -> ToolExecutionStatus {
    execute_tool_with_timeout_ref_mode(
        registry,
        name,
        args,
        tokens,
        progress_reporter,
        max_tool_retries,
        ExecSettlementMode::Manual,
        InvocationAdmission::default(),
    )
    .await
}

#[derive(Clone, Copy, Default)]
pub(crate) struct InvocationAdmission<'a> {
    pub(crate) invocation_id: Option<&'a str>,
    pub(crate) admitted: Option<&'a PreparedToolCall>,
}

#[cfg_attr(feature = "profiling", hotpath::measure)]
pub(crate) async fn execute_tool_with_timeout_ref_prevalidated(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    ctrl_c_state: &Arc<CtrlCState>,
    ctrl_c_notify: &Arc<tokio::sync::Notify>,
    progress_reporter: Option<&ProgressReporter>,
    max_tool_retries: usize,
    exec_settlement_mode: ExecSettlementMode,
    admission: InvocationAdmission<'_>,
) -> ToolExecutionStatus {
    let tokens = CancellationTokens {
        state: ctrl_c_state.clone(),
        notify: ctrl_c_notify.clone(),
    };
    execute_tool_with_timeout_ref_mode(
        registry,
        name,
        args,
        &tokens,
        progress_reporter,
        max_tool_retries,
        exec_settlement_mode,
        admission,
    )
    .await
}

async fn execute_tool_with_timeout_ref_mode(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    tokens: &CancellationTokens,
    progress_reporter: Option<&ProgressReporter>,
    max_tool_retries: usize,
    exec_settlement_mode: ExecSettlementMode,
    admission: InvocationAdmission<'_>,
) -> ToolExecutionStatus {
    let InvocationAdmission { admitted, .. } = admission;
    if let Some(prepared) = admitted
        && (prepared.canonical_name() != name || prepared.effective_args() != args)
    {
        return ToolExecutionStatus::Failure {
            error: ToolExecutionError::new(
                name,
                ToolErrorType::InvalidParameters,
                "admitted invocation differs from execution arguments",
            ),
        };
    }
    let created_local_reporter = progress_reporter.is_none();
    let fallback_progress_reporter = ProgressReporter::new();
    let progress_reporter = progress_reporter.unwrap_or(&fallback_progress_reporter);

    let timeout_category = registry.timeout_category_for_args(name, args).await;
    let configured_timeout = registry
        .timeout_policy()
        .ceiling_for(timeout_category)
        .unwrap_or(DEFAULT_TOOL_TIMEOUT);
    let timeout_ceiling = if timeout_category == ToolTimeoutCategory::LongRunningCommand {
        configured_timeout.saturating_add(LONG_RUNNING_COMMAND_OUTER_HEADROOM)
    } else {
        configured_timeout
    };
    let retry_allowed = is_retry_safe_tool(registry, name, args);
    let mut retry_policy =
        RetryPolicy::from_retries(max_tool_retries as u32, RETRY_BACKOFF_BASE, MAX_RETRY_BACKOFF, 2.0);
    retry_policy.jitter = 0.15;

    if !retry_allowed && max_tool_retries > 0 {
        debug!(
            target: "diapason.tool.exec",
            tool = name,
            "tool classified as non-idempotent; retries disabled"
        );
    }

    let result = execute_tool_with_progress(
        registry,
        name,
        args,
        tokens,
        progress_reporter,
        timeout_ceiling,
        timeout_category,
        retry_allowed,
        &retry_policy,
        exec_settlement_mode,
        admission,
    )
    .await;

    if created_local_reporter {
        fallback_progress_reporter.complete().await;
    }
    result
}

#[allow(
    clippy::too_many_arguments,
    reason = "Intentional compatibility, platform, or test-only suppression."
)] // internal pipeline function, all params needed
async fn execute_tool_with_progress(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    tokens: &CancellationTokens,
    progress_reporter: &ProgressReporter,
    tool_timeout: Duration,
    timeout_category: ToolTimeoutCategory,
    retry_allowed: bool,
    retry_policy: &RetryPolicy,
    exec_settlement_mode: ExecSettlementMode,
    admission: InvocationAdmission<'_>,
) -> ToolExecutionStatus {
    let deadline = Instant::now() + tool_timeout;
    let kernel_max_retries = if retry_allowed {
        retry_policy.max_attempts.saturating_sub(1) as usize
    } else {
        0
    };
    let mut status = run_attempt_with_logging(
        registry,
        name,
        args,
        tokens,
        progress_reporter,
        deadline.saturating_duration_since(Instant::now()),
        exec_settlement_mode,
        0,
        None,
        retry_policy,
        kernel_max_retries,
        admission,
    )
    .await;

    let remaining_timeout = deadline.saturating_duration_since(Instant::now());
    if remaining_timeout < Duration::from_secs(1)
        && let ToolExecutionStatus::Timeout { error } = &status
    {
        let dispatch_effect = error.dispatch_effect;
        status = create_timeout_error(name, timeout_category, Some(tool_timeout));
        if let ToolExecutionStatus::Timeout { error } = &mut status {
            error.dispatch_effect = dispatch_effect;
        }
    }

    let retries_used = status
        .error()
        .and_then(|error| error.attempts_made())
        .map(|attempts| attempts.saturating_sub(1) as usize)
        .unwrap_or(0);
    emit_tool_retry_outcome_metric(
        name,
        &status,
        retries_used,
        retry_policy.max_attempts.saturating_sub(1) as usize,
        retry_allowed,
    );
    status
}

#[allow(
    clippy::too_many_arguments,
    reason = "Intentional compatibility, platform, or test-only suppression."
)] // internal pipeline function, all params needed
async fn run_attempt_with_logging(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    tokens: &CancellationTokens,
    progress_reporter: &ProgressReporter,
    timeout: Duration,
    exec_settlement_mode: ExecSettlementMode,
    attempt: usize,
    retry_delay: Option<Duration>,
    retry_policy: &RetryPolicy,
    kernel_max_retries: usize,
    admission: InvocationAdmission<'_>,
) -> ToolExecutionStatus {
    let attempt_start = Instant::now();
    let status = run_single_tool_attempt(
        registry,
        name,
        args,
        tokens,
        progress_reporter,
        timeout,
        exec_settlement_mode,
        retry_policy,
        kernel_max_retries,
        admission,
    )
    .await;

    debug!(
        target: "diapason.tool.exec",
        tool = name,
        attempt = attempt + 1,
        status = status_label(&status),
        elapsed_ms = attempt_start.elapsed().as_millis(),
        retry_delay_ms = retry_delay.map(|d| d.as_millis()),
        category = status.error().map(|error| error.category.user_label()),
        retryable = status.error().map(|error| error.retryable),
        "tool attempt finished"
    );
    status
}

#[allow(
    clippy::too_many_arguments,
    reason = "Intentional compatibility, platform, or test-only suppression."
)] // internal pipeline function, all params needed
async fn run_single_tool_attempt(
    registry: &ToolRegistry,
    name: &str,
    args: &Value,
    tokens: &CancellationTokens,
    progress_reporter: &ProgressReporter,
    tool_timeout: Duration,
    exec_settlement_mode: ExecSettlementMode,
    retry_policy: &RetryPolicy,
    kernel_max_retries: usize,
    admission: InvocationAdmission<'_>,
) -> ToolExecutionStatus {
    let start_time = Instant::now();
    let warning_fraction = registry.timeout_policy().warning_fraction();
    let mut warning_guard =
        TimeoutWarningGuard::new(name, start_time, tool_timeout, warning_fraction, Some(progress_reporter.clone()));

    progress_reporter.set_message(format!("Preparing {name}...")).await;
    progress_reporter.set_progress(5).await;

    if let Err(_e) = tokens.state.check_cancellation() {
        progress_reporter.set_message(format!("{name} cancelled")).await;
        progress_reporter.set_progress(100).await;
        warning_guard.cancel().await;
        return ToolExecutionStatus::Cancelled;
    }

    progress_reporter.set_message(format!("Setting up {name} execution...")).await;
    progress_reporter.set_progress(20).await;

    let _progress_update_guard = {
        use crate::agent::runloop::unified::progress::{ProgressUpdateGuard, spawn_elapsed_time_updater};
        let handle = spawn_elapsed_time_updater(progress_reporter.clone(), name.to_string(), 500);
        ProgressUpdateGuard::new(handle)
    };

    let status = loop {
        if let Err(_e) = tokens.state.check_cancellation() {
            progress_reporter.set_message(format!("{name} cancelled")).await;
            progress_reporter.set_progress(100).await;
            warning_guard.cancel().await;
            break ToolExecutionStatus::Cancelled;
        }

        progress_reporter.set_message(format!("Executing {name}...")).await;

        let token = CancellationToken::new();
        let exec_future = cancellation::with_tool_cancellation(token.clone(), async {
            progress_reporter.set_progress(40).await;

            let mut policy = ExecutionPolicySnapshot::default()
                .with_max_retries(kernel_max_retries)
                .with_exec_settlement_mode(exec_settlement_mode)
                .with_invocation_id(admission.invocation_id.map(str::to_owned));
            policy.retry_base_delay = retry_policy.initial_delay;
            policy.retry_max_delay = retry_policy.max_delay;
            policy.retry_multiplier = retry_policy.multiplier;
            policy.retry_jitter = retry_policy.jitter;

            let outcome = if let Some(prepared) = admission.admitted {
                registry.execute_prepared_public_tool_request(prepared, policy).await
            } else {
                // Harness-originated calls still receive final registry admission.
                let request = ToolExecutionRequest::new(name.to_string(), args.clone()).with_policy(policy);
                registry.execute_harness_tool_request(request).await
            };

            progress_reporter.set_message(format!("Processing {name} results...")).await;
            progress_reporter.set_progress(90).await;
            outcome.result
        });

        if tokens.state.is_cancel_requested() || tokens.state.is_exit_requested() {
            token.cancel();
            return ToolExecutionStatus::Cancelled;
        }

        enum ExecutionControl {
            Continue,
            Completed(Result<Value, Box<ToolExecutionError>>),
            TimedOut,
            Cancelled,
        }

        let mut exec_future = Box::pin(tokio::time::timeout(tool_timeout, exec_future));
        let keepalive_started_at = tokio::time::Instant::now();
        let mut next_keepalive_at = keepalive_started_at + WAIT_KEEPALIVE_INITIAL;
        let wait_subject = format!("Tool '{name}'");

        let control = loop {
            let cancel_notifier = tokens.notify.notified();
            tokio::pin!(cancel_notifier);
            let keepalive_sleep = tokio::time::sleep_until(next_keepalive_at);
            tokio::pin!(keepalive_sleep);

            let control = tokio::select! {
                biased;
                _ = &mut cancel_notifier => {
                    if let Err(_e) = tokens.state.check_cancellation() {
                        token.cancel();
                        ExecutionControl::Cancelled
                    } else {
                        token.cancel();
                        ExecutionControl::Continue
                    }
                }
                result = &mut exec_future => {
                    match result {
                        Ok(val) => ExecutionControl::Completed(val.map_err(Box::new)),
                        Err(_) => ExecutionControl::TimedOut,
                    }
                }
                _ = &mut keepalive_sleep => {
                    let elapsed = keepalive_started_at.elapsed();
                    progress_reporter
                        .set_message(wait_keepalive_message(&wait_subject, elapsed))
                        .await;
                    next_keepalive_at += WAIT_KEEPALIVE_INTERVAL;
                    tokio::task::yield_now().await;
                    continue;
                }
            };
            break control;
        };

        match control {
            ExecutionControl::Continue => continue,
            ExecutionControl::Cancelled => {
                terminate_active_exec_sessions(registry, name, "cancelled").await;
                progress_reporter.set_message(format!("{name} cancelled")).await;
                progress_reporter.set_progress(100).await;
                break ToolExecutionStatus::Cancelled;
            }
            ExecutionControl::Completed(result) => {
                break match result {
                    Ok(output) => {
                        progress_reporter.set_message(format!("{name} completed")).await;
                        progress_reporter.set_progress(100).await;
                        process_typed_tool_success(name, args, output)
                    }
                    Err(error) => {
                        progress_reporter.set_message(format!("{name} failed")).await;
                        status_from_typed_failure(*error)
                    }
                };
            }
            ExecutionControl::TimedOut => {
                token.cancel();
                terminate_active_exec_sessions(registry, name, "timed out").await;
                progress_reporter.set_message(format!("{name} timed out")).await;
                let timeout_category = registry.timeout_category_for_args(name, args).await;
                break outer_timeout_status(name, timeout_category, tool_timeout);
            }
        }
    };

    warning_guard.cancel().await;
    status
}

fn status_from_typed_failure(error: ToolExecutionError) -> ToolExecutionStatus {
    if matches!(error.error_type, ToolErrorType::Timeout) {
        ToolExecutionStatus::Timeout { error }
    } else {
        ToolExecutionStatus::Failure { error }
    }
}

fn outer_timeout_status(name: &str, category: ToolTimeoutCategory, timeout: Duration) -> ToolExecutionStatus {
    let mut status = create_timeout_error(name, category, Some(timeout));
    if let ToolExecutionStatus::Timeout { error } = &mut status {
        // The timed-out future may have reached the executor before cancellation.
        error.dispatch_effect = DispatchEffect::UnknownAfterDispatch;
    }
    status
}

async fn terminate_active_exec_sessions(registry: &ToolRegistry, tool_name: &str, reason: &str) {
    if let Err(err) = registry.terminate_all_exec_sessions_async().await {
        debug!(
            target: "diapason.tool.exec",
            tool = tool_name,
            cancel_reason = reason,
            error = %err,
            "failed to terminate exec sessions after tool interruption"
        );
    }
}

fn is_retry_safe_tool(registry: &ToolRegistry, name: &str, args: &Value) -> bool {
    registry.is_retry_safe_call(name, args)
}

#[cfg(test)]
fn retry_delay_for_status(
    status: &ToolExecutionStatus,
    attempt: usize,
    retry_allowed: bool,
    retry_policy: &RetryPolicy,
) -> Option<Duration> {
    if !retry_allowed {
        return None;
    }

    match status {
        ToolExecutionStatus::Timeout { error } | ToolExecutionStatus::Failure { error } => {
            retry_policy.decision_for_tool_execution_error(error, attempt as u32).delay
        }
        _ => None,
    }
}

fn status_label(status: &ToolExecutionStatus) -> &'static str {
    match status {
        ToolExecutionStatus::Success { command_success, .. } if *command_success => "success",
        ToolExecutionStatus::Success { .. } => "failure",
        ToolExecutionStatus::Failure { .. } => "failure",
        ToolExecutionStatus::Timeout { .. } => "timeout",
        ToolExecutionStatus::Cancelled => "cancelled",
    }
}

fn emit_tool_retry_outcome_metric(
    tool_name: &str,
    status: &ToolExecutionStatus,
    retries_used: usize,
    max_tool_retries: usize,
    retry_allowed: bool,
) {
    let success = matches!(status, ToolExecutionStatus::Success { command_success: true, .. });
    if retries_used == 0 && success {
        return;
    }

    let attempts_made = retries_used.saturating_add(1);
    let exhausted_retry_budget = !success && retry_allowed && retries_used >= max_tool_retries && max_tool_retries > 0;
    tracing::info!(
        target: "diapason.tool.metrics",
        metric = "tool_retry_outcome",
        tool = tool_name,
        attempts_made,
        retries_used,
        max_tool_retries,
        retry_allowed,
        success,
        exhausted_retry_budget,
        final_status = status_label(status),
        "tool metric"
    );
}

#[cfg(test)]
mod tests {
    use crate::agent::runloop::unified::state::CtrlCState;
    use anyhow::anyhow;
    use diapason_core::tools::{SafetyContext, ToolInvocationId};
    use serde_json::json;
    use tempfile::TempDir;
    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn typed_registry_failure_keeps_dispatch_effect() {
        let mut error = ToolExecutionError::new("write_file", ToolErrorType::ExecutionError, "transport failure");
        error.dispatch_effect = DispatchEffect::UnknownAfterDispatch;
        let status = status_from_typed_failure(error);
        assert_eq!(status.error().expect("typed failure").dispatch_effect, DispatchEffect::UnknownAfterDispatch);
    }

    #[test]
    fn outer_timeout_has_unknown_dispatch_effect() {
        let status = outer_timeout_status("write_file", ToolTimeoutCategory::Default, Duration::from_secs(1));
        assert_eq!(status.error().expect("timeout error").dispatch_effect, DispatchEffect::UnknownAfterDispatch);
    }

    #[tokio::test]
    async fn runloop_preserves_pre_dispatch_rejection() {
        let temp_dir = TempDir::new().expect("temp dir");
        let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
        registry.allow_all_tools().await.expect("allow fixture tools");
        registry.enable_planning();
        registry.planning_workflow_state().enable();
        let path = temp_dir.path().join("blocked.txt");
        let status = execute_tool_with_timeout_ref_prevalidated(
            &registry,
            diapason_core::config::constants::tools::WRITE_FILE,
            &json!({"path": path, "content": "blocked"}),
            &Arc::new(CtrlCState::new()),
            &Arc::new(Notify::new()),
            None,
            0,
            ExecSettlementMode::Manual,
            InvocationAdmission::default(),
        )
        .await;
        assert_eq!(status.error().expect("planning rejection").dispatch_effect, DispatchEffect::PreDispatch);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn admitted_invocation_mismatch_fails_before_dispatch() {
        let temp_dir = TempDir::new().expect("temp dir");
        let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
        registry.allow_all_tools().await.expect("allow fixture tools");
        let admitted_path = temp_dir.path().join("admitted.txt");
        let different_path = temp_dir.path().join("different.txt");
        let prepared = registry
            .admit_public_tool_call("write_file", &json!({"path": admitted_path, "content": "admitted content"}))
            .expect("prepare public write");
        let status = execute_tool_with_timeout_ref_prevalidated(
            &registry,
            "write_file",
            &json!({"path": different_path, "content": "different content"}),
            &Arc::new(CtrlCState::new()),
            &Arc::new(Notify::new()),
            None,
            0,
            ExecSettlementMode::Manual,
            InvocationAdmission { invocation_id: None, admitted: Some(&prepared) },
        )
        .await;
        let error = status.error().expect("mismatched admission must fail");
        assert_eq!(error.error_type, ToolErrorType::InvalidParameters);
        assert_eq!(error.message, "admitted invocation differs from execution arguments");
        assert_eq!(error.dispatch_effect, DispatchEffect::PreDispatch);
        assert!(!different_path.exists(), "mismatched invocation must not dispatch a write");

        let matching = execute_tool_with_timeout_ref_prevalidated(
            &registry,
            "write_file",
            &json!({"path": admitted_path, "content": "admitted content"}),
            &Arc::new(CtrlCState::new()),
            &Arc::new(Notify::new()),
            None,
            0,
            ExecSettlementMode::Manual,
            InvocationAdmission { invocation_id: None, admitted: Some(&prepared) },
        )
        .await;
        assert!(
            matches!(matching, ToolExecutionStatus::Success { .. }),
            "matching admission should dispatch: {matching:?}"
        );
        assert_eq!(std::fs::read_to_string(admitted_path).expect("matching write output"), "admitted content");
    }
    #[test]
    fn first_retry_backoff_is_non_zero_and_meaningful() {
        let delay = RetryPolicy::from_retries(2, RETRY_BACKOFF_BASE, MAX_RETRY_BACKOFF, 2.0).delay_for_attempt(0);
        assert!(delay >= RETRY_BACKOFF_BASE);
        assert!(delay <= MAX_RETRY_BACKOFF);
    }

    #[test]
    fn retry_delay_honours_retry_safety_gate() {
        let timeout_status =
            create_timeout_error("read_file", ToolTimeoutCategory::Default, Some(Duration::from_secs(1)));
        let policy = RetryPolicy::from_retries(2, RETRY_BACKOFF_BASE, MAX_RETRY_BACKOFF, 2.0);

        assert!(retry_delay_for_status(&timeout_status, 0, true, &policy).is_some());
        assert!(retry_delay_for_status(&timeout_status, 0, false, &policy).is_none());
    }

    #[test]
    fn retry_delay_skips_policy_and_validation_failures() {
        let denied = ToolExecutionStatus::Failure {
            error: ToolExecutionError::from_anyhow(
                "tool",
                &anyhow!("tool denied by policy"),
                0,
                false,
                false,
                Some("test"),
            ),
        };
        let invalid = ToolExecutionStatus::Failure {
            error: ToolExecutionError::from_anyhow(
                "tool",
                &anyhow!("invalid arguments: missing field"),
                0,
                false,
                false,
                Some("test"),
            ),
        };
        let policy = RetryPolicy::from_retries(2, RETRY_BACKOFF_BASE, MAX_RETRY_BACKOFF, 2.0);

        assert!(retry_delay_for_status(&denied, 0, true, &policy).is_none());
        assert!(retry_delay_for_status(&invalid, 0, true, &policy).is_none());
    }

    #[test]
    fn retry_delay_allows_network_and_rate_limit_failures() {
        let network = ToolExecutionStatus::Failure {
            error: ToolExecutionError::from_anyhow(
                "tool",
                &anyhow!("network connection reset"),
                0,
                false,
                false,
                Some("test"),
            ),
        };
        let rate_limit = ToolExecutionStatus::Failure {
            error: ToolExecutionError::from_anyhow(
                "tool",
                &anyhow!("429 Too Many Requests"),
                0,
                false,
                false,
                Some("test"),
            ),
        };
        let policy = RetryPolicy::from_retries(2, RETRY_BACKOFF_BASE, MAX_RETRY_BACKOFF, 2.0);

        assert!(retry_delay_for_status(&network, 0, true, &policy).is_some());
        assert!(retry_delay_for_status(&rate_limit, 0, true, &policy).is_some());
    }

    #[test]
    fn non_zero_command_is_failure_in_retry_metrics() {
        let status = ToolExecutionStatus::Success {
            output: json!({"exit_code": 1}),
            stdout: None,
            modified_files: Vec::new(),
            command_success: false,
        };

        assert_eq!(status_label(&status), "failure");
    }

    #[tokio::test]
    async fn retry_safety_allows_read_only_and_blocks_mutating() {
        let temp_dir = TempDir::new().expect("temp dir");
        let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;

        assert!(is_retry_safe_tool(
            &registry,
            diapason_core::config::constants::tools::READ_FILE,
            &json!({"path": "Cargo.toml"})
        ));
        assert!(!is_retry_safe_tool(
            &registry,
            diapason_core::config::constants::tools::WRITE_FILE,
            &json!({"path": "scratch.txt", "content": "x"})
        ));
    }

    #[tokio::test]
    async fn exact_runloop_receipt_keeps_one_safety_budget_slot() {
        let temp_dir = TempDir::new().expect("temp dir");
        let workspace = diapason_commons::canonicalize(temp_dir.path()).expect("canonicalize temp dir");
        let registry = ToolRegistry::new(workspace.clone()).await;
        registry.set_harness_session("test-session");
        registry.allow_all_tools().await.expect("allow tools for budget test");
        let read_path = workspace.join("README.md");
        tokio::fs::write(&read_path, "hello").await.expect("write file");
        let args = json!({ "path": read_path });
        let gateway = registry.safety_gateway();
        gateway.set_limits(1, 10);
        gateway.start_turn();
        let id = ToolInvocationId::new();
        let checked = gateway
            .check_and_record_with_id(
                &SafetyContext::new("test-session"),
                diapason_core::config::constants::tools::READ_FILE,
                &args,
                Some(id),
            )
            .await;
        assert!(!checked.decision.is_denied());
        let ctrl_c_state = Arc::new(CtrlCState::new());
        let ctrl_c_notify = Arc::new(Notify::new());
        let status = execute_tool_with_timeout_ref_prevalidated(
            &registry,
            diapason_core::config::constants::tools::READ_FILE,
            &args,
            &ctrl_c_state,
            &ctrl_c_notify,
            None,
            0,
            ExecSettlementMode::Manual,
            InvocationAdmission {
                invocation_id: Some(&id.to_string()),
                admitted: None,
            },
        )
        .await;
        assert!(matches!(&status, ToolExecutionStatus::Success { .. }), "{status:?}");
        assert_eq!(gateway.get_stats().turn_count, 1);
    }

    #[tokio::test]
    async fn harness_execution_cannot_bypass_registry_safety_limit() {
        let temp_dir = TempDir::new().expect("temp dir");
        // Canonicalize so the workspace root and file path share one prefix;
        // on macOS TempDir returns a /var/folders alias of /private/var/folders
        // and mixed prefixes trip the workspace containment check.
        let workspace = diapason_commons::canonicalize(temp_dir.path()).expect("canonicalize temp dir");
        let registry = ToolRegistry::new(workspace.clone()).await;
        let read_path = workspace.join("README.md");
        tokio::fs::write(&read_path, "hello").await.expect("write file");

        let gateway = registry.safety_gateway();
        gateway.set_limits(1, 10);
        gateway.start_turn();

        let safety_result = gateway
            .check_and_record_with_id(
                &SafetyContext::new("test-session"),
                diapason_core::config::constants::tools::READ_FILE,
                &json!({ "path": read_path }),
                Some(ToolInvocationId::new()),
            )
            .await;
        assert!(matches!(
            safety_result.decision,
            diapason_core::tools::SafetyDecision::Allow | diapason_core::tools::SafetyDecision::NeedsApproval(_)
        ));

        let ctrl_c_state = Arc::new(CtrlCState::new());
        let ctrl_c_notify = Arc::new(Notify::new());
        let status = execute_tool_with_timeout_ref_prevalidated(
            &registry,
            diapason_core::config::constants::tools::READ_FILE,
            &json!({ "path": read_path }),
            &ctrl_c_state,
            &ctrl_c_notify,
            None,
            0,
            ExecSettlementMode::Manual,
            InvocationAdmission::default(),
        )
        .await;

        let error = status.error().expect("second call must fail the safety limit");
        assert!(error.message.contains("Per-turn tool limit reached"), "{error:?}");
        assert!(!format!("{status:?}").contains("hello"), "rejected read must not return file contents");
        assert_eq!(gateway.get_stats().turn_count, 1);
    }
}
