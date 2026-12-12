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
        if self.registry.evaluate_tool_policy(policy_name.as_ref()).await? == ToolPermissionDecision::Deny {
            return Ok(false);
        }
        let root = self.registry.workspace_root();
        let request = build_permission_request(root, root, &checked.normalized_tool_name, args);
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
    use serde_json::json;

    #[tokio::test]
    async fn replacement_respects_live_bash_denial_before_permission_updates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let registry = ToolRegistry::new(dir.path().to_path_buf()).await;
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
        assert!(rules.allowed(tools::EXEC_COMMAND, &replacement).await?);
        state.write().await.deny.push("Bash(printf changed*)".to_string());
        assert!(!rules.allowed(tools::EXEC_COMMAND, &replacement).await?);
        assert!(rules.allowed(tools::EXEC_COMMAND, &json!({"cmd":"printf original"})).await?);
        Ok(())
    }
}
