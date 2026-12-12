//! Assembled usage for a built-in provider served by the fallback runtime.
//!
//! The custom-provider fixtures prove the projection, but a custom provider
//! gets its own runtime, whose telemetry label is the provider's own name. A
//! built-in provider is served by the shared fallback runtime, whose label is
//! `default` for every built-in provider. That is the case a regression would
//! slip through: resolving the usage profile from the runtime label would take
//! the inclusive branch, publish 21 input tokens instead of the documented 29,
//! and still pass every custom-provider assertion. This test drives a real
//! ACP prompt through the built-in Anthropic provider, pointed at a mock
//! origin, and asserts the published delta.

use super::*;

/// Model the built-in Anthropic provider is asked for.
///
/// The catalogue profile decides the input-token semantics, so the request must
/// name a model the built-in provider routes through the Messages API.
const BUILT_IN_ANTHROPIC_MODEL: &str = "claude-sonnet-5-5";

/// Assert a built-in provider publishes the exclusive prompt total.
///
/// The fallback runtime's label is `default`. If either prompt path resolved
/// the profile from that label instead of the selected provider key, the delta
/// would report 21 input tokens and no cache counts would be added back.
#[tokio::test]
async fn built_in_fallback_runtime_label_publishes_the_exclusive_prompt_total() {
    let server = MockServer::start().await;
    let requests = mount_stream(&server, ANTHROPIC_CACHE_USAGE_STREAM, "/v1/messages").await;
    let workspace = TempDir::new().expect("built-in provider usage workspace");
    let base_url = format!("{}/v1", server.uri());

    // The built-in provider reads this when no explicit base URL is configured,
    // so the request reaches the mock origin instead of the public API. It is
    // passed through the guard set because the environment lock is not
    // reentrant and the guard set already holds it for this test.
    let _guards = assembled_usage_guards_with_env([(
        diapason_config::constants::env_vars::ANTHROPIC_BASE_URL,
        std::ffi::OsString::from(&base_url),
    )])
    .await;

    let core_config =
        custom_provider_core_config(workspace.path(), "anthropic", BUILT_IN_ANTHROPIC_MODEL, "ANTHROPIC_API_KEY");
    let notifications = run_assembled_prompt(&core_config, &DiapasonConfig::default()).await;

    let updates = usage_updates(&notifications);
    assert_eq!(updates.len(), 1, "one response must publish exactly one usage delta: {updates:?}");
    let update = &updates[0];

    // 21 uncached + 5 cache-read + 3 cache-creation. The Messages wire format
    // reports `input_tokens` exclusive of the cache counts.
    assert_eq!(
        update["usage"]["inputTokens"], 29,
        "the built-in provider must publish the inclusive prompt total, not the runtime label's 21"
    );
    assert_eq!(update["usage"]["cacheReadInputTokens"], 5);
    assert_eq!(update["usage"]["cacheCreationInputTokens"], 3);
    assert_eq!(update["usage"]["outputTokens"], 8);

    let model_usage = update["modelUsage"].as_object().expect("per-model usage object");
    assert_eq!(model_usage.len(), 1, "one response names one served model: {model_usage:?}");
    let (served_model, served_usage) = model_usage.iter().next().expect("served model entry");
    assert_eq!(
        served_usage["inputTokens"], 29,
        "the per-model projection must agree with the session total for {served_model}"
    );

    assert!(!requests.lock().expect("stream request mutex").is_empty(), "the prompt must reach the mock origin");
}
