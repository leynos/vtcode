//! Tests custom-provider profile selection and per-model request controls.
use super::super::CustomProviderBackendRouter;
use crate::provider::LLMProvider;
use crate::provider::{LLMRequest, Message, SamplingOverrides};
use diapason_config::constants::models;
use diapason_config::core::{
    AnthropicConfig, CustomProviderApiFormat, CustomProviderConfig, CustomProviderProfileConfig,
};
use diapason_config::types::ReasoningEffortLevel;

fn sampling_router() -> CustomProviderBackendRouter {
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert(
        "cold-model".to_string(),
        CustomProviderProfileConfig {
            temperature: Some(0.0),
            top_p: Some(0.9),
            reasoning_effort: Some(ReasoningEffortLevel::Low),
            ..Default::default()
        },
    );

    CustomProviderBackendRouter::from_config(
        CustomProviderConfig {
            name: "sampling-test".to_string(),
            display_name: "Sampling Test".to_string(),
            base_url: "https://llm.example/v1".to_string(),
            temperature: Some(0.5),
            models: vec!["cold-model".to_string(), "warm-model".to_string()],
            profiles,
            ..Default::default()
        },
        None,
        None,
        "https://llm.example/v1".to_string(),
        None,
        None,
        None,
        None,
        None,
        None,
    )
}

#[test]
fn sampling_overrides_resolve_per_model_with_provider_defaults() {
    let router = sampling_router();

    let cold = router.sampling_overrides("cold-model");
    assert_eq!(
        cold,
        SamplingOverrides {
            temperature: Some(0.0),
            top_p: Some(0.9),
            top_k: None,
            presence_penalty: None,
            frequency_penalty: None,
            max_tokens: None,
            reasoning_effort: Some(ReasoningEffortLevel::Low),
            suppresses_sampling_with_reasoning: false,
            profile_aware: true,
        }
    );
    assert!(router.supports_reasoning_effort("cold-model"));

    // Models without a profile fall back to provider-level defaults.
    let warm = router.sampling_overrides("warm-model");
    assert_eq!(warm.temperature, Some(0.5));
    assert_eq!(warm.top_p, None);
}

#[test]
fn sampling_overrides_suppression_matrix_matches_native_semantics() {
    let profile_openai = SamplingOverrides { profile_aware: true, ..Default::default() };
    let profile_anthropic = SamplingOverrides {
        suppresses_sampling_with_reasoning: true,
        profile_aware: true,
        ..Default::default()
    };
    let builtin_default = SamplingOverrides::default();

    // Custom openai-shaped profile keeps pinned values during reasoning.
    assert!(!profile_openai.suppresses_sampling(false, true));

    // Custom anthropic-messages profile drops them.
    assert!(profile_anthropic.suppresses_sampling(false, true));
    assert!(!profile_anthropic.suppresses_sampling(false, false));

    // Built-in Anthropic/MiniMax shape suppresses only via native match;
    // built-in OpenAI shape never does through overrides alone.
    assert!(builtin_default.suppresses_sampling(true, true));
    assert!(!builtin_default.suppresses_sampling(true, false));
    assert!(!builtin_default.suppresses_sampling(false, true));

    // Level "none"/"unknown" is not active reasoning anywhere.
    assert!(!profile_anthropic.suppresses_sampling(false, false));
}

#[test]
fn turn_scoped_system_capability_follows_selected_api_profile() {
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert(
        models::anthropic::CLAUDE_FABLE_5.to_string(),
        CustomProviderProfileConfig {
            api_format: CustomProviderApiFormat::AnthropicMessages,
            ..Default::default()
        },
    );

    let router = CustomProviderBackendRouter::from_config(
        CustomProviderConfig {
            name: "profiled-transport-test".to_string(),
            display_name: "Profiled Transport Test".to_string(),
            base_url: "https://llm.example/v1".to_string(),
            model: models::anthropic::CLAUDE_FABLE_5.to_string(),
            models: vec![
                models::anthropic::CLAUDE_FABLE_5.to_string(),
                "openai-shaped".to_string(),
            ],
            profiles,
            ..Default::default()
        },
        Some("test-key".to_string()),
        None,
        "https://llm.example/v1".to_string(),
        None,
        None,
        None,
        Some(AnthropicConfig::default()),
        None,
        None,
    );

    assert!(router.supports_turn_scoped_system_messages(models::anthropic::CLAUDE_FABLE_5));
    assert!(!router.supports_turn_scoped_system_messages("openai-shaped"));
}

#[test]
fn anthropic_profile_accepts_turn_scoped_system_marker() {
    let mut profiles = std::collections::BTreeMap::new();
    profiles.insert(
        models::anthropic::CLAUDE_FABLE_5.to_string(),
        CustomProviderProfileConfig {
            api_format: CustomProviderApiFormat::AnthropicMessages,
            ..Default::default()
        },
    );
    let router = CustomProviderBackendRouter::from_config(
        CustomProviderConfig {
            name: "profiled-validation-test".to_string(),
            display_name: "Profiled Validation Test".to_string(),
            base_url: "https://llm.example/v1".to_string(),
            model: models::anthropic::CLAUDE_FABLE_5.to_string(),
            models: vec![models::anthropic::CLAUDE_FABLE_5.to_string()],
            profiles,
            ..Default::default()
        },
        Some("test-key".to_string()),
        None,
        "https://llm.example/v1".to_string(),
        None,
        None,
        None,
        Some(AnthropicConfig::default()),
        None,
        None,
    );
    let request = LLMRequest {
        model: models::anthropic::CLAUDE_FABLE_5.to_string(),
        messages: vec![Message::turn_scoped_system("visible-output notice".to_string())].into(),
        ..Default::default()
    };

    router
        .validate_request(&request)
        .expect("custom Anthropic profile should accept native marker");
}

fn capability_router(tools: bool, reasoning: bool) -> CustomProviderBackendRouter {
    let profiles = [
        (
            "shared-model".to_string(),
            CustomProviderProfileConfig {
                supports_tools: Some(tools),
                supports_reasoning: Some(reasoning),
                ..Default::default()
            },
        ),
        (
            "other-model".to_string(),
            CustomProviderProfileConfig {
                supports_tools: Some(!tools),
                supports_reasoning: Some(!reasoning),
                ..Default::default()
            },
        ),
    ]
    .into_iter()
    .collect();
    CustomProviderBackendRouter::from_config(
        CustomProviderConfig {
            name: "same-provider".to_string(),
            display_name: "Same Provider".to_string(),
            base_url: "https://llm.example/v1".to_string(),
            model: "shared-model".to_string(),
            models: vec!["shared-model".to_string(), "other-model".to_string()],
            profiles,
            ..Default::default()
        },
        None,
        None,
        "https://llm.example/v1".to_string(),
        None,
        None,
        None,
        None,
        None,
        None,
    )
}

#[rstest::rstest]
#[case(true)]
#[case(false)]
fn capability_snapshots_respect_same_name_instances_in_both_orders(#[case] first_has_tools: bool) {
    use crate::provider::get_cached_capabilities;

    let first = capability_router(first_has_tools, !first_has_tools);
    let second = capability_router(!first_has_tools, first_has_tools);
    let first_caps = get_cached_capabilities(&first, "shared-model");
    let second_caps = get_cached_capabilities(&second, "shared-model");
    assert_eq!(first_caps.provider_name, second_caps.provider_name);
    assert_eq!((first_caps.tools, first_caps.reasoning), (first_has_tools, !first_has_tools));
    assert_eq!((second_caps.tools, second_caps.reasoning), (!first_has_tools, first_has_tools));
    assert_eq!(get_cached_capabilities(&first, "shared-model").tools, first_has_tools);
}

#[test]
fn capability_snapshots_respect_concurrent_same_name_instances() {
    use crate::provider::get_cached_capabilities;
    use std::sync::{Arc, Barrier};

    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        for (tools, reasoning) in [(true, false), (false, true)] {
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                let provider = capability_router(tools, reasoning);
                barrier.wait();
                for _ in 0..32 {
                    let caps = get_cached_capabilities(&provider, "shared-model");
                    assert_eq!((caps.tools, caps.reasoning), (tools, reasoning));
                }
            });
        }
    });
}

#[test]
fn capability_snapshots_follow_reloaded_configuration_and_model_switches() {
    use crate::provider::get_cached_capabilities;

    let original = capability_router(true, false);
    let original_caps = get_cached_capabilities(&original, "shared-model");
    assert_eq!((original_caps.tools, original_caps.reasoning), (true, false));
    let switched = get_cached_capabilities(&original, "other-model");
    assert_eq!((switched.tools, switched.reasoning), (false, true));
    assert!(get_cached_capabilities(&original, "shared-model").tools);
    drop(original);

    let replacement = capability_router(false, true);
    let replacement_caps = get_cached_capabilities(&replacement, "shared-model");
    assert_eq!((replacement_caps.tools, replacement_caps.reasoning), (false, true));
    let switched = get_cached_capabilities(&replacement, "other-model");
    assert_eq!((switched.tools, switched.reasoning), (true, false));
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn capability_snapshots_follow_interleaved_profile_queries(
        first in (proptest::bool::ANY, proptest::bool::ANY),
        second in (proptest::bool::ANY, proptest::bool::ANY),
        queries in proptest::collection::vec((proptest::bool::ANY, proptest::bool::ANY), 1..32),
    ) {
        let left = capability_router(first.0, first.1);
        let right = capability_router(second.0, second.1);
        for (use_left, alternate) in queries {
            let (router, (tools, reasoning)) = if use_left { (&left, first) } else { (&right, second) };
            let model = if alternate { "other-model" } else { "shared-model" };
            let actual = crate::provider::get_cached_capabilities(router, model);
            let expected = if alternate { (!tools, !reasoning) } else { (tools, reasoning) };
            proptest::prop_assert_eq!((actual.tools, actual.reasoning), expected);
        }
    }
}
