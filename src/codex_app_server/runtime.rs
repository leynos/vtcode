use super::client::{
    CODEX_PROVIDER, CodexAppServerClient, CodexReviewStartRequest, CodexReviewTarget, CodexThreadRequest,
    CodexTurnRequest, ServerEvent,
};
use anyhow::{Context, Result, bail};
use diapason_core::cli::args::AskCommandOptions;
use diapason_core::config::types::AgentConfig as CoreAgentConfig;
use diapason_core::core::agent::steering::SteeringMessage;
use diapason_core::llm::provider::{FinishReason, LLMResponse, MessageRole};
use diapason_core::utils::session_archive::SessionMessage;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{IsTerminal as _, Write as _};
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedReceiver;

const APPROVAL_POLICY_ON_REQUEST: &str = "on-request";
const APPROVAL_POLICY_AUTOMATIC: &str = "never";
const MCP_SERVER_STATUS_UPDATED_METHOD: &str = "mcpServerStatus/updated";

#[derive(Debug, Clone, PartialEq, Eq)]
enum CodexMcpStartupStatus {
    Starting,
    Ready,
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Default)]
struct CodexMcpStartupTracker {
    expected_servers: Option<BTreeSet<String>>,
    current_status: HashMap<String, CodexMcpStartupStatus>,
    warned_failed_servers: HashSet<String>,
    saw_starting: bool,
    startup_finished: bool,
}

impl CodexMcpStartupTracker {
    fn new(expected_servers: Option<impl IntoIterator<Item = String>>) -> Self {
        Self {
            expected_servers: expected_servers.map(|servers| servers.into_iter().collect()),
            current_status: HashMap::new(),
            warned_failed_servers: HashSet::new(),
            saw_starting: false,
            startup_finished: false,
        }
    }

    fn record_update(&mut self, server: String, status: CodexMcpStartupStatus) -> Vec<String> {
        if self.startup_finished {
            if !matches!(status, CodexMcpStartupStatus::Starting) {
                return Vec::new();
            }
            self.reset_round();
        }

        if matches!(status, CodexMcpStartupStatus::Starting) {
            self.saw_starting = true;
        }

        let mut messages = Vec::new();
        if let CodexMcpStartupStatus::Failed { error } = &status
            && self.warned_failed_servers.insert(server.clone())
        {
            messages.push(error.clone());
        }

        self.current_status.insert(server, status);
        if self.should_finish_round() {
            messages.extend(self.finish_round_summary());
        }
        messages
    }

    fn finish_after_lag(&mut self) -> Vec<String> {
        if self.startup_finished || self.current_status.is_empty() {
            return Vec::new();
        }
        self.finish_round_summary()
    }

    fn should_finish_round(&self) -> bool {
        if self.startup_finished || self.current_status.is_empty() {
            return false;
        }

        let Some(expected_servers) = self.expected_server_names() else {
            return false;
        };

        if !expected_servers.is_empty() && !expected_servers.iter().all(|name| self.current_status.contains_key(name)) {
            return false;
        }

        if !self.saw_starting && !expected_servers.is_empty() {
            return false;
        }

        self.current_status
            .values()
            .all(|status| !matches!(status, CodexMcpStartupStatus::Starting))
    }

    fn finish_round_summary(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        let mut cancelled = Vec::new();

        for server in self.expected_server_names().unwrap_or_default() {
            match self.current_status.get(&server) {
                Some(CodexMcpStartupStatus::Ready) => {}
                Some(CodexMcpStartupStatus::Failed { .. }) => failed.push(server),
                Some(CodexMcpStartupStatus::Cancelled | CodexMcpStartupStatus::Starting) | None => {
                    cancelled.push(server);
                }
            }
        }

        failed.sort();
        failed.dedup();
        cancelled.sort();
        cancelled.dedup();
        self.startup_finished = true;

        let mut messages = Vec::new();
        if !cancelled.is_empty() {
            messages.push(format!(
                "MCP startup interrupted. The following servers were not initialized: {}",
                cancelled.join(", ")
            ));
        }
        if !failed.is_empty() {
            messages.push(format!("MCP startup incomplete (failed: {})", failed.join(", ")));
        }
        messages
    }

    fn reset_round(&mut self) {
        self.current_status.clear();
        self.warned_failed_servers.clear();
        self.saw_starting = false;
        self.startup_finished = false;
    }

    fn expected_server_names(&self) -> Option<BTreeSet<String>> {
        if let Some(expected) = &self.expected_servers {
            let mut servers = expected.clone();
            servers.extend(self.current_status.keys().cloned());
            return Some(servers);
        }

        if self.current_status.is_empty() {
            None
        } else {
            Some(self.current_status.keys().cloned().collect())
        }
    }
}

pub(crate) async fn handle_codex_ask_command(
    config: CoreAgentConfig,
    prompt: Vec<String>,
    vt_cfg: Option<&diapason_config::DiapasonConfig>,
    options: AskCommandOptions,
) -> Result<()> {
    let prompt_text = prompt.join(" ").trim().to_string();
    if prompt_text.is_empty() {
        bail!("Prompt is empty. Provide text after `diapason ask`.");
    }

    let client = CodexAppServerClient::connect(vt_cfg).await?;
    let mut events = client.subscribe();
    let mut mcp_startup = load_mcp_startup_tracker(&client).await;
    let thread = client
        .thread_start(build_thread_request(&config, true, options.skip_confirmations), true)
        .await?;
    drain_startup_notifications(&mut events, &mut mcp_startup)?;
    let output = run_turn(
        &client,
        &mut events,
        &mut mcp_startup,
        build_turn_request(&config, thread.thread.id, prompt_text, None, true, options.skip_confirmations),
        None,
    )
    .await?;

    if let Some(diapason_core::cli::args::AskOutputFormat::Json) = options.output_format {
        let response = LLMResponse {
            content: Some(output.clone()),
            model: config.model.clone(),
            tool_calls: None,
            usage: None,
            finish_reason: FinishReason::Stop,
            reasoning: None,
            reasoning_details: None,
            organization_id: None,
            request_id: None,
            tool_references: Vec::new(),
            compaction: None,
        };
        let payload = json!({
            "response": response,
            "provider": {
                "kind": CODEX_PROVIDER,
                "model": config.model,
            }
        });
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer_pretty(&mut stdout, &payload)?;
        writeln!(stdout)?;
        return Ok(());
    }

    println!("{output}");
    Ok(())
}

pub(crate) struct CodexNonInteractiveRun {
    pub(crate) prompt: String,
    pub(crate) read_only: bool,
    pub(crate) skip_confirmations: bool,
    pub(crate) ephemeral: bool,
    pub(crate) resume_thread_id: Option<String>,
    pub(crate) seed_messages: Vec<SessionMessage>,
    pub(crate) review_target: Option<CodexReviewTarget>,
}

pub(crate) struct CodexCompletedRun {
    pub(crate) output: String,
    pub(crate) thread_id: String,
    pub(crate) messages: Vec<SessionMessage>,
}

pub(crate) async fn run_codex_noninteractive(
    config: &CoreAgentConfig,
    vt_cfg: Option<&diapason_config::DiapasonConfig>,
    run: CodexNonInteractiveRun,
) -> Result<CodexCompletedRun> {
    run_codex_noninteractive_inner(config, vt_cfg, run, None).await
}

pub(crate) async fn run_codex_noninteractive_with_instructions(
    config: &CoreAgentConfig,
    vt_cfg: Option<&diapason_config::DiapasonConfig>,
    run: CodexNonInteractiveRun,
    instructions: Option<String>,
) -> Result<CodexCompletedRun> {
    run_codex_noninteractive_inner(config, vt_cfg, run, normalize_turn_instructions(instructions)).await
}

async fn run_codex_noninteractive_inner(
    config: &CoreAgentConfig,
    vt_cfg: Option<&diapason_config::DiapasonConfig>,
    run: CodexNonInteractiveRun,
    turn_instructions: Option<String>,
) -> Result<CodexCompletedRun> {
    let client = CodexAppServerClient::connect(vt_cfg).await?;
    let mut events = client.subscribe();
    let mut mcp_startup = load_mcp_startup_tracker(&client).await;
    let experimental_features = codex_experimental_features_enabled(vt_cfg);
    let thread = if let Some(thread_id) = run.resume_thread_id.as_deref() {
        client.thread_resume(thread_id).await?
    } else {
        client
            .thread_start(build_thread_request(config, run.read_only, run.skip_confirmations), run.ephemeral)
            .await?
    };
    let thread_id = thread.thread.id.clone();
    drain_startup_notifications(&mut events, &mut mcp_startup)?;

    let output = if experimental_features && turn_instructions.is_none() {
        if let Some(target) = run.review_target.clone() {
            let review = client
                .review_start(CodexReviewStartRequest { thread_id: thread_id.clone(), target })
                .await?;
            collect_turn_output(&client, &mut events, &mut mcp_startup, thread_id.clone(), review.turn.id, None).await?
        } else {
            run_turn(
                &client,
                &mut events,
                &mut mcp_startup,
                build_turn_request(
                    config,
                    thread_id.clone(),
                    run.prompt.clone(),
                    turn_instructions.clone(),
                    run.read_only,
                    run.skip_confirmations,
                ),
                None,
            )
            .await?
        }
    } else {
        run_turn(
            &client,
            &mut events,
            &mut mcp_startup,
            build_turn_request(
                config,
                thread_id.clone(),
                run.prompt.clone(),
                turn_instructions.clone(),
                run.read_only,
                run.skip_confirmations,
            ),
            None,
        )
        .await?
    };

    let mut messages = run.seed_messages;
    messages.push(SessionMessage::new(MessageRole::User, run.prompt));
    messages.push(SessionMessage::new(MessageRole::Assistant, output.clone()));
    Ok(CodexCompletedRun { output, thread_id, messages })
}

fn normalize_turn_instructions(instructions: Option<String>) -> Option<String> {
    instructions
        .map(|instructions| instructions.trim().to_string())
        .filter(|instructions| !instructions.is_empty())
}

fn build_thread_request(config: &CoreAgentConfig, read_only: bool, skip_confirmations: bool) -> CodexThreadRequest {
    CodexThreadRequest {
        cwd: config.workspace.to_string_lossy().to_string(),
        model: Some(config.model.clone()),
        approval_policy: approval_policy(skip_confirmations),
        sandbox: if read_only { "read-only" } else { "workspace-write" },
    }
}

fn build_turn_request(
    config: &CoreAgentConfig,
    thread_id: String,
    input: String,
    instructions: Option<String>,
    read_only: bool,
    skip_confirmations: bool,
) -> CodexTurnRequest {
    CodexTurnRequest {
        thread_id,
        input,
        instructions,
        cwd: config.workspace.to_string_lossy().to_string(),
        model: Some(config.model.clone()),
        approval_policy: approval_policy(skip_confirmations),
        sandbox_policy: if read_only {
            json!({ "type": "readOnly", "networkAccess": false })
        } else {
            json!({ "type": "workspaceWrite", "networkAccess": false })
        },
        reasoning_effort: Some(config.reasoning_effort.as_str().to_string()).filter(|value| value != "none"),
    }
}

fn approval_policy(skip_confirmations: bool) -> &'static str {
    if skip_confirmations {
        APPROVAL_POLICY_AUTOMATIC
    } else {
        APPROVAL_POLICY_ON_REQUEST
    }
}

async fn run_turn(
    client: &CodexAppServerClient,
    events: &mut broadcast::Receiver<ServerEvent>,
    mcp_startup: &mut CodexMcpStartupTracker,
    request: CodexTurnRequest,
    steering_receiver: Option<&mut UnboundedReceiver<SteeringMessage>>,
) -> Result<String> {
    let started = client.turn_start(request.clone()).await?;
    collect_turn_output(client, events, mcp_startup, request.thread_id, started.turn.id, steering_receiver).await
}

async fn collect_turn_output(
    client: &CodexAppServerClient,
    events: &mut broadcast::Receiver<ServerEvent>,
    mcp_startup: &mut CodexMcpStartupTracker,
    thread_id: String,
    turn_id: String,
    steering_receiver: Option<&mut UnboundedReceiver<SteeringMessage>>,
) -> Result<String> {
    let mut output = String::new();
    let mut steering_receiver = steering_receiver;
    loop {
        let event = if let Some(receiver) = steering_receiver.as_mut() {
            tokio::select! {
                event = next_event(events, mcp_startup) => event?,
                steering = receiver.recv() => {
                    handle_steering_message(client, &thread_id, &turn_id, steering).await?;
                    continue;
                }
            }
        } else {
            next_event(events, mcp_startup).await?
        };
        if let Some(request_id) = event.id.clone() {
            if approval_request_matches(&event, &thread_id, &turn_id) {
                handle_approval_request(client, request_id, &event).await?;
            }
            continue;
        }

        if handle_mcp_startup_notification(&event, mcp_startup) {
            continue;
        }

        match event.method.as_str() {
            "item/agentMessage/delta"
                if event.params["threadId"].as_str() == Some(thread_id.as_str())
                    && event.params["turnId"].as_str() == Some(turn_id.as_str()) =>
            {
                if let Some(delta) = event.params["delta"].as_str() {
                    output.push_str(delta);
                }
            }
            "turn/completed"
                if event.params["threadId"].as_str() == Some(thread_id.as_str())
                    && event.params["turn"]["id"].as_str() == Some(turn_id.as_str()) =>
            {
                let status = event.params["turn"]["status"].as_str().unwrap_or("unknown");
                if status != "completed" {
                    let message = event.params["turn"]["error"]["message"].as_str().unwrap_or("turn failed");
                    bail!("Codex turn ended with status '{status}': {message}");
                }
                return Ok(output.trim_end().to_string());
            }
            "error" if event.params["threadId"].as_str() == Some(thread_id.as_str()) => {
                let message = event.params["error"]["message"].as_str().unwrap_or("Codex turn failed");
                bail!(message.to_string());
            }
            _ => {}
        }
    }
}

async fn handle_steering_message(
    client: &CodexAppServerClient,
    thread_id: &str,
    turn_id: &str,
    steering: Option<SteeringMessage>,
) -> Result<()> {
    let Some(steering) = steering else {
        return Ok(());
    };

    match steering {
        SteeringMessage::SteerStop => client.turn_interrupt(thread_id, turn_id).await,
        SteeringMessage::FollowUpInput(input) => {
            let input = input.trim();
            if input.is_empty() {
                return Ok(());
            }
            client.turn_steer(thread_id, turn_id, input.to_string()).await?;
            Ok(())
        }
        SteeringMessage::Pause | SteeringMessage::Resume => Ok(()),
    }
}

fn approval_request_matches(event: &ServerEvent, thread_id: &str, turn_id: &str) -> bool {
    matches!(event.method.as_str(), "item/commandExecution/requestApproval" | "item/fileChange/requestApproval")
        && event.params["threadId"].as_str() == Some(thread_id)
        && event.params["turnId"].as_str() == Some(turn_id)
}

async fn handle_approval_request(client: &CodexAppServerClient, request_id: Value, event: &ServerEvent) -> Result<()> {
    let decision = tokio::task::spawn_blocking({
        let method = event.method.clone();
        let params = event.params.clone();
        move || prompt_for_approval_decision(&method, &params)
    })
    .await
    .context("approval prompt task failed")??;

    client.respond_to_server_request(request_id, decision)?;
    Ok(())
}

async fn load_mcp_startup_tracker(client: &CodexAppServerClient) -> CodexMcpStartupTracker {
    let expected_servers = client
        .mcp_server_status_list()
        .await
        .ok()
        .map(|response| response.data.into_iter().map(|server| server.name).collect::<Vec<_>>());
    CodexMcpStartupTracker::new(expected_servers)
}

fn drain_startup_notifications(
    receiver: &mut broadcast::Receiver<ServerEvent>,
    tracker: &mut CodexMcpStartupTracker,
) -> Result<()> {
    loop {
        match receiver.try_recv() {
            Ok(event) => {
                let _ = handle_mcp_startup_notification(&event, tracker);
            }
            Err(broadcast::error::TryRecvError::Empty) => return Ok(()),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                emit_mcp_startup_messages(tracker.finish_after_lag());
            }
            Err(broadcast::error::TryRecvError::Closed) => {
                bail!("lost connection to Codex app-server")
            }
        }
    }
}

fn handle_mcp_startup_notification(event: &ServerEvent, tracker: &mut CodexMcpStartupTracker) -> bool {
    let Some((server, status)) = parse_mcp_startup_notification(event) else {
        return false;
    };
    emit_mcp_startup_messages(tracker.record_update(server, status));
    true
}

fn emit_mcp_startup_messages(messages: Vec<String>) {
    for message in messages {
        eprintln!("{}", escape_terminal_controls(&message));
    }
}

fn escape_terminal_controls(value: &str) -> String {
    value.chars().flat_map(|character| character.escape_debug()).collect()
}

fn parse_mcp_startup_notification(event: &ServerEvent) -> Option<(String, CodexMcpStartupStatus)> {
    if event.id.is_some() || event.method != MCP_SERVER_STATUS_UPDATED_METHOD {
        return None;
    }

    let server = event.params.get("name")?.as_str()?.to_string();
    let status = match event.params.get("status")?.as_str()? {
        "starting" | "Starting" => CodexMcpStartupStatus::Starting,
        "ready" | "Ready" => CodexMcpStartupStatus::Ready,
        "failed" | "Failed" => CodexMcpStartupStatus::Failed {
            error: event
                .params
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("MCP client for `{server}` failed to start")),
        },
        "cancelled" | "Cancelled" => CodexMcpStartupStatus::Cancelled,
        _ => return None,
    };

    Some((server, status))
}

fn prompt_for_approval_decision(method: &str, params: &Value) -> Result<Value> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Ok(json!({ "decision": "decline" }));
    }

    let prompt = match method {
        "item/commandExecution/requestApproval" => {
            let command = escape_terminal_controls(params["command"].as_str().unwrap_or("command"));
            let cwd = escape_terminal_controls(params["cwd"].as_str().unwrap_or("."));
            format!(
                "Approve Codex command?\n  {command}\n  cwd: {cwd}\nChoose [y]es once, [s]ession, [n]o, or [c]ancel: "
            )
        }
        "item/fileChange/requestApproval" => {
            "Approve Codex file changes? Choose [y]es once, [s]ession, [n]o, or [c]ancel: ".to_string()
        }
        _ => return Ok(json!({ "decision": "decline" })),
    };

    let mut stderr = std::io::stderr().lock();
    if let Err(err) = write!(stderr, "{prompt}").and_then(|()| stderr.flush()) {
        tracing::warn!("failed to display Codex approval prompt; declining request: {err}");
        return Ok(json!({ "decision": "decline" }));
    }
    drop(stderr);

    let mut input = String::new();
    if let Err(err) = std::io::stdin().read_line(&mut input) {
        tracing::warn!("failed to read Codex approval decision; declining request: {err}");
        return Ok(json!({ "decision": "decline" }));
    }

    Ok(json!({ "decision": approval_decision(&input) }))
}

fn approval_decision(input: &str) -> &'static str {
    match input.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" | "once" => "accept",
        "s" | "session" => "acceptForSession",
        "c" | "cancel" => "cancel",
        _ => "decline",
    }
}

async fn next_event(
    receiver: &mut broadcast::Receiver<ServerEvent>,
    mcp_startup: &mut CodexMcpStartupTracker,
) -> Result<ServerEvent> {
    loop {
        match receiver.recv().await {
            Ok(event) => return Ok(event),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                emit_mcp_startup_messages(mcp_startup.finish_after_lag());
            }
            Err(broadcast::error::RecvError::Closed) => {
                bail!("lost connection to Codex app-server")
            }
        }
    }
}

fn codex_experimental_features_enabled(vt_cfg: Option<&diapason_config::DiapasonConfig>) -> bool {
    vt_cfg.is_some_and(|cfg| cfg.agent.codex_app_server.experimental_features)
}

#[cfg(test)]
mod tests {
    use super::{
        CodexMcpStartupStatus, CodexMcpStartupTracker, MCP_SERVER_STATUS_UPDATED_METHOD, ServerEvent,
        codex_experimental_features_enabled, parse_mcp_startup_notification,
    };
    use serde_json::json;

    #[rstest::rstest]
    #[case("", "decline")]
    #[case("yesterday", "decline")]
    #[case("yes\nno", "decline")]
    #[case(" YES\n", "accept")]
    #[case("session", "acceptForSession")]
    #[case("c", "cancel")]
    fn terminal_approval_is_explicit(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(super::approval_decision(input), expected);
    }

    #[rstest::rstest]
    fn approval_display_cannot_move_the_cursor() {
        let rendered = super::escape_terminal_controls("first\nsecond\r\x1b[2J");
        assert!(rendered.contains("first") && rendered.contains("second"));
        assert!(!rendered.chars().any(char::is_control));
    }

    #[rstest::rstest]
    fn piped_approval_declines_without_consuming_stdin() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        const CHILD: &str = "DIAPASON_APPROVAL_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            for method in [
                "item/commandExecution/requestApproval",
                "item/fileChange/requestApproval",
            ] {
                let result = super::prompt_for_approval_decision(method, &json!({})).expect("decision");
                assert_eq!(result, json!({"decision": "decline"}));
            }
            let mut input = String::new();
            let _bytes = std::io::stdin().read_line(&mut input).expect("read untouched input");
            assert_eq!(input, "yes\n");
            return;
        }
        let mut child = Command::new(std::env::current_exe().expect("binary"))
            .args([
                "--exact",
                "codex_app_server::runtime::tests::piped_approval_declines_without_consuming_stdin",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn");
        child.stdin.take().expect("pipe").write_all(b"yes\n").expect("input");
        let output = child.wait_with_output().expect("child");
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    #[test]
    fn tracker_emits_immediate_failure_and_settled_summary() {
        let mut tracker = CodexMcpStartupTracker::new(Some(["alpha".to_string(), "beta".to_string()]));

        assert!(
            tracker
                .record_update("alpha".to_string(), CodexMcpStartupStatus::Starting)
                .is_empty()
        );

        let alpha_failure = tracker.record_update(
            "alpha".to_string(),
            CodexMcpStartupStatus::Failed {
                error: "MCP client for `alpha` failed to start: handshake failed".to_string(),
            },
        );
        assert_eq!(alpha_failure, vec!["MCP client for `alpha` failed to start: handshake failed".to_string()]);

        assert!(
            tracker
                .record_update("beta".to_string(), CodexMcpStartupStatus::Starting)
                .is_empty()
        );

        let settled = tracker.record_update("beta".to_string(), CodexMcpStartupStatus::Ready);
        assert_eq!(settled, vec!["MCP startup incomplete (failed: alpha)".to_string()]);
    }

    #[test]
    fn tracker_ignores_stale_terminal_updates_after_finish() {
        let mut tracker = CodexMcpStartupTracker::new(Some(["alpha".to_string()]));
        let _ = tracker.record_update("alpha".to_string(), CodexMcpStartupStatus::Starting);
        let _ = tracker.record_update("alpha".to_string(), CodexMcpStartupStatus::Ready);

        assert!(
            tracker
                .record_update("alpha".to_string(), CodexMcpStartupStatus::Ready)
                .is_empty()
        );
    }

    #[test]
    fn tracker_resets_when_next_round_starts() {
        let mut tracker = CodexMcpStartupTracker::new(Some(["alpha".to_string()]));
        let _ = tracker.record_update("alpha".to_string(), CodexMcpStartupStatus::Starting);
        let _ = tracker.record_update("alpha".to_string(), CodexMcpStartupStatus::Ready);

        assert!(
            tracker
                .record_update("alpha".to_string(), CodexMcpStartupStatus::Starting)
                .is_empty()
        );

        let next_round = tracker.record_update(
            "alpha".to_string(),
            CodexMcpStartupStatus::Failed {
                error: "MCP client for `alpha` failed to start".to_string(),
            },
        );
        assert_eq!(
            next_round,
            vec![
                "MCP client for `alpha` failed to start".to_string(),
                "MCP startup incomplete (failed: alpha)".to_string()
            ]
        );
    }

    #[test]
    fn finish_after_lag_marks_missing_expected_servers_interrupted() {
        let mut tracker = CodexMcpStartupTracker::new(Some(["alpha".to_string(), "beta".to_string()]));
        let _ = tracker.record_update("alpha".to_string(), CodexMcpStartupStatus::Starting);
        let _ = tracker.record_update(
            "alpha".to_string(),
            CodexMcpStartupStatus::Failed {
                error: "MCP client for `alpha` failed to start".to_string(),
            },
        );

        let lagged = tracker.finish_after_lag();
        assert_eq!(
            lagged,
            vec![
                "MCP startup interrupted. The following servers were not initialized: beta".to_string(),
                "MCP startup incomplete (failed: alpha)".to_string()
            ]
        );
    }

    #[test]
    fn parse_mcp_startup_notification_reads_failed_update() {
        let event = ServerEvent {
            method: MCP_SERVER_STATUS_UPDATED_METHOD.to_string(),
            params: json!({
                "name": "alpha",
                "status": "failed",
                "error": "MCP client for `alpha` failed to start: handshake failed"
            }),
            id: None,
        };

        let parsed = parse_mcp_startup_notification(&event);
        assert_eq!(
            parsed,
            Some((
                "alpha".to_string(),
                CodexMcpStartupStatus::Failed {
                    error: "MCP client for `alpha` failed to start: handshake failed".to_string(),
                },
            ))
        );
    }

    #[test]
    fn codex_experimental_features_default_to_disabled_without_vt_config() {
        assert!(!codex_experimental_features_enabled(None));
    }
}
