//! Recheck a PermissionRequest replacement without invoking the hook again.
//! A grant for the original call cannot persist a rule for another command.

use super::{
    Arc, PermissionsConfig, ResolvedPermissionDecision, Result, RwLock, ToolPermissionCache, ToolPermissionDecision,
    ToolRegistry, Value, build_permission_request, cache_key, policy_evaluation_name, resolve_permission_decision,
};
use diapason_config::core::permissions::AgentPermissionsConfig;

pub(super) struct RewriteRules<'a> {
    pub(super) registry: &'a ToolRegistry,
    pub(super) cache: Option<&'a Arc<RwLock<ToolPermissionCache>>>,
    pub(super) state: Option<&'a Arc<RwLock<PermissionsConfig>>>,
    pub(super) config: Option<&'a PermissionsConfig>,
    pub(super) agent: Option<&'a AgentPermissionsConfig>,
}

impl RewriteRules<'_> {
    /// Only an independently allowed replacement can proceed. Ask and Auto
    /// require a separate interaction, so this pass refuses them.
    pub(super) async fn allowed(&self, name: &str, replacement: &Value) -> Result<bool> {
        let checked = self.registry.preflight_validate_call(name, replacement)?;
        let args = Some(&checked.effective_args);
        if let Some(cache) = self.cache {
            let cache = cache.read().await;
            if cache.is_denied(name) || cache.is_denied(&cache_key(name, args)) {
                return Ok(false);
            }
        }
        let policy_name = policy_evaluation_name(name, args);
        if self.registry.evaluate_tool_policy(policy_name.as_ref()).await? != ToolPermissionDecision::Allow {
            return Ok(false);
        }
        let root = self.registry.workspace_root();
        let request = build_permission_request(root, root, &checked.normalized_tool_name, args);
        if request.requires_protected_write_prompt() {
            return Ok(false);
        }
        let normalized = &checked.normalized_tool_name;
        if self.registry.shell_run_approval_reason(normalized, args).await?.is_some()
            && super::persisted_shell_approval(self.registry, normalized, args).await.is_none()
        {
            return Ok(false);
        }
        let allowed = |config| {
            resolve_permission_decision(config, self.agent, root, root, &request) == ResolvedPermissionDecision::Allow
        };
        Ok(match self.state {
            Some(state) => allowed(&*state.read().await),
            None => self.config.is_some_and(allowed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diapason_core::config::constants::tools;
    use diapason_core::tool_policy::{ToolPolicy, ToolPolicyManager};
    use serde_json::json;

    async fn registry_in(root: &std::path::Path) -> Result<ToolRegistry> {
        let manager = ToolPolicyManager::new_with_config_path(root.join("policy.json")).await?;
        Ok(ToolRegistry::new_with_custom_policy(root.to_path_buf(), manager).await)
    }

    fn patch(path: &str) -> Value {
        json!({"input": format!("*** Begin Patch\n*** Add File: {path}\n+ok\n*** End Patch\n")})
    }

    #[rstest::rstest]
    #[case::policy_prompt(tools::APPLY_PATCH, patch("notes.txt"), ToolPolicy::Prompt, false)]
    #[case::ordinary_write(tools::APPLY_PATCH, patch("notes.txt"), ToolPolicy::Allow, true)]
    #[case::protected_write(tools::APPLY_PATCH, patch(".diapason/settings.toml"), ToolPolicy::Allow, false)]
    #[case::shell_approval(
        tools::EXEC_COMMAND,
        json!({"cmd":"printf changed","sandbox_permissions":"require_escalated","justification":"test approval"}),
        ToolPolicy::Allow,
        false
    )]
    #[tokio::test]
    async fn replacement_requires_independent_approval(
        #[case] name: &str,
        #[case] args: Value,
        #[case] policy: ToolPolicy,
        #[case] expected: bool,
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let registry = registry_in(dir.path()).await?;
        registry.set_tool_policy(name, ToolPolicy::Allow).await?;
        if policy == ToolPolicy::Prompt {
            registry.set_enforce_safe_mode_prompts(true).await;
            let policy_name = policy_evaluation_name(name, Some(&args));
            assert_eq!(registry.evaluate_tool_policy(policy_name.as_ref()).await?, ToolPermissionDecision::Prompt);
        }
        let config = PermissionsConfig {
            allow: vec!["Write(*)".to_string(), "Edit(*)".to_string(), "Bash(*)".to_string()],
            ..PermissionsConfig::default()
        };
        let rules = RewriteRules {
            registry: &registry,
            state: None,
            config: Some(&config),
            cache: None,
            agent: None,
        };
        assert_eq!(rules.allowed(name, &args).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn replacement_respects_live_bash_denial_before_permission_updates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let registry = registry_in(dir.path()).await?;
        let config = PermissionsConfig {
            allow: vec!["Bash(*)".to_string()],
            ..PermissionsConfig::default()
        };
        let state = Arc::new(RwLock::new(config.clone()));
        let rules = RewriteRules {
            registry: &registry,
            state: Some(&state),
            config: Some(&config),
            cache: None,
            agent: None,
        };
        let replacement = json!({"cmd": "printf changed"});
        let policy = policy_evaluation_name(tools::EXEC_COMMAND, Some(&replacement));
        registry.set_tool_policy(policy.as_ref(), ToolPolicy::Allow).await?;
        assert!(rules.allowed(tools::EXEC_COMMAND, &replacement).await?);
        state.write().await.deny.push("Bash(printf changed*)".to_string());
        assert!(!rules.allowed(tools::EXEC_COMMAND, &replacement).await?);
        assert!(rules.allowed(tools::EXEC_COMMAND, &json!({"cmd":"printf original"})).await?);
        Ok(())
    }
}
