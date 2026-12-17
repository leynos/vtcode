//! Served-model attribution and custom-provider pricing.

use super::*;

/// Build a custom provider with the fields usage reporting reads.
fn custom_provider(
    name: &str,
    api_format: CustomProviderApiFormat,
    context_window: Option<usize>,
    pricing: CustomProviderPricingConfig,
) -> CustomProviderConfig {
    CustomProviderConfig {
        name: name.to_string(),
        display_name: name.to_string(),
        base_url: "https://llm.example/v1".to_string(),
        api_format,
        context_window,
        pricing,
        ..CustomProviderConfig::default()
    }
}

/// Declare pricing in the per-million-token units configuration uses.
fn per_million(input: f64, output: f64) -> CustomProviderPricingConfig {
    CustomProviderPricingConfig {
        input_per_million_usd: Some(input),
        output_per_million_usd: Some(output),
        cache_read_per_million_usd: None,
        cache_write_per_million_usd: None,
    }
}

/// Assert the usage profile follows the model the provider actually served.
#[test]
fn response_pricing_follows_the_model_the_provider_served() {
    let providers = vec![CustomProviderConfig {
        context_window: Some(200_000),
        pricing: per_million(3.0, 15.0),
        profiles: BTreeMap::from([(
            "served-model".to_string(),
            CustomProviderProfileConfig {
                context_window: Some(32_768),
                pricing: per_million(0.25, 1.0),
                ..CustomProviderProfileConfig::default()
            },
        )]),
        ..custom_provider("acme", CustomProviderApiFormat::OpenAIChat, None, CustomProviderPricingConfig::default())
    }];
    let response = diapason_core::llm::provider::LLMResponse {
        model: "served-model".to_string(),
        ..diapason_core::llm::provider::LLMResponse::new("session-model", "answer")
    };

    let profile = usage_profile(&providers, "acme", effective_model("session-model", &response));
    let usage = Usage {
        prompt_tokens: 1_000_000,
        completion_tokens: 1_000_000,
        ..Usage::default()
    };

    let value = resolved_notification(&usage, profile);

    assert_eq!(
        value["usage"]["contextWindow"], 32_768,
        "the window must describe the served model, not the provider's default"
    );
    let cost = value["usage"]["costUSD"].as_f64().expect("costUSD");
    assert!(
        (cost - 1.25).abs() < 1e-9,
        "1M input at $0.25/M plus 1M output at $1/M must price at $1.25, not the provider's $3/M and $15/M: got {cost}"
    );
}

/// Assert a served alias keeps the routed backend's input semantics.
///
/// A gateway can answer with a dated snapshot or alias that is not a
/// configured profile key, so looking the semantics up by the served name would
/// fall back to the provider-wide format. The request was routed through the
/// Anthropic Messages profile, whose counts exclude cache tokens from
/// `prompt_tokens`, so the published total must still include them while the
/// served name keeps its own pricing and window.
#[test]
fn served_alias_keeps_the_routed_profile_input_semantics() {
    let providers = vec![CustomProviderConfig {
        profiles: BTreeMap::from([(
            "claude-routed".to_string(),
            CustomProviderProfileConfig {
                api_format: CustomProviderApiFormat::AnthropicMessages,
                context_window: Some(200_000),
                pricing: per_million(3.0, 15.0),
                ..CustomProviderProfileConfig::default()
            },
        )]),
        ..custom_provider("acme", CustomProviderApiFormat::OpenAIChat, None, CustomProviderPricingConfig::default())
    }];

    let profile = publication_profile(&providers, "acme", "claude-routed", "claude-routed-2026-01-01");
    assert!(profile.exclusive_input, "the routed Anthropic profile decides the input semantics");

    let usage = Usage {
        prompt_tokens: 21,
        completion_tokens: 4,
        cache_read_tokens: Some(5),
        cache_creation_tokens: Some(3),
        ..Usage::default()
    };
    let value = resolved_notification(&usage, profile);

    assert_eq!(
        value["usage"]["inputTokens"], 29,
        "published input must carry cache read and creation tokens: {value}"
    );
    assert_eq!(value["usage"]["cacheReadInputTokens"], 5);
    assert_eq!(value["usage"]["cacheCreationInputTokens"], 3);

    let served = publication_profile(&providers, "acme", "claude-routed", "claude-routed");
    assert_eq!(served.context_window, Some(200_000), "served profile keeps its window");
}

/// Assert a custom provider profile drives the notification window and cost.
#[test]
fn custom_provider_profile_drives_the_notification_context_window_and_cost() {
    let providers = vec![custom_provider(
        "acme",
        CustomProviderApiFormat::AnthropicMessages,
        Some(200_000),
        per_million(3.0, 15.0),
    )];
    let profile = usage_profile(&providers, "acme", "acme-large");
    let usage = Usage {
        prompt_tokens: 1_000_000,
        completion_tokens: 1_000_000,
        ..Usage::default()
    };

    let value = resolved_notification(&usage, profile);

    assert_eq!(value["usage"]["contextWindow"], 200_000);
    let cost = value["usage"]["costUSD"].as_f64().expect("costUSD");
    assert!((cost - 18.0).abs() < 1e-9, "1M input at $3/M plus 1M output at $15/M, got {cost}");
}
