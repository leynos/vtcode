//! Regression for the runner's pre-filter schema budget.

use super::*;

#[rstest::rstest]
#[case(16, false)]
#[case(16_000, true)]
fn runner_counts_hidden_subagent_schema_before_deferral(#[case] bytes: usize, #[case] deferred: bool) {
    let catalogue = SessionToolCatalogue::rebuild_from_registrations(vec![
        registration("optional_lookup").with_description("Look up an optional resource"),
        registration(tools::SPAWN_AGENT)
            .with_description("Delegate")
            .with_parameter_schema(
                json!({"type":"object","properties":{"task":{"type":"string","enum":["x".repeat(bytes)]}}}),
            ),
    ]);
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Full,
        ToolModelCapabilities::default(),
    )
    .with_tool_profile(ToolProfile::AdvancedDiapason)
    .with_deferred_tool_policy(DeferredToolPolicy::client_local(Vec::new()));
    let mut expected = catalogue.model_tools(config.clone());
    assert!(expected.iter().any(|tool| tool.function_name() == tools::SPAWN_AGENT));
    expected.retain(|tool| !crate::subagents::is_subagent_tool(tool.function_name()));
    let actual = catalogue.model_catalogue(config, false).into_model_tools();
    assert_eq!(actual, expected);
    let lookup = actual
        .iter()
        .find(|tool| tool.function_name() == "optional_lookup")
        .expect("lookup available");
    assert_eq!(lookup.defer_loading == Some(true), deferred);
}
