//! Turn-boundary usage regressions.

use super::*;

#[rstest::rstest]
#[case::cache_only(9, 9)]
#[case::empty(0, 0)]
#[tokio::test]
async fn completed_turn_merges_cache_only_usage(#[case] cache_reads: u32, #[case] expected_cached: u64) {
    let response = LLMResponse {
        model: "test-model".to_string(),
        finish_reason: FinishReason::Stop,
        usage: Some(ProviderUsage {
            cache_read_tokens: Some(cache_reads),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut provider: Box<dyn LLMProvider> = Box::new(CompletedOnlyStreamProvider { response });
    let state = AgentSessionState::new("session".to_string(), 16, 4, 128_000);
    let mut runtime = AgentRuntime::new(state, None, None);
    runtime.state.stats.exclusive_input = Some(true);

    runtime
        .run_turn_once(
            &mut provider,
            LLMRequest {
                model: "test-model".to_string(),
                ..Default::default()
            },
            None,
        )
        .await
        .expect("cache-only turn should complete");

    assert_eq!(runtime.state.stats.total_usage.cached_input_tokens, expected_cached);
    assert_eq!(runtime.state.stats.total_usage.input_tokens, expected_cached);
}
