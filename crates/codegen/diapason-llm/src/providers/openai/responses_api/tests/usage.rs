//! Usage-metric tests for Responses API response parsing.

use super::super::parse_responses_payload;
use crate::providers::shared::{parse_cache_write_tokens_from_usage, parse_cached_prompt_tokens_from_usage};
use serde_json::json;

#[test]
fn parse_responses_payload_extracts_cached_prompt_tokens_from_input_details() {
    let response = json!({
        "output": [
            {
                "type": "message",
                "content": [
                    {"type": "output_text", "text": "hello"}
                ]
            }
        ],
        "usage": {
            "input_tokens": 100,
            "output_tokens": 5,
            "total_tokens": 105,
            "input_tokens_details": {
                "cached_tokens": 42
            }
        }
    });

    let parsed = parse_responses_payload(response, "gpt-5".to_string(), true).expect("payload should parse");

    assert_eq!(parsed.usage.and_then(|usage| usage.cached_prompt_tokens), Some(42));
}

#[test]
fn parse_responses_payload_extracts_reasoning_tokens_from_output_details() {
    let response = json!({
        "output": [{
            "type": "message",
            "content": [{"type": "output_text", "text": "answer"}]
        }],
        "usage": {
            "input_tokens": 100,
            "output_tokens": 20,
            "total_tokens": 120,
            "output_tokens_details": {"reasoning_tokens": 12}
        }
    });

    let parsed = parse_responses_payload(response, "gpt-5".to_string(), false).expect("payload should parse");

    assert_eq!(parsed.usage.and_then(|usage| usage.reasoning_output_tokens), Some(12));
}

#[test]
fn parse_responses_payload_treats_missing_cached_prompt_tokens_as_normal() {
    let response = json!({
        "output": [
            {
                "type": "message",
                "content": [
                    {"type": "output_text", "text": "hello"}
                ]
            }
        ],
        "usage": {
            "input_tokens": 100,
            "output_tokens": 5,
            "total_tokens": 105
        }
    });

    let parsed = parse_responses_payload(response, "gpt-5".to_string(), true).expect("payload should parse");

    assert_eq!(parsed.usage.and_then(|usage| usage.cached_prompt_tokens), None);
}

#[test]
fn parse_cached_prompt_tokens_supports_responses_fallback_shapes() {
    assert_eq!(
        parse_cached_prompt_tokens_from_usage(&json!({"prompt_tokens_details": {"cached_tokens": 17}}), true),
        Some(17)
    );
    assert_eq!(parse_cached_prompt_tokens_from_usage(&json!({"prompt_cache_hit_tokens": 23}), true), Some(23));
    assert_eq!(parse_cached_prompt_tokens_from_usage(&json!({"cached_tokens": 29}), true), Some(29));
    assert_eq!(
        parse_cached_prompt_tokens_from_usage(&json!({"input_tokens_details": {"cached_tokens": 31}}), false),
        None
    );
}

#[test]
fn parse_responses_payload_reports_cache_write_tokens() {
    let response = json!({
        "output": [
            {
                "type": "message",
                "content": [
                    {"type": "output_text", "text": "hello"}
                ]
            }
        ],
        "usage": {
            "input_tokens": 100,
            "output_tokens": 5,
            "total_tokens": 105,
            "input_tokens_details": {
                "cached_tokens": 42,
                "cache_write_tokens": 58
            }
        }
    });

    let parsed = parse_responses_payload(response, "gpt-6-astra".to_string(), true).expect("payload should parse");
    let usage = parsed.usage.expect("usage should exist");

    assert_eq!(usage.cached_prompt_tokens, Some(42));
    assert_eq!(usage.cache_creation_tokens, Some(58));
}

#[test]
fn parse_cache_write_tokens_supports_chat_fallback_shape_and_metrics_gate() {
    assert_eq!(
        parse_cache_write_tokens_from_usage(&json!({"prompt_tokens_details": {"cache_write_tokens": 17}}), true),
        Some(17)
    );
    assert_eq!(
        parse_cache_write_tokens_from_usage(&json!({"input_tokens_details": {"cache_write_tokens": 31}}), false),
        None
    );
    assert_eq!(parse_cache_write_tokens_from_usage(&json!({"input_tokens_details": {}}), true), None);
}

#[test]
fn parse_responses_payload_prefers_responses_token_keys_over_chat_aliases() {
    let response = json!({
        "output": [{
            "type": "message",
            "content": [{"type": "output_text", "text": "answer"}]
        }],
        "usage": {
            // A proxy can echo both spellings; this wire format reports the
            // Responses names, so its counts must win over the Chat aliases.
            "prompt_tokens": 10,
            "completion_tokens": 2,
            "input_tokens": 100,
            "output_tokens": 20,
            "total_tokens": 120
        }
    });

    let parsed = parse_responses_payload(response, "gpt-5".to_string(), false).expect("payload should parse");
    let usage = parsed.usage.expect("usage expected");
    assert_eq!((usage.prompt_tokens, usage.completion_tokens, usage.total_tokens), (100, 20, 120));
}
