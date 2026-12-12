//! Regression tests for `Usage` cache-metric fallbacks and unknown-metric handling.

use super::{InputTokenSemantics, Usage};

#[test]
fn cache_helpers_fall_back_to_cached_prompt_tokens() {
    let usage = Usage {
        prompt_tokens: 1_000,
        completion_tokens: 200,
        reasoning_output_tokens: None,
        total_tokens: 1_200,
        cached_prompt_tokens: Some(600),
        cache_creation_tokens: Some(150),
        cache_read_tokens: None,
        iterations: None,
    };

    assert_eq!(usage.cache_read_tokens_or_fallback(), 600);
    assert_eq!(usage.cache_creation_tokens_or_zero(), 150);
    assert_eq!(usage.total_cache_tokens(), 750);
    assert_eq!(usage.is_cache_hit(), Some(true));
    assert_eq!(usage.is_cache_miss(), Some(false));
    assert_eq!(usage.cache_savings_ratio(), Some(0.6));
    assert_eq!(
        usage.cache_hit_rate(),
        Some(60.0),
        "the rate is cache reads over the prompt total, not over reads plus writes"
    );
}

#[test]
fn cache_hit_rate_uses_total_prompt_input_when_no_write_count_is_reported() {
    let usage = Usage {
        prompt_tokens: 100,
        completion_tokens: 20,
        reasoning_output_tokens: None,
        total_tokens: 120,
        cached_prompt_tokens: Some(30),
        cache_creation_tokens: None,
        cache_read_tokens: None,
        iterations: None,
    };

    assert_eq!(
        usage.cache_hit_rate(),
        Some(30.0),
        "30 cached of 100 prompt tokens is a 30% hit rate, not a 100% hit"
    );
}

#[test]
fn cache_hit_rate_for_exclusive_input_adds_uncached_prompt_tokens() {
    // An exclusive-input provider reports the prompt total without the cache
    // counts, so the denominator is prompt plus reads plus writes.
    let usage = Usage {
        prompt_tokens: 10,
        completion_tokens: 5,
        reasoning_output_tokens: None,
        total_tokens: 15,
        cached_prompt_tokens: Some(70),
        cache_creation_tokens: Some(30),
        cache_read_tokens: None,
        iterations: None,
    };

    assert_eq!(usage.cache_hit_rate_for(InputTokenSemantics::Exclusive), Some(70.0 / 110.0 * 100.0));
}

#[test]
fn cache_hit_rate_for_inclusive_input_uses_the_prompt_total() {
    let usage = Usage {
        prompt_tokens: 100,
        completion_tokens: 20,
        reasoning_output_tokens: None,
        total_tokens: 120,
        cached_prompt_tokens: Some(30),
        cache_creation_tokens: None,
        cache_read_tokens: None,
        iterations: None,
    };

    assert_eq!(usage.cache_hit_rate_for(InputTokenSemantics::Inclusive), Some(30.0));
}

#[test]
fn cache_helpers_preserve_unknown_without_metrics() {
    let usage = Usage {
        prompt_tokens: 1_000,
        completion_tokens: 200,
        reasoning_output_tokens: None,
        total_tokens: 1_200,
        cached_prompt_tokens: None,
        cache_creation_tokens: None,
        cache_read_tokens: None,
        iterations: None,
    };

    assert_eq!(usage.total_cache_tokens(), 0);
    assert_eq!(usage.is_cache_hit(), None);
    assert_eq!(usage.is_cache_miss(), None);
    assert_eq!(usage.cache_savings_ratio(), None);
    assert_eq!(usage.cache_hit_rate(), None);
}
