//! Agent-level usage attribution for custom-provider pricing and context.
//!
//! These tests drive the real [`ZedAgent::publish_lody_usage`] path with a
//! synthetic response whose `model` field is empty, so the fallback model, the
//! resolved profile, and the serialized wire notification are all exercised
//! together rather than projected in isolation. The clocked cases drive the
//! same path with a stepped publication clock, so the span's elapsed duration
//! is a function of explicit inputs rather than of the wall clock.

use super::*;
use diapason_core::llm::Usage;
use rstest::rstest;
use serde_json::Value;
use std::future::Future;
use tokio::sync::Notify;

const WIRE_PROVIDER: &str = "wire-test";

const WIRE_MODEL: &str = "wire-model";

const OTHER_MODEL: &str = "wire-other";

const FIXED_USAGE_SCOPE: &str = "829cfeeb-bc4f-4e91-b524-d69ffdf86794";

struct FixedUsageScopeSource;

impl crate::zed::agent::lody_usage::UsageScopeSource for FixedUsageScopeSource {
    fn scope_id(&self) -> String {
        FIXED_USAGE_SCOPE.to_string()
    }
}

/// Provider with provider-default pricing and context that a model profile can
/// override for `WIRE_MODEL`.
fn wire_provider() -> CustomProviderConfig {
    let mut profiles = BTreeMap::new();
    let _ = profiles.insert(
        WIRE_MODEL.to_string(),
        diapason_config::core::CustomProviderProfileConfig {
            api_format: diapason_config::core::CustomProviderApiFormat::OpenAIChat,
            context_window: Some(32_768),
            pricing: diapason_config::core::CustomProviderPricingConfig {
                input_per_million_usd: Some(0.25),
                output_per_million_usd: Some(1.00),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    CustomProviderConfig {
        name: WIRE_PROVIDER.to_string(),
        display_name: "Wire Fixture".to_string(),
        base_url: "https://wire.invalid/v1".to_string(),
        api_format: diapason_config::core::CustomProviderApiFormat::OpenAIChat,
        context_window: Some(200_000),
        pricing: diapason_config::core::CustomProviderPricingConfig {
            input_per_million_usd: Some(3.0),
            output_per_million_usd: Some(15.0),
            ..Default::default()
        },
        model: WIRE_MODEL.to_string(),
        models: vec![WIRE_MODEL.to_string()],
        profiles,
        ..Default::default()
    }
}

fn wire_core_config(workspace: &std::path::Path) -> CoreAgentConfig {
    CoreAgentConfig {
        model: WIRE_MODEL.to_string(),
        api_key: "fixture-key".to_string(),
        provider: WIRE_PROVIDER.to_string(),
        api_key_env: "WIRE_TEST_API_KEY".to_string(),
        workspace: workspace.to_path_buf(),
        verbose: false,
        quiet: false,
        theme: "test".to_string(),
        reasoning_effort: ReasoningEffortLevel::Low,
        ui_surface: UiSurfacePreference::default(),
        prompt_cache: PromptCachingConfig::default(),
        model_source: ModelSelectionSource::WorkspaceConfig,
        custom_api_keys: BTreeMap::new(),
        checkpointing_enabled: DEFAULT_CHECKPOINTS_ENABLED,
        checkpointing_storage_dir: None,
        checkpointing_max_snapshots: DEFAULT_MAX_SNAPSHOTS,
        checkpointing_max_age_days: Some(DEFAULT_MAX_AGE_DAYS),
        max_conversation_turns: 1000,
        model_behaviour: None,
        openai_chatgpt_auth: None,
    }
}

/// Wait for the agent to attach while watching for its connection task to die.
///
/// The connection future normally stays pending for the test's lifetime, so a
/// completed task means the transport failed before the client attached. The
/// deadline keeps the wait bounded if neither happens.
async fn wait_for_agent_attachment(
    agent_ready: &Notify,
    agent_task: &mut tokio::task::JoinHandle<agent_client_protocol::Result<()>>,
) {
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            () = agent_ready.notified() => (),
            result = &mut *agent_task => {
                let message = match result {
                    Ok(Ok(())) => "the agent connection exited before the client attached".to_string(),
                    Ok(Err(error)) => format!("the agent connection failed before the client attached: {error}"),
                    Err(error) => format!("the agent connection task failed before the client attached: {error}"),
                };
                panic!("{message}");
            }
        }
    })
    .await
    .expect("the agent should attach the client before the deadline");
}

/// A live ACP connection whose client forwards every agent notification.
///
/// The harness owns the process-global guards and both connection tasks, so
/// attachment signalling, notification receipt and cleanup share one path.
struct UsageConnection {
    agent: Arc<ZedAgent>,
    accumulated: std::cell::RefCell<crate::zed::agent::lody_usage::LodyPromptUsage>,
    notifications_rx: mpsc::UnboundedReceiver<acp::AgentNotification>,
    release_client: Arc<Notify>,
    client_task: tokio::task::JoinHandle<agent_client_protocol::Result<()>>,
    agent_task: tokio::task::JoinHandle<agent_client_protocol::Result<()>>,
    // Fields drop in declaration order: guards outlive the connection tasks.
    _workspace: TempDir,
    _test_lock: tokio::sync::MutexGuard<'static, ()>,
    _session_dir_guard: EnvGuard,
    _session_dir: TempDir,
    _history_test_guard: tokio::sync::MutexGuard<'static, ()>,
}

/// Configure deterministic publication inputs and the negotiated wire version.
fn configure_usage_agent(agent: &mut ZedAgent, clock_step: Option<Duration>, usage_version: Option<u8>) {
    agent.set_usage_scope_source(Arc::new(FixedUsageScopeSource));
    if let Some(step) = clock_step {
        agent.set_publication_clock(Arc::new(SteppedPublicationClock::new(step)));
    }
    if let Some(version) = usage_version {
        *agent.client_capabilities.lock().expect("client capabilities") = Some(
            serde_json::from_value(serde_json::json!({"_meta": {"lody": {"usage": {"version": version}}}}))
                .expect("negotiated client capabilities"),
        );
    }
}

/// Attach a client to a fresh wire-provider agent and wait for the handshake.
///
/// The harness future is boxed because it trips `clippy::large_futures`.
fn connect_usage_connection(
    connection_name: &'static str,
    clock_step: Option<Duration>,
    usage_version: Option<u8>,
) -> impl Future<Output = UsageConnection> {
    Box::pin(async move {
        // Provider registration and the session archive directory are process
        // globals, so these tests serialize with the other prompt/provider tests.
        let history_test_guard = lock_history_test_guard().await;
        let session_dir = TempDir::new().expect("temporary ACP session archive directory");
        let session_dir_guard = EnvGuard::set(SESSION_DIR_ENV, session_dir.path());
        let test_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;

        let workspace = TempDir::new().expect("usage profile workspace");
        let vt_config = DiapasonConfig {
            custom_providers: vec![wire_provider()],
            ..DiapasonConfig::default()
        };
        let startup = crate::zed::session::prepare_acp_agent_startup(
            &wire_core_config(workspace.path()),
            &vt_config,
            wire_launch_options(),
        )
        .await
        .expect("prepare ACP launch with the wire custom provider");
        let mut agent = crate::zed::session::create_acp_agent(startup)
            .await
            .expect("create ACP wire usage agent");
        configure_usage_agent(&mut agent, clock_step, usage_version);
        let accumulated = crate::zed::agent::lody_usage::LodyPromptUsage::new(agent.usage_scope_source.scope_id());
        let agent = Arc::new(agent);

        let (agent_channel, client_channel) = Channel::duplex();
        let (notifications_tx, notifications_rx) = mpsc::unbounded_channel();
        let agent_ready = Arc::new(Notify::new());
        let release_client = Arc::new(Notify::new());

        let agent_connection = install_handlers(Agent.builder().name(connection_name), Arc::clone(&agent))
            .connect_with(agent_channel, {
                let agent = Arc::clone(&agent);
                let agent_ready = Arc::clone(&agent_ready);
                async move |cx: ConnectionTo<Client>| {
                    agent.attach_client(crate::zed::connection::ConnectionHandle::new(cx));
                    agent_ready.notify_one();
                    std::future::pending::<agent_client_protocol::Result<()>>().await
                }
            });
        let mut agent_task = tokio::spawn(agent_connection);

        let client_connection = Client
            .builder()
            .on_receive_notification(
                async move |notification: acp::AgentNotification, _cx| {
                    drop(notifications_tx.send(notification));
                    Ok(())
                },
                on_receive_notification!(),
            )
            .connect_with(client_channel, {
                let release_client = Arc::clone(&release_client);
                async move |_cx: ConnectionTo<Agent>| {
                    release_client.notified().await;
                    Ok(())
                }
            });
        let client_task = tokio::spawn(client_connection);
        wait_for_agent_attachment(&agent_ready, &mut agent_task).await;

        UsageConnection {
            agent,
            accumulated: std::cell::RefCell::new(accumulated),
            notifications_rx,
            release_client,
            client_task,
            agent_task,
            _workspace: workspace,
            _test_lock: test_lock,
            _session_dir_guard: session_dir_guard,
            _session_dir: session_dir,
            _history_test_guard: history_test_guard,
        }
    })
}

impl UsageConnection {
    /// Publish one usage delta through the live connection.
    fn publish(&self, session_id: &str, session_model: &str, response: &LLMResponse) {
        self.agent.publish_lody_usage(
            &acp::SessionId::new(Arc::from(session_id)),
            WIRE_PROVIDER,
            session_model,
            response,
            &mut self.accumulated.borrow_mut(),
        );
    }

    /// Release the client, stop both connection tasks, and return every
    /// notification the client received. With `expect_update`, the update is
    /// awaited before release, because closing the connection first can drop it.
    async fn finish(&mut self, expect_update: bool) -> Vec<acp::AgentNotification> {
        let mut notifications = Vec::new();
        if expect_update {
            let first = tokio::time::timeout(Duration::from_secs(3), self.notifications_rx.recv())
                .await
                .expect("usage notification deadline")
                .expect("usage notification channel");
            notifications.push(first);
        }
        self.release_client.notify_one();
        tokio::time::timeout(Duration::from_secs(3), &mut self.client_task)
            .await
            .expect("usage client connection deadline")
            .expect("usage client task")
            .expect("usage client connection");
        notifications.extend(std::iter::from_fn(|| self.notifications_rx.try_recv().ok()));
        self.agent_task.abort();
        drop((&mut self.agent_task).await);
        notifications
    }
}

/// Publish one usage delta through a real ACP connection and return the
/// extension notifications the client received.
async fn published_usage_updates(session_model: &str, response: LLMResponse) -> Vec<acp::AgentNotification> {
    let mut connection = connect_usage_connection("diapason-usage-profile-test", None, None).await;
    connection.publish("session-usage-profile", session_model, &response);
    connection.finish(true).await
}

#[tokio::test]
async fn negotiated_v2_publishes_disjoint_per_response_usage() {
    let mut connection = connect_usage_connection("diapason-usage-v2-test", None, Some(2)).await;
    assert_eq!(connection.agent.lody_usage_version(), 2);
    for (model, input) in [(WIRE_MODEL, 10), (OTHER_MODEL, 20)] {
        let response = LLMResponse {
            model: model.to_string(),
            usage: Some(Usage {
                prompt_tokens: input,
                completion_tokens: 8,
                reasoning_output_tokens: Some(3),
                ..Usage::default()
            }),
            ..LLMResponse::new(model, "answer")
        };
        connection.publish("session-usage-v2", WIRE_MODEL, &response);
    }
    let mut notifications = Vec::new();
    for _ in 0..2 {
        notifications.push(
            tokio::time::timeout(Duration::from_secs(3), connection.notifications_rx.recv())
                .await
                .expect("v2 usage notification deadline")
                .expect("v2 usage notification"),
        );
    }
    notifications.extend(connection.finish(false).await);
    let updates = notifications
        .iter()
        .filter_map(|notification| match notification {
            acp::AgentNotification::ExtNotification(update)
                if update.method.as_ref() == "lody/session/usage_update" =>
            {
                serde_json::from_str::<Value>(update.params.get()).ok()
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["usage"]["inputTokens"], 10);
    assert_eq!(updates[1]["usage"]["inputTokens"], 20);
    assert_eq!(updates[0]["usage"]["outputTokens"], 5);
    assert_eq!(updates[1]["usage"]["outputTokens"], 5);
    assert_eq!(updates[1]["usage"]["reasoningOutputTokens"], 3);
    assert!(updates[1]["modelUsage"].get(WIRE_MODEL).is_none());
    assert_eq!(updates[1]["modelUsage"][OTHER_MODEL]["inputTokens"], 20);
}

/// Interval the injected usage-publication clock reports, in milliseconds.
const USAGE_CLOCK_STEP_MS: u64 = 275;

/// Client state and expected outcome for one clocked publication case.
#[derive(Clone, Copy)]
enum ClockedOutcome {
    Delivered,
    NoUsage,
}

/// Publish one usage delta with a stepped publication clock.
///
/// Returns the extension notifications the client received, if any, and the
/// captured span records. Both clock reads in the publication path come from
/// the stepped clock, so the reported `elapsed_ms` is exactly
/// `USAGE_CLOCK_STEP_MS`. The send-failure path shares the same two clock
/// reads; it is covered by `lody_usage::tests` because a duplex peer cannot be
/// made to reject a notification from this harness.
async fn clocked_publication(response: LLMResponse, outcome: ClockedOutcome) -> (Vec<acp::AgentNotification>, String) {
    let mut connection =
        connect_usage_connection("diapason-usage-clock-test", Some(Duration::from_millis(USAGE_CLOCK_STEP_MS)), None)
            .await;
    let trace = TraceCapture::default();
    {
        let _guard = tracing::subscriber::set_default(Registry::default().with(trace.clone()));
        connection.publish("session-usage-clock", WIRE_MODEL, &response);
    }

    let notifications = connection.finish(matches!(outcome, ClockedOutcome::Delivered)).await;
    let captured = trace.0.lock().expect("trace capture lock").join("\n");
    (notifications, captured)
}

/// A published delta reports the injected interval and the sent outcome.
#[tokio::test]
async fn clocked_publication_reports_the_injected_elapsed_on_success() {
    let response = LLMResponse {
        usage: Some(Usage {
            prompt_tokens: 7,
            completion_tokens: 3,
            ..Usage::default()
        }),
        ..LLMResponse::new(WIRE_MODEL, "answer")
    };

    let (notifications, captured) = clocked_publication(response, ClockedOutcome::Delivered).await;
    let update = usage_update(&notifications);

    assert_eq!(update["usage"]["inputTokens"], 7);
    assert_eq!(update["_meta"]["lody"]["usageScopeId"], FIXED_USAGE_SCOPE);
    assert!(captured.contains("outcome=\"sent\""), "the sent outcome must be recorded on the span: {captured}");
    assert!(
        captured.contains(&format!("elapsed_ms={USAGE_CLOCK_STEP_MS}")),
        "the send duration must be the injected interval, not the wall clock: {captured}"
    );
}

/// A response without usage reports the injected interval and `no_usage`.
#[tokio::test]
async fn clocked_publication_reports_the_injected_elapsed_without_usage() {
    let response = LLMResponse::new(WIRE_MODEL, "answer");

    let (notifications, captured) = clocked_publication(response, ClockedOutcome::NoUsage).await;

    assert!(notifications.is_empty(), "a response without usage publishes nothing: {notifications:?}");
    assert!(
        captured.contains("outcome=\"no_usage\""),
        "the no-usage outcome must be recorded on the span: {captured}"
    );
    assert!(
        captured.contains(&format!("elapsed_ms={USAGE_CLOCK_STEP_MS}")),
        "the no-usage duration must be the injected interval, not the wall clock: {captured}"
    );
}

fn usage_update(notifications: &[acp::AgentNotification]) -> Value {
    let updates: Vec<Value> = notifications
        .iter()
        .filter_map(|notification| match notification {
            acp::AgentNotification::ExtNotification(notification)
                if notification.method.as_ref().trim_start_matches('_')
                    == crate::zed::agent::lody_usage::LODY_SESSION_USAGE_UPDATE_METHOD.trim_start_matches('_') =>
            {
                serde_json::from_str::<Value>(notification.params.get()).ok()
            }
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 1, "one response must publish one usage delta: {updates:?}");
    updates.into_iter().next().expect("one usage delta")
}

/// The session model's profile supplies the reported context window and cost,
/// and a model absent from the profile map inherits the provider defaults.
///
/// A response whose `model` field is empty must fall back to the session model,
/// so the usage delta is keyed by the model that actually served the turn.
#[rstest]
#[case::profiled_model(
    WIRE_MODEL,
    32_768,
    0.25e-6,
    1.00e-6,
    "the model profile must win over the provider-default context window"
)]
#[case::unprofiled_model(
    OTHER_MODEL,
    200_000,
    3.0e-6,
    15.0e-6,
    "an unprofiled model must inherit the provider-default context window"
)]
#[tokio::test]
async fn session_model_selects_the_reported_profile_and_pricing(
    #[case] session_model: &str,
    #[case] expected_context_window: u64,
    #[case] input_per_token_usd: f64,
    #[case] output_per_token_usd: f64,
    #[case] context_window_message: &str,
) {
    let response = LLMResponse {
        model: String::new(),
        usage: Some(Usage {
            prompt_tokens: 13,
            completion_tokens: 5,
            ..Usage::default()
        }),
        ..LLMResponse::default()
    };

    let notifications = published_usage_updates(session_model, response).await;
    let update = usage_update(&notifications);

    assert_eq!(update["sessionId"], "session-usage-profile");
    assert_eq!(
        update["modelUsage"][session_model]["inputTokens"], 13,
        "the fallback session model must key the usage delta, not an empty model"
    );
    assert_eq!(update["usage"]["contextWindow"], expected_context_window, "{context_window_message}");
    let cost = update["usage"]["costUSD"].as_f64().expect("cost must be reported");
    let expected = 13.0 * input_per_token_usd + 5.0 * output_per_token_usd;
    assert!(
        (cost - expected).abs() < 1e-12,
        "the resolved profile must price the turn: expected {expected}, got {cost}"
    );
}
