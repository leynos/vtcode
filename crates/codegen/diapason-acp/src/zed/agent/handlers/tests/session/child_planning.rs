//! Checks child planning policy and terminal recovery across ACP.
use super::*;
use diapason_core::subagents::{SpawnAgentRequest, TaskOwner};
use std::path::PathBuf;

#[test]
fn acp_subagent_child_resolves_both_planning_modes_without_losing_tool_permissions() {
    use diapason_config::core::agent::{ChildPlanningPolicy, HarnessOrchestrationMode};

    let mut parent = DiapasonConfig::default();
    parent.agent.harness.orchestration_mode = HarnessOrchestrationMode::PlanBuildEvaluate;
    parent.permissions.allow = vec!["read".to_string()];
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "explorer")
        .expect("built-in explorer subagent");

    let direct = diapason_core::subagents::build_child_config(&parent, &spec, "gpt-5-mini", Some(1), false);
    parent.agent.harness.child_planning_policy = ChildPlanningPolicy::Required;
    let required = diapason_core::subagents::build_child_config(&parent, &spec, "gpt-5-mini", Some(1), false);

    assert_eq!(direct.agent.harness.orchestration_mode, HarnessOrchestrationMode::Single);
    assert_eq!(required.agent.harness.orchestration_mode, HarnessOrchestrationMode::PlanBuildEvaluate);
    assert_eq!(direct.permissions.allow, required.permissions.allow);
    assert_eq!(direct.permissions.deny, required.permissions.deny);
    assert_eq!(direct.agent.default_model, required.agent.default_model);
    assert_eq!(parent.agent.harness.orchestration_mode, HarnessOrchestrationMode::PlanBuildEvaluate);
}

#[test]
fn captured_planner_fixture_is_valid_and_failure_mutation_is_empty() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/vidaimock");
    let success: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixtures.join("planner-response-sanitized.json")).expect("read valid planner fixture"),
    )
    .expect("parse valid planner fixture envelope");
    let success_content = success["choices"][0]["message"]["content"]
        .as_str()
        .expect("valid planner content");
    let planner: serde_json::Value = serde_json::from_str(success_content).expect("parse captured planner JSON");
    for key in [
        "task_title",
        "spec_markdown",
        "contract_markdown",
        "feature_list_markdown",
        "items",
    ] {
        assert!(!planner[key].is_null(), "valid captured planner fixture must include {key}");
    }

    let empty: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixtures.join("planner-response-empty.json")).expect("read empty planner mutation"),
    )
    .expect("parse empty planner mutation envelope");
    assert_eq!(empty["choices"][0]["message"]["content"], "");
}

#[tokio::test]
async fn failed_child_is_distinct_from_successful_polling_and_keeps_a_durable_archive() {
    assert_child_projection(ChildCase::DirectProvider).await;
}

#[tokio::test]
async fn required_planning_empty_response_keeps_terminal_status_and_accepted_task() {
    assert_child_projection(ChildCase::PlanningResponse {
        content: "",
        finish_reason: "stop",
        classification: "planning_empty",
        error: "child planning failed: empty response",
    })
    .await;
}

#[tokio::test]
async fn required_planning_provider_failure_does_not_replay_with_acp_retries_enabled() {
    assert_child_projection(ChildCase::PlanningProvider).await;
}

#[tokio::test]
async fn required_planning_response_failure_matrix_is_terminal() {
    for (content, finish_reason, classification, error) in [
        (
            "I cannot plan PRIVATE_BODY",
            "stop",
            "planning_malformed_json",
            "child planning failed: malformed JSON",
        ),
        (
            r#"{"items":] PRIVATE_BODY"#,
            "stop",
            "planning_malformed_json",
            "child planning failed: malformed JSON",
        ),
        (
            r#"{"items":"PRIVATE_BODY"}"#,
            "stop",
            "planning_schema_mismatch",
            "child planning failed: schema mismatch",
        ),
        (
            r#"{"items":[{"description":"PRIVATE_BODY"#,
            "length",
            "planning_truncated",
            "child planning failed: truncated response",
        ),
    ] {
        assert_child_projection(ChildCase::PlanningResponse { content, finish_reason, classification, error }).await;
    }
}

mod turns;

#[rstest::rstest]
#[case::verified(ChildCase::Verified)]
#[case::turn_limit(ChildCase::TurnLimit)]
#[case::response_loop(ChildCase::Loop)]
#[tokio::test]
async fn scripted_child_keeps_terminal_status(#[case] case: ChildCase) {
    assert_child_projection(case).await;
}

#[derive(Clone, Copy, Debug)]
enum ChildCase {
    Verified,
    TurnLimit,
    Loop,
    DirectProvider,
    PlanningProvider,
    PlanningResponse {
        content: &'static str,
        finish_reason: &'static str,
        classification: &'static str,
        error: &'static str,
    },
}

async fn assert_child_projection(case: ChildCase) {
    use diapason_config::core::CustomProviderRequestPolicyConfig;
    use diapason_config::core::agent::{ChildPlanningPolicy, HarnessOrchestrationMode};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let _provider_guard = PROMPT_PROVIDER_TEST_LOCK.lock().await;

    let provider = MockServer::start().await;
    let verified = matches!(case, ChildCase::Verified);
    let actor = if verified { "worker" } else { "explorer" };
    let terminal = if verified { "completed" } else { "failed" };
    let turns = match case {
        ChildCase::Loop => 4,
        ChildCase::TurnLimit => 2,
        ChildCase::Verified => 4,
        _ => 1,
    };
    let required_planning = !matches!(case, ChildCase::DirectProvider | ChildCase::TurnLimit | ChildCase::Loop);
    let provider_failure = matches!(case, ChildCase::DirectProvider | ChildCase::PlanningProvider);
    let request_count = if turns > 1 {
        turns::mount(&provider, case).await
    } else {
        let response = if let ChildCase::PlanningResponse { content, finish_reason, .. } = case {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-planner-empty",
            "object": "chat.completion",
            "created": 1788606498,
            "model": "wire-model",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": content }, "finish_reason": finish_reason }]
        }))
        } else {
            ResponseTemplate::new(500).set_body_json(serde_json::json!({
                "error": { "message": "synthetic child provider failure PRIVATE_BODY" }
            }))
        };
        // The ACP prompt handler owns the configured retry loop. The child
        // planner calls generate directly, even with a nonzero parent budget.
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(response)
            .expect(1)
            .mount(&provider)
            .await;

        1
    };
    let workspace = TempDir::new().expect("child workspace");
    std::fs::write(workspace.path().join("README.md"), "# Fixture\n\n## Usage\n").expect("verification fixture");
    let child_provider = CustomProviderConfig {
        name: "wire-test".to_string(),
        display_name: "Synthetic child provider".to_string(),
        base_url: provider.uri(),
        model: "wire-model".to_string(),
        models: vec!["wire-model".to_string()],
        supports_tools: Some(true),
        request_policy: CustomProviderRequestPolicyConfig {
            max_retries: u32::from(required_planning && provider_failure),
            retry_initial_backoff_ms: 1,
            retry_max_backoff_ms: 1,
            retry_jitter: false,
            ..CustomProviderRequestPolicyConfig::default()
        },
        ..CustomProviderConfig::default()
    };
    let mut vt_config = DiapasonConfig::default();
    vt_config.subagents.enabled = true;
    vt_config.agent.provider = "wire-test".to_string();
    vt_config.agent.default_model = "wire-model".to_string();
    vt_config.agent.harness.orchestration_mode = HarnessOrchestrationMode::PlanBuildEvaluate;
    if required_planning {
        vt_config.agent.harness.child_planning_policy = ChildPlanningPolicy::Required;
    }
    vt_config.agent.harness.continuation_policy = diapason_config::core::agent::ContinuationPolicy::ExecOnly;
    vt_config.permissions.allow = vec!["read".to_string()];
    // The default profile omits the tracker even when permissions allow it.
    if verified {
        vt_config.tools.profile = diapason_config::core::ToolProfile::AdvancedDiapason;
        vt_config.permissions.allow.push("task_tracker".to_string());
    }
    let allowed = vt_config.permissions.allow.clone();
    vt_config.custom_providers = vec![child_provider.clone()];
    diapason_core::llm::factory::register_custom_providers(&vt_config.custom_providers);
    let agent = Arc::new(
        build_wire_test_agent_with_providers_and_options(
            workspace.path(),
            std::slice::from_ref(&child_provider),
            Some(&vt_config),
            None,
        )
        .await,
    );

    let (agent_channel, client_channel) = Channel::duplex();
    let agent_connection = install_handlers(Agent.builder().name("diapason-child-recovery-test"), Arc::clone(&agent))
        .connect_with(agent_channel, {
            let agent = Arc::clone(&agent);
            async move |cx: ConnectionTo<Client>| {
                agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
                std::future::pending::<agent_client_protocol::Result<()>>().await
            }
        });
    let agent_task = tokio::spawn(agent_connection);
    let workspace_path = workspace.path().to_path_buf();
    let inspected_agent = Arc::clone(&agent);
    use agent_client_protocol::on_receive_notification;
    let (updates, mut received) = mpsc::unbounded_channel();
    let client_connection = Client
        .builder()
        .on_receive_notification(async move |notification: acp::AgentNotification, _cx| {
            if let Some(task) = turns::terminal_task(notification) {
                drop(updates.send(task));
            }
            Ok(())
        },on_receive_notification!())
        .connect_with(client_channel, async move |cx: ConnectionTo<Agent>| {
            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx.send_request(NewSessionRequest::new(workspace_path)).block_task().await?;
            let owned_session = inspected_agent
                .session_handle(&session.session_id)
                .expect("failed child session lookup")
                .expect("failed child session");
            let inspected_controller = inspected_agent
                .session_subagent_controller(&owned_session)
                .expect("failed child controller lookup")
                .expect("failed child controller");
            let available_specs = inspected_controller.effective_specs().await;
            assert!(
                available_specs
                    .iter()
                    .any(|spec| spec.name == actor && spec.is_subagent() && (verified || spec.is_read_only())),
                "the ACP test controller must discover the configured child"
            );
            let delegation_hints = inspected_controller
                .set_turn_delegation_hints_from_input(
                    &format!("@agent-{actor} inspect README.md and report whether a Usage heading exists."),
                )
                .await;
            assert_eq!(delegation_hints, [actor]);
            let child = inspected_controller
                .spawn(SpawnAgentRequest {
                    agent_type: Some(actor.to_string()),
                    message: Some(
                        "Read README.md once and report whether it contains a Usage heading; do not modify files. PRIVATE_PROMPT"
                            .to_string(),
                    ),
                    max_turns: Some(turns),
                    ..SpawnAgentRequest::default()
                })
                .await
                .expect("spawn synthetic child");

            let mut result = serde_json::Value::Null;
            for _ in 0..100 {
                let params = serde_json::value::to_raw_value(&serde_json::json!({
                    "sessionId": session.session_id,
                    "activeOnly": false,
                }))?;
                let polled = cx
                    .send_request(acp::ClientRequest::ExtMethodRequest(acp::ExtRequest::new(
                        crate::zed::agent::lody::LODY_SUBAGENTS_LIST_METHOD,
                        params.into(),
                    )))
                    .block_task()
                    .await?;
                if matches!(polled["tasks"][0]["status"].as_str(), Some("failed" | "completed")) {
                    result = polled;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(result["tasks"][0]["taskId"], child.id);
            assert_eq!(result["tasks"][0]["status"], terminal, "{case:?}: {result}");
            assert_eq!(result["tasks"].as_array().expect("task array").len(), 1);

            let expected_class = match case {
                ChildCase::Verified => "",
                ChildCase::TurnLimit => "turn_limit",
                ChildCase::Loop => "loop_detected",
                ChildCase::DirectProvider => "provider_transport",
                ChildCase::PlanningProvider => "planning_provider_transport",
                ChildCase::PlanningResponse { classification, .. } => classification,
            };
            if verified {
                assert!(result["tasks"][0].get("stopReason").is_none());
                assert!(result["tasks"][0].get("terminalClassification").is_none());
            } else {
                assert_eq!(result["tasks"][0]["terminalClassification"], expected_class);
            }
            let update = received.recv().await.expect("terminal ACP session notification");
            assert_eq!(update["taskId"], child.id);
            assert_eq!(update["status"], terminal);
            assert_eq!(update.get("terminalClassification"), result["tasks"][0].get("terminalClassification"));
            assert!(!update.to_string().contains("PRIVATE_BODY"));
            assert!(!result.to_string().contains("PRIVATE_BODY"));
            assert!(!result.to_string().contains("PRIVATE_PROMPT"));

            let active_params = serde_json::value::to_raw_value(&serde_json::json!({
                "sessionId": session.session_id,
                "activeOnly": true,
            }))?;
            let active = cx
                .send_request(acp::ClientRequest::ExtMethodRequest(acp::ExtRequest::new(
                    crate::zed::agent::lody::LODY_SUBAGENTS_LIST_METHOD,
                    active_params.into(),
                )))
                .block_task()
                .await?;
            assert_eq!(active, serde_json::json!({ "tasks": [] }));

            let snapshot = inspected_controller
                .snapshot_for_thread(TaskOwner::Workspace, &child.id)
                .await
                .expect("child remains inspectable");
            let expected_mode = if required_planning {
                HarnessOrchestrationMode::PlanBuildEvaluate
            } else {
                HarnessOrchestrationMode::Single
            };
            assert_eq!(snapshot.effective_config.agent.harness.orchestration_mode, expected_mode);
            assert_eq!(snapshot.effective_config.permissions.allow, allowed);
            let archive_path = snapshot
                .archive_path
                .unwrap_or_else(|| panic!("child archive path; ACP terminal status: {result}"));
            let live_status = inspected_controller
                .status_for(TaskOwner::Workspace, &child.id)
                .await
                .expect("live child status");
            if verified {
                assert_eq!(live_status.status, diapason_core::subagents::SubagentStatus::Completed);
                assert!(live_status.terminal_classification.is_none());
                assert!(live_status.error.is_none());
            } else {
                assert_eq!(live_status.status, diapason_core::subagents::SubagentStatus::Failed);
                let live_error = live_status.error.as_deref().expect("child error");
                let expected_error = match case {
                    ChildCase::Verified => panic!("success checked separately"),
                    ChildCase::TurnLimit => "Stopped after reaching turn limit (max: 2, reached: 2)",
                    ChildCase::Loop => "Stopped due to infinite loop detection",
                    ChildCase::DirectProvider => "child execution failed: provider transport",
                    ChildCase::PlanningProvider => "child planning failed: provider transport",
                    ChildCase::PlanningResponse { error, .. } => error,
                };
                assert_eq!(live_error, expected_error);
                assert_eq!(
                    serde_json::to_value(&live_status).expect("serialized status")["terminal_classification"],
                    expected_class
                );
                assert!(!live_error.contains("PRIVATE_BODY"));
                assert_eq!(result["tasks"][0]["stopReason"].as_str(), Some(live_error));
            }
            assert_eq!(live_status.transcript_path.as_ref(), Some(&archive_path));

            let reloaded = diapason_core::utils::session_archive::find_session_by_identifier(&snapshot.session_id)
                .await
                .expect("reload child archive")
                .expect("child archive remains discoverable");
            assert_eq!(reloaded.path, archive_path);
            assert_eq!(
                reloaded.snapshot.metadata.child_terminal_classification(),
                live_status.terminal_classification,
                "fresh history must retain the typed terminal reason",
            );
            assert!(
                reloaded
                    .snapshot
                    .messages
                    .iter()
                    .any(|message| message.content.as_text().contains("Read README.md")),
                "durable child history must retain the delegated task"
            );
            std::fs::remove_file(archive_path).expect("remove child archive");
            Ok(())
        });

    tokio::time::timeout(Duration::from_secs(8), client_connection)
        .await
        .expect("child ACP client should finish")
        .expect("child ACP protocol flow should succeed");
    assert_eq!(
        provider.received_requests().await.expect("recorded provider requests").len(),
        request_count,
        "child planning and recovery must not replay the provider request"
    );
    if verified {
        turns::assert_verification(&provider).await;
    }
    agent_task.abort();
    drop(agent_task.await);
}

#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and validates child request physics"]
async fn vidaimock_child_completes_without_an_optional_planner_phase() {
    use diapason_config::core::CustomProviderRequestPolicyConfig;
    use diapason_config::core::agent::HarnessOrchestrationMode;
    use std::net::{TcpListener, TcpStream};
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::Duration as StdDuration;

    let _provider_guard = PROMPT_PROVIDER_TEST_LOCK.lock().await;

    struct RunningChildVidaiMock {
        child: Child,
        base_url: String,
    }

    impl Drop for RunningChildVidaiMock {
        fn drop(&mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    let version = Command::new("vidaimock")
        .arg("--version")
        .output()
        .expect("vidaimock --version");
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("0.3.1"));
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("reserve VidaiMock port");
    let port = listener.local_addr().expect("VidaiMock address").port();
    drop(listener);
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/vidaimock");
    let mut child = Command::new("vidaimock")
        .env("VIDAIMOCK_ISOLATED", "true")
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("--config")
        .arg(fixtures.join("scenarios/trickled-stream.toml"))
        .arg("--config-dir")
        .arg(&fixtures)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start VidaiMock child fixture");
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(child.try_wait().expect("poll VidaiMock").is_none(), "VidaiMock exited before startup");
        thread::sleep(StdDuration::from_millis(25));
    }
    let vidaimock = RunningChildVidaiMock {
        child,
        base_url: format!("http://127.0.0.1:{port}/v1/child-single"),
    };

    let workspace = TempDir::new().expect("VidaiMock child workspace");
    std::fs::write(workspace.path().join("README.md"), "# Fixture\n\n## Usage\n").expect("write child fixture");
    let provider = CustomProviderConfig {
        name: "wire-test".to_string(),
        display_name: "VidaiMock child provider".to_string(),
        base_url: vidaimock.base_url.clone(),
        model: "wire-model".to_string(),
        models: vec!["wire-model".to_string()],
        supports_tools: Some(true),
        request_policy: CustomProviderRequestPolicyConfig {
            max_retries: 0,
            ..CustomProviderRequestPolicyConfig::default()
        },
        ..CustomProviderConfig::default()
    };
    let mut config = DiapasonConfig::default();
    config.subagents.enabled = true;
    config.agent.provider = "wire-test".to_string();
    config.agent.default_model = "wire-model".to_string();
    config.agent.harness.orchestration_mode = HarnessOrchestrationMode::PlanBuildEvaluate;
    config.permissions.allow = vec!["read".to_string()];
    config.custom_providers = vec![provider.clone()];
    diapason_core::llm::factory::register_custom_providers(&config.custom_providers);
    let agent = Arc::new(
        build_wire_test_agent_with_providers_and_options(
            workspace.path(),
            std::slice::from_ref(&provider),
            Some(&config),
            None,
        )
        .await,
    );
    let session = agent
        .new_session(NewSessionRequest::new(workspace.path()))
        .await
        .expect("VidaiMock child session");
    let owned_session = agent
        .session_handle(&session.session_id)
        .expect("VidaiMock session lookup")
        .expect("VidaiMock owned session");
    let controller = agent
        .session_subagent_controller(&owned_session)
        .expect("VidaiMock controller lookup")
        .expect("VidaiMock child controller");
    let available_specs = controller.effective_specs().await;
    assert!(
        available_specs
            .iter()
            .any(|spec| spec.name == "explorer" && spec.is_subagent() && spec.is_read_only()),
        "the VidaiMock controller must discover the built-in read-only explorer"
    );
    let hints = controller
        .set_turn_delegation_hints_from_input("@agent-explorer inspect README.md for a Usage heading")
        .await;
    assert_eq!(hints, ["explorer"]);
    let spawned = controller
        .spawn(SpawnAgentRequest {
            agent_type: Some("explorer".to_string()),
            message: Some("Read README.md and report whether a Usage heading exists; do not modify files.".to_string()),
            max_turns: Some(1),
            ..SpawnAgentRequest::default()
        })
        .await
        .expect("spawn VidaiMock child");
    let terminal = controller
        .wait(TaskOwner::Workspace, std::slice::from_ref(&spawned.id), Some(8_000))
        .await
        .expect("wait for VidaiMock child")
        .expect("VidaiMock child reached a terminal state");
    assert_eq!(
        terminal.status,
        diapason_core::subagents::SubagentStatus::Completed,
        "child failure: {:?}",
        terminal.error
    );
    assert!(terminal.summary.as_deref().is_some_and(|summary| !summary.trim().is_empty()));
    let snapshot = controller
        .snapshot_for_thread(TaskOwner::Workspace, &spawned.id)
        .await
        .expect("VidaiMock child snapshot");
    assert!(
        snapshot.snapshot.messages.iter().any(|message| {
            message.role == diapason_core::llm::provider::MessageRole::Assistant
                && message.content.as_text().contains("Synthetic child completed")
        }),
        "child history must preserve the actual simulated response"
    );
    assert_eq!(snapshot.effective_config.agent.harness.orchestration_mode, HarnessOrchestrationMode::Single);
    assert_eq!(snapshot.effective_config.permissions.allow, ["read"]);
    if let Some(path) = snapshot.transcript_path.or(snapshot.archive_path) {
        std::fs::remove_file(path).expect("remove VidaiMock child archive");
    }
}
