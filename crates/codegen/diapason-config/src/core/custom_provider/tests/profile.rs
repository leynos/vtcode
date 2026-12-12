//! Profile resolution tests for custom provider configuration.
use std::collections::BTreeMap;

use crate::core::custom_provider::{
    CustomProviderApiFormat, CustomProviderConfig, CustomProviderPricingConfig, CustomProviderProfileConfig,
    CustomProviderRequestPolicyConfig, ResolvedCustomProviderProfile,
};

/// Assert per-million pricing converts to per-token rates.
#[test]
fn custom_provider_pricing_converts_per_million_rates_to_per_token_rates() {
    let pricing = CustomProviderPricingConfig {
        input_per_million_usd: Some(0.13),
        output_per_million_usd: Some(0.26),
        cache_read_per_million_usd: Some(0.028),
        cache_write_per_million_usd: None,
    }
    .model_pricing()
    .expect("complete custom pricing");

    assert_eq!(pricing.input, Some(0.13 / 1_000_000.0));
    assert_eq!(pricing.output, Some(0.26 / 1_000_000.0));
    assert_eq!(pricing.cache_read, Some(0.028 / 1_000_000.0));
    assert_eq!(pricing.cache_write, None);
}

/// Assert negative or non-finite rates are rejected.
#[test]
fn custom_provider_pricing_rejects_negative_or_non_finite_rates() {
    for invalid_rate in [-0.01, f64::INFINITY, f64::NAN] {
        let pricing = CustomProviderPricingConfig {
            input_per_million_usd: Some(invalid_rate),
            ..Default::default()
        };
        assert!(pricing.validate("custom_providers[test]").is_err());
    }
}

/// Assert `effective_models` returns the `models` list when present.
#[test]
fn effective_models_uses_models_list_when_present() {
    let config = CustomProviderConfig {
        name: "atlascloud".to_string(),
        display_name: "Atlas Cloud".to_string(),
        base_url: "https://api.atlascloud.ai/v1".to_string(),
        api_key_env: "ATLASCLOUD_API_KEY".to_string(),
        model: "deepseek-ai/deepseek-v4-flash".to_string(),
        models: vec![
            "deepseek-ai/deepseek-v4-flash".to_string(),
            "deepseek-ai/deepseek-v4-pro".to_string(),
            "deepseek-ai/DeepSeek-V3-0324".to_string(),
            "qwen/qwen3.6-35b-a3b".to_string(),
            "moonshotai/kimi-k2.7-code".to_string(),
            "moonshotai/kimi-k2.6".to_string(),
            "zai-org/glm-5.2".to_string(),
            "minimaxai/minimax-m3".to_string(),
        ],
        ..CustomProviderConfig::default()
    };

    assert_eq!(
        config.effective_models(),
        vec![
            "deepseek-ai/deepseek-v4-flash".to_string(),
            "deepseek-ai/deepseek-v4-pro".to_string(),
            "deepseek-ai/DeepSeek-V3-0324".to_string(),
            "qwen/qwen3.6-35b-a3b".to_string(),
            "moonshotai/kimi-k2.7-code".to_string(),
            "moonshotai/kimi-k2.6".to_string(),
            "zai-org/glm-5.2".to_string(),
            "minimaxai/minimax-m3".to_string(),
        ]
    );
}

/// Assert `effective_models` falls back to the single `model` field.
#[test]
fn effective_models_falls_back_to_single_model_field() {
    let config = CustomProviderConfig {
        model: "gpt-5-mini".to_string(),
        ..CustomProviderConfig::default()
    };

    assert_eq!(config.effective_models(), vec!["gpt-5-mini".to_string()]);
}

/// Assert an exact model profile overrides provider defaults.
#[test]
fn resolved_profile_prefers_exact_model_key() {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "gpt-5-mini".to_string(),
        CustomProviderProfileConfig {
            api_format: CustomProviderApiFormat::OpenAIResponses,
            context_window: Some(128_000),
            supports_tools: Some(true),
            ..CustomProviderProfileConfig::default()
        },
    );

    let config = CustomProviderConfig {
        name: "mycorp".to_string(),
        display_name: "MyCorp".to_string(),
        base_url: "https://llm.example/v1".to_string(),
        api_format: CustomProviderApiFormat::OpenAIChat,
        context_window: Some(256_000),
        supports_tools: Some(true),
        supports_reasoning: Some(true),
        model: "gpt-5-mini".to_string(),
        profiles,
        ..CustomProviderConfig::default()
    };

    let resolved = config.resolved_profile("gpt-5-mini");
    assert_eq!(
        resolved,
        ResolvedCustomProviderProfile {
            api_format: Some(CustomProviderApiFormat::OpenAIResponses),
            context_window: Some(128_000),
            supports_tools: Some(true),
            supports_reasoning: Some(true),
            ..ResolvedCustomProviderProfile::default()
        }
    );
    assert!(config.profile("gpt-5").is_none());
}

/// Assert sparse profiles inherit provider defaults unless set explicitly.
#[test]
fn responses_function_call_id_remap_is_explicit_and_profile_false_overrides_provider_true() {
    let parsed: CustomProviderConfig = toml::from_str(
        r#"
name = "friendli"
display_name = "Friendli"
base_url = "https://api.friendli.ai/serverless/v1"
model = "friendli-model"
responses_allow_function_call_id_remap = true

[profiles.friendli-model]
responses_allow_function_call_id_remap = false
"#,
    )
    .expect("function-call ID remap capability should parse");

    let encoded = serde_json::to_value(&parsed).expect("custom provider config should serialize");
    assert_eq!(
        encoded.get("responses_allow_function_call_id_remap"),
        Some(&serde_json::Value::Bool(true)),
        "the provider opt-in must not be dropped"
    );
    assert_eq!(
        encoded
            .get("profiles")
            .and_then(|profiles| profiles.get("friendli-model"))
            .and_then(|profile| profile.get("responses_allow_function_call_id_remap")),
        Some(&serde_json::Value::Bool(false)),
        "an explicit model-profile false must survive and override the provider opt-in"
    );
    assert_eq!(parsed.resolved_profile("friendli-model").responses_allow_function_call_id_remap, Some(false));
    assert_eq!(
        parsed
            .resolved_profile("unprofiled-model")
            .responses_allow_function_call_id_remap,
        Some(true)
    );
}

#[test]
fn responses_function_call_id_remap_defaults_to_absent_and_disabled() {
    let parsed: CustomProviderConfig = toml::from_str(
        r#"
name = "strict"
display_name = "Strict"
base_url = "https://llm.example/v1"
model = "strict-model"
"#,
    )
    .expect("legacy custom provider config should parse");

    let encoded = serde_json::to_value(&parsed).expect("custom provider config should serialize");
    assert!(
        encoded.get("responses_allow_function_call_id_remap").is_none(),
        "the compatibility capability must remain an explicit opt-in"
    );
    assert_eq!(parsed.resolved_profile("strict-model").responses_allow_function_call_id_remap, None);
}

#[test]
fn sparse_inheritance_preserves_provider_defaults() {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "gpt-5-mini".to_string(),
        CustomProviderProfileConfig {
            supports_stream_usage: Some(false),
            supports_tools: Some(false),
            supports_reasoning_effort: Some(true),
            ..CustomProviderProfileConfig::default()
        },
    );

    let config = CustomProviderConfig {
        name: "mycorp".to_string(),
        display_name: "MyCorp".to_string(),
        base_url: "https://llm.example/v1".to_string(),
        api_format: CustomProviderApiFormat::OpenAIChat,
        context_window: Some(256_000),
        supports_tools: Some(true),
        supports_reasoning: Some(false),
        supports_vision: Some(true),
        supports_parallel_tool_calls: Some(true),
        supports_context_caching: Some(false),
        supports_stream_usage: Some(true),
        model: "gpt-5-mini".to_string(),
        profiles,
        ..CustomProviderConfig::default()
    };

    let resolved = config.resolved_profile("gpt-5-mini");
    assert_eq!(resolved.api_format, Some(CustomProviderApiFormat::OpenAIChat));
    assert_eq!(resolved.context_window, Some(256_000));
    assert_eq!((resolved.supports_tools, resolved.supports_reasoning), (Some(false), Some(false)));
    assert_eq!((resolved.supports_reasoning_effort, resolved.supports_vision), (Some(true), Some(true)));
    assert_eq!(resolved.supports_parallel_tool_calls, Some(true));
    assert_eq!((resolved.supports_responses_compaction, resolved.supports_stream_usage), (None, Some(false)));
    assert_eq!((resolved.supports_context_caching, resolved.supports_context_edits), (Some(false), None));
}

/// Assert a legacy config keeps automatic format and empty profiles.
#[test]
fn legacy_default_behaviour_retains_auto_and_empty_profiles() {
    let parsed: CustomProviderConfig = toml::from_str(
        r#"
name = "mycorp"
display_name = "MyCorp"
base_url = "https://llm.example/v1"
model = "gpt-5-mini"
"#,
    )
    .expect("legacy custom provider config should parse");

    assert_eq!(parsed.api_format, CustomProviderApiFormat::Auto);
    assert!(parsed.profiles.is_empty());
    assert_eq!(parsed.resolved_profile("gpt-5-mini"), ResolvedCustomProviderProfile::default());
    assert_eq!(parsed.rate_limit_headers, None);
    assert_eq!(parsed.request_policy, CustomProviderRequestPolicyConfig::default());
}
