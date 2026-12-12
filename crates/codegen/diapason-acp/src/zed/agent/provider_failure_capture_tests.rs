//! Runtime-scoped observation of private provider failures and concurrent isolation coverage.

use super::super::provider::{ProviderCallError, RetryRequest, generate_with_retry};
use super::super::tests::PROMPT_PROVIDER_TEST_LOCK;
use super::super::*;
use super::support::{MODEL, PROVIDER};
use crate::zed::{provider_runtime::ProviderRuntimeRegistry, types::SessionCancellation};
use diapason_config::core::{CustomProviderConfig, CustomProviderRequestPolicyConfig};
use std::sync::{Arc, Mutex};

/// Scoped to one provider runtime and shared only with its clones.
pub(super) struct ProviderFailureCaptureGuard {
    runtime: ProviderRequestRuntime,
    previous: Option<crate::zed::provider_runtime::ProviderFailureObserver>,
}

impl ProviderFailureCaptureGuard {
    pub(super) fn install(runtime: ProviderRequestRuntime, failures: Arc<Mutex<Vec<String>>>) -> Self {
        let observer = Arc::new(move |error: &LLMError| {
            failures.lock().expect("captured provider failures").push(error.to_string());
        });
        let previous = runtime.set_failure_observer(Some(observer));
        Self { runtime, previous }
    }
}

impl Drop for ProviderFailureCaptureGuard {
    fn drop(&mut self) {
        let _ = self.runtime.set_failure_observer(self.previous.take());
    }
}

struct ConcurrentFailureProvider {
    diagnostic: &'static str,
    barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl LLMProvider for ConcurrentFailureProvider {
    fn name(&self) -> &str {
        PROVIDER
    }

    fn supported_models(&self) -> Vec<String> {
        vec![MODEL.to_string()]
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, _request: LLMRequest) -> Result<LLMResponse, LLMError> {
        let _wait_result = tokio::time::timeout(Duration::from_secs(10), self.barrier.wait())
            .await
            .expect("both provider calls must reach the failure barrier");
        Err(LLMError::Network {
            message: self.diagnostic.to_string(),
            metadata: None,
        })
    }
}

#[tokio::test]
async fn provider_failure_capture_isolated_across_concurrent_generations() {
    let _test_lock = PROMPT_PROVIDER_TEST_LOCK.lock().await;
    let config = CustomProviderConfig {
        name: PROVIDER.to_string(),
        request_policy: CustomProviderRequestPolicyConfig { max_retries: 0, ..Default::default() },
        ..Default::default()
    };
    // Equal provider names and policies must not merge independent agents'
    // request state. Conversely, a cloned runtime must retain its capture.
    let observed_runtime = ProviderRuntimeRegistry::new(
        std::slice::from_ref(&config),
        &diapason_config::TimeoutsConfig::default(),
        Arc::new(diapason_core::metrics::MetricsCollector::new()),
    )
    .for_provider(PROVIDER);
    let unrelated_runtime = ProviderRuntimeRegistry::new(
        std::slice::from_ref(&config),
        &diapason_config::TimeoutsConfig::default(),
        Arc::new(diapason_core::metrics::MetricsCollector::new()),
    )
    .for_provider(PROVIDER);
    let failures = Arc::new(Mutex::new(Vec::new()));
    let _failure_guard = ProviderFailureCaptureGuard::install(observed_runtime.clone(), Arc::clone(&failures));
    let unrelated_failures = Arc::new(Mutex::new(Vec::new()));
    let _unrelated_guard =
        ProviderFailureCaptureGuard::install(unrelated_runtime.clone(), Arc::clone(&unrelated_failures));
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let observed_provider = ConcurrentFailureProvider {
        diagnostic: "observed-generation-failure",
        barrier: Arc::clone(&barrier),
    };
    let unrelated_provider = ConcurrentFailureProvider {
        diagnostic: "unrelated-generation-failure",
        barrier,
    };
    let cancellation = SessionCancellation::default();

    let (observed, unrelated) = tokio::join!(
        generate_with_retry(RetryRequest::new(
            &observed_provider,
            LLMRequest::default(),
            &observed_runtime,
            &cancellation
        )),
        generate_with_retry(RetryRequest::new(
            &unrelated_provider,
            LLMRequest::default(),
            &unrelated_runtime,
            &cancellation
        )),
    );

    assert_failed_generation(observed, &observed_runtime);
    assert_failed_generation(unrelated, &unrelated_runtime);
    assert_capture_isolated(&failures.lock().expect("isolated generation failures"));
    let unrelated = unrelated_failures.lock().expect("unrelated generation failures");
    assert_eq!(unrelated.len(), 1);
    assert!(unrelated[0].contains("unrelated-generation-failure"));
    assert!(!unrelated[0].contains("observed-generation-failure"));
}

fn assert_failed_generation(result: Result<LLMResponse, ProviderCallError>, runtime: &ProviderRequestRuntime) {
    assert!(matches!(result, Err(ProviderCallError::Failed(_))));
    assert_eq!(runtime.telemetry_snapshot().active_acp_requests, 0);
}

fn assert_capture_isolated(failures: &[String]) {
    assert_eq!(failures.len(), 1, "only the observed generation may enter the capture");
    assert!(failures[0].contains("observed-generation-failure"));
    assert!(!failures[0].contains("unrelated-generation-failure"));
}
