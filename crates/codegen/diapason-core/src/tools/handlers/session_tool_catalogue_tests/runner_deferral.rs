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

/// Generate distinct optional registrations without leaking names across cases.
fn generated_catalogue(
    optional_count: usize,
    schema_bytes: usize,
    has_mcp: bool,
    has_subagent: bool,
) -> SessionToolCatalogue {
    let mut registrations = vec![registration(tools::EXEC_COMMAND).with_description("Run command")];
    for index in 0..optional_count {
        let mut tool =
            ToolRegistration::new(format!("optional_lookup_{index}"), CapabilityLevel::CodeSearch, false, |_, _| {
                Box::pin(async { Ok(Value::Null) })
            })
            .with_description("Look up an optional resource");
        if index == 0 {
            tool = tool.with_parameter_schema(
                json!({"type":"object","properties":{"key":{"type":"string","enum":["x".repeat(schema_bytes)]}}}),
            );
        }
        registrations.push(tool);
    }
    if has_mcp {
        registrations.push(
            registration("mcp::fixture::search")
                .with_catalogue_source(ToolCatalogueSource::Mcp)
                .with_llm_visibility(false)
                .with_description("Search fixture resources")
                .with_aliases(["mcp__fixture__search"]),
        );
    }
    if has_subagent {
        registrations.push(registration(tools::SPAWN_AGENT).with_description("Delegate"));
    }
    SessionToolCatalogue::rebuild_from_registrations(registrations)
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    #[test]
    fn runner_and_descriptor_projections_preserve_deferral(
        advanced in proptest::bool::ANY,
        policy in 0..4_u8,
        optional_count in 13..=16_usize,
        schema_bytes in 0..=20_000_usize,
        has_mcp in proptest::bool::ANY,
        has_subagent in proptest::bool::ANY,
    ) {
        let profile = if advanced { ToolProfile::AdvancedDiapason } else { ToolProfile::Diapason };
        let policy = match policy {
            0 => DeferredToolPolicy::default(),
            1 => DeferredToolPolicy::client_local(Vec::new()),
            2 => DeferredToolPolicy::openai_hosted(Vec::new()),
            _ => DeferredToolPolicy::anthropic(ToolSearchAlgorithm::Regex, Vec::new()),
        };
        let config = SessionToolsConfig::full_public(
            SessionSurface::AgentRunner,
            CapabilityLevel::CodeSearch,
            ToolDocumentationMode::Full,
            ToolModelCapabilities::default(),
        )
        .with_tool_profile(profile)
        .with_deferred_tool_policy(policy);
        let catalogue = generated_catalogue(optional_count, schema_bytes, has_mcp, has_subagent);
        let legacy = catalogue.model_tools(config.clone());
        let descriptors = catalogue.descriptors(config.clone(), false);
        let projected = project_model_tools(descriptors, config.clone());
        proptest::prop_assert_eq!(&projected, &legacy);

        let expected_without_subagents = legacy
            .into_iter()
            .filter(|tool| !crate::subagents::is_subagent_tool(tool.function_name()))
            .collect::<Vec<_>>();
        proptest::prop_assert_eq!(
            catalogue.model_catalogue(config, false).into_model_tools(),
            expected_without_subagents
        );
    }
}

#[rstest::rstest]
#[case::one_below_count(14, 4_000, false)]
#[case::at_count(15, 4_000, true)]
#[case::above_token_budget(14, 4_001, true)]
fn client_local_projection_defers_at_the_count_and_above_the_token_budget(
    #[case] count: usize,
    #[case] estimated_tokens: usize,
    #[case] deferred: bool,
) {
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Full,
        ToolModelCapabilities::default(),
    )
    .with_tool_profile(ToolProfile::AdvancedDiapason)
    .with_deferred_tool_policy(DeferredToolPolicy::client_local(Vec::new()));
    let baseline = generated_catalogue(count, 0, false, false);
    let baseline_tokens = estimate_descriptor_tokens(&baseline.descriptors(config.clone(), false));
    // The estimator counts four serialized bytes per token. Padding one
    // schema value by full groups of four gives an exact boundary fixture.
    let catalogue = generated_catalogue(count, 4 * (estimated_tokens - baseline_tokens), false, false);
    let descriptors = catalogue.descriptors(config.clone(), false);
    assert_eq!(estimate_descriptor_tokens(&descriptors), estimated_tokens);
    assert_eq!(descriptors.iter().filter(|tool| tool.defer_eligible).count(), count);
    let runner = catalogue.model_catalogue(config.clone(), false).into_model_tools();
    assert_eq!(runner, project_model_tools(descriptors, config));
    let lookup = runner
        .iter()
        .find(|tool| tool.function_name() == "optional_lookup_0")
        .expect("lookup");
    assert_eq!(lookup.defer_loading == Some(true), deferred);
}
