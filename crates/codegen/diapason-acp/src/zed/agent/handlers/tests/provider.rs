//! Covers provider attempt telemetry, deadline phases, retry policy, and failure classification.
use super::*;
use crate::zed::provider_runtime::ProviderClass;
use crate::zed::types::SessionCancellation;
use agent_client_protocol::schema::v1::{InitializeRequest, NewSessionRequest};
use diapason_core::telemetry::TelemetryEvent;
use diapason_core::telemetry::perf::TestPerfRecorder;
use rstest::rstest;

/// Runs an async body under a capturing subscriber and returns the joined trace.
fn capture_trace(body: impl Future<Output = ()>) -> String {
    let capture = TraceCapture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(body);
    });
    capture.0.lock().expect("trace capture lock").join("\n")
}

mod telemetry;

/// Assert stream polling runs in the attempt span without leaking prompt data.
#[test]
fn stream_poll_runs_inside_safe_attempt_span() {
    let capture = TraceCapture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(async {
                let span = tracing::info_span!(
                    "acp_provider_stream_attempt",
                    operation = "provider_stream_attempt",
                    provider = "test-provider",
                    outcome = tracing::field::Empty,
                    status = tracing::field::Empty,
                    elapsed_ms = tracing::field::Empty,
                );
                let mut stream = futures::stream::poll_fn(|_context| {
                    tracing::info!(marker = "stream_poll", "polled provider stream");
                    std::task::Poll::Ready(Some(()))
                });
                let started_at = Instant::now();
                assert_eq!(poll_provider_stream(&mut stream, span.clone()).await, Some(()));
                record_stream_attempt(&span, started_at, "completion", None);
            });
    });

    let captured = capture.0.lock().expect("trace capture lock").join("\n");
    assert!(
        captured.contains("span=acp_provider_stream_attempt")
            && captured.contains("span=Some(\"acp_provider_stream_attempt\")")
    );
    assert!(captured.contains("marker=\"stream_poll\""));
    assert!(captured.contains("outcome=\"completion\"") && captured.contains("elapsed_ms="));
    assert!(
        !captured.contains("prompt") && !captured.contains("api_key") && !captured.contains("/home/"),
        "stream attempt traces must not leak prompts, credentials, or filesystem paths"
    );
}

#[test]
fn stream_attempt_span_records_rate_limit_status() {
    let capture = TraceCapture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let span = tracing::info_span!(
            "acp_provider_stream_attempt",
            operation = "provider_stream_attempt",
            provider_class = "custom",
            attempt = 0,
            outcome = tracing::field::Empty,
            status = tracing::field::Empty,
            elapsed_ms = tracing::field::Empty,
        );
        let error = LLMError::RateLimit {
            metadata: Some(
                LLMErrorMetadata::new(
                    "proxy-gateway",
                    Some(429),
                    Some("rate_limit_error".to_string()),
                    None,
                    None,
                    Some("7".to_string()),
                    None,
                )
                .with_retry_hint(Some(diapason_commons::llm::RetryHint::Delay(Duration::from_secs(7)))),
            ),
        };
        record_stream_attempt(
            &span,
            Instant::now(),
            "failure",
            SafeProviderProjection::from_llm_error(&error).status(),
        );
    });

    let captured = capture.0.lock().expect("trace capture lock").join("\n");
    assert!(
        captured.contains("span=acp_provider_stream_attempt")
            && captured.contains("outcome=\"failure\"")
            && captured.contains("status=429"),
        "stream attempt traces must record the provider HTTP status: {captured}"
    );
}

/// One completion path of [`cancellable_backoff`] and the span fields it must record.
#[derive(Clone, Copy)]
enum RetryWaitCase {
    Elapsed {
        delay: Duration,
        expected_delay_ms: u64,
    },
    Cancelled {
        delay: Duration,
        cancel_after: Duration,
        expected_delay_ms: u64,
    },
}

impl RetryWaitCase {
    const fn expected_outcome(self) -> &'static str {
        match self {
            Self::Elapsed { .. } => "elapsed",
            Self::Cancelled { .. } => "cancelled",
        }
    }

    const fn expected_delay_ms(self) -> u64 {
        match self {
            Self::Elapsed { expected_delay_ms, .. } | Self::Cancelled { expected_delay_ms, .. } => expected_delay_ms,
        }
    }
}

#[rstest]
#[case::elapsed(RetryWaitCase::Elapsed { delay: Duration::from_millis(1), expected_delay_ms: 1 })]
#[case::cancelled(RetryWaitCase::Cancelled {
    delay: Duration::from_secs(60),
    cancel_after: Duration::from_millis(1),
    expected_delay_ms: 60_000,
})]
fn cancellable_backoff_records_retry_wait_span(#[case] case: RetryWaitCase) {
    let captured = capture_trace(async {
        let cancellation = SessionCancellation::default();
        match case {
            RetryWaitCase::Elapsed { delay, .. } => {
                let result = cancellable_backoff(delay, &cancellation, ProviderClass::Custom).await;
                assert!(result.is_ok(), "an uncancelled retry wait should elapse");
            }
            RetryWaitCase::Cancelled { delay, cancel_after, .. } => {
                let cancel = async {
                    tokio::time::sleep(cancel_after).await;
                    cancellation.cancel();
                };
                let (result, ()) =
                    tokio::join!(cancellable_backoff(delay, &cancellation, ProviderClass::Custom), cancel);
                assert!(matches!(result, Err(ProviderCallError::Cancelled)));
            }
        }
    });

    assert!(captured.contains(&format!(
        "span=acp_retry_wait provider_class=\"custom\" retry_delay_ms={}",
        case.expected_delay_ms()
    )));
    assert!(captured.contains(&format!("outcome={:?}", case.expected_outcome())));
    assert!(captured.contains("elapsed_ms="), "retry waits must record their elapsed time");
}

#[test]
fn buffered_attempt_span_uses_bounded_provider_class() {
    let capture = TraceCapture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime should build")
            .block_on(async {
                let provider = FlakyProvider {
                    attempts: AtomicUsize::new(0),
                    network_failures: 1,
                    invalid_request: false,
                };
                let response = retry_once(&provider, &retry_runtime())
                    .await
                    .expect("transient request should recover");
                assert_eq!(response.content.as_deref(), Some("recovered"));
            });
    });

    let captured = capture.0.lock().expect("trace capture lock").join("\n");
    let span_line = captured
        .lines()
        .find(|line| line.starts_with("span=acp_provider_generate"))
        .expect("the provider generate span should be captured");
    assert!(
        span_line.contains("provider_class=\"custom\"")
            && span_line.contains("attempt=0")
            && !span_line.contains("provider=\"retry-test\""),
        "attempt spans must carry the bounded provider class and attempt index, never the raw provider name: {span_line}"
    );
    assert!(captured.contains("outcome=\"completed\""));
    assert!(captured.contains("elapsed_ms="));
}

proptest! {
    #[test]
    fn streaming_eligibility_depends_only_on_provider_support_and_stop_hooks(
        supports_streaming in any::<bool>(),
        tools_allowed in any::<bool>(),
        has_stop_hooks in any::<bool>(),
    ) {
        prop_assert_eq!(
            should_allow_streaming(supports_streaming, tools_allowed, has_stop_hooks),
            supports_streaming && !has_stop_hooks,
        );
    }

    #[test]
    fn observing_stream_output_replaces_only_the_first_token_deadline(
        first_token_secs in prop::option::of(1u64..3_601),
        idle_secs in prop::option::of(1u64..3_601),
        total_secs in prop::option::of(1u64..7_201),
        observed_after_secs in 0u64..3_601,
    ) {
        let policy = ProviderDeadlinePolicy {
            connect: None,
            first_token: first_token_secs.map(Duration::from_secs),
            stream_idle: idle_secs.map(Duration::from_secs),
            total_generation: total_secs.map(Duration::from_secs),
        };
        let started_at = Instant::now();
        let observed_at = started_at + Duration::from_secs(observed_after_secs);
        let mut tracker = StreamDeadlineTracker::new(policy, started_at);
        let original_total = tracker.total;

        tracker.observe_output_at(observed_at);

        prop_assert_eq!(tracker.first_token, None);
        prop_assert_eq!(tracker.idle, deadline_from(observed_at, policy.stream_idle));
        prop_assert_eq!(tracker.total, original_total);
    }
}

/// Runs one default buffered retry sequence against a fresh cancellation token.
async fn retry_once(
    provider: &dyn LLMProvider,
    runtime: &ProviderRequestRuntime,
) -> Result<LLMResponse, ProviderCallError> {
    let cancellation = SessionCancellation::default();
    let request = RetryRequest::new(provider, LLMRequest::default(), runtime, &cancellation);
    generate_with_retry(request).await
}

/// Assert buffered generation fails at its total-generation deadline.
#[tokio::test]
async fn buffered_generation_obeys_total_generation_timeout() {
    let result = retry_once(&PendingProvider, &timeout_runtime()).await;

    let Err(ProviderCallError::Failed(error)) = result else {
        panic!("pending generation should fail at its total deadline");
    };
    assert_eq!(error.category(), "Network error");
    assert_eq!(error.status(), None);
}

/// Assert the deadline moves from first token to idle without extending total.
#[test]
fn stream_deadline_moves_from_first_token_to_idle_without_resetting_total() {
    let policy = ProviderDeadlinePolicy {
        connect: Some(Duration::from_secs(30)),
        first_token: Some(Duration::from_secs(180)),
        stream_idle: Some(Duration::from_secs(120)),
        total_generation: Some(Duration::from_secs(600)),
    };
    let started_at = Instant::now();
    let total = deadline_from(started_at, policy.total_generation);
    let mut tracker = StreamDeadlineTracker::new(policy, started_at);

    assert_eq!(tracker.next().map(|(phase, _deadline)| phase), Some(StreamTimeoutPhase::FirstToken));
    let first_output_at = started_at + Duration::from_secs(20);
    tracker.observe_output_at(first_output_at);
    assert_eq!(tracker.next().map(|(phase, _deadline)| phase), Some(StreamTimeoutPhase::InterTokenIdle));
    assert_eq!(tracker.idle, deadline_from(first_output_at, policy.stream_idle));
    assert_eq!(tracker.total, total, "observing output must not extend the total generation deadline");
}

/// Assert a transient network failure retries once and recovers.
#[tokio::test]
async fn transient_network_failure_retries_and_recovers() {
    let provider = FlakyProvider {
        attempts: AtomicUsize::new(0),
        network_failures: 1,
        invalid_request: false,
    };

    let response = retry_once(&provider, &retry_runtime())
        .await
        .expect("transient request should recover");

    assert_eq!(response.content.as_deref(), Some("recovered"));
    assert_eq!(provider.attempts.load(Ordering::SeqCst), 2);
}

/// A post-output WebSocket error must stop the buffered ACP retry caller.
/// The provider's direct recovery test covers transport-level HTTP fallback;
/// this test proves ACP cannot resubmit the request after that failure.
struct PostOutputWebsocketFailureProvider {
    attempts: AtomicUsize,
}

#[async_trait]
impl LLMProvider for PostOutputWebsocketFailureProvider {
    fn name(&self) -> &str {
        "retry-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["test-model".to_string()]
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let _previous_attempts = self.attempts.fetch_add(1, Ordering::SeqCst);
        Err(LLMError::Provider {
            message: "Network error: Responses WebSocket closed after output began".to_string(),
            metadata: Some(LLMErrorMetadata::new(
                "OpenAI",
                None,
                Some("responses_output_started".to_string()),
                None,
                None,
                None,
                None,
            )),
        })
    }
}

#[tokio::test]
async fn buffered_post_output_websocket_failure_does_not_resubmit_request() {
    let provider = PostOutputWebsocketFailureProvider { attempts: AtomicUsize::new(0) };

    let result = retry_once(&provider, &retry_runtime()).await;

    assert!(matches!(result, Err(ProviderCallError::Failed(_))));
    assert_eq!(provider.attempts.load(Ordering::SeqCst), 1, "ACP must not resubmit after output began");
}

/// Assert persistent 502 responses exhaust the retry budget.
#[tokio::test]
async fn bad_gateway_retries_until_the_configured_budget_is_exhausted() {
    let provider = BadGatewayProvider { attempts: AtomicUsize::new(0) };

    let result = retry_once(&provider, &retry_runtime()).await;

    let Err(ProviderCallError::Failed(error)) = result else {
        panic!("persistent 502 response should exhaust the retry budget");
    };
    assert_eq!(error.category(), "Service temporarily unavailable");
    assert_eq!(error.status(), Some(502));
    assert_eq!(provider.attempts.load(Ordering::SeqCst), 3);
}

/// Assert invalid requests are not retried.
#[tokio::test]
async fn invalid_request_is_not_retried() {
    let provider = FlakyProvider {
        attempts: AtomicUsize::new(0),
        network_failures: 0,
        invalid_request: true,
    };

    let result = retry_once(&provider, &retry_runtime()).await;

    assert!(matches!(result, Err(ProviderCallError::Failed(_))));
    assert_eq!(provider.attempts.load(Ordering::SeqCst), 1);
}

mod retry_metrics;
