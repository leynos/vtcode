//! Regression coverage for ACP tool-turn commentary and buffered Stop hooks.
use super::*;
use agent_client_protocol::schema::v1::{CancelNotification, InitializeRequest, NewSessionRequest};
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use tokio::sync::Notify;

/// Replays buffered responses produced by a call-indexed script.
struct ScriptedProvider {
    calls: Arc<AtomicUsize>,
    respond: fn(usize) -> LLMResponse,
    streaming: bool,
    /// Signals that a generation started and then never completes, so the test
    /// can cancel a buffered turn while its provider request is in flight.
    held: Option<Arc<Notify>>,
}

#[async_trait]
impl LLMProvider for ScriptedProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn supports_streaming(&self) -> bool {
        self.streaming
    }

    fn supports_tools(&self, _model: &str) -> bool {
        true
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn stream(&self, _request: LLMRequest) -> Result<LLMStream, LLMError> {
        if !self.streaming {
            return Err(LLMError::InvalidRequest {
                message: "buffered commentary test must not stream".to_string(),
                metadata: None,
            });
        }
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        let response = (self.respond)(index);
        let mut events = Vec::new();
        if index == 0 {
            for text in ["Checking ", "files."] {
                events.push(Ok(LLMStreamEvent::Token { delta: text.to_string() }));
            }
        }
        events.push(Ok(LLMStreamEvent::Completed { response: Box::new(response) }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(held) = &self.held {
            held.notify_one();
            std::future::pending::<()>().await;
        }
        Ok((self.respond)(index))
    }
}

/// Replays two executed tool rounds followed by a final answer.
fn two_tool_rounds_then_answer(index: usize) -> LLMResponse {
    let (content, reasoning, call_id) = match index {
        0 => ("Round one.", "Reasoning one.", "call-1"),
        1 => ("Round two.", "Reasoning two.", "call-2"),
        _ => ("Final answer.", "Final reasoning.", ""),
    };
    if index < 2 {
        LLMResponse {
            content: Some(content.to_string()),
            reasoning: Some(reasoning.to_string()),
            tool_calls: Some(vec![diapason_core::llm::provider::ToolCall::function(
                call_id.to_string(),
                "list_files".to_string(),
                r#"{"path":""}"#.to_string(),
            )]),
            finish_reason: diapason_core::llm::provider::FinishReason::ToolCalls,
            model: "wire-model".to_string(),
            ..LLMResponse::default()
        }
    } else {
        LLMResponse {
            content: Some(content.to_string()),
            reasoning: Some(reasoning.to_string()),
            finish_reason: diapason_core::llm::provider::FinishReason::Stop,
            model: "wire-model".to_string(),
            ..LLMResponse::default()
        }
    }
}

/// Replays one tool-bearing buffered turn followed by a final answer.
fn tool_then_answer(index: usize) -> LLMResponse {
    if index == 0 {
        LLMResponse {
            content: Some("Checking files.".to_string()),
            reasoning: Some("I need the workspace listing.".to_string()),
            tool_calls: Some(vec![diapason_core::llm::provider::ToolCall::function(
                "call-tool".to_string(),
                "list_files".to_string(),
                r#"{"path":""}"#.to_string(),
            )]),
            finish_reason: diapason_core::llm::provider::FinishReason::ToolCalls,
            model: "wire-model".to_string(),
            ..LLMResponse::default()
        }
    } else {
        LLMResponse {
            content: Some("Tool complete.".to_string()),
            finish_reason: diapason_core::llm::provider::FinishReason::Stop,
            model: "wire-model".to_string(),
            ..LLMResponse::default()
        }
    }
}

fn tool_then_answer_without_reasoning(index: usize) -> LLMResponse {
    LLMResponse { reasoning: None, ..tool_then_answer(index) }
}

/// Requests a tool on every turn so the shared tool-loop limit ends the turn.
fn always_tool_call(index: usize) -> LLMResponse {
    let iteration = index + 1;
    LLMResponse {
        content: Some(format!("Iteration {iteration}.")),
        reasoning: Some(format!("Reasoning {iteration}.")),
        tool_calls: Some(vec![diapason_core::llm::provider::ToolCall::function(
            format!("call-{iteration}"),
            "list_files".to_string(),
            r#"{"path":""}"#.to_string(),
        )]),
        finish_reason: diapason_core::llm::provider::FinishReason::ToolCalls,
        model: "wire-model".to_string(),
        ..LLMResponse::default()
    }
}

/// Replays a draft that the Stop hook blocks once, then a final answer.
fn blocked_draft_then_answer(index: usize) -> LLMResponse {
    let (content, reasoning) = if index == 0 {
        ("Draft answer.", "Draft reasoning.")
    } else {
        ("Final answer.", "Final reasoning.")
    };
    LLMResponse {
        content: Some(content.to_string()),
        reasoning: Some(reasoning.to_string()),
        finish_reason: diapason_core::llm::provider::FinishReason::Stop,
        model: "wire-model".to_string(),
        ..LLMResponse::default()
    }
}

fn stop_hook_config(command: &str) -> DiapasonConfig {
    use diapason_core::config::{HookCommandConfig, HookGroupConfig, HooksConfig, LifecycleHooksConfig};

    DiapasonConfig {
        hooks: HooksConfig {
            lifecycle: LifecycleHooksConfig {
                stop: vec![HookGroupConfig {
                    matcher: None,
                    hooks: vec![HookCommandConfig {
                        command: command.to_string(),
                        ..HookCommandConfig::default()
                    }],
                }],
                ..LifecycleHooksConfig::default()
            },
        },
        ..DiapasonConfig::default()
    }
}

fn thought_text(update: &acp::SessionUpdate) -> Option<&str> {
    let acp::SessionUpdate::AgentThoughtChunk(chunk) = update else {
        return None;
    };
    match &chunk.content {
        acp::ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}

fn message_text(update: &acp::SessionUpdate) -> Option<&str> {
    let acp::SessionUpdate::AgentMessageChunk(chunk) = update else {
        return None;
    };
    match &chunk.content {
        acp::ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}

struct WirePromptRun {
    updates: Vec<acp::SessionNotification>,
    calls: Arc<AtomicUsize>,
}

/// Drives one prompt to completion over a duplex SACP connection.
///
/// The archive, provider override, provider lock, and duplex channel setup are
/// shared by the wire tests; `configure` applies per-test agent settings such
/// as the tool-loop limit before the connection starts.
async fn run_wire_prompt_to_end(
    factory: Arc<PromptProviderFactory>,
    calls: Arc<AtomicUsize>,
    vt_config: Option<&DiapasonConfig>,
    configure: impl FnOnce(&mut ZedAgent),
) -> WirePromptRun {
    run_wire_prompt(factory, calls, vt_config, configure, |cx, workspace_path, _agent| async move {
        drop(
            cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                .block_task()
                .await?,
        );
        let session = cx.send_request(NewSessionRequest::new(workspace_path)).block_task().await?;
        let response = cx
            .send_request(PromptRequest::new(
                session.session_id,
                vec![acp::ContentBlock::Text(acp::TextContent::new("Inspect the workspace"))],
            ))
            .block_task()
            .await?;
        assert_eq!(response.stop_reason, acp::StopReason::EndTurn);
        Ok(())
    })
    .await
}

/// Drives one prompt with a caller-supplied client flow.
async fn run_wire_prompt<F, Fut>(
    factory: Arc<PromptProviderFactory>,
    calls: Arc<AtomicUsize>,
    vt_config: Option<&DiapasonConfig>,
    configure: impl FnOnce(&mut ZedAgent),
    client_flow: F,
) -> WirePromptRun
where
    F: FnOnce(ConnectionTo<Agent>, std::path::PathBuf, Arc<ZedAgent>) -> Fut,
    Fut: Future<Output = agent_client_protocol::Result<()>>,
{
    let _history_test_guard = lock_history_test_guard().await;
    let session_dir = TempDir::new().expect("temporary ACP session archive directory");
    let _session_dir_guard = EnvGuard::set(SESSION_DIR_ENV, session_dir.path());
    let _test_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;
    let _factory_guard = PromptProviderFactoryGuard::install("wire-test", factory);
    let workspace = TempDir::new().expect("wire test workspace");
    let workspace_path = workspace.path().to_path_buf();
    let mut agent_instance = build_wire_test_agent_with_options(workspace.path(), vt_config, None).await;
    configure(&mut agent_instance);
    let agent = Arc::new(agent_instance);
    let (agent_channel, client_channel) = Channel::duplex();
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();

    let agent_connection = install_handlers(
        Agent.builder().name("diapason-buffered-commentary-test"),
        Arc::clone(&agent),
    )
    .connect_with(agent_channel, {
        let agent = Arc::clone(&agent);
        async move |cx: ConnectionTo<Client>| {
            agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
            std::future::pending::<agent_client_protocol::Result<()>>().await
        }
    });
    let agent_task = tokio::spawn(agent_connection);

    let client_connection = Client
        .builder()
        .on_receive_notification(
            async move |notification: acp::SessionNotification, _cx| {
                drop(updates_tx.send(notification));
                Ok(())
            },
            on_receive_notification!(),
        )
        .connect_with(client_channel, async move |cx: ConnectionTo<Agent>| {
            client_flow(cx, workspace_path, agent).await
        });

    tokio::time::timeout(Duration::from_secs(5), client_connection)
        .await
        .expect("client connection should finish")
        .expect("buffered commentary protocol flow should succeed");
    agent_task.abort();
    drop(agent_task.await);

    WirePromptRun {
        updates: std::iter::from_fn(|| updates_rx.try_recv().ok()).collect(),
        calls,
    }
}

/// Polls a future once so a request frame is written without awaiting a reply.
async fn poll_once<F: Future + Unpin>(mut future: F) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut future).poll(cx))).await
}

#[rstest::rstest]
#[case::buffered_with_reasoning(false, true, &["Checking files."])]
#[case::buffered_without_reasoning(false, false, &["Checking files."])]
#[case::streamed_without_reasoning(true, false, &["Checking ", "files."])]
#[tokio::test]
async fn tool_turn_commentary_precedes_tool_lifecycle(
    #[case] streaming: bool,
    #[case] with_reasoning: bool,
    #[case] commentary_chunks: &[&str],
) {
    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let run = run_wire_prompt_to_end(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: if with_reasoning {
                    tool_then_answer
                } else {
                    tool_then_answer_without_reasoning
                },
                streaming,
                held: None,
            })
        }),
        Arc::clone(&calls),
        None,
        |_| {},
    )
    .await;
    let updates = &run.updates;
    let tool_call = updates
        .iter()
        .position(|notification| {
            matches!(&notification.update, acp::SessionUpdate::ToolCall(call) if call.status == acp::ToolCallStatus::Pending)
        })
        .expect("the pending tool call must reach ACP");
    let tool_update = updates
        .iter()
        .rposition(|notification| matches!(&notification.update, acp::SessionUpdate::ToolCallUpdate(_)))
        .expect("the final tool update must reach ACP");
    let final_message = updates
        .iter()
        .position(|notification| message_text(&notification.update) == Some("Tool complete."))
        .expect("final commentary must reach ACP");

    let assistant_text: Vec<_> = updates
        .iter()
        .filter_map(|notification| message_text(&notification.update))
        .collect();
    assert_eq!(assistant_text, [commentary_chunks, &["Tool complete."]].concat());
    let before_tool = &updates[..tool_call];
    let commentary: Vec<_> = before_tool
        .iter()
        .filter_map(|notification| message_text(&notification.update))
        .collect();
    assert_eq!(commentary, commentary_chunks, "all commentary chunks must precede the tool lifecycle");
    let thoughts: Vec<_> = updates
        .iter()
        .filter_map(|notification| thought_text(&notification.update))
        .collect();
    if with_reasoning {
        assert_eq!(thoughts, ["I need the workspace listing."]);
        let first_text_update = before_tool
            .iter()
            .map(|notification| &notification.update)
            .find(|update| thought_text(update).is_some() || message_text(update).is_some())
            .expect("assistant text must precede the pending call");
        assert!(thought_text(first_text_update).is_some(), "reasoning must precede commentary");
    } else {
        assert!(thoughts.is_empty(), "commentary without reasoning must emit no thought chunks");
    }
    assert!(tool_call < tool_update, "the tool result update must follow the pending call");
    assert!(tool_update < final_message, "final commentary must follow the tool result");
    assert_eq!(run.calls.load(Ordering::SeqCst), 2, "one tool iteration and one final turn");
}

#[tokio::test]
async fn buffered_tool_limit_relays_the_refused_response_before_the_limit_message() {
    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let run = run_wire_prompt_to_end(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: always_tool_call,
                streaming: false,
                held: None,
            })
        }),
        Arc::clone(&calls),
        None,
        |agent| agent.tool_loop_limit = 1,
    )
    .await;
    let updates = &run.updates;
    let position_of = |predicate: &dyn Fn(&acp::SessionUpdate) -> bool| {
        updates.iter().position(|notification| predicate(&notification.update))
    };

    let refused_reasoning = position_of(&|update| thought_text(update) == Some("Reasoning 2."))
        .expect("the refused tool response's reasoning must reach ACP");
    let refused_commentary = position_of(&|update| message_text(update) == Some("Iteration 2."))
        .expect("the refused tool response's commentary must reach ACP");
    let limit_message =
        position_of(&|update| message_text(update).is_some_and(|text| text.contains("Reached maximum tool loops (1)")))
            .expect("the tool-loop limit message must reach ACP");

    assert!(refused_reasoning < refused_commentary, "reasoning must precede commentary");
    assert!(refused_commentary < limit_message, "the refused response must be relayed before the limit message");
    assert_eq!(run.calls.load(Ordering::SeqCst), 2, "one executed tool round and one refused response");
}

#[tokio::test]
async fn stop_hook_blocked_draft_reasoning_reaches_the_client_before_the_retry() {
    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let config = stop_hook_config(
        r#"count=$(cat "$DIAPASON_PROJECT_DIR/stop-count" 2>/dev/null || printf 0); count=$((count + 1)); printf '%s' "$count" > "$DIAPASON_PROJECT_DIR/stop-count"; if [ "$count" -eq 1 ]; then printf '%s' '{"continue":false,"stopReason":"retry the draft"}'; fi"#,
    );
    let run = run_wire_prompt_to_end(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: blocked_draft_then_answer,
                streaming: false,
                held: None,
            })
        }),
        Arc::clone(&calls),
        Some(&config),
        |_| {},
    )
    .await;
    let updates = &run.updates;
    let position_of = |predicate: &dyn Fn(&acp::SessionUpdate) -> bool| {
        updates.iter().position(|notification| predicate(&notification.update))
    };

    let draft_reasoning = position_of(&|update| thought_text(update) == Some("Draft reasoning."))
        .expect("a Stop-hook-blocked iteration must still relay its reasoning");
    let final_reasoning = position_of(&|update| thought_text(update) == Some("Final reasoning."))
        .expect("the retried iteration must relay its reasoning");
    let final_message = position_of(&|update| message_text(update) == Some("Final answer."))
        .expect("the retried answer must reach ACP");

    assert!(draft_reasoning < final_reasoning, "the blocked draft's reasoning must precede the retry");
    assert!(final_reasoning < final_message, "reasoning must precede commentary");
    assert!(
        position_of(&|update| message_text(update) == Some("Draft answer.")).is_none(),
        "a Stop-hook-blocked draft's commentary must stay hidden from the client"
    );
    assert_eq!(run.calls.load(Ordering::SeqCst), 2, "one blocked draft and one retried answer");
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_during_allowing_stop_hook_suppresses_buffered_updates() {
    let run = cancel_during_allowing_stop_hook(blocked_draft_then_answer, |_| {}).await;

    assert_eq!(run.calls.load(Ordering::SeqCst), 1);
    assert!(
        run.updates.iter().all(|notification| {
            thought_text(&notification.update).is_none() && message_text(&notification.update).is_none()
        }),
        "cancellation must suppress both unsent buffered channels"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_during_tool_limit_stop_hook_suppresses_limit_notice() {
    let run = cancel_during_allowing_stop_hook(always_tool_call, |agent| agent.tool_loop_limit = 1).await;
    let mut commentary = run.updates.iter().filter_map(|notification| message_text(&notification.update));

    assert_eq!(run.calls.load(Ordering::SeqCst), 2, "one executed round and one refused response");
    assert!(commentary.clone().any(|text| text == "Iteration 2."), "refused commentary was already sent");
    assert!(
        !commentary.any(|text| text.contains("Reached maximum tool loops")),
        "cancellation must suppress the unsent limit notice"
    );
}

#[cfg(unix)]
async fn cancel_during_allowing_stop_hook(
    respond: fn(usize) -> LLMResponse,
    configure: impl FnOnce(&mut ZedAgent),
) -> WirePromptRun {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::unix::pipe::OpenOptions;

    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let config = stop_hook_config(
        r#"printf 1 > stop-started && read -r release < stop-release && printf '%s' "$release" > stop-finished"#,
    );
    run_wire_prompt(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond,
                streaming: false,
                held: None,
            })
        }),
        calls,
        Some(&config),
        configure,
        |cx, workspace, agent| async move {
            let started_path = workspace.join("stop-started");
            let release_path = workspace.join("stop-release");
            assert!(
                std::process::Command::new("mkfifo")
                    .args([&started_path, &release_path])
                    .status()
                    .expect("create Stop hook gates")
                    .success()
            );
            let pipes = OpenOptions::new();
            let mut started = pipes.open_receiver(&started_path).expect("open hook start gate");
            let _started_writer = pipes
                .open_sender(&started_path)
                .expect("keep start gate open until the hook writes");
            let _release_reader = pipes.open_receiver(&release_path).expect("open release gate for the writer");
            let mut release = pipes.open_sender(&release_path).expect("open hook release gate");

            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx.send_request(NewSessionRequest::new(workspace.clone())).block_task().await?;
            let mut prompt = Box::pin(
                cx.send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![acp::ContentBlock::Text(acp::TextContent::new("Give a final answer"))],
                ))
                .block_task(),
            );
            assert!(poll_once(prompt.as_mut()).await.is_pending());
            assert_eq!(started.read_u8().await.expect("Stop hook should signal entry"), b'1');
            cx.send_notification(CancelNotification::new(session.session_id.clone()))?;
            crate::zed::agent::test_support::wait_for_cancellation(&agent, &session.session_id).await;
            release.write_all(b"allow\n").await.expect("release the allowing Stop hook");
            assert_eq!(prompt.await?.stop_reason, acp::StopReason::Cancelled);
            assert_eq!(std::fs::read(workspace.join("stop-finished")).expect("Stop hook should finish"), b"allow");
            Ok(())
        },
    )
    .await
}

/// A buffered tool-bearing turn cancelled while the provider request is in
/// flight sends no assistant updates and starts no tool lifecycle.
#[tokio::test]
async fn cancellation_before_buffered_provider_response_sends_no_assistant_updates() {
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let factory_calls = Arc::clone(&calls);
    let factory_started = Arc::clone(&started);
    let client_started = Arc::clone(&started);
    let run = run_wire_prompt(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: tool_then_answer,
                streaming: false,
                held: Some(Arc::clone(&factory_started)),
            })
        }),
        Arc::clone(&calls),
        None,
        |_| {},
        move |cx: ConnectionTo<Agent>, workspace_path: std::path::PathBuf, _agent| async move {
            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx.send_request(NewSessionRequest::new(workspace_path)).block_task().await?;
            let mut prompt = Box::pin(
                cx.send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![acp::ContentBlock::Text(acp::TextContent::new("Inspect the workspace"))],
                ))
                .block_task(),
            );
            // Writing the prompt frame first keeps the cancel ordered after the
            // request that it is meant to interrupt.
            let _first_poll = poll_once(prompt.as_mut()).await;
            client_started.notified().await;
            cx.send_notification(CancelNotification::new(session.session_id))?;
            let response = prompt.await?;
            assert_eq!(response.stop_reason, acp::StopReason::Cancelled);
            Ok(())
        },
    )
    .await;

    assert!(
        run.updates
            .iter()
            .all(|notification| thought_text(&notification.update).is_none()
                && message_text(&notification.update).is_none()
                && !matches!(&notification.update, acp::SessionUpdate::ToolCall(_))),
        "a cancelled buffered turn must not relay assistant updates or start the tool lifecycle"
    );
    assert_eq!(run.calls.load(Ordering::SeqCst), 1, "one provider request was cancelled in flight");
}

/// Cancellation after a tool-bearing response but before the checkpointed
/// relay suppresses both buffered channels and the tool lifecycle.
#[tokio::test]
async fn cancellation_after_buffered_response_suppresses_tool_relay() {
    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let run = run_wire_prompt(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: tool_then_answer,
                streaming: false,
                held: None,
            })
        }),
        Arc::clone(&calls),
        None,
        |agent| agent.checkpoint_pause.arm("assistant_tool_calls_write_ahead"),
        |cx: ConnectionTo<Agent>, workspace_path: std::path::PathBuf, agent| async move {
            drop(
                cx.send_request(InitializeRequest::new(acp::ProtocolVersion::V1))
                    .block_task()
                    .await?,
            );
            let session = cx.send_request(NewSessionRequest::new(workspace_path)).block_task().await?;
            let mut prompt = Box::pin(
                cx.send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![acp::ContentBlock::Text(acp::TextContent::new("Inspect the workspace"))],
                ))
                .block_task(),
            );
            let _first_poll = poll_once(prompt.as_mut()).await;
            agent.checkpoint_pause.reached().await;
            cx.send_notification(CancelNotification::new(session.session_id.clone()))?;
            crate::zed::agent::test_support::wait_for_cancellation(&agent, &session.session_id).await;
            agent.checkpoint_pause.release();
            assert_eq!(prompt.await?.stop_reason, acp::StopReason::Cancelled);
            Ok(())
        },
    )
    .await;

    assert_eq!(run.calls.load(Ordering::SeqCst), 1);
    assert!(run.updates.iter().all(|notification| {
        thought_text(&notification.update).is_none()
            && message_text(&notification.update).is_none()
            && !matches!(&notification.update, acp::SessionUpdate::ToolCall(_))
    }));
}

/// Each executed tool round must relay its own response before the tool
/// lifecycle for that round, without duplicating an earlier round's channels.
#[tokio::test]
async fn consecutive_tool_rounds_relay_each_response_before_its_tool_lifecycle() {
    let calls = Arc::new(AtomicUsize::new(0));
    let factory_calls = Arc::clone(&calls);
    let run = run_wire_prompt_to_end(
        Arc::new(move || {
            Box::new(ScriptedProvider {
                calls: Arc::clone(&factory_calls),
                respond: two_tool_rounds_then_answer,
                streaming: false,
                held: None,
            })
        }),
        Arc::clone(&calls),
        None,
        |agent| agent.tool_loop_limit = 4,
    )
    .await;
    let updates = &run.updates;
    let thought = |text: &str| {
        updates
            .iter()
            .position(|notification| thought_text(&notification.update) == Some(text))
    };
    let commentary = |text: &str| {
        updates
            .iter()
            .position(|notification| message_text(&notification.update) == Some(text))
    };

    let first_reasoning = thought("Reasoning one.").expect("the first round's reasoning must reach ACP");
    let first_commentary = commentary("Round one.").expect("the first round's commentary must reach ACP");
    let second_reasoning = thought("Reasoning two.").expect("the second round's reasoning must reach ACP");
    let second_commentary = commentary("Round two.").expect("the second round's commentary must reach ACP");
    let final_message = commentary("Final answer.").expect("the final commentary must reach ACP");
    let pending_tool_calls: Vec<usize> = updates
        .iter()
        .enumerate()
        .filter(|(_index, notification)| {
            matches!(&notification.update, acp::SessionUpdate::ToolCall(call) if call.status == acp::ToolCallStatus::Pending)
        })
        .map(|(index, _notification)| index)
        .collect();

    assert_eq!(pending_tool_calls.len(), 2, "both executed tool rounds must start a tool lifecycle");
    assert!(first_reasoning < first_commentary, "reasoning must precede commentary for the first round");
    assert!(first_commentary < pending_tool_calls[0], "the first round must reach ACP before its tool call");
    assert!(pending_tool_calls[0] < second_reasoning, "the second round must follow the first tool lifecycle");
    assert!(second_reasoning < second_commentary, "reasoning must precede commentary for the second round");
    assert!(second_commentary < pending_tool_calls[1], "the second round must reach ACP before its tool call");
    assert!(pending_tool_calls[1] < final_message, "final commentary must follow the last tool lifecycle");

    let reasoning_one_count = updates
        .iter()
        .filter(|notification| thought_text(&notification.update) == Some("Reasoning one."))
        .count();
    let commentary_one_count = updates
        .iter()
        .filter(|notification| message_text(&notification.update) == Some("Round one."))
        .count();
    let reasoning_two_count = updates
        .iter()
        .filter(|notification| thought_text(&notification.update) == Some("Reasoning two."))
        .count();
    let commentary_two_count = updates
        .iter()
        .filter(|notification| message_text(&notification.update) == Some("Round two."))
        .count();
    assert_eq!(reasoning_one_count, 1, "the first round's reasoning must be sent exactly once");
    assert_eq!(commentary_one_count, 1, "the first round's commentary must be sent exactly once");
    assert_eq!(reasoning_two_count, 1, "the second round's reasoning must be sent exactly once");
    assert_eq!(commentary_two_count, 1, "the second round's commentary must be sent exactly once");
    assert_eq!(run.calls.load(Ordering::SeqCst), 3, "two executed tool rounds and one final turn");
}
