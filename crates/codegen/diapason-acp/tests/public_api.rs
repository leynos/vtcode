//! Compile-time external-crate coverage for the ACP-facing public APIs.

use diapason_commons::llm::Usage;
use diapason_config::core::CustomProviderPricingConfig;
use diapason_core::config::DiapasonConfig;
use diapason_core::config::core::PromptCachingConfig;
use diapason_core::config::types::{AgentConfig, ModelSelectionSource, ReasoningEffortLevel, UiSurfacePreference};
use diapason_core::core::interfaces::AcpLaunchParams;
use diapason_core::llm::usage_cost::{
    normalized_turn_usage, normalized_turn_usage_with_input_semantics, provider_reports_exclusive_input,
};
use diapason_llm::providers::{CustomProviderAdmissionMetrics, custom_provider_admission_metrics};
use diapason_safety::audit_log::{ToolAuditInvocation, ToolAuditStatus};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[test]
fn public_types_are_usable_from_an_external_crate() {
    let agent_config = AgentConfig {
        model: "test-model".to_owned(),
        api_key: "test-key".to_owned(),
        provider: "test-provider".to_owned(),
        openai_chatgpt_auth: None,
        api_key_env: "TEST_API_KEY".to_owned(),
        workspace: PathBuf::from("."),
        verbose: false,
        quiet: false,
        theme: "default".to_owned(),
        reasoning_effort: ReasoningEffortLevel::default(),
        ui_surface: UiSurfacePreference::default(),
        prompt_cache: PromptCachingConfig::default(),
        model_source: ModelSelectionSource::default(),
        custom_api_keys: BTreeMap::new(),
        checkpointing_enabled: false,
        checkpointing_storage_dir: None,
        checkpointing_max_snapshots: 0,
        checkpointing_max_age_days: None,
        max_conversation_turns: 1,
        model_behaviour: None,
    };
    let runtime_config = DiapasonConfig::default();
    let launch_params = AcpLaunchParams::new(&agent_config, &runtime_config, None).with_skip_confirmations(true);
    assert!(launch_params.skip_confirmations);

    let invocation = ToolAuditInvocation {
        timestamp_unix_ms: 1,
        session_id: "session",
        turn_id: "turn",
        tool_call_id: "call",
        tool_name: "read_file",
        arguments: br#"{"path":"src/lib.rs"}"#,
        result: b"contents",
        duration_ms: 2,
        status: ToolAuditStatus::Success,
        model_id: Some("model"),
        reason: None,
    };
    assert_eq!(invocation.tool_call_id, "call");

    let metrics: CustomProviderAdmissionMetrics = custom_provider_admission_metrics();
    assert_eq!(metrics.queue_depth, 0);
}

/// Compile and exercise the usage and pricing APIs added by the ACP usage work.
#[test]
fn usage_and_pricing_apis_are_usable_from_an_external_crate() {
    let pricing = CustomProviderPricingConfig {
        input_per_million_usd: Some(3.0),
        output_per_million_usd: Some(15.0),
        cache_read_per_million_usd: Some(0.3),
        cache_write_per_million_usd: None,
    };
    let per_token = pricing.model_pricing().expect("complete input and output pricing");
    assert_eq!(per_token.input, Some(3.0e-6));
    assert_eq!(per_token.output, Some(15.0e-6));
    assert_eq!(per_token.cache_read, Some(0.3e-6));
    assert_eq!(per_token.cache_write, None);

    let usage = Usage {
        prompt_tokens: 13,
        completion_tokens: 5,
        reasoning_output_tokens: Some(2),
        ..Usage::default()
    };
    assert_eq!(usage.reasoning_output_tokens, Some(2));

    let normalized = normalized_turn_usage_with_input_semantics(true, &usage);
    assert_eq!(normalized.input_tokens, 13);
    assert_eq!(normalized.output_tokens, 5);

    // The legacy entry points remain callable through `usage_cost` and apply
    // the provider's own input-token semantics, so a nonzero cache count is
    // added back for an exclusive provider.
    assert!(provider_reports_exclusive_input("anthropic"));
    assert!(!provider_reports_exclusive_input("openai"));

    let legacy_usage = Usage {
        prompt_tokens: 100,
        completion_tokens: 20,
        cache_read_tokens: Some(400),
        cache_creation_tokens: Some(50),
        ..Usage::default()
    };
    let legacy = normalized_turn_usage("anthropic", &legacy_usage);
    assert_eq!(legacy.input_tokens, 550);
    assert_eq!(legacy.cached_input_tokens, 400);
    assert_eq!(legacy.cache_creation_tokens, 50);
}
