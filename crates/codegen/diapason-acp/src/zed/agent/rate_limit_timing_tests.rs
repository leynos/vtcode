//! Deterministic retry scheduling against Tokio's injected clock.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use diapason_config::core::{CustomProviderConfig, CustomProviderRequestPolicyConfig};
use diapason_core::llm::provider::LLMErrorMetadata;

use super::provider::*;
use super::tests::{PROMPT_PROVIDER_TEST_LOCK, PromptProviderFactoryGuard, build_wire_test_agent_with_providers};
use super::*;
use crate::zed::{
    provider_runtime::{ProviderClass, ProviderRuntimeRegistry},
    types::SessionCancellation,
};

#[derive(Default)]
struct RateLimitedProvider {
    attempts: Mutex<Vec<Instant>>,
}

#[async_trait]
impl LLMProvider for RateLimitedProvider {
    fn name(&self) -> &str {
        "timing"
    }
    fn supported_models(&self) -> Vec<String> {
        vec!["fixture".to_string()]
    }
    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }
    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let attempt = {
            let mut attempts = self.attempts.lock().expect("record attempt");
            let attempt = attempts.len();
            attempts.push(Instant::now());
            attempt
        };
        if attempt < 2 {
            // The adapter parses the header, so the fixture carries the typed
            // relative floor the first attempt would have produced.
            // Later failures omit the header altogether.
            let retry_after = (attempt == 0).then(|| "15".to_string());
            let retry_hint = (attempt == 0).then(|| diapason_commons::llm::RetryHint::Delay(Duration::from_secs(15)));
            return Err(LLMError::RateLimit {
                metadata: Some(
                    LLMErrorMetadata::new("timing", Some(429), None, None, None, retry_after, None)
                        .with_retry_hint(retry_hint),
                ),
            });
        }
        Ok(LLMResponse::new("fixture", "recovered"))
    }
}

#[tokio::test(start_paused = true)]
async fn buffered_acp_retries_remember_server_floor_with_injected_time() {
    let provider = RateLimitedProvider::default();
    let config = CustomProviderConfig {
        name: "timing".to_string(),
        request_policy: CustomProviderRequestPolicyConfig {
            max_retries: 2,
            retry_initial_backoff_ms: 10_000,
            retry_max_backoff_ms: 10_000,
            retry_jitter: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let runtime = ProviderRuntimeRegistry::new(
        &[config],
        &diapason_config::TimeoutsConfig::default(),
        Arc::new(diapason_core::metrics::MetricsCollector::new()),
    )
    .for_provider("timing");
    let cancellation = SessionCancellation::default();
    let request = RetryRequest::new(&provider, LLMRequest::default(), &runtime, &cancellation);
    let response = generate_with_retry(request).await.expect("retry should recover");
    assert_eq!(response.content.as_deref(), Some("recovered"));
    let attempts = provider.attempts.lock().expect("attempt times");
    assert_eq!(attempts.len(), 3);
    assert_eq!(attempts[1] - attempts[0], Duration::from_secs(15));
    assert_eq!(attempts[2] - attempts[1], Duration::from_secs(30));
    // ACP permits count active attempts even when router admission owns concurrency.
    assert_eq!(runtime.telemetry_snapshot().active_acp_requests, 0);
}

#[tokio::test(start_paused = true)]
async fn unrepresentable_backoff_remains_cancellable_without_timer_overflow() {
    let cancellation = SessionCancellation::default();
    let cancel = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancellation.cancel();
    };
    let (result, ()) = tokio::join!(cancellable_backoff(Duration::MAX, &cancellation, ProviderClass::Unknown), cancel);
    assert!(matches!(result, Err(ProviderCallError::Cancelled)));
}

const FIXED_OBSERVATION_SECONDS: u64 = 1_445_412_420;
const FIXED_RETRY_AFTER_DATE: &str = "Wed, 21 Oct 2015 07:27:01 GMT";

/// `FIXED_RETRY_AFTER_DATE` as an absolute epoch, one second after the fixed
/// observation time below.
const FIXED_RETRY_AFTER_EPOCH_SECONDS: u64 = 1_445_412_421;

fn fixed_observation_time() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(FIXED_OBSERVATION_SECONDS)
}

fn http_date_rate_limit_error(attempt_index: usize) -> LLMError {
    // The provider adapter parses a header date into a typed deadline, so the
    // fixture carries the resolved absolute instant directly: this pins the
    // scheduler's handling without making the domain parse a wire value.
    let retry_hint = (attempt_index == 0).then(|| {
        diapason_commons::llm::RetryHint::Deadline(
            SystemTime::UNIX_EPOCH + Duration::from_secs(FIXED_RETRY_AFTER_EPOCH_SECONDS),
        )
    });
    LLMError::RateLimit {
        metadata: Some(
            LLMErrorMetadata::new(
                "wire-test",
                Some(429),
                Some("rate_limit_error".to_string()),
                None,
                None,
                (attempt_index == 0).then(|| FIXED_RETRY_AFTER_DATE.to_string()),
                Some("fixture rate limit".to_string()),
            )
            .with_retry_hint(retry_hint),
        ),
    }
}

struct FixedObservationBufferedProvider {
    attempts: Mutex<Vec<Instant>>,
}

#[async_trait]
impl LLMProvider for FixedObservationBufferedProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let attempt_index = {
            let mut attempts = self.attempts.lock().expect("record buffered retry attempt");
            let attempt_index = attempts.len();
            attempts.push(Instant::now());
            attempt_index
        };
        if attempt_index < 2 {
            return Err(http_date_rate_limit_error(attempt_index));
        }
        Ok(LLMResponse::new("wire-model", "buffered recovered"))
    }
}

struct FixedObservationStreamProvider {
    attempts: Arc<Mutex<Vec<Instant>>>,
    next_attempt: AtomicUsize,
}

#[async_trait]
impl LLMProvider for FixedObservationStreamProvider {
    fn name(&self) -> &str {
        "wire-test"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["wire-model".to_string()]
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn supports_tools(&self, _model: &str) -> bool {
        false
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        Err(LLMError::InvalidRequest {
            message: "the streaming fixture must use the streaming ACP path".to_string(),
            metadata: None,
        })
    }

    async fn stream(&self, _request: LLMRequest) -> Result<LLMStream, LLMError> {
        let attempt_index = self.next_attempt.fetch_add(1, Ordering::SeqCst);
        self.attempts
            .lock()
            .expect("record streaming retry attempt")
            .push(Instant::now());
        if attempt_index < 2 {
            return Err(http_date_rate_limit_error(attempt_index));
        }

        let response = LLMResponse::new("wire-model", "stream recovered");
        Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed { response: Box::new(response) })])))
    }
}

fn fixed_observation_provider_config() -> CustomProviderConfig {
    CustomProviderConfig {
        name: "wire-test".to_string(),
        request_policy: CustomProviderRequestPolicyConfig {
            max_retries: 2,
            retry_initial_backoff_ms: 10,
            retry_max_backoff_ms: 100,
            retry_jitter: false,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn fixed_observation_runtime() -> ProviderRequestRuntime {
    ProviderRuntimeRegistry::new(
        &[fixed_observation_provider_config()],
        &diapason_config::TimeoutsConfig::default(),
        Arc::new(diapason_core::metrics::MetricsCollector::new()),
    )
    .for_provider("wire-test")
}

fn assert_http_date_then_local_backoff(attempts: &[Instant]) {
    assert_eq!(attempts.len(), 3);
    assert_eq!(attempts[1] - attempts[0], Duration::from_secs(1));
    assert_eq!(attempts[2] - attempts[1], Duration::from_millis(20));
}

#[tokio::test(start_paused = true)]
async fn buffered_acp_retry_uses_fixed_http_date_observation_and_drops_it_afterwards() {
    let provider = FixedObservationBufferedProvider { attempts: Mutex::new(Vec::new()) };
    let runtime = fixed_observation_runtime();
    let cancellation = SessionCancellation::default();
    let request = RetryRequest::new(&provider, LLMRequest::default(), &runtime, &cancellation);
    let response = generate_with_retry_with_observer(request, &fixed_observation_time)
        .await
        .expect("buffered fixed-observation retry should recover");

    assert_eq!(response.content.as_deref(), Some("buffered recovered"));
    let attempts = provider.attempts.lock().expect("buffered retry attempt times");
    assert_http_date_then_local_backoff(&attempts);
}

#[tokio::test(start_paused = true)]
async fn streaming_acp_retry_uses_fixed_http_date_observation_and_drops_it_afterwards() {
    let _test_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let attempts_for_factory = Arc::clone(&attempts);
    let _factory_guard = PromptProviderFactoryGuard::install(
        "wire-test",
        Arc::new(move || {
            Box::new(FixedObservationStreamProvider {
                attempts: Arc::clone(&attempts_for_factory),
                next_attempt: AtomicUsize::new(0),
            })
        }),
    );
    let workspace = assert_fs::TempDir::new().expect("streaming retry workspace");
    let agent =
        Arc::new(build_wire_test_agent_with_providers(workspace.path(), &[fixed_observation_provider_config()]).await);
    let session_id = agent.register_session().expect("register streaming retry session");

    let response = run_prompt_with_retry_observer(
        agent,
        PromptRequest::new(session_id, vec![acp::ContentBlock::Text(acp::TextContent::new("retry the stream"))]),
        fixed_observation_time,
        ProviderMetricSink::production(),
    )
    .await
    .expect("streaming fixed-observation retry should recover");

    assert_eq!(response.stop_reason, acp::StopReason::EndTurn);
    let attempts = attempts.lock().expect("streaming retry attempt times");
    assert_http_date_then_local_backoff(&attempts);
}
