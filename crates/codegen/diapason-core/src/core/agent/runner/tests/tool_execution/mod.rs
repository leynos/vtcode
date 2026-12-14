//! Regression tests for runner tool admission, authorization, and execution.

#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
use super::*;
use rstest::rstest;

mod denied_tools;
mod parallel_batch;

#[rstest]
#[case::ordinary(json!({ "path": "note.txt" }), false, false)]
#[case::ranged(json!({ "path": "note.txt", "offset_lines": 1, "page_size_lines": 1 }), false, false)]
#[case::paged(json!({ "path": "note.txt", "offset": 1, "limit": 10_000 }), true, true)]
#[case::oversized(json!({ "path": "note.txt" }), true, true)]
#[tokio::test]
async fn read_result_contract_reaches_runner_history(
    #[case] args: serde_json::Value,
    #[case] large_file: bool,
    #[case] expect_more: bool,
) {
    let temp = TempDir::new().expect("tempdir");
    let content = if large_file {
        (1..=2_100).map(|line| format!("line {line}\n")).collect::<String>()
    } else {
        "alpha\nbeta\ngamma\n".to_string()
    };
    let retained = assert_read_window(&temp, &args, &content).await;
    if args.get("offset_lines").is_some() {
        assert_eq!(retained["truncated"], true);
        assert_eq!(retained["is_truncated"], true);
        assert_eq!(retained["offset_lines"], 1);
    }
    if expect_more {
        assert_eq!(retained["has_more"], true);
        assert!(retained["next_read_args"].is_object());
    }
    if large_file {
        assert_eq!(retained["capped_by_limit"], args.get("limit").is_some());
        assert!(!retained["content"].as_str().expect("read content").is_empty());
    }
}

async fn assert_read_window(temp: &TempDir, args: &serde_json::Value, content: &str) -> serde_json::Value {
    fs::write(temp.path().join("note.txt"), content).expect("workspace file");
    let mut runner = Box::pin(make_runner(temp, DiapasonConfig::default(), "thread-read-contract")).await;
    runner.enable_full_auto(&[tools::READ_FILE.to_string()]).await;

    let original = runner
        .execute_tool_internal(tools::READ_FILE, args)
        .await
        .expect("read result before reduction");
    let expected_hash = format!("sha256:{}", diapason_commons::utils::calculate_sha256(content.as_bytes()));
    assert_eq!(original["content_hash"], expected_hash);

    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-read-contract".to_string(), 16, 4, 128_000), None, None);
    super::super::tool_exec::record_internal_read(&runner, &mut runtime, args, original.clone());
    let history = runtime.state.messages.last().expect("tool result in history").content.as_text();
    let retained: serde_json::Value = serde_json::from_str(&history).expect("structured read result");

    assert_eq!(retained, original, "reduction must preserve the complete read contract");
    assert_eq!(retained["content_hash"], expected_hash);
    assert_eq!(retained["content_kind"], "text");
    assert_eq!(retained["encoding"], "utf8");
    if retained["has_more"] == true {
        assert!(retained["next_read_args"].is_object());
    }
    retained
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn read_result_preserves_generated_windows(
        lines in 2usize..=5_000,
        start in 0usize..5_000,
        size in 1usize..=2_100,
        by_line in proptest::bool::ANY,
    ) {
        let offset = start % lines;
        let args = if by_line {
            json!({"path": "note.txt", "offset_lines": offset, "page_size_lines": size})
        } else {
            json!({"path": "note.txt", "offset": offset + 1, "limit": size})
        };
        let temp = TempDir::new().expect("tempdir");
        let content = "sample line\n".repeat(lines);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("test runtime");
        let retained = runtime.block_on(Box::pin(assert_read_window(&temp, &args, &content)));
        // The reader emits continuation hints at the absolute cap.
        let cap = crate::tools::read_limits::absolute_line_cap();
        if !by_line && size >= cap && offset + cap < lines {
            proptest::prop_assert_eq!(&retained["has_more"], &json!(true));
        }
    }
}

#[tokio::test]
async fn runner_retained_read_version_guards_patch_and_rejects_stale_version() {
    let temp = TempDir::new().expect("tempdir");
    let file = temp.path().join("note.txt");
    fs::write(&file, "alpha\n").expect("workspace file");
    let mut runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-read-patch")).await;
    runner
        .enable_full_auto(&[tools::READ_FILE.to_string(), tools::APPLY_PATCH.to_string()])
        .await;

    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-read-patch".to_string(), 16, 4, 128_000), None, None);
    let args = json!({ "path": "note.txt" });
    let original = runner
        .execute_tool_internal(tools::READ_FILE, &args)
        .await
        .expect("read before patch");
    super::super::tool_exec::record_internal_read(&runner, &mut runtime, &args, original);
    let history = runtime.state.messages.last().expect("tool result in history").content.as_text();
    let retained: serde_json::Value = serde_json::from_str(&history).expect("structured read result");
    let version = retained["content_hash"].as_str().expect("retained version");

    // Use the patch executor in a fresh temporary registry. Only the
    // version from runner history can satisfy its read precondition.
    let registry = crate::tools::registry::ToolRegistry::new(temp.path().to_path_buf()).await;
    registry
        .set_tool_policy(tools::APPLY_PATCH, ToolPolicy::Allow)
        .await
        .expect("permit patch in the temporary workspace");
    let first = registry
        .execute_tool(
            tools::APPLY_PATCH,
            json!({
                "input": "*** Begin Patch\n*** Update File: note.txt\n@@\n-alpha\n+beta\n*** End Patch\n",
                "expected_content_hash": version,
            }),
        )
        .await
        .expect("versioned patch result");
    assert_eq!(first["success"], true, "matching version should apply: {first}");
    assert_eq!(fs::read_to_string(&file).expect("patched file"), "beta\n");

    let stale = registry
        .execute_tool(
            tools::APPLY_PATCH,
            json!({
                "input": "*** Begin Patch\n*** Update File: note.txt\n@@\n-beta\n+gamma\n*** End Patch\n",
                "expected_content_hash": version,
            }),
        )
        .await
        .expect("stale patch result");
    assert_eq!(stale["error"]["details"]["reason"], "content_hash_mismatch");
    assert_eq!(fs::read_to_string(&file).expect("unchanged file"), "beta\n");
}

fn assert_single_failed_output(events: &[ThreadEvent], tool_call_id: &str) {
    let call_item_id = completed_tool_invocation_item_id(events, tool_call_id).expect("completed invocation");
    assert_eq!(
        completed_tool_output_count(events, tool_call_id, ToolCallStatus::Failed, &call_item_id),
        1,
        "each rejected invocation should emit exactly one failed output"
    );
}

async fn run_single_tool_call_turn(runtime: &mut AgentRuntime, provider: &mut Box<dyn LLMProvider>) -> Vec<ToolCall> {
    let request = LLMRequest {
        model: "gpt-5-codex".to_string(),
        ..Default::default()
    };
    runtime
        .run_turn_once(provider, request, None)
        .await
        .expect("turn should succeed")
        .response
        .tool_calls
        .expect("tool call response")
}

#[tokio::test]
async fn execute_tool_internal_retries_open_circuit_breaker() {
    let temp = TempDir::new().expect("tempdir");
    let runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-open-circuit")).await;
    let breaker = Arc::new(CircuitBreaker::new(CircuitBreakerConfig {
        failure_threshold: 1,
        min_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(10),
        reset_timeout: Duration::from_millis(10),
        ..CircuitBreakerConfig::default()
    }));
    runner.tool_registry().set_shared_circuit_breaker(breaker.clone());
    breaker.record_failure_category_for_tool(tools::EXEC_COMMAND, diapason_commons::ErrorCategory::ExecutionError);

    let start = Instant::now();
    let result = runner
        .execute_tool_internal(tools::EXEC_COMMAND, &json!({"cmd": "printf hello"}))
        .await
        .expect("circuit-open retry should recover");

    assert!(start.elapsed() >= Duration::from_millis(10));
    assert_eq!(result.get("output").and_then(|value| value.as_str()), Some("hello"));
}

#[tokio::test]
async fn sequential_policy_failure_halts_following_tool_calls() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("note.txt"), "hello\n").expect("workspace file");

    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.commands.deny_regex = vec!["^blocked-cmd$".to_string()];
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-policy-halt")).await;
    runner
        .enable_full_auto(&[tools::EXEC_COMMAND.to_string(), tools::APPLY_PATCH.to_string()])
        .await;
    assert!(runner.is_valid_tool(tools::EXEC_COMMAND).await);
    assert!(runner.is_valid_tool(tools::APPLY_PATCH).await);
    assert!(!runner.is_valid_tool(tools::UNIFIED_EXEC).await);
    assert!(!runner.is_valid_tool(tools::READ_FILE).await);

    let tool_calls = vec![
        ToolCall::function(
            "call-blocked".to_string(),
            tools::EXEC_COMMAND.to_string(),
            json!({
                "cmd": "blocked-cmd",
            })
            .to_string(),
        ),
        ToolCall::function(
            "call-patch".to_string(),
            tools::APPLY_PATCH.to_string(),
            json!({
                "patch": "*** Begin Patch\n*** Update File: note.txt\n@@\n-hello\n+changed\n*** End Patch\n",
            })
            .to_string(),
        ),
    ];

    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-policy-halt".to_string(), 16, 4, 128_000), None, None);
    let mut recorder = ExecEventRecorder::new("thread-policy-halt", None, None);

    runner
        .execute_tool_call_batches(tool_calls, &mut runtime, &mut recorder, "[single]", false, false)
        .await
        .expect("tool execution should finish");

    assert!(
        runtime
            .state
            .warnings
            .iter()
            .any(|warning| warning == "Tool denied by policy; halting further tool calls this turn."),
        "warnings: {:?}",
        runtime.state.warnings
    );
    assert!(!runtime.state.executed_commands.iter().any(|tool| tool == tools::APPLY_PATCH));

    let events = recorder.into_events();
    assert!(completed_tool_invocation_item_id(&events, "call-blocked").is_some());
    assert!(completed_tool_invocation_item_id(&events, "call-patch").is_none());
}

#[tokio::test]
async fn sequential_tool_failures_record_categorized_user_message() {
    let temp = TempDir::new().expect("tempdir");
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.commands.deny_regex = vec!["^blocked-cmd$".to_string()];
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-policy-message")).await;
    runner.enable_full_auto(&[tools::EXEC_COMMAND.to_string()]).await;
    assert!(runner.is_valid_tool(tools::EXEC_COMMAND).await);
    assert!(!runner.is_valid_tool(tools::UNIFIED_EXEC).await);

    let tool_calls = vec![ToolCall::function(
        "call-blocked".to_string(),
        tools::EXEC_COMMAND.to_string(),
        json!({
            "cmd": "blocked-cmd",
        })
        .to_string(),
    )];

    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-policy-message".to_string(), 16, 4, 128_000), None, None);
    let mut recorder = ExecEventRecorder::new("thread-policy-message", None, None);

    runner
        .execute_tool_call_batches(tool_calls, &mut runtime, &mut recorder, "[single]", false, false)
        .await
        .expect("tool execution should finish");

    let tool_error = runtime
        .state
        .messages
        .last()
        .map(|message| message.content.as_text().into_owned())
        .expect("tool error recorded");
    let tool_error: serde_json::Value = serde_json::from_str(&tool_error).expect("structured tool error");
    assert_eq!(tool_error["error"]["category"].as_str(), Some("PolicyViolation"), "{tool_error}");
    assert!(
        tool_error["error"]["recovery_suggestions"]
            .as_array()
            .is_some_and(|suggestions| suggestions
                .iter()
                .any(|value| { value.as_str() == Some("Review workspace policies and restrictions") })),
        "{tool_error}"
    );
    assert_eq!(tool_error["error"]["partial_state_possible"].as_bool(), Some(false), "{tool_error}");
}

#[tokio::test]
async fn sequential_tool_failures_do_not_record_interruption_guards() {
    let temp = TempDir::new().expect("tempdir");
    let mut vt_cfg = DiapasonConfig::default();
    vt_cfg.commands.deny_regex = vec!["^blocked-cmd$".to_string()];
    let mut runner = Box::pin(make_runner(&temp, vt_cfg, "thread-policy-guard")).await;
    runner.enable_full_auto(&[tools::EXEC_COMMAND.to_string()]).await;
    assert!(!runner.is_valid_tool(tools::UNIFIED_EXEC).await);

    let tool_calls = vec![ToolCall::function(
        "call-blocked".to_string(),
        tools::EXEC_COMMAND.to_string(),
        json!({
            "cmd": "blocked-cmd",
        })
        .to_string(),
    )];

    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-policy-guard".to_string(), 16, 4, 128_000), None, None);
    let mut recorder = ExecEventRecorder::new("thread-policy-guard", None, None);

    runner
        .execute_tool_call_batches(tool_calls, &mut runtime, &mut recorder, "[single]", false, false)
        .await
        .expect("tool execution should finish");

    assert!(
        runtime.state.error_recovery.lock().recent_errors.is_empty(),
        "handled tool failures should not be recorded as interrupted executions"
    );
}

#[tokio::test]
async fn steer_stop_closes_open_tool_calls_with_failed_output_items() {
    let temp = TempDir::new().expect("tempdir");
    let mut runner = Box::pin(make_runner(&temp, DiapasonConfig::default(), "thread-stop-tool-output")).await;

    let response = tool_call_response(
        tools::EXEC_COMMAND,
        json!({
            "cmd": "printf hello",
        }),
    );
    let provider = QueuedProvider::new(vec![response]);
    let mut provider_box: Box<dyn LLMProvider> = Box::new(provider);

    let (steering_tx, steering_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut runtime =
        AgentRuntime::new(AgentSessionState::new("session-stop".to_string(), 16, 4, 128_000), None, Some(steering_rx));
    let tool_calls = run_single_tool_call_turn(&mut runtime, &mut provider_box).await;
    let tool_call_id = tool_calls[0].id.clone();
    let mut recorder = ExecEventRecorder::new("thread-stop-tool-output", None, None);
    recorder.record_thread_events(runtime.take_emitted_events());
    steering_tx.send(SteeringMessage::SteerStop).expect("steer stop should queue");

    runner
        .execute_tool_call_batches(tool_calls, &mut runtime, &mut recorder, "[single]", false, false)
        .await
        .expect("tool execution should finish");

    let events = recorder.into_events();
    assert_single_failed_output(&events, &tool_call_id);
}
