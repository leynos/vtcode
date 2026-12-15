//! End-to-end coverage against the VidaiMock Responses gateway fixture.
use super::super::provider::{StreamDeadlineTracker, StreamTimeoutPhase};
use super::super::tests::{
    PROMPT_PROVIDER_TEST_LOCK, PromptProviderFactoryGuard, build_wire_test_agent_with_providers,
};
use super::super::*;
use super::support::*;
use crate::acp::{InitializeRequest, NewSessionRequest, SetSessionConfigOptionRequest};
use agent_client_protocol::{Channel, on_receive_notification};
use assert_fs::TempDir;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Response, StatusCode, header};
use axum::routing::post;
use diapason_config::core::{
    AnthropicConfig, CustomProviderApiFormat, CustomProviderConfig, CustomProviderRequestPolicyConfig,
};
use diapason_core::core::message_metadata::MessageMetadata;
use diapason_core::llm::provider::{Message as ProviderMessage, MessageRole as ProviderMessageRole};
use diapason_llm::providers::CustomProviderBackendRouter;
use futures::stream;
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration as StdDuration, Instant as StdInstant};
use tokio::sync::{Notify, mpsc};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct RunningVidaiMock {
    child: Child,
    responses_url: String,
}

impl RunningVidaiMock {
    /// Starts VidaiMock on a free port for the given scenario and waits until it accepts connections.
    fn start(scenario: &str, provider_path: &str) -> anyhow::Result<Self> {
        let version = Command::new("vidaimock").arg("--version").output()?;
        anyhow::ensure!(version.status.success(), "vidaimock --version failed");
        anyhow::ensure!(
            String::from_utf8_lossy(&version.stdout).contains("0.3.1"),
            "Responses physics fixtures require VidaiMock 0.3.1"
        );
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let fixtures = vidaimock_fixture_root();
        let mut child = Command::new("vidaimock")
            .env("VIDAIMOCK_ISOLATED", "true")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--config")
            .arg(fixtures.join("scenarios").join(scenario))
            .arg("--config-dir")
            .arg(fixtures)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let address = ("127.0.0.1", port);
        for _ in 0..100 {
            if TcpStream::connect(address).is_ok() {
                return Ok(Self {
                    child,
                    responses_url: format!("http://127.0.0.1:{port}/v1/{provider_path}/responses"),
                });
            }
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("VidaiMock exited before accepting Responses requests: {status}");
            }
            thread::sleep(StdDuration::from_millis(25));
        }
        drop(child.kill());
        drop(child.wait());
        anyhow::bail!("VidaiMock did not accept Responses requests within 2.5 seconds")
    }
}

impl Drop for RunningVidaiMock {
    /// Terminate and reap the VidaiMock child process.
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// Returns the crate-relative path to the VidaiMock scenario fixtures.
fn vidaimock_fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/vidaimock")
}

#[derive(Clone)]
struct ResponsesGatewayState {
    upstream_responses_url: String,
    paths: Arc<Mutex<Vec<String>>>,
    attempts: Arc<AtomicUsize>,
    quota_failures: usize,
    request_times: Arc<Mutex<Vec<StdInstant>>>,
    client: reqwest::Client,
}

/// Proxies Responses requests to VidaiMock, injecting scripted quota failures first.
async fn responses_gateway(State(state): State<ResponsesGatewayState>, body: Bytes) -> Response<Body> {
    state
        .paths
        .lock()
        .expect("Responses gateway paths")
        .push("/responses".to_string());
    state
        .request_times
        .lock()
        .expect("Responses gateway request times")
        .push(StdInstant::now());
    if state.attempts.fetch_add(1, Ordering::SeqCst) < state.quota_failures {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("retry-after", "0.08")
            .header("x-ratelimit-limit-requests", "100")
            .header("x-ratelimit-remaining-requests", "0")
            .body(Body::from(r#"{"error":{"message":"Responses physics quota exhausted"}}"#))
            .expect("Responses quota gateway response");
    }
    match state
        .client
        .post(&state.upstream_responses_url)
        .header(header::CONTENT_TYPE.as_str(), "application/json")
        .body(body)
        .send()
        .await
    {
        Ok(upstream) => {
            let status = upstream.status();
            let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
            let mut response = Response::builder().status(status);
            if let Some(content_type) = content_type {
                response = response.header(header::CONTENT_TYPE, content_type);
            }
            response
                .body(Body::from_stream(upstream.bytes_stream()))
                .expect("proxied Responses body")
        }
        Err(error) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from(format!("VidaiMock Responses proxy failure: {error}")))
            .expect("VidaiMock Responses proxy error"),
    }
}

/// Proves a real VidaiMock Responses stream crosses ACP with paced chunks, quota headers, and usage.
#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and validates real Responses streaming physics"]
async fn vidaimock_custom_responses_crosses_acp_with_paced_output_and_usage() {
    let vidaimock = RunningVidaiMock::start("trickled-stream.toml", "responses-physics")
        .expect("start Responses VidaiMock fixture");
    let paths = Arc::new(Mutex::new(Vec::new()));
    let request_times = Arc::new(Mutex::new(Vec::new()));
    let gateway = Router::new()
        .route("/responses", post(responses_gateway))
        .with_state(ResponsesGatewayState {
            upstream_responses_url: vidaimock.responses_url.clone(),
            paths: Arc::clone(&paths),
            attempts: Arc::new(AtomicUsize::new(0)),
            quota_failures: 1,
            request_times: Arc::clone(&request_times),
            client: reqwest::Client::new(),
        });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind Responses gateway");
    let address = listener.local_addr().expect("Responses gateway address");
    let gateway_task = tokio::spawn(async move {
        axum::serve(listener, gateway).await.expect("serve Responses gateway");
    });

    let run = run_acp_prompts(
        provider_config(format!("http://{address}")),
        &["Emit the Responses physics fixture"],
        ACP_PROTOCOL_DEADLINE,
    )
    .await;
    gateway_task.abort();
    drop(gateway_task.await);

    assert_eq!(paths.lock().expect("Responses gateway paths").as_slice(), ["/responses", "/responses"]);
    let request_times = request_times.lock().expect("Responses gateway request times");
    assert_eq!(request_times.len(), 2);
    assert!(request_times[1].duration_since(request_times[0]) >= StdDuration::from_millis(75));
    assert_eq!(run.stop_reasons, [acp::StopReason::EndTurn]);
    assert_eq!(run.active_acp_requests, 0);
    assert_eq!(
        visible_text(&run.notifications).split_whitespace().collect::<Vec<_>>(),
        ["one", "two", "three", "four"]
    );
    assert_eq!(visible_reasoning(&run.notifications), "fixture reasoning");
    let rate_limits = ext_notifications(&run.notifications, "lody/rate_limits/update");
    assert_eq!(rate_limits.len(), 1, "the Responses gateway 429 headers must reach ACP");
    assert_eq!(rate_limits[0]["rateLimits"][0]["windows"][0]["usedPercent"], 100.0);
    assert!(run.output_times.len() >= 4, "expected four paced Responses output chunks");
    for pair in run.output_times.windows(2).take(3) {
        assert!(
            pair[1].duration_since(pair[0]) >= StdDuration::from_millis(200),
            "VidaiMock Responses scenario did not preserve the configured 250 ms cadence"
        );
    }
    let usage = ext_notifications(&run.notifications, "lody/session/usage_update");
    assert_eq!(usage.len(), 1, "Responses terminal usage must reach ACP");
    assert_eq!(usage[0]["usage"]["inputTokens"], 13);
    assert_eq!(usage[0]["usage"]["outputTokens"], 7, "v1 includes the two reasoning tokens");
    assert_eq!(usage[0]["usage"]["reasoningOutputTokens"], 2);
}

/// Proves a real truncated VidaiMock Responses stream is visible, marked incomplete, and not retried.
#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and validates a real truncated Responses stream"]
async fn vidaimock_responses_truncated_stream_is_visible_incomplete_and_not_retried() {
    let vidaimock = RunningVidaiMock::start("trickled-stream.toml", "responses-physics-truncated")
        .expect("start truncating Responses VidaiMock fixture");
    let paths = Arc::new(Mutex::new(Vec::new()));
    let gateway = Router::new()
        .route("/responses", post(responses_gateway))
        .with_state(ResponsesGatewayState {
            upstream_responses_url: vidaimock.responses_url.clone(),
            paths: Arc::clone(&paths),
            attempts: Arc::new(AtomicUsize::new(0)),
            quota_failures: 0,
            request_times: Arc::new(Mutex::new(Vec::new())),
            client: reqwest::Client::new(),
        });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind truncating Responses gateway");
    let address = listener.local_addr().expect("truncating Responses gateway address");
    let gateway_task = tokio::spawn(async move {
        axum::serve(listener, gateway)
            .await
            .expect("serve truncating Responses gateway");
    });

    let run = run_acp_prompts(
        provider_config(format!("http://{address}")),
        &["Emit output before the Responses connection is cut"],
        ACP_PROTOCOL_DEADLINE,
    )
    .await;
    gateway_task.abort();
    drop(gateway_task.await);

    assert_eq!(paths.lock().expect("Responses gateway paths").as_slice(), ["/responses"]);
    assert_eq!(run.stop_reasons, [acp::StopReason::EndTurn]);
    assert_eq!(run.active_acp_requests, 0);
    assert!(!visible_text(&run.notifications).trim().is_empty());
    assert!(run.messages.iter().any(|message| {
        message.role == ProviderMessageRole::Assistant
            && !message.content.as_text().trim().is_empty()
            && message.metadata.as_ref().is_some_and(MessageMetadata::is_incomplete)
    }));
}

async fn function_remap_gateway(State(state): State<ResponsesGatewayState>, body: Bytes) -> Response<Body> {
    state
        .paths
        .lock()
        .expect("function remap gateway paths")
        .push("/responses".to_string());
    let attempt = state.attempts.fetch_add(1, Ordering::SeqCst);
    if attempt > 0 {
        let terminal = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"sequence_number\":0,\"output_index\":0,\"content_index\":0,\"delta\":\"safe tool completed\"}\n\n",
            "data: {\"type\":\"response.completed\",\"sequence_number\":1,\"response\":{\"id\":\"resp-after-tool\",\"object\":\"response\",\"status\":\"completed\",\"model\":\"responses-wire-model\",\"output\":[{\"id\":\"msg-after-tool\",\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"safe tool completed\",\"annotations\":[]}]}]}}\n\n",
        );
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(terminal))
            .expect("function remap terminal response");
    }
    match state
        .client
        .post(&state.upstream_responses_url)
        .header(header::CONTENT_TYPE.as_str(), "application/json")
        .body(body)
        .send()
        .await
    {
        Ok(upstream) => Response::builder()
            .status(upstream.status())
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(upstream.bytes_stream()))
            .expect("proxied function remap response"),
        Err(error) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from(format!("VidaiMock function remap proxy failure: {error}")))
            .expect("VidaiMock function remap proxy error"),
    }
}

async fn run_tool_fixture(route: &str, prompt: &str, remap: bool) -> AcpRun {
    run_tool_fixture_with_permission_mode(route, prompt, remap, true, None).await
}

async fn run_tool_fixture_with_permission_mode(
    route: &str,
    prompt: &str,
    remap: bool,
    skip_confirmations: bool,
    runtime: Option<&diapason_core::config::DiapasonConfig>,
) -> AcpRun {
    let vidaimock = RunningVidaiMock::start("trickled-stream.toml", route).expect("start tool VidaiMock fixture");
    let paths = Arc::new(Mutex::new(Vec::new()));
    let attempts = Arc::new(AtomicUsize::new(0));
    let gateway = Router::new()
        .route("/responses", post(function_remap_gateway))
        .with_state(ResponsesGatewayState {
            upstream_responses_url: vidaimock.responses_url.clone(),
            paths: Arc::clone(&paths),
            attempts: Arc::clone(&attempts),
            quota_failures: 0,
            request_times: Arc::new(Mutex::new(Vec::new())),
            client: reqwest::Client::new(),
        });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind tool gateway");
    let address = listener.local_addr().expect("tool gateway address");
    let gateway_task = tokio::spawn(async move {
        axum::serve(listener, gateway).await.expect("serve tool gateway");
    });
    let mut config = provider_config(format!("http://{address}"));
    config.supports_tools = Some(true);
    config.responses_allow_function_call_id_remap = Some(remap);

    let run =
        run_acp_prompts_with_permission_mode(config, &[prompt], Duration::from_secs(6), skip_confirmations, runtime)
            .await;
    gateway_task.abort();
    drop(gateway_task.await);

    assert_eq!(attempts.load(Ordering::SeqCst), 2, "one tool response plus one final response");
    assert_eq!(paths.lock().expect("tool paths").len(), 2);
    assert_eq!(run.stop_reasons, [acp::StopReason::EndTurn]);
    run
}

#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and the GitHub CLI on PATH"]
async fn vidaimock_acp_gh_version_reaches_dispatch_with_skip_confirmations() {
    let run = run_tool_fixture("responses-gh-version", "Report the installed GitHub CLI version", false).await;
    assert_eq!(run.permission_requests, 0, "skip mode must not ask for ordinary approval");
    assert_gh_version_reached_dispatch(&run);
}

#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and the GitHub CLI on PATH"]
async fn vidaimock_acp_gh_version_reaches_dispatch_with_ordinary_confirmations() {
    let run = run_tool_fixture_with_permission_mode(
        "responses-gh-version",
        "Report the installed GitHub CLI version",
        false,
        false,
        None,
    )
    .await;
    assert_eq!(run.permission_requests, 1, "normal mode must request ACP approval");
    assert_gh_version_reached_dispatch(&run);
}

/// An explicit runtime command denial survives both ordinary ACP approval modes.
#[rstest::rstest]
#[case::normal(false)]
#[case::skip(true)]
#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1"]
async fn vidaimock_acp_gh_version_respects_command_denial(#[case] skip: bool) {
    let mut runtime = diapason_core::config::DiapasonConfig::default();
    runtime.commands.deny_list.push("gh --version".to_owned());
    let run = run_tool_fixture_with_permission_mode(
        "responses-gh-version",
        "Report the installed GitHub CLI version",
        false,
        skip,
        Some(&runtime),
    )
    .await;
    let result = run
        .messages
        .iter()
        .find(|message| message.role == ProviderMessageRole::Tool)
        .expect("provider must receive the command denial");
    let text = result.content.as_text();
    assert!(text.contains("deny_list"), "missing command policy diagnosis: {text}");
    assert!(!text.contains("gh version "));
}

/// A required external sandbox cannot fall back to unsandboxed local execution.
#[rstest::rstest]
#[case::normal(false)]
#[case::skip(true)]
#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1"]
async fn vidaimock_acp_gh_version_respects_required_external_sandbox(#[case] skip: bool) {
    let mut runtime = diapason_core::config::DiapasonConfig::default();
    runtime.sandbox.enabled = true;
    runtime.sandbox.default_policy = diapason_config::SandboxPolicy::External;
    runtime.sandbox.external.sandbox_type = diapason_config::ExternalSandboxType::Docker;

    let run = run_tool_fixture_with_permission_mode(
        "responses-gh-version",
        "Report the installed GitHub CLI version",
        false,
        skip,
        Some(&runtime),
    )
    .await;
    assert_eq!(run.permission_requests, if skip { 0 } else { 1 });
    assert!(
        run.notifications.iter().any(|notification| matches!(
            notification,
            acp::AgentNotification::SessionNotification(notification)
                if matches!(&notification.update, acp::SessionUpdate::ToolCallUpdate(update)
                    if update.tool_call_id.0.as_ref() == "call_gh_version"
                        && update.fields.status == Some(acp::ToolCallStatus::Failed))
        )),
        "ACP must report the local command as failed"
    );
    let result = run
        .messages
        .iter()
        .find(|message| message.role == ProviderMessageRole::Tool)
        .expect("provider must receive the sandbox rejection");
    let text = result.content.as_text();
    assert!(
        text.contains("Sandbox policy 'external' is not supported by local command-session execution"),
        "missing mandatory sandbox diagnosis: {text}"
    );
    assert!(!text.contains("gh version "));
}

fn assert_gh_version_reached_dispatch(run: &AcpRun) {
    assert_eq!(super::remap::executable_tool_call_ids(&run.notifications), ["call_gh_version"]);
    let result = run
        .messages
        .iter()
        .find(|message| message.role == ProviderMessageRole::Tool)
        .expect("the provider must receive the local command result");
    assert!(
        result.content.as_text().contains("gh version "),
        "expected GitHub CLI version output, got {:?}",
        result.content
    );
}

#[tokio::test]
#[ignore = "requires pinned VidaiMock 0.3.1 and validates function-call remap physics"]
async fn vidaimock_function_id_remap_executes_only_after_terminal_completion() {
    const FINAL_CALL_ID: &str = "chatcmpl-tool-aec11d97912311ee";

    let run = run_tool_fixture("responses-function-remap", "List the workspace once", true).await;
    assert_eq!(super::remap::executable_tool_call_ids(&run.notifications), [FINAL_CALL_ID]);
    assert_eq!(visible_text(&run.notifications).matches("safe tool completed").count(), 1);
    let durable_history = serde_json::to_string(&run.messages).expect("serialize VidaiMock tool history");
    assert!(durable_history.contains(FINAL_CALL_ID));
    assert!(!durable_history.contains("call_8b72964ed25d90d0"));
}

#[path = "probes.rs"]
mod probes;
