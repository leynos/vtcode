//! Exercises runner harness modes, planning failures and terminal setup events.
//! These tests use the shared runner fixtures to check persisted and emitted outcomes.
#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]

use super::*;
use crate::exec::events::{ThreadCompletionSubtype, ThreadItemDetails};

fn assert_exact_terminal_setup_failure(events: &[ThreadEvent], error_fragment: &str) {
    let failures = events
        .iter()
        .filter_map(|event| match event {
            ThreadEvent::TurnFailed(failure) => Some(failure),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1, "setup failure must emit one TurnFailed");
    assert!(failures[0].message.contains(error_fragment));

    let completions = events
        .iter()
        .filter_map(|event| match event {
            ThreadEvent::ThreadCompleted(completion) => Some(completion),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(completions.len(), 1, "setup failure must emit one ThreadCompleted");
    assert_eq!(completions[0].subtype, ThreadCompletionSubtype::ErrorDuringExecution);
    assert_eq!(completions[0].outcome_code, "error");
    assert!(
        completions[0]
            .stop_reason
            .as_deref()
            .is_some_and(|stop_reason| stop_reason.contains(error_fragment))
    );
}

fn persisted_thread_events(workspace: &Path, session_id: &str) -> Vec<ThreadEvent> {
    let event_path = diapason_memory::session_directory(workspace, session_id)
        .expect("canonical session event directory")
        .join("events.jsonl");
    fs::read_to_string(event_path)
        .expect("planner failure event log must be drained before return")
        .lines()
        .map(|line| {
            serde_json::from_str::<diapason_exec_events::VersionedThreadEvent>(line)
                .expect("decode persisted planner event")
                .into_event()
        })
        .collect()
}

fn assert_no_tool_activity(events: &[ThreadEvent]) {
    assert!(!events.iter().any(|event| {
        let details = match event {
            ThreadEvent::ItemStarted(event) => &event.item.details,
            ThreadEvent::ItemUpdated(event) => &event.item.details,
            ThreadEvent::ItemCompleted(event) => &event.item.details,
            _ => return false,
        };
        matches!(
            details,
            ThreadItemDetails::ToolInvocation(_)
                | ThreadItemDetails::ToolOutput(_)
                | ThreadItemDetails::CommandExecution(_)
                | ThreadItemDetails::McpToolCall(_)
                | ThreadItemDetails::FileChange(_)
                | ThreadItemDetails::WebSearch(_)
        )
    }));
}

#[tokio::test]
async fn exec_full_auto_continues_until_tracker_is_completed() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    seed_tracker(&workspace, json!(["Finish tracker step"])).await;

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    vt_cfg.automation.full_auto.max_turns = 3;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-continuation-success")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![
        text_response("The task is complete."),
        tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ),
        text_response("I have finished all the work."),
    ]));

    let result = Box::pin(runner.execute_task(&task("Harness continuation", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(result.turns_executed > 1);
    assert!(harness_events(&result).contains(&HarnessEventKind::ContinuationStarted));

    let tracker = fs::read_to_string(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_task.md"),
    )
    .expect("tracker file");
    assert!(tracker.contains("- [x] Finish tracker step"));
}

#[tokio::test]
async fn primary_runner_with_runtime_permissions_still_creates_internal_tracker() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    vt_cfg.runtime_agent_permissions = Some(AgentPermissionsConfig::new(PermissionDefault::Auto));
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "primary-runtime-permissions")).await;
    runner.enable_full_auto(&[]).await;

    let _setup = runner
        .prepare_task_execution(&task("Primary permissions", "exec-task"), &[])
        .await
        .expect("primary task setup");

    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_task.md")
            .exists(),
        "runtime permission overrides must not be treated as a child-role marker"
    );
}
#[tokio::test]
async fn runner_keeps_openai_requests_stateless_and_reuses_session_cache_key() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    seed_tracker(&workspace, json!(["Cache-aware tracker step"])).await;

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-cache-lineage")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .build(tool_call_response_with_request_id(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
            "resp_first_turn",
        ))
        .build(text_response("All work is complete."))
        .build(text_response("All work is complete."))
        .build(text_response("All work is complete."));
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Cache-aware continuation", "exec-task"), &[]))
        .await
        .expect("task result");

    assert!(result.turns_executed >= 2);

    let requests = recorded.recorded_requests();
    assert!(requests.len() >= 2);
    assert_eq!(requests[0].previous_response_id, None);
    assert_eq!(requests[0].prompt_cache_key.as_deref(), Some("diapason:openai:thread-cache-lineage"));
    assert_eq!(requests[1].previous_response_id, None);
    assert!(requests[1].messages.starts_with(&requests[0].messages));
    assert_eq!(requests[1].prompt_cache_key, requests[0].prompt_cache_key);
}

#[tokio::test]
async fn exec_full_auto_runs_verification_before_accepting_completion() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    seed_tracker(
        &workspace,
        json!([{
            "description": "Verify harness",
            "status": "completed",
            "verify": "pwd",
        }]),
    )
    .await;

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-verification-success")).await;
    runner.enable_full_auto(&[]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![text_response("The task is complete.")]));

    let result = Box::pin(runner.execute_task(&task("Verification success", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(result.turns_executed >= 1);
    assert_eq!(turn_started_count(&result), 1);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::VerificationStarted));
    assert!(events.contains(&HarnessEventKind::VerificationPassed));
}

#[tokio::test]
async fn exec_full_auto_retries_after_verification_failure() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    seed_tracker(
        &workspace,
        json!([{
            "description": "Verify harness",
            "status": "completed",
            "verify": "cat missing-verification-target",
        }]),
    )
    .await;

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    vt_cfg.automation.full_auto.max_turns = 2;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-verification-failure")).await;
    runner.enable_full_auto(&[]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![
        text_response("The task is complete."),
        text_response("Task is now complete."),
    ]));

    let result = Box::pin(runner.execute_task(&task("Verification failure", "exec-task"), &[]))
        .await
        .expect("task result");

    assert!(matches!(result.outcome, TaskOutcome::TurnLimitReached { .. }));
    assert!(result.turns_executed > 1);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::VerificationStarted));
    assert!(events.contains(&HarnessEventKind::VerificationFailed));
    assert!(events.contains(&HarnessEventKind::ContinuationStarted));
}

#[tokio::test]
async fn review_runs_skip_continuation_and_finish_single_pass() {
    let temp = TempDir::new().expect("tempdir");
    let mut runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-review-skip")).await;
    runner.enable_full_auto(&[tools::UNIFIED_FILE.to_string()]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![text_response("The task is complete.")]));

    let result = Box::pin(runner.execute_task(&task("Review task", "review-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(result.turns_executed >= 1);
    assert_eq!(turn_started_count(&result), 1);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::ContinuationSkipped));
    assert!(!events.contains(&HarnessEventKind::ContinuationStarted));
}

#[tokio::test]
async fn review_non_openai_request_exposes_only_read_only_inspection_tools() {
    let temp = TempDir::new().expect("tempdir");
    let request =
        record_review_request(&temp, ModelId::default(), "queued-test-provider", "thread-review-non-openai-tools")
            .await;
    assert_review_request_exposes_only_code_search(&request);
    assert!(request.tool_choice.is_none());
}

#[tokio::test]
async fn review_openai_compatible_request_filters_inactive_tools() {
    let temp = TempDir::new().expect("tempdir");
    let request = record_review_request(&temp, ModelId::GPT56Sol, "openai", "thread-review-openai-compatible").await;
    assert_review_request_exposes_only_code_search(&request);
}

#[tokio::test]
async fn review_openai_non_responses_request_filters_inactive_tools() {
    let temp = TempDir::new().expect("tempdir");
    let model = ModelId::OpenAIGptOss20b;
    let expected_model = model.as_str().into_owned();
    let request = record_review_request(&temp, model, "openai", "thread-review-openai-non-responses").await;
    assert_eq!(request.model, expected_model);
    assert_review_request_exposes_only_code_search(&request);
}

fn assert_review_request_exposes_only_code_search(request: &LLMRequest) {
    let tool_names = request
        .tools
        .as_deref()
        .map(|definitions| definitions.iter().map(|tool| tool.function_name()).collect::<Vec<_>>())
        .unwrap_or_default();
    assert!(tool_names.contains(&tools::CODE_SEARCH));
    for mutating_tool in [tools::EXEC_COMMAND, tools::APPLY_PATCH] {
        assert!(!tool_names.contains(&mutating_tool), "review request must hide {mutating_tool}; got {tool_names:?}");
    }
}

async fn record_review_request(
    temp: &TempDir,
    model: ModelId,
    provider_name: &'static str,
    session_id: &str,
) -> LLMRequest {
    let mut runner = Box::pin(make_runner_for_model(temp, DiapasonConfig::default(), session_id, model)).await;
    let allowlist = runner.review_tool_allowlist(&[tools::WILDCARD_ALL.to_string()]).await;
    runner.enable_full_auto(&allowlist).await;

    let provider = RecordingQueuedProvider::with_name(
        provider_name,
        vec![
            text_response("The review is complete."),
            text_response("The review is complete."),
        ],
    );
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);
    let _result = Box::pin(runner.execute_task(&task("Review task", "review-task"), &[]))
        .await
        .expect("task result");

    recorded
        .recorded_requests()
        .into_iter()
        .next()
        .expect("review provider request")
}

#[tokio::test]
async fn planning_workflow_runs_skip_continuation_and_finish_single_pass() {
    let temp = TempDir::new().expect("tempdir");
    let mut runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-planning-workflow-skip")).await;
    runner.enable_full_auto(&[]).await;
    runner.enable_planning();
    runner.provider_client = Box::new(QueuedProvider::new(vec![text_response("The task is complete.")]));

    let result = Box::pin(runner.execute_task(&task("Planning workflow task", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(result.turns_executed >= 1);
    assert_eq!(turn_started_count(&result), 1);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::ContinuationSkipped));
    assert!(!events.contains(&HarnessEventKind::ContinuationStarted));
}

#[tokio::test]
async fn exec_only_policy_skips_when_full_auto_is_disabled() {
    let temp = TempDir::new().expect("tempdir");
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.continuation_policy = diapason_config::core::agent::ContinuationPolicy::ExecOnly;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-exec-only-skip")).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![text_response("The task is complete.")]));

    let result = Box::pin(runner.execute_task(&task("Exec task", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(result.turns_executed >= 1);
    assert_eq!(turn_started_count(&result), 1);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::ContinuationSkipped));
    assert!(!events.contains(&HarnessEventKind::ContinuationStarted));
}

#[tokio::test]
async fn tool_loop_limit_writes_blocked_handoff_artefacts() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    seed_tracker(&workspace, json!(["Investigate loop"])).await;

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::Single;
    vt_cfg.automation.full_auto.max_turns = 1;
    vt_cfg.tools.max_tool_loops = 1;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-tool-loop-blocked")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![tool_call_response(
        tools::TASK_TRACKER,
        json!({
            "action": "list"
        }),
    )]));

    let result = Box::pin(runner.execute_task(&task("Loop blocked", "exec-task"), &[]))
        .await
        .expect("task result");

    assert!(matches!(result.outcome, TaskOutcome::ToolLoopLimitReached { .. }));
    let paths = harness_paths(&result, HarnessEventKind::BlockedHandoffWritten);
    assert_eq!(paths.len(), 2);
    for path in paths {
        let content = fs::read_to_string(&path).expect("blocked handoff file");
        assert!(content.contains("tool_loop_limit_reached"));
        assert!(content.contains("Stopped after reaching tool loop limit"));
        assert!(!content.contains("resume_command:"));
        assert!(
            content.contains("Resume unavailable because the legacy agent runner does not create a session archive.")
        );
    }
}

#[tokio::test]
async fn plan_build_evaluate_exec_creates_spec_and_evaluation_artefacts() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-plan-build-evaluate")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![
        json_response(planner_response_json("pwd")),
        tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ),
        text_response("The task is complete."),
        json_response(evaluator_response_json("pass", "Evaluator accepted the implementation.", 0)),
    ]));

    let result = Box::pin(runner.execute_task(&task("Planner + evaluator", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_spec.md")
            .exists(),
        "planner should write current_spec.md"
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_contract.md")
            .exists(),
        "planner should write current_contract.md"
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md")
            .exists(),
        "evaluator should write current_evaluation.md"
    );
    let tracker = fs::read_to_string(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_task.md"),
    )
    .expect("tracker file");
    assert!(tracker.contains("outcome: The requested change is implemented and tracked."));
    assert!(tracker.contains("verify: pwd"));

    let contract = fs::read_to_string(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_contract.md"),
    )
    .expect("contract file");
    assert!(contract.contains("Execution Contract"));
    assert!(contract.contains("Verify with `pwd`"));

    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::PlanningStarted));
    assert!(events.contains(&HarnessEventKind::PlanningCompleted));
    assert!(events.contains(&HarnessEventKind::EvaluationStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));
}

#[tokio::test]
async fn default_full_auto_exec_uses_plan_build_evaluate_harness() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);

    let vt_cfg = DiapasonConfig::default();
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-default-plan-build-evaluate")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    runner.provider_client = Box::new(QueuedProvider::new(vec![
        json_response(planner_response_json("pwd")),
        tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ),
        text_response("The task is complete."),
        json_response(evaluator_response_json("pass", "Evaluator accepted the implementation.", 0)),
    ]));

    let result = Box::pin(runner.execute_task(&task("Default planner + evaluator", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_spec.md")
            .exists(),
        "default full-auto should write current_spec.md"
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_contract.md")
            .exists(),
        "default full-auto should write current_contract.md"
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md")
            .exists(),
        "default full-auto should write current_evaluation.md"
    );

    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::PlanningStarted));
    assert!(events.contains(&HarnessEventKind::PlanningCompleted));
    assert!(events.contains(&HarnessEventKind::EvaluationStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));
}

#[tokio::test]
async fn identical_child_task_succeeds_directly_and_fails_when_planning_is_required() {
    use diapason_config::core::agent::ChildPlanningPolicy;

    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "explorer")
        .expect("built-in explorer");
    let mut parent = DiapasonConfig::default();
    parent.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let input = task("Inspect README", "same-child-task");
    let same_response = text_response("The task is complete.");

    let direct_temp = TempDir::new().expect("direct child workspace");
    let direct_config = crate::subagents::build_child_config(&parent, &spec, "gpt-5-mini", Some(3), false);
    let mut direct = Box::pin(make_runner(&direct_temp, direct_config, "child-direct")).await;
    direct.set_subagent_mode(true);
    direct.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let direct_provider = RecordingQueuedProvider::new(vec![same_response.clone()]);
    let direct_recorded = direct_provider.clone();
    direct.provider_client = Box::new(direct_provider);
    let direct_result = Box::pin(direct.execute_task(&input, &[]))
        .await
        .expect("direct child execution");
    assert_eq!(direct_result.outcome, TaskOutcome::Success);
    let direct_requests = direct_recorded.recorded_requests();
    assert_eq!(direct_requests.len(), 1);
    assert!(
        direct_requests[0]
            .system_prompt
            .as_deref()
            .is_none_or(|prompt| !prompt.contains("harness planner"))
    );

    parent.agent.harness.child_planning_policy = ChildPlanningPolicy::Required;
    let required_temp = TempDir::new().expect("required child workspace");
    let required_config = crate::subagents::build_child_config(&parent, &spec, "gpt-5-mini", Some(3), false);
    let mut required = Box::pin(make_runner(&required_temp, required_config, "child-planning-required")).await;
    required.set_subagent_mode(true);
    required.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let required_provider = RecordingQueuedProvider::new(vec![same_response]);
    let required_recorded = required_provider.clone();
    required.provider_client = Box::new(required_provider);
    let error = Box::pin(required.execute_task(&input, &[]))
        .await
        .expect_err("required planner rejects non-JSON response");
    assert!(error.to_string().contains("parse_class=syntax"));
    assert_eq!(required_recorded.recorded_requests().len(), 1);
}

#[tokio::test]
async fn malformed_planner_response_records_safe_terminal_turn_failure_without_tools() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-malformed-planner")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut malformed = text_response(r#"{"items":"PRIVATE_PLANNER_CONTENT"}"#);
    malformed.request_id = Some("req-safe-123".to_string());
    let provider = RecordingQueuedProvider::new(vec![malformed]);
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);
    let thread_handle = runner.thread_handle();

    let error = Box::pin(runner.execute_task(&task("Malformed planner", "exec-task"), &[]))
        .await
        .expect_err("schema-invalid planner response must fail");

    let rendered = error.to_string();
    assert!(rendered.contains("phase=parse planner response"));
    assert!(rendered.contains("finish_reason=stop"));
    assert!(rendered.contains("content_bytes="));
    assert!(rendered.contains("request_id=req-safe-123"));
    assert!(rendered.contains("parse_class=schema"));
    assert!(!rendered.contains("PRIVATE_PLANNER_CONTENT"));

    let events = thread_handle.recent_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ThreadEvent::TurnStarted(_)))
            .count(),
        1
    );
    assert_exact_terminal_setup_failure(&events, "parse_class=schema");
    assert_eq!(recorded.recorded_requests().len(), 1, "planner failure must not retry the provider request");
    assert_no_tool_activity(&events);
    let _submission = thread_handle
        .begin_turn()
        .expect("planner failure must close the in-flight turn");
    thread_handle.finish_turn();

    let persisted_events = persisted_thread_events(&workspace, "thread-malformed-planner");
    assert_exact_terminal_setup_failure(&persisted_events, "parse_class=schema");
}

#[tokio::test]
async fn planner_provider_failure_remains_distinct_from_parse_failure() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-planner-provider-failure")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let provider = RecordingQueuedProvider::new(Vec::new());
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);
    let thread_handle = runner.thread_handle();

    let error = Box::pin(runner.execute_task(&task("Provider failure", "exec-task"), &[]))
        .await
        .expect_err("provider failure must propagate");

    let rendered = error.to_string();
    assert!(rendered.contains("planner request failed"));
    assert!(rendered.contains("parse_class=provider_transport"));
    assert!(error.chain().any(|cause| {
        cause
            .downcast_ref::<crate::core::agent::runner::PlanningDiagnostic>()
            .is_some_and(|diagnostic| {
                diagnostic.kind == crate::core::agent::runner::PlanningFailureKind::ProviderTransport
            })
    }));
    assert!(!rendered.contains("phase=parse planner response"));
    let events = thread_handle.recent_events();
    assert_exact_terminal_setup_failure(&events, "planner request failed");
    assert_eq!(recorded.recorded_requests().len(), 1, "planner failure must not retry the provider request");
    let _submission = thread_handle
        .begin_turn()
        .expect("planner provider failure must close the in-flight turn");
    thread_handle.finish_turn();

    let persisted_events = persisted_thread_events(&workspace, "thread-planner-provider-failure");
    assert_exact_terminal_setup_failure(&persisted_events, "planner request failed");
}

#[tokio::test]
async fn planner_artefact_failure_terminalizes_once() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-planner-artefact-failure")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let provider = RecordingQueuedProvider::new(vec![json_response(planner_response_json("pwd"))]);
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);
    fs::create_dir_all(workspace.join(diapason_commons::workspace_dir_name())).expect("fixture metadata directory");
    fs::write(
        workspace.join(diapason_commons::workspace_dir_name()).join("tasks"),
        "fixture blocks artefact directory",
    )
    .expect("artefact blocker");
    let thread_handle = runner.thread_handle();

    let error = Box::pin(runner.execute_task(&task("Artefact failure", "exec-task"), &[]))
        .await
        .expect_err("planner artefact write must fail");

    assert!(error.to_string().contains("create current spec directory"));
    let events = thread_handle.recent_events();
    assert_exact_terminal_setup_failure(&events, "create current spec directory");
    assert_eq!(
        recorded.recorded_requests().len(),
        1,
        "planner artefact failure must not retry the provider request"
    );
    assert_no_tool_activity(&events);
    let _submission = thread_handle
        .begin_turn()
        .expect("planner artefact failure must close the in-flight turn");
    thread_handle.finish_turn();

    let persisted_events = persisted_thread_events(&workspace, "thread-planner-artefact-failure");
    assert_exact_terminal_setup_failure(&persisted_events, "create current spec directory");
}

#[tokio::test]
async fn late_feature_list_write_failure_retains_tracker_and_terminal_events() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-late-feature-list-failure")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let provider = RecordingQueuedProvider::new(vec![json_response(planner_response_json("pwd"))]);
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);
    let blocked_path = crate::core::agent::harness_artefacts::current_feature_list_path(&workspace);
    fs::create_dir_all(&blocked_path).expect("directory blocks late feature-list write");
    let thread_handle = runner.thread_handle();

    let error = Box::pin(runner.execute_task(&task("Late artefact failure", "exec-task"), &[]))
        .await
        .expect_err("feature-list write must fail after tracker creation");
    assert!(error.to_string().contains("write feature list"));
    assert!(crate::core::agent::harness_artefacts::current_task_path(&workspace).exists());
    assert_eq!(recorded.recorded_requests().len(), 1);
    let events = thread_handle.recent_events();
    assert_exact_terminal_setup_failure(&events, "write feature list");
    assert_no_tool_activity(&events);
    let persisted = persisted_thread_events(&workspace, "thread-late-feature-list-failure");
    assert_exact_terminal_setup_failure(&persisted, "write feature list");
}

#[tokio::test]
async fn prompt_bundle_failure_retains_accepted_task() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);
    let mut runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-prompt-bundle-failure")).await;
    let accepted_task = task("Accepted prompt task", "retained-task");
    let thread_handle = runner.thread_handle();

    let error = match runner
        .prepare_task_execution_with_prompt_bundle_builder(&accepted_task, &[], |_runner, _is_simple_task| {
            Box::pin(async { Err(anyhow::anyhow!("injected prompt bundle failure")) })
        })
        .await
    {
        Ok(_) => panic!("injected prompt construction failure must propagate"),
        Err(error) => error,
    };

    assert!(error.to_string().contains("injected prompt bundle failure"));
    assert!(
        runner
            .session_messages()
            .iter()
            .any(|message| message.content.as_text().contains("Task: Accepted prompt task"))
    );
    let events = thread_handle.recent_events();
    assert_exact_terminal_setup_failure(&events, "injected prompt bundle failure");
    let _submission = thread_handle
        .begin_turn()
        .expect("prompt construction failure must close the in-flight turn");
    thread_handle.finish_turn();

    let persisted_events = persisted_thread_events(&workspace, "thread-prompt-bundle-failure");
    assert_exact_terminal_setup_failure(&persisted_events, "injected prompt bundle failure");
}

#[tokio::test]
async fn evaluator_failure_forces_revision_before_success() {
    let temp = TempDir::new().expect("tempdir");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.automation.full_auto.max_turns = 4;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-revision")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json("fail", "A high-severity issue remains.", 1)))
        .replanner(text_response("Revision 1: task is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "All issues have been addressed.", 0)));
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator revision", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::EvaluationFailed));
    assert!(events.contains(&HarnessEventKind::RevisionStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));
}

#[tokio::test]
async fn evaluator_request_includes_verification_results() {
    let temp = TempDir::new().expect("tempdir");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-verification")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "Verification evidence looks good.", 0)));
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator verification evidence", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);

    let requests = recorded.recorded_requests();
    let evaluator_request = requests.last().expect("evaluator request");
    let evaluator_prompt = evaluator_request
        .messages
        .first()
        .map(|message| message.content.as_text().into_owned())
        .expect("evaluator prompt");
    assert!(evaluator_prompt.contains("Current contract:"));
    assert!(evaluator_prompt.contains("Verification results:"));
    assert!(evaluator_prompt.contains("[PASS] pwd (exit 0)"));
    assert!(evaluator_prompt.contains("contract_fidelity"));
    assert!(evaluator_request.system_prompt.as_deref().is_some_and(|prompt| {
        prompt.contains("2301.12987")
            && prompt.contains("weakest sufficient hypothesis")
            && prompt.contains("generalization_notes")
    }));
}

#[tokio::test]
async fn evaluator_notes_render_and_replan_adds_falsifier_tracker_steps() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.automation.full_auto.max_turns = 8;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evidence-bounded-replan")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json_with_notes(
            "fail",
            "The implementation needs one bounded follow-up.",
            1,
            json!([{
                "claim": "The changed code-search scope remains bounded",
                "scope": "Only code-search changes in this task",
                "evidence": "The focused code-search regression tests pass",
                "falsifier": "A regression test returns a result outside the requested scope",
            }]),
        )))
        .replanner(json_response(json!({
            "revised_feature_list": "# Features\n\n- [x] Preserve bounded code-search scope",
            "contract_addendum": "- Preserve the supplied scope.",
            "new_tracker_items": [],
            "preserved_scopes": ["Only code-search changes in this task"],
            "rationale": "Keep the observation task-scoped.",
        })))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 2,
                "status": "completed",
            }),
        ))
        .build(text_response("The falsifier is verified."))
        .build(text_response("The evidence-bounded follow-up is complete."))
        .build(text_response("All task-scoped verification is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "Follow-up verified.", 0)));
    let recorded = provider.clone();
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evidence-bounded replan", "exec-task"), &[]))
        .await
        .expect("task result");

    assert!(
        matches!(result.outcome, TaskOutcome::Success | TaskOutcome::StoppedNoAction),
        "unexpected replan outcome: {:?}",
        result.outcome
    );
    let replan_request = recorded
        .recorded_requests()
        .into_iter()
        .find(|request| harness_role_of(request) == HarnessRole::Replanner)
        .expect("replanner request");
    let replan_prompt = replan_request
        .messages
        .first()
        .map(|message| message.content.as_text().into_owned())
        .expect("replanner prompt");
    assert!(replan_prompt.contains("Only code-search changes in this task"));
    assert!(replan_prompt.contains("A regression test returns a result outside the requested scope"));
    assert!(
        replan_request.system_prompt.as_deref().is_some_and(|prompt| {
            prompt.contains("2301.12987") && prompt.contains("weakest sufficient hypothesis")
        })
    );
    let tracker = fs::read_to_string(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_task.md"),
    )
    .expect("tracker file");
    assert!(tracker.contains("Falsify task-scoped claim: The changed code-search scope remains bounded"));
    assert!(tracker.contains("A regression test returns a result outside the requested scope"));

    let contract = fs::read_to_string(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_contract.md"),
    )
    .expect("contract file");
    assert!(contract.contains("Only code-search changes in this task"));
    assert!(contract.contains("Evidence: The focused code-search regression tests pass"));
}

#[tokio::test]
async fn evaluator_scorecard_below_threshold_forces_revision() {
    let temp = TempDir::new().expect("tempdir");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.automation.full_auto.max_turns = 4;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-scorecard")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json_with_scorecard("pass", "Looks mostly good.", 0, (5, 3, 5, 5))))
        .replanner(text_response("Revision 1: task is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "All issues have been addressed.", 0)));
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator scorecard revision", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::EvaluationFailed));
    assert!(events.contains(&HarnessEventKind::RevisionStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));

    let evaluation = fs::read_to_string(
        temp.path()
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md"),
    )
    .expect("evaluation file");
    assert!(evaluation.contains("## Scorecard"));
    assert!(evaluation.contains("Functionality: 5/5"));
}

#[tokio::test]
async fn evaluator_missing_scorecard_forces_revision() {
    let temp = TempDir::new().expect("tempdir");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.automation.full_auto.max_turns = 4;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-missing-scorecard")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(json!({
            "verdict": "pass",
            "summary": "Looks mostly good.",
            "high_severity_findings": 0,
            "findings": [],
            "unmet_contract_items": [],
            "residual_risks": [],
            "required_tracker_updates": [],
        })))
        .replanner(text_response("Revision 1: task is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "All issues have been addressed.", 0)));
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator missing scorecard revision", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::EvaluationFailed));
    assert!(events.contains(&HarnessEventKind::RevisionStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));

    let evaluation = fs::read_to_string(
        temp.path()
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md"),
    )
    .expect("evaluation file");
    assert!(evaluation.contains("All issues have been addressed."));
}

#[tokio::test]
async fn evaluator_out_of_range_scorecard_forces_revision() {
    let temp = TempDir::new().expect("tempdir");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.automation.full_auto.max_turns = 4;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-invalid-scorecard")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json_with_scorecard("pass", "Looks mostly good.", 0, (5, 9, 5, 5))))
        .replanner(text_response("Revision 1: task is complete."))
        .evaluator(json_response(evaluator_response_json("pass", "All issues have been addressed.", 0)));
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator invalid scorecard revision", "exec-task"), &[]))
        .await
        .expect("task result");

    assert_eq!(result.outcome, TaskOutcome::Success);
    let events = harness_events(&result);
    assert!(events.contains(&HarnessEventKind::EvaluationFailed));
    assert!(events.contains(&HarnessEventKind::RevisionStarted));
    assert!(events.contains(&HarnessEventKind::EvaluationPassed));

    let evaluation = fs::read_to_string(
        temp.path()
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md"),
    )
    .expect("evaluation file");
    assert!(evaluation.contains("All issues have been addressed."));
}

#[tokio::test]
async fn evaluator_exhaustion_writes_blocked_handoff_with_artefact_paths() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = workspace_root(&temp);

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.agent.harness.orchestration_mode = diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate;
    vt_cfg.agent.harness.max_revision_rounds = 1;
    vt_cfg.automation.full_auto.max_turns = 4;
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-evaluator-exhaustion")).await;
    runner.enable_full_auto(&[tools::TASK_TRACKER.to_string()]).await;
    let mut provider = RoleQueuedProvider::new();
    provider
        .planner(json_response(planner_response_json("pwd")))
        .build(tool_call_response(
            tools::TASK_TRACKER,
            json!({
                "action": "update",
                "index": 1,
                "status": "completed",
            }),
        ))
        .build(text_response("The task is complete."))
        .evaluator(json_response(evaluator_response_json("fail", "First evaluator rejection.", 1)))
        .replanner(text_response("Revision 1: task is complete."))
        .evaluator(json_response(evaluator_response_json("fail", "Second evaluator rejection.", 1)));
    runner.provider_client = Box::new(provider);

    let result = Box::pin(runner.execute_task(&task("Evaluator exhaustion", "exec-task"), &[]))
        .await
        .expect("task result");

    assert!(matches!(result.outcome, TaskOutcome::Failed { .. }));
    let paths = harness_paths(&result, HarnessEventKind::BlockedHandoffWritten);
    assert_eq!(paths.len(), 2);
    for path in paths {
        let content = fs::read_to_string(&path).expect("blocked handoff file");
        assert!(content.contains("current_spec.md"));
        assert!(content.contains("current_contract.md"));
        assert!(content.contains("current_evaluation.md"));
    }
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_spec.md")
            .exists()
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_contract.md")
            .exists()
    );
    assert!(
        workspace
            .join(diapason_commons::workspace_dir_name())
            .join("tasks/current_evaluation.md")
            .exists()
    );
}
