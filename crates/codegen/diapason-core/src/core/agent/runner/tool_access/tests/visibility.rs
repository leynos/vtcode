//! Profile discovery and policy obligations for the runner.

use super::super::resolve_registered_tool;
use super::FakeCatalogue;
#[tokio::test]
async fn profile_hidden_tool_is_discoverable_and_resolvable_without_advertisement() {
    use crate::tools::consumer_ports::ToolCatalogue;
    use crate::tools::handlers::{SessionSurface, SessionToolsConfig, ToolModelCapabilities};
    let config = SessionToolsConfig::full_public(
        SessionSurface::AgentRunner,
        crate::config::types::CapabilityLevel::CodeSearch,
        crate::config::ToolDocumentationMode::Full,
        ToolModelCapabilities { supports_apply_patch_tool: true },
    );
    let hidden = "mcp__hidden__search";
    let catalogue: &dyn ToolCatalogue = &FakeCatalogue;
    assert!(
        !catalogue
            .descriptors(config.clone())
            .await
            .iter()
            .any(|tool| tool.name == hidden)
    );
    assert!(
        catalogue
            .discoverable_descriptors(config)
            .await
            .iter()
            .any(|tool| tool.name == hidden)
    );
    assert_eq!(resolve_registered_tool(catalogue, hidden).as_deref(), Some(hidden));
}

#[test]
fn runner_name_resolution_accepts_partial_catalogue_without_registry() {
    let catalogue = FakeCatalogue;
    assert_eq!(resolve_registered_tool(&catalogue, "exec_command").as_deref(), Some("exec_command"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__healthy__search").as_deref(), Some("mcp__healthy__search"));
    assert_eq!(resolve_registered_tool(&catalogue, "mcp__stalled__search"), None);
}

use crate::permissions::ResolvedPermissionDecision as Permission;
use crate::tool_policy::ToolPolicy;

#[rstest::rstest]
#[case::ordinary_prompt(Permission::Auto, false, ToolPolicy::Prompt, ToolPolicy::Prompt)]
#[case::permission_review(Permission::Ask, false, ToolPolicy::Allow, ToolPolicy::Prompt)]
#[case::permission_denial(Permission::Deny, false, ToolPolicy::Prompt, ToolPolicy::Deny)]
#[case::registry_denial(Permission::Ask, false, ToolPolicy::Deny, ToolPolicy::Deny)]
#[case::full_auto_denial(Permission::Auto, true, ToolPolicy::Allow, ToolPolicy::Deny)]
fn policy_denials_take_precedence_over_review(
    #[case] permission: Permission,
    #[case] outside_allowlist: bool,
    #[case] policy: ToolPolicy,
    #[case] expected: ToolPolicy,
) {
    let request = super::super::RunnerPolicyRequest { name: "exec_command", permission, shell: None };
    assert_eq!(request.resolve(policy, outside_allowlist), expected);
}
