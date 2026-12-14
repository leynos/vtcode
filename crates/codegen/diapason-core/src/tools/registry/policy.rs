//! Mutable legacy policy state for registry execution admission.
//!
//! The gateway owns policy generations and reports policy faults to the private
//! admission contract; it does not replace the safety gateway.

use rustc_hash::{FxHashMap, FxHashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::constants::tools;
use crate::config::mcp::McpAllowListConfig;
use crate::tool_policy::{
    AlternativeToolPolicyConfig, ToolExecutionDecision, ToolPolicy, ToolPolicyConfig, ToolPolicyManager,
};
use crate::tools::handlers::SessionToolsConfig;
use crate::tools::names::canonical_tool_name;
use crate::tools::tool_intent::file_operation_action_is;

const ERR_POLICY_MANAGER_NOT_INITIALIZED: &str = "Tool policy manager not initialized";

#[cfg(test)]
#[derive(Clone, Default)]
pub(super) struct PolicyCatalogueTestPause {
    reached: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
}

#[cfg(test)]
impl PolicyCatalogueTestPause {
    async fn pause(&self) {
        self.reached.notify_one();
        self.resume.notified().await;
    }

    pub(super) async fn wait_until_reached(&self) {
        self.reached.notified().await;
    }

    pub(super) fn resume(&self) {
        self.resume.notify_one();
    }
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct PolicyCatalogueTestHooks {
    before_enable_lifecycle: parking_lot::Mutex<Option<PolicyCatalogueTestPause>>,
    before_disable_lifecycle: parking_lot::Mutex<Option<PolicyCatalogueTestPause>>,
    after_enable_snapshot: parking_lot::Mutex<Option<PolicyCatalogueTestPause>>,
    after_refresh_snapshot: parking_lot::Mutex<Option<PolicyCatalogueTestPause>>,
}

#[cfg(test)]
impl PolicyCatalogueTestHooks {
    pub(super) fn install_before_enable_lifecycle(&self, pause: PolicyCatalogueTestPause) {
        *self.before_enable_lifecycle.lock() = Some(pause);
    }

    pub(super) fn install_before_disable_lifecycle(&self, pause: PolicyCatalogueTestPause) {
        *self.before_disable_lifecycle.lock() = Some(pause);
    }

    pub(super) fn install_after_enable_snapshot(&self, pause: PolicyCatalogueTestPause) {
        *self.after_enable_snapshot.lock() = Some(pause);
    }

    pub(super) fn install_after_refresh_snapshot(&self, pause: PolicyCatalogueTestPause) {
        *self.after_refresh_snapshot.lock() = Some(pause);
    }

    pub(super) async fn pause_before_enable_lifecycle(&self) {
        let pause = self.before_enable_lifecycle.lock().take();
        if let Some(pause) = pause {
            pause.pause().await;
        }
    }

    pub(super) async fn pause_before_disable_lifecycle(&self) {
        let pause = self.before_disable_lifecycle.lock().take();
        if let Some(pause) = pause {
            pause.pause().await;
        }
    }

    pub(super) async fn pause_after_enable_snapshot(&self) {
        let pause = self.after_enable_snapshot.lock().take();
        if let Some(pause) = pause {
            pause.pause().await;
        }
    }

    pub(super) async fn pause_after_refresh_snapshot(&self) {
        let pause = self.after_refresh_snapshot.lock().take();
        if let Some(pause) = pause {
            pause.pause().await;
        }
    }
}

use super::ToolPermissionDecision;
use super::risk_scorer::{RiskLevel, ToolRiskContext, ToolRiskScorer, ToolSource, WorkspaceTrust};

#[derive(Default)]
pub(super) struct ToolPolicyGateway {
    tool_policy: Arc<Mutex<Option<ToolPolicyManager>>>,
    policy_generation: Arc<AtomicU64>,
    initial_policy_fault: Arc<parking_lot::Mutex<Option<super::admission::PolicyFault>>>,
    #[cfg(test)]
    manager_replacement_pause: Arc<parking_lot::Mutex<Option<PolicyCatalogueTestPause>>>,
    preapproved_tools: Arc<Mutex<FxHashMap<String, super::admission::ApprovalBinding>>>,
    full_auto_allowlist: Arc<Mutex<Option<FxHashSet<String>>>>,
    full_auto_catalogue_config: Arc<Mutex<Option<SessionToolsConfig>>>,
    full_auto_catalogue_lifecycle: Arc<Mutex<()>>,
    #[cfg(test)]
    full_auto_catalogue_test_hooks: Arc<PolicyCatalogueTestHooks>,
    #[cfg(test)]
    admission_fault: Arc<parking_lot::Mutex<Option<super::admission::PolicyFault>>>,
    enforce_safe_mode_prompts: AtomicBool,
}

impl Clone for ToolPolicyGateway {
    fn clone(&self) -> Self {
        Self {
            tool_policy: Arc::clone(&self.tool_policy),
            policy_generation: Arc::clone(&self.policy_generation),
            initial_policy_fault: Arc::clone(&self.initial_policy_fault),
            #[cfg(test)]
            manager_replacement_pause: Arc::clone(&self.manager_replacement_pause),
            preapproved_tools: Arc::clone(&self.preapproved_tools),
            full_auto_allowlist: self.full_auto_allowlist.clone(),
            full_auto_catalogue_config: self.full_auto_catalogue_config.clone(),
            full_auto_catalogue_lifecycle: Arc::clone(&self.full_auto_catalogue_lifecycle),
            #[cfg(test)]
            full_auto_catalogue_test_hooks: Arc::clone(&self.full_auto_catalogue_test_hooks),
            #[cfg(test)]
            admission_fault: Arc::clone(&self.admission_fault),
            enforce_safe_mode_prompts: AtomicBool::new(self.enforce_safe_mode_prompts.load(Ordering::Relaxed)),
        }
    }
}

impl ToolPolicyGateway {
    fn from_policy_manager(tool_policy: Option<ToolPolicyManager>) -> Self {
        Self {
            policy_generation: Arc::new(AtomicU64::new(u64::from(tool_policy.is_some()))),
            initial_policy_fault: Arc::new(parking_lot::Mutex::new(None)),
            tool_policy: Arc::new(Mutex::new(tool_policy)),
            #[cfg(test)]
            manager_replacement_pause: Arc::new(parking_lot::Mutex::new(None)),
            preapproved_tools: Arc::new(Mutex::new(FxHashMap::default())),
            full_auto_allowlist: Arc::new(Mutex::new(None)),
            full_auto_catalogue_config: Arc::new(Mutex::new(None)),
            full_auto_catalogue_lifecycle: Arc::new(Mutex::new(())),
            #[cfg(test)]
            full_auto_catalogue_test_hooks: Arc::new(PolicyCatalogueTestHooks::default()),
            #[cfg(test)]
            admission_fault: Arc::new(parking_lot::Mutex::new(None)),
            enforce_safe_mode_prompts: AtomicBool::new(false),
        }
    }

    pub async fn new(workspace_root: &Path) -> Self {
        // Capture malformed on-disk policy before the legacy manager's
        // backup-and-reset recovery can replace it with permissive defaults.
        let config_path = workspace_root
            .join(diapason_commons::workspace_dir_name())
            .join("tool-policy.json");
        let mut initial_fault = policy_file_fault(&config_path);
        let tool_policy = match ToolPolicyManager::new_with_workspace(workspace_root).await {
            Ok(manager) => Some(manager),
            Err(err) => {
                tracing::warn!(%err, "Failed to initialize tool policy manager");
                initial_fault.get_or_insert(super::admission::PolicyFault::Load);
                None
            }
        };

        let gateway = Self::from_policy_manager(tool_policy);
        *gateway.initial_policy_fault.lock() = initial_fault;
        gateway
    }

    /// Build a gateway for metadata-only registries without creating policy files.
    pub(super) fn without_persistence() -> Self {
        Self::from_policy_manager(None)
    }

    pub fn with_policy_manager(manager: ToolPolicyManager) -> Self {
        Self::from_policy_manager(Some(manager))
    }

    pub fn set_enforce_safe_mode_prompts(&self, enabled: bool) {
        if self.enforce_safe_mode_prompts.swap(enabled, Ordering::AcqRel) != enabled {
            self.note_policy_change();
        }
    }

    fn requires_safe_mode_prompt(&self, safe_mode_prompt: bool) -> bool {
        self.enforce_safe_mode_prompts.load(Ordering::Relaxed) && safe_mode_prompt
    }

    pub async fn has_policy_manager(&self) -> bool {
        self.tool_policy.lock().await.is_some()
    }

    pub async fn sync_available_tools(&self, mut available: Vec<String>, mcp_keys: &[String]) {
        available.extend(mcp_keys.iter().cloned());
        available.sort();
        available.dedup();

        if let Some(ref mut policy) = *self.tool_policy.lock().await
            && let Err(err) = policy.update_available_tools(available).await
        {
            tracing::warn!(%err, "Failed to update tool policies");
        }
    }

    pub async fn apply_policy_constraints(&self, name: &str, args: &Value) -> Result<Value> {
        let mut args = args.clone();
        let canonical = canonical_tool_name(name);
        let normalized = canonical;
        let file_operation_read = normalized == tools::UNIFIED_FILE && file_operation_action_is(&args, "read");

        if let Some(constraints) = self
            .tool_policy
            .lock()
            .await
            .as_ref()
            .and_then(|tp| tp.get_constraints(normalized))
            .cloned()
        {
            let obj = args
                .as_object_mut()
                .ok_or_else(|| anyhow!("Error: tool arguments must be an object"))?;

            if let Some(fmt) = constraints.default_response_format {
                obj.entry("response_format").or_insert(json!(fmt));
            }

            if let Some(allowed) = constraints.allowed_modes
                && let Some(mode) = obj.get("mode").and_then(|v| v.as_str())
                && !allowed.iter().any(|m| m == mode)
            {
                return Err(anyhow!(
                    "Mode '{}' not allowed by policy for '{}'. Allowed: {}",
                    mode,
                    normalized,
                    allowed.join(", ")
                ));
            }

            match normalized {
                n if n == tools::CODE_SEARCH => {
                    let valid_cap = constraints.max_results_per_call.filter(|cap| (1..=100).contains(cap));
                    match (obj.get("max_results"), valid_cap) {
                        (None, cap) => {
                            obj.insert("max_results".to_string(), json!(cap.map_or(20, |cap| 20.min(cap))));
                        }
                        (Some(value), Some(cap)) if value.as_u64().is_some_and(|value| value > cap as u64) => {
                            obj.insert("max_results".to_string(), json!(cap));
                        }
                        (Some(_), _) => {}
                    }
                }
                n if n == tools::READ_FILE || file_operation_read => {
                    if let Some(cap) = constraints.max_bytes_per_read {
                        let requested = obj.get("max_bytes").and_then(|v| v.as_u64()).unwrap_or(cap as u64) as usize;
                        if requested > cap {
                            obj.insert("max_bytes".to_string(), json!(cap));
                            obj.insert(
                                "_policy_note".to_string(),
                                json!(format!("Capped max_bytes to {} by policy", cap)),
                            );
                        }
                    }
                }

                _ => {}
            }
        }

        Ok(args)
    }

    pub async fn policy_manager(&self) -> Option<ToolPolicyManager> {
        self.tool_policy.lock().await.clone()
    }

    pub async fn set_policy_manager(&self, manager: ToolPolicyManager) {
        // Revision capture takes this same lock. Publish the replacement,
        // startup-fault reset and generation before releasing it.
        let mut published = self.tool_policy.lock().await;
        *published = Some(manager);
        #[cfg(test)]
        {
            let pause = self.manager_replacement_pause.lock().take();
            if let Some(pause) = pause {
                pause.pause().await;
            }
        }
        *self.initial_policy_fault.lock() = None;
        self.note_policy_change();
    }

    /// Zero means no revision can be established; callers must recheck the gateway.
    #[cfg(test)]
    pub(super) fn inject_admission_fault(&self, fault: Option<super::admission::PolicyFault>) {
        *self.admission_fault.lock() = fault;
    }

    pub(super) fn note_policy_change(&self) {
        self.policy_generation.fetch_add(1, Ordering::AcqRel);
    }

    fn policy_generation(&self) -> Option<u64> {
        match self.policy_generation.load(Ordering::Acquire) {
            0 => None,
            generation => Some(generation),
        }
    }

    pub async fn set_tool_policy(&self, tool_name: &str, policy: ToolPolicy) -> Result<()> {
        let canonical = canonical_tool_name(tool_name);
        if let Some(ref mut manager) = *self.tool_policy.lock().await {
            let result = manager.set_policy(canonical, policy).await;
            if result.is_ok() {
                self.policy_generation.fetch_add(1, Ordering::AcqRel);
            }
            result
        } else {
            Err(anyhow!(ERR_POLICY_MANAGER_NOT_INITIALIZED))
        }
    }

    pub async fn add_approval_cache_key(&self, approval_key: &str) -> Result<()> {
        if let Some(ref mut manager) = *self.tool_policy.lock().await {
            // Remembering a positive grant cannot revoke an outstanding
            // decision. It changes future prompts only. Policy replacement
            // and changes to enforcement still invalidate captured evidence.
            manager.add_approval_cache_key_with_segments(approval_key).await
        } else {
            Err(anyhow!(ERR_POLICY_MANAGER_NOT_INITIALIZED))
        }
    }

    pub async fn add_approval_cache_prefix(&self, prefix_entry: &str) -> Result<()> {
        if let Some(ref mut manager) = *self.tool_policy.lock().await {
            // Remembering a positive grant cannot revoke an outstanding
            // decision. It changes future prompts only. Policy replacement
            // and changes to enforcement still invalidate captured evidence.
            manager.add_approval_cache_prefix(prefix_entry).await
        } else {
            Err(anyhow!(ERR_POLICY_MANAGER_NOT_INITIALIZED))
        }
    }

    pub async fn has_approval_cache_key(&self, approval_key: &str) -> bool {
        self.tool_policy
            .lock()
            .await
            .as_ref()
            .is_some_and(|manager| manager.has_approval_cache_key(approval_key))
    }

    pub async fn matching_shell_approval_prefix(
        &self,
        command_words: &[String],
        scope_signature: &str,
    ) -> Option<String> {
        self.tool_policy
            .lock()
            .await
            .as_ref()
            .and_then(|manager| manager.matching_shell_approval_prefix(command_words, scope_signature))
    }

    pub async fn get_tool_policy(&self, tool_name: &str) -> ToolPolicy {
        let canonical = canonical_tool_name(tool_name);
        self.tool_policy
            .lock()
            .await
            .as_ref()
            .map(|tp| tp.get_policy(canonical))
            .unwrap_or(ToolPolicy::Allow)
    }

    pub async fn print_policy_status(&self) {
        if let Some(tp) = self.tool_policy.lock().await.as_ref() {
            tp.print_status();
        } else {
            tracing::warn!("{}", ERR_POLICY_MANAGER_NOT_INITIALIZED);
        }
    }

    pub async fn enable_full_auto_permission(
        &self,
        allowed_tools: &[String],
        available_tools: &[String],
        session_tools_config: SessionToolsConfig,
    ) {
        let mut normalized: FxHashSet<String> = FxHashSet::default();
        let wildcard = allowed_tools.iter().any(|tool| tool.trim() == tools::WILDCARD_ALL);
        if wildcard {
            for tool in available_tools {
                let canonical = canonical_tool_name(tool);
                normalized.insert(canonical.to_owned());
            }
        } else {
            for tool in allowed_tools {
                let trimmed = tool.trim();
                if !trimmed.is_empty() {
                    let canonical = canonical_tool_name(trimmed);
                    normalized.insert(canonical.to_owned());
                }
            }
        }

        let mut allowlist = self.full_auto_allowlist.lock().await;
        if allowlist.as_ref() != Some(&normalized) {
            *allowlist = Some(normalized);
            self.note_policy_change();
        }
        *self.full_auto_catalogue_config.lock().await = wildcard.then_some(session_tools_config);
    }

    pub async fn disable_full_auto_permission(&self) {
        let mut allowlist = self.full_auto_allowlist.lock().await;
        if allowlist.take().is_some() {
            self.note_policy_change();
        }
        *self.full_auto_catalogue_config.lock().await = None;
    }

    pub async fn full_auto_catalogue_config(&self) -> Option<SessionToolsConfig> {
        self.full_auto_catalogue_config.lock().await.clone()
    }

    pub fn full_auto_catalogue_lifecycle(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.full_auto_catalogue_lifecycle)
    }

    pub(crate) fn tool_policy_arc(&self) -> Arc<Mutex<Option<ToolPolicyManager>>> {
        Arc::clone(&self.tool_policy)
    }

    #[cfg(test)]
    pub(super) fn full_auto_catalogue_test_hooks(&self) -> Arc<PolicyCatalogueTestHooks> {
        Arc::clone(&self.full_auto_catalogue_test_hooks)
    }

    pub async fn refresh_full_auto_catalogue(
        &self,
        session_tools_config: &SessionToolsConfig,
        available_tools: &[String],
    ) {
        let mut allowlist = self.full_auto_allowlist.lock().await;
        if self.full_auto_catalogue_config.lock().await.as_ref() != Some(session_tools_config) {
            return;
        }
        let refreshed = available_tools
            .iter()
            .map(|tool| canonical_tool_name(tool).to_owned())
            .collect();
        if allowlist.as_ref() != Some(&refreshed) {
            *allowlist = Some(refreshed);
            self.note_policy_change();
        }
    }

    pub async fn current_full_auto_allowlist(&self) -> Option<Vec<String>> {
        self.full_auto_allowlist.lock().await.as_ref().map(|set| {
            let mut items: Vec<String> = set.iter().cloned().collect();
            items.sort();
            items
        })
    }

    pub async fn is_allowed_in_full_auto(&self, name: &str) -> bool {
        let canonical = canonical_tool_name(name);
        self.full_auto_allowlist
            .lock()
            .await
            .as_ref()
            .map(|allowlist| allowlist.contains(canonical))
            .unwrap_or(true)
    }

    pub async fn is_denied_in_full_auto(&self, name: &str) -> bool {
        let allowlist = self.full_auto_allowlist.lock().await;
        if let Some(allowlist) = &*allowlist {
            let canonical = canonical_tool_name(name);
            !allowlist.contains(canonical)
        } else {
            false
        }
    }

    pub async fn evaluate_tool_policy(
        &self,
        name: &str,
        safe_mode_prompt: bool,
        promoted_from: &mut Option<u64>,
    ) -> Result<ToolPermissionDecision> {
        let canonical = canonical_tool_name(name);
        let normalized = canonical;

        if self.requires_safe_mode_prompt(safe_mode_prompt) {
            tracing::debug!("Tool '{}' requires prompt in safe mode (tools_policy)", normalized);
            return Ok(ToolPermissionDecision::Prompt);
        }

        let allowlist = self.full_auto_allowlist.lock().await;
        let has_allowlist = allowlist.is_some();
        if let Some(allowlist) = &*allowlist
            && !allowlist.contains(normalized)
        {
            return Ok(ToolPermissionDecision::Deny);
        }
        drop(allowlist);

        if has_allowlist {
            if let Some(policy_manager) = self.tool_policy.lock().await.as_mut() {
                match policy_manager.get_policy(normalized) {
                    ToolPolicy::Deny => return Ok(ToolPermissionDecision::Deny),
                    ToolPolicy::Allow => {
                        return Ok(ToolPermissionDecision::Allow);
                    }
                    ToolPolicy::Prompt => {
                        return Ok(ToolPermissionDecision::Prompt);
                    }
                }
            }

            return Ok(ToolPermissionDecision::Deny);
        }

        if let Some(policy_manager) = self.tool_policy.lock().await.as_mut() {
            match policy_manager.get_policy(normalized) {
                ToolPolicy::Allow => Ok(ToolPermissionDecision::Allow),
                ToolPolicy::Deny => Ok(ToolPermissionDecision::Deny),
                ToolPolicy::Prompt => {
                    if Self::should_auto_approve_by_risk(normalized)
                        || ToolPolicyManager::is_auto_allow_tool(normalized)
                    {
                        policy_manager.set_policy(normalized, ToolPolicy::Allow).await?;
                        *promoted_from = Some(self.policy_generation.fetch_add(1, Ordering::AcqRel));
                        Ok(ToolPermissionDecision::Allow)
                    } else {
                        Ok(ToolPermissionDecision::Prompt)
                    }
                }
            }
        } else {
            Ok(ToolPermissionDecision::Deny)
        }
    }

    /// Determine if a tool should be auto-approved based on risk level
    /// Low-risk read-only tools are auto-approved to reduce approval friction
    fn should_auto_approve_by_risk(tool_name: &str) -> bool {
        let mut ctx = ToolRiskContext::new(tool_name.to_string(), ToolSource::Internal, WorkspaceTrust::Trusted);
        // Reflect outbound network access in the score so network tools are not
        // silently auto-approved. Without this, the trusted-workspace risk
        // reduction can drop a network tool below the low-risk threshold and
        // bypass human-in-the-loop approval.
        if ToolRiskScorer::is_network_tool(tool_name) {
            ctx = ctx.accesses_network();
        }
        let risk = ToolRiskScorer::calculate_risk(&ctx);
        // Auto-approve only low-risk tools
        matches!(risk, RiskLevel::Low)
    }

    /// Consume a one-shot approval only for the exact invocation and state.
    pub(super) async fn take_preapproved(&self, current: &super::admission::ApprovalBinding) -> bool {
        let mut preapproved = self.preapproved_tools.lock().await;
        preapproved
            .remove(&current.invocation_id)
            .is_some_and(|stored| stored == *current)
    }

    pub(super) async fn preapprove_bound(&self, binding: super::admission::ApprovalBinding) {
        self.preapproved_tools
            .lock()
            .await
            .insert(binding.invocation_id.clone(), binding);
    }

    pub async fn should_execute_tool(&self, name: &str) -> Result<ToolExecutionDecision> {
        let canonical = canonical_tool_name(name);
        if let Some(policy_manager) = self.tool_policy.lock().await.as_mut() {
            policy_manager.should_execute_tool(canonical).await
        } else {
            Err(anyhow!(ERR_POLICY_MANAGER_NOT_INITIALIZED))
        }
    }

    pub async fn update_mcp_tools(
        &self,
        mcp_tool_index: &hashbrown::HashMap<String, Vec<String>>,
    ) -> Result<Option<McpAllowListConfig>> {
        if let Some(policy_manager) = self.tool_policy.lock().await.as_mut() {
            policy_manager.update_mcp_tools(mcp_tool_index).await?;
            self.note_policy_change();
            return Ok(Some(policy_manager.mcp_allowlist().clone()));
        }
        Ok(None)
    }

    pub async fn persist_mcp_tool_policy(&self, provider: &str, tool_name: &str, policy: ToolPolicy) -> Result<()> {
        if let Some(manager) = self.tool_policy.lock().await.as_mut() {
            manager.set_mcp_tool_policy(provider, tool_name, policy).await?;
            self.note_policy_change();
            Ok(())
        } else {
            Err(anyhow!(ERR_POLICY_MANAGER_NOT_INITIALIZED))
        }
    }
}

/// Validate the persisted policy that backs the generation stamp. The legacy
/// manager can recover malformed JSON into defaults; admission must still see
/// that original fault instead of treating the replacement as authorization.
fn policy_file_fault(path: &Path) -> Option<super::admission::PolicyFault> {
    use super::admission::PolicyFault;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(PolicyFault::Load),
    };
    if !metadata.is_file() {
        return Some(PolicyFault::Load);
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return Some(PolicyFault::Load),
    };
    if let Ok(config) = serde_json::from_slice::<ToolPolicyConfig>(&bytes) {
        if config.version != 1 {
            return Some(PolicyFault::Schema);
        }
        if config
            .approval_cache
            .regexes
            .iter()
            .any(|pattern| regex::Regex::new(pattern).is_err())
        {
            return Some(PolicyFault::Evaluation);
        }
        return None;
    }
    match serde_json::from_slice::<AlternativeToolPolicyConfig>(&bytes) {
        Ok(config) if config.version == 1 => None,
        _ => Some(PolicyFault::Schema),
    }
}

impl super::admission::PolicyRevisionSource for ToolPolicyGateway {
    fn revision(&self) -> std::result::Result<Option<u64>, super::admission::PolicyFault> {
        #[cfg(test)]
        if let Some(fault) = *self.admission_fault.lock() {
            return Err(fault);
        }
        let manager = self
            .tool_policy
            .try_lock()
            .map_err(|_busy| super::admission::PolicyFault::Timeout)?;
        if let Some(fault) = *self.initial_policy_fault.lock() {
            return Err(fault);
        }
        if let Some(manager) = manager.as_ref()
            && let Some(fault) = policy_file_fault(manager.config_path())
        {
            return Err(fault);
        }
        Ok(self.policy_generation())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authorization_mode_changes_advance_policy_generation() {
        let gateway = ToolPolicyGateway::without_persistence();
        let initial = gateway.policy_generation();
        gateway.set_enforce_safe_mode_prompts(true);
        let safe_mode = gateway.policy_generation();
        assert_ne!(safe_mode, initial);
        gateway.set_enforce_safe_mode_prompts(true);
        assert_eq!(gateway.policy_generation(), safe_mode);

        gateway
            .enable_full_auto_permission(
                &["code_search".to_owned()],
                &["code_search".to_owned()],
                SessionToolsConfig::full_public(
                    crate::tools::handlers::SessionSurface::Interactive,
                    crate::config::types::CapabilityLevel::CodeSearch,
                    crate::config::ToolDocumentationMode::Full,
                    crate::tools::handlers::ToolModelCapabilities::default(),
                ),
            )
            .await;
        let full_auto = gateway.policy_generation();
        assert_ne!(full_auto, safe_mode);
        gateway.disable_full_auto_permission().await;
        assert_ne!(gateway.policy_generation(), full_auto);
    }
    use crate::tool_policy::{ToolConstraints, ToolPolicyConfig};
    use indexmap::IndexMap;
    use serde_json::json;

    async fn gateway_with_constraints(tool_name: &str, constraints: ToolConstraints) -> ToolPolicyGateway {
        let temp = tempfile::tempdir().expect("temp workspace");
        let config_path = temp.path().join("tool-policy.json");
        let config = ToolPolicyConfig {
            constraints: IndexMap::from([(tool_name.to_string(), constraints)]),
            ..ToolPolicyConfig::default()
        };
        std::fs::write(&config_path, serde_json::to_vec_pretty(&config).expect("policy config json"))
            .expect("policy config file");
        let manager = ToolPolicyManager::new_with_config_path(config_path)
            .await
            .expect("policy manager");
        ToolPolicyGateway::with_policy_manager(manager)
    }

    #[tokio::test]
    async fn policy_owner_revisions_replace_and_fail_closed_when_unavailable() {
        let unavailable = ToolPolicyGateway::without_persistence();
        assert_eq!(unavailable.policy_generation(), None);
        assert!(unavailable.should_execute_tool(tools::READ_FILE).await.is_err());

        let gateway = gateway_with_constraints(tools::CODE_SEARCH, ToolConstraints::default()).await;
        let first = gateway.policy_generation().expect("loaded revision");
        let manager = gateway.policy_manager().await.expect("loaded policy");
        gateway.set_policy_manager(manager).await;
        let second = gateway.policy_generation().expect("replacement revision");
        assert!(second > first);
        gateway
            .set_tool_policy(tools::CODE_SEARCH, ToolPolicy::Deny)
            .await
            .expect("policy change");
        assert!(gateway.policy_generation().expect("changed revision") > second);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn policy_replacement_blocks_capture_until_the_new_revision_is_published() -> Result<()> {
        use super::super::{
            ApprovalPort,
            admission::{PolicyFault, PolicyRevisionSource},
        };

        let directory = tempfile::tempdir()?;
        let owner = ApprovalPort::default();
        let registry = owner.registry(directory.path().to_path_buf()).await;
        let args = json!({"cmd": "pwd"});
        registry.set_tool_policy(tools::EXEC_COMMAND, ToolPolicy::Allow).await?;
        let pending = registry
            .begin_approval(tools::EXEC_COMMAND, &args, "policy-replacement")
            .await?;
        let old_revision = registry.admission_policy_revision()?;

        let mut replacement =
            ToolPolicyManager::new_with_config_path(directory.path().join("replacement.json")).await?;
        replacement.set_policy(tools::EXEC_COMMAND, ToolPolicy::Prompt).await?;
        let gateway = Arc::clone(&registry.policy_gateway);
        let pause = PolicyCatalogueTestPause::default();
        *gateway.manager_replacement_pause.lock() = Some(pause.clone());
        let publish = tokio::spawn(async move {
            gateway.set_policy_manager(replacement).await;
        });

        pause.wait_until_reached().await;
        assert_eq!(registry.policy_gateway.revision(), Err(PolicyFault::Timeout));
        assert!(
            registry.admission_policy_revision().is_err(),
            "an in-progress replacement cannot capture a revision"
        );
        pause.resume();
        publish.await?;

        assert_eq!(registry.get_tool_policy(tools::EXEC_COMMAND).await, ToolPolicy::Prompt);
        assert_ne!(registry.admission_policy_revision()?, old_revision);
        let error = owner
            .approve(&registry, &pending, &args)
            .await
            .expect_err("the old approval must be stale under the new policy");
        assert!(error.to_string().contains("invocation changed during approval"));
        let fresh = registry.begin_approval(tools::EXEC_COMMAND, &args, "fresh-review").await?;
        owner.approve(&registry, &fresh, &args).await?;
        Ok(())
    }

    /// Each fault is produced by a real backing policy condition, not the
    /// test-only injected label used by the admission contract tests.
    #[tokio::test]
    async fn policy_revision_rejects_real_load_schema_and_evaluation_faults() {
        use super::super::admission::policy_revision;
        let temp = tempfile::tempdir().expect("temp workspace");
        let path = temp.path().join("tool-policy.json");
        let valid = ToolPolicyConfig::default();
        std::fs::write(&path, serde_json::to_vec(&valid).expect("valid policy json")).expect("write policy");
        let manager = ToolPolicyManager::new_with_config_path(&path).await.expect("policy manager");
        let gateway = ToolPolicyGateway::with_policy_manager(manager);
        assert!(policy_revision(&gateway).is_ok());

        std::fs::write(&path, b"{invalid json").expect("write malformed policy");
        assert!(policy_revision(&gateway).unwrap_err().to_string().contains("Schema"));

        let mut invalid_regex = valid.clone();
        invalid_regex.approval_cache.regexes.insert("(".to_string());
        std::fs::write(&path, serde_json::to_vec(&invalid_regex).expect("policy json"))
            .expect("write invalid evaluation policy");
        assert!(policy_revision(&gateway).unwrap_err().to_string().contains("Evaluation"));

        std::fs::remove_file(&path).expect("remove test policy");
        std::fs::create_dir(&path).expect("replace test policy with directory");
        assert!(policy_revision(&gateway).unwrap_err().to_string().contains("Load"));
    }

    #[tokio::test]
    async fn live_schema_fault_blocks_public_tool_dispatch() {
        let temp = tempfile::tempdir().expect("temp workspace");
        let registry = super::super::ToolRegistry::new(temp.path().to_path_buf()).await;
        registry.allow_all_tools().await.expect("allow test tools");
        let path = temp
            .path()
            .join(diapason_commons::workspace_dir_name())
            .join("tool-policy.json");
        std::fs::write(&path, b"{invalid json").expect("malformed live policy");
        let outcome = registry
            .execute_public_tool_request(super::super::ToolExecutionRequest::new(
                tools::EXEC_COMMAND,
                json!({"cmd":"printf should-not-run"}),
            ))
            .await;
        let error = outcome.result.expect_err("invalid policy must block dispatch");
        assert!(error.message.contains("Schema"), "{error:?}");
    }

    #[tokio::test]
    async fn policy_revision_times_out_when_live_policy_state_is_unavailable() {
        use super::super::admission::policy_revision;
        let temp = tempfile::tempdir().expect("temp workspace");
        let manager = ToolPolicyManager::new_with_config_path(temp.path().join("tool-policy.json"))
            .await
            .expect("policy manager");
        let gateway = ToolPolicyGateway::with_policy_manager(manager);
        let _busy = gateway.tool_policy.lock().await;
        assert!(policy_revision(&gateway).unwrap_err().to_string().contains("Timeout"));
    }

    #[tokio::test]
    async fn startup_schema_fault_survives_legacy_reset_until_valid_replacement() {
        use super::super::admission::policy_revision;
        let temp = tempfile::tempdir().expect("temp workspace");
        let policy_dir = temp.path().join(diapason_commons::workspace_dir_name());
        std::fs::create_dir(&policy_dir).expect("policy dir");
        let path = policy_dir.join("tool-policy.json");
        std::fs::write(&path, b"{invalid json").expect("malformed policy");
        let gateway = ToolPolicyGateway::new(temp.path()).await;
        assert!(policy_revision(&gateway).unwrap_err().to_string().contains("Schema"));
        let replacement = ToolPolicyManager::new_with_config_path(&path).await.expect("valid replacement");
        gateway.set_policy_manager(replacement).await;
        assert!(policy_revision(&gateway).is_ok());
    }

    #[test]
    fn network_tools_are_not_auto_approved_by_risk() {
        // Web fetches must require HITL approval and never be auto-promoted to
        // Allow by the low-risk auto-approval heuristic.
        assert!(!ToolPolicyGateway::should_auto_approve_by_risk(tools::WEB_FETCH));
        // The read-only code search tool stays auto-approved for low friction.
        assert!(ToolPolicyGateway::should_auto_approve_by_risk(tools::CODE_SEARCH));
    }

    #[test]
    fn skill_loading_is_not_auto_approved_by_risk() {
        assert!(!ToolPolicyGateway::should_auto_approve_by_risk(tools::LOAD_SKILL));
    }

    #[test]
    fn mcp_connect_and_disconnect_are_not_auto_approved_by_risk() {
        // `mcp` itself is a low-risk discovery tool (Allow by default), but its
        // connect/disconnect actions open/tear down a network connection and
        // must stay HITL-gated via the action-qualified policy keys, never
        // auto-promoted to Allow by the low-risk auto-approval heuristic.
        assert!(!ToolPolicyGateway::should_auto_approve_by_risk("mcp:connect"));
        assert!(!ToolPolicyGateway::should_auto_approve_by_risk("mcp:disconnect"));
        // The bare mcp tool (discovery actions) stays auto-approved for low
        // friction.
        assert!(ToolPolicyGateway::should_auto_approve_by_risk(tools::MCP));
    }

    #[tokio::test]
    async fn apply_policy_constraints_caps_code_search_results() {
        let gateway = gateway_with_constraints(
            tools::CODE_SEARCH,
            ToolConstraints {
                max_results_per_call: Some(15),
                ..ToolConstraints::default()
            },
        )
        .await;

        let constrained = gateway
            .apply_policy_constraints(
                tools::CODE_SEARCH,
                &json!({
                    "query": "ToolRegistry",
                    "path": ".",
                    "max_results": 50
                }),
            )
            .await
            .expect("constrained args");

        assert_eq!(constrained["max_results"], json!(15));
        assert!(constrained.get("_policy_note").is_none());
    }

    #[tokio::test]
    async fn omitted_code_search_limit_uses_public_default_bounded_by_valid_policy_cap() {
        for (configured_cap, expected_limit) in [(15, 15), (50, 20), (0, 20), (101, 20)] {
            let gateway = gateway_with_constraints(
                tools::CODE_SEARCH,
                ToolConstraints {
                    max_results_per_call: Some(configured_cap),
                    ..ToolConstraints::default()
                },
            )
            .await;

            let constrained = gateway
                .apply_policy_constraints(tools::CODE_SEARCH, &json!({"query": "ToolRegistry", "path": "."}))
                .await
                .expect("valid omitted max_results must remain valid under policy");

            assert_eq!(constrained["max_results"], json!(expected_limit), "configured cap {configured_cap}");
        }
    }

    #[tokio::test]
    async fn explicit_code_search_limit_retains_valid_cap_clamping() {
        let gateway = gateway_with_constraints(
            tools::CODE_SEARCH,
            ToolConstraints {
                max_results_per_call: Some(50),
                ..ToolConstraints::default()
            },
        )
        .await;
        let constrained = gateway
            .apply_policy_constraints(tools::CODE_SEARCH, &json!({"query": "ToolRegistry", "max_results": 80}))
            .await
            .expect("constrained args");
        assert_eq!(constrained["max_results"], json!(50));
    }
}
