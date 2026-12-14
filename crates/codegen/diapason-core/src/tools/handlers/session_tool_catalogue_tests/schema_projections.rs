//! Schema projection and deferred-loading regressions.

use super::*;

#[test]
fn neutral_projection_preserves_native_patch_shape() {
    let mut descriptor =
        ToolDescriptor::basic(tools::APPLY_PATCH.to_string(), "Apply a patch".to_string(), json!({"type":"object"}));
    descriptor.kind = ToolDescriptorKind::ApplyPatch;
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Full,
        ToolModelCapabilities { supports_apply_patch_tool: true },
    );
    assert_eq!(
        project_model_tools(vec![descriptor], config),
        vec![ToolDefinition::apply_patch("Apply a patch".to_string())]
    );
}

pub(super) fn contains_json_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(object) => object.iter().any(|(name, value)| name == key || contains_json_key(value, key)),
        Value::Array(values) => values.iter().any(|value| contains_json_key(value, key)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

#[test]
fn configured_spec_preserves_json_schema_field_names() {
    let registration = registration("schema_contract_tool")
        .with_description("schema contract")
        .with_parameter_schema(json!({
            "type": "object",
            "properties": {
                "input": {"type": "string"}
            },
            "additionalProperties": false,
            "anyOf": [
                {"required": ["input"]},
                {"required": ["patch"]}
            ]
        }));

    let catalogue = SessionToolCatalogue::rebuild_from_registrations(vec![registration]);
    let entry = &catalogue.entries()[0];
    let ToolSpec::Function(tool) = &entry.configured_spec.spec else {
        panic!("expected function tool spec");
    };

    let serialized = serde_json::to_value(&tool.parameters).expect("serialize parameters");
    assert_eq!(serialized["additionalProperties"], Value::Bool(false));
    assert!(serialized["anyOf"].is_array());
    assert!(serialized.get("additional_properties").is_none());
    assert!(serialized.get("any_of").is_none());
}

#[test]
fn compact_parameters_preserves_property_named_description() {
    let schema = RequestUserInputTool.parameter_schema().expect("request_user_input schema");

    let compacted = compact_parameters(schema, ToolDocumentationMode::Progressive);
    let description_property =
        &compacted["properties"]["questions"]["items"]["properties"]["options"]["items"]["properties"]["description"];

    assert!(description_property.is_object());
    assert_eq!(
        compacted["properties"]["questions"]["items"]["properties"]["options"]["items"]["required"],
        json!(["label", "description"])
    );
}

#[test]
fn cached_projections_preserve_schema_and_deferral_across_documentation_modes() {
    let exec_command = registration(tools::EXEC_COMMAND)
        .with_description("Run a command. Use the workspace shell safely.")
        .with_parameter_schema(json!({
            "type": "object",
            "properties": {
                "cmd": {"type": "string", "description": "Command to run."}
            },
            "required": ["cmd"]
        }));
    let mcp_tool = registration("mcp::context7::search")
        .with_catalogue_source(ToolCatalogueSource::Mcp)
        .with_llm_visibility(false)
        .with_description(
            "Search the documentation server. This description is intentionally longer than minimal mode.",
        )
        .with_parameter_schema(json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Documentation query."}
            }
        }))
        .with_aliases(["mcp__context7__search"]);
    let catalogue = SessionToolCatalogue::rebuild_from_registrations(vec![exec_command, mcp_tool]);

    for documentation_mode in [
        ToolDocumentationMode::Minimal,
        ToolDocumentationMode::Progressive,
        ToolDocumentationMode::Full,
    ] {
        let config = SessionToolsConfig::full_public(
            SessionSurface::AgentRunner,
            CapabilityLevel::CodeSearch,
            documentation_mode,
            ToolModelCapabilities::default(),
        )
        .with_tool_profile(ToolProfile::AdvancedDiapason)
        .with_deferred_tool_policy(DeferredToolPolicy::client_local(Vec::new()));

        let expected_schema = catalogue
            .entries()
            .iter()
            .filter(|entry| entry.is_visible(&config))
            .map(|entry| ToolSchemaEntry {
                name: entry.public_name.clone(),
                description: compact_tool_description(
                    entry.description.as_str(),
                    documentation_mode,
                    entry.max_description_length,
                ),
                parameters: compact_parameters(entry.parameters.clone(), documentation_mode),
            })
            .collect::<Vec<_>>();
        assert_eq!(catalogue.schema_entries(config.clone()), expected_schema);

        let visible_entries = catalogue
            .entries()
            .iter()
            .filter(|entry| entry.is_visible(&config))
            .collect::<Vec<_>>();
        let estimated_schema_tokens = expected_schema
            .iter()
            .map(|entry| serde_json::to_string(entry).expect("serialize expected schema").len() / 4)
            .sum();
        let deferable_tool_count = visible_entries
            .iter()
            .filter(|entry| should_defer_tool_loading(entry, &config))
            .count();
        let expose_tools_directly = config.deferred_tool_policy.is_client_local()
            && !catalogue_would_benefit_from_deferral(
                visible_entries
                    .iter()
                    .any(|entry| matches!(entry.source, ToolCatalogueSource::Mcp)),
                deferable_tool_count,
                estimated_schema_tokens,
            );
        let definitions = catalogue.model_tools(config.clone());
        assert_eq!(
            project_model_tools(catalogue.descriptors(config.clone(), false), config.clone()),
            definitions,
            "neutral descriptor projection must preserve client-local loading and schema mode"
        );

        for entry in visible_entries {
            let expected_deferred = should_defer_tool_loading(entry, &config) && !expose_tools_directly;
            let definition = definitions
                .iter()
                .find(|tool| tool.function_name() == entry.public_name)
                .unwrap_or_else(|| panic!("missing model definition for {}", entry.public_name));
            let actual_deferred = definition.defer_loading == Some(true);
            assert_eq!(actual_deferred, expected_deferred, "deferral changed for {}", entry.public_name);
        }

        assert_eq!(catalogue.model_tools(config.clone()), definitions);
        assert!(definitions.iter().any(|tool| tool.function_name() == tools::EXEC_COMMAND));
    }
}

#[test]
fn hosted_deferral_skips_schema_estimation_without_changing_tool_output() {
    let registrations = (0..(DIRECT_TOOL_EXPOSURE_THRESHOLD + 4))
        .map(|index| {
            ToolRegistration::new(
                format!("hosted_catalogue_tool_{index}"),
                CapabilityLevel::CodeSearch,
                false,
                |_, _| Box::pin(async { Ok(Value::Null) }),
            )
            .with_description(format!("Search the hosted catalogue for item {index}."))
            .with_parameter_schema(json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query." }
                },
                "required": ["query"]
            }))
        })
        .collect();
    let catalogue = SessionToolCatalogue::rebuild_from_registrations(registrations);
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Progressive,
        ToolModelCapabilities::default(),
    )
    .with_tool_profile(ToolProfile::AdvancedDiapason)
    .with_deferred_tool_policy(DeferredToolPolicy::openai_hosted(Vec::new()));

    let expected_schema = catalogue.schema_entries(config.clone());
    let definitions = catalogue.model_tools(config.clone());

    assert_eq!(
        project_model_tools(catalogue.descriptors(config.clone(), false), config.clone()),
        definitions,
        "neutral descriptor projection must preserve hosted deferral"
    );

    assert_eq!(definitions.len(), expected_schema.len() + 1, "hosted search must be added to the catalogue");
    assert!(definitions.iter().any(ToolDefinition::is_tool_search));
    for schema in expected_schema {
        let definition = definitions
            .iter()
            .find(|tool| tool.function_name() == schema.name)
            .unwrap_or_else(|| panic!("missing hosted definition for {}", schema.name));
        let function = definition.function.as_ref().expect("hosted catalogue function definition");
        assert_eq!(function.name, schema.name);
        assert_eq!(function.description, schema.description);
        assert_eq!(function.parameters, schema.parameters);
        assert_eq!(definition.defer_loading, Some(true));
    }

    let estimates_initialized = catalogue.visible_entry_indices(&config).into_iter().any(|index| {
        let entry = &catalogue.entries[index];
        catalogue
            .projection(index, entry, config.documentation_mode)
            .has_serialized_token_estimate()
    });
    assert!(!estimates_initialized, "hosted policies must not serialize schema-token estimates");
}

#[test]
fn eager_and_client_local_policies_still_estimate_schema_tokens_when_needed() {
    for deferred_tool_policy in [
        DeferredToolPolicy::default(),
        DeferredToolPolicy::client_local(Vec::new()),
    ] {
        let registrations = (0..(DIRECT_TOOL_EXPOSURE_THRESHOLD + 1))
            .map(|index| {
                ToolRegistration::new(
                    format!("estimated_catalogue_tool_{index}"),
                    CapabilityLevel::CodeSearch,
                    false,
                    |_, _| Box::pin(async { Ok(Value::Null) }),
                )
                .with_description(format!("Estimate this catalogue entry {index}."))
                .with_parameter_schema(json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } }
                }))
            })
            .collect();
        let catalogue = SessionToolCatalogue::rebuild_from_registrations(registrations);
        let config = SessionToolsConfig::full_public(
            SessionSurface::AgentRunner,
            CapabilityLevel::CodeSearch,
            ToolDocumentationMode::Progressive,
            ToolModelCapabilities::default(),
        )
        .with_tool_profile(ToolProfile::AdvancedDiapason)
        .with_deferred_tool_policy(deferred_tool_policy);

        let _ = catalogue.model_tools(config.clone());
        let estimates_initialized = catalogue.visible_entry_indices(&config).into_iter().any(|index| {
            let entry = &catalogue.entries[index];
            catalogue
                .projection(index, entry, config.documentation_mode)
                .has_serialized_token_estimate()
        });
        assert!(estimates_initialized, "the active policy must retain its schema-token decision");
    }
}

#[test]
fn anthropic_policy_injects_tool_search_and_defers_non_core_tools() {
    let exec_command = registration(tools::EXEC_COMMAND)
        .with_description("Run command")
        .with_parameter_schema(empty_object_schema());
    let apply_patch = registration(tools::APPLY_PATCH)
        .with_llm_visibility(false)
        .with_description("Apply patch")
        .with_parameter_schema(apply_patch_parameters())
        .with_behaviour(ToolBehaviour::apply_patch(ToolMutationModel::Mutating, false, true));
    let mcp_tool = registration("mcp::context7::search")
        .with_catalogue_source(ToolCatalogueSource::Mcp)
        .with_llm_visibility(false)
        .with_description("search docs")
        .with_parameter_schema(empty_object_schema())
        .with_aliases(["mcp__context7__search"]);

    let mut registrations = vec![exec_command, apply_patch, mcp_tool];
    for index in 0..DIRECT_TOOL_EXPOSURE_THRESHOLD {
        let name: &'static str = Box::leak(format!("mcp::context7::resolve_{index}").into_boxed_str());
        let alias = format!("mcp__context7__resolve_{index}");
        registrations.push(
            registration(name)
                .with_catalogue_source(ToolCatalogueSource::Mcp)
                .with_llm_visibility(false)
                .with_description(format!("resolve docs {index}"))
                .with_parameter_schema(empty_object_schema())
                .with_aliases([alias]),
        );
    }

    let catalogue = SessionToolCatalogue::rebuild_from_registrations(registrations);
    let definitions = catalogue.model_tools(
        SessionToolsConfig::full_public(
            SessionSurface::Interactive,
            CapabilityLevel::CodeSearch,
            ToolDocumentationMode::Full,
            ToolModelCapabilities::default(),
        )
        .with_tool_profile(ToolProfile::AdvancedDiapason)
        .with_deferred_tool_policy(DeferredToolPolicy::anthropic(ToolSearchAlgorithm::Regex, Vec::new())),
    );

    assert!(
        definitions
            .iter()
            .any(|tool| tool.tool_type == "tool_search_tool_regex_20251119"),
        "anthropic tool search should be injected when deferred tools exist"
    );
    let exec_tool = definitions
        .iter()
        .find(|tool| tool.function_name() == tools::EXEC_COMMAND)
        .expect("exec_command should be present");
    assert_eq!(exec_tool.defer_loading, None);

    let apply_patch = definitions
        .iter()
        .find(|tool| tool.function_name() == tools::APPLY_PATCH)
        .expect("apply_patch fallback should be present");
    assert_eq!(apply_patch.defer_loading, Some(true));

    let mcp_tool = definitions
        .iter()
        .find(|tool| tool.function_name() == "mcp__context7__search")
        .expect("mcp tool should be present");
    assert_eq!(mcp_tool.defer_loading, Some(true));
}

#[test]
fn neutral_descriptors_preserve_mcp_provenance_and_later_profile_discovery() {
    use crate::tools::consumer_ports::{ToolDescriptorKind, ToolDescriptorSource};

    let builtin = registration(tools::EXEC_COMMAND)
        .with_description("Run command")
        .with_parameter_schema(json!({"type":"object"}));
    let mcp = registration("mcp::context7::search")
        .with_catalogue_source(ToolCatalogueSource::Mcp)
        .with_llm_visibility(false)
        .with_description("Search documentation")
        .with_parameter_schema(json!({"type":"object","properties":{"query":{"type":"string"}}}))
        .with_aliases(["mcp__context7__search"])
        .with_server_hint("Context7 documentation server");
    let catalogue = SessionToolCatalogue::rebuild_from_registrations(vec![builtin, mcp]);
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Full,
        ToolModelCapabilities::default(),
    )
    .with_tool_profile(ToolProfile::Diapason)
    .with_deferred_tool_policy(DeferredToolPolicy::openai_hosted(Vec::new()));

    let visible = catalogue.descriptors(config.clone(), false);
    assert!(visible.iter().any(|tool| tool.name == tools::EXEC_COMMAND));
    assert!(!visible.iter().any(|tool| tool.name == "mcp__context7__search"));
    let discoverable = catalogue.descriptors(config.clone(), true);
    let mcp = discoverable
        .iter()
        .find(|tool| tool.name == "mcp__context7__search")
        .expect("profile-hidden MCP tool remains discoverable");
    assert_eq!(mcp.registration_name, "mcp::context7::search");
    assert_eq!(mcp.source, ToolDescriptorSource::Mcp);
    assert_eq!(mcp.kind, ToolDescriptorKind::Function);
    assert_eq!(mcp.namespace.as_ref().map(|ns| ns.name.as_str()), Some("context7"));
    assert!(mcp.defer_eligible);
    assert_eq!(mcp.parameters["properties"]["query"]["type"], "string");

    let selected = config.with_tool_profile(ToolProfile::AdvancedDiapason);
    let selected_descriptor = catalogue
        .descriptors(selected.clone(), false)
        .into_iter()
        .find(|tool| tool.name == mcp.name)
        .expect("explicitly selected profile exposes MCP metadata");
    let projected = catalogue
        .model_tools(selected.clone())
        .into_iter()
        .find(|tool| tool.function_name() == mcp.name)
        .expect("provider projection follows selected metadata");
    assert_eq!(
        projected.function.as_ref().map(|function| function.parameters.clone()),
        Some(selected_descriptor.parameters)
    );
    assert_eq!(projected.defer_loading, Some(true));
    assert_eq!(projected.namespace.as_ref().map(|ns| ns.name.as_str()), Some("context7"));
    #[allow(deprecated, reason = "Tests the legacy Gemini forwarding path.")]
    let gemini = catalogue
        .function_declarations(selected)
        .into_iter()
        .find(|declaration| declaration.name == mcp.name)
        .expect("Gemini projection retains selected MCP schema");
    assert_eq!(gemini.parameters, mcp.parameters);
}

#[test]
fn native_apply_patch_projection_keeps_descriptor_kind() {
    use crate::tools::consumer_ports::ToolDescriptorKind;

    let patch = registration(tools::APPLY_PATCH)
        .with_llm_visibility(false)
        .with_description("Apply a patch")
        .with_parameter_schema(apply_patch_parameters())
        .with_behaviour(ToolBehaviour::apply_patch(ToolMutationModel::Mutating, false, true));
    let catalogue = SessionToolCatalogue::rebuild_from_registrations(vec![patch]);
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        CapabilityLevel::CodeSearch,
        ToolDocumentationMode::Full,
        ToolModelCapabilities { supports_apply_patch_tool: true },
    )
    .with_tool_profile(ToolProfile::AdvancedDiapason);
    let descriptor = catalogue
        .descriptors(config.clone(), false)
        .into_iter()
        .find(|tool| tool.name == tools::APPLY_PATCH)
        .expect("native patch descriptor");
    assert_eq!(descriptor.kind, ToolDescriptorKind::ApplyPatch);
    let projected = catalogue
        .model_tools(config)
        .into_iter()
        .find(|tool| tool.function_name() == tools::APPLY_PATCH)
        .expect("native patch projection");
    assert_eq!(projected.tool_type, "apply_patch");
}
