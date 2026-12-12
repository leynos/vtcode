//! Shared session state for the unified run loop.
//!
//! Tracks statistics, prompt-cache diagnostics, follow-up prompt actions, and
//! interrupt handling shared between the loop and its handlers.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use diapason_core::compaction::PrefireState;
use diapason_core::config::WorkspaceTrustLevel;
use diapason_core::core::agent::harness_kernel::hash_value;
use diapason_core::core::agent::request_envelope::{SegmentBoundaryReason, SessionRequestEnvelope};
use diapason_core::exec::events::Usage as HarnessUsage;
use diapason_core::llm::provider::{
    Message, PromptCacheProfile, ResponsesContinuationState, ToolDefinition, responses_continuation_key,
};
use diapason_core::llm::request_gap::RequestGapTracker;
use diapason_core::llm::usage_cost;

#[derive(Debug, Clone, Default)]
pub(crate) struct AutoPermissionDenial {
    pub stage: &'static str,
    pub reason: String,
    pub matched_rule: Option<String>,
    pub matched_exception: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FollowUpPromptAction {
    None,
    ForceConclusion,
    RecoverFromStall { stall_reason: Option<String> },
}

impl FollowUpPromptAction {
    pub(crate) const fn should_force_autonomous_response(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) const fn is_stalled_recovery(&self) -> bool {
        matches!(self, Self::RecoverFromStall { .. })
    }

    pub(crate) fn stall_reason(&self) -> Option<&str> {
        match self {
            Self::RecoverFromStall { stall_reason } => stall_reason.as_deref(),
            Self::None | Self::ForceConclusion => None,
        }
    }
}

const FOLLOW_UP_STALLED_THRESHOLD: usize = 1;

const FOLLOW_UP_DEFAULT_THRESHOLD: usize = 3;

#[derive(Default)]
pub(crate) struct SessionStats {
    tools: std::collections::BTreeSet<String>,
    pub task_panel_visible: bool,
    /// Auto permission classifier consecutive denial count.
    auto_permission_consecutive_denials: u32,
    /// Auto permission classifier total denial count.
    auto_permission_total_denials: u32,
    /// Auto permission review has fallen back to manual prompts for the rest of the session.
    auto_permission_prompt_fallback: bool,
    /// Most recent auto permission classifier denial.
    last_auto_permission_denial: Option<AutoPermissionDenial>,
    /// Whether Vim-style prompt editing is enabled for this session.
    pub vim_mode_enabled: bool,
    // Phase 4 Integration: Resilient execution components
    pub circuit_breaker: Arc<diapason_core::tools::circuit_breaker::CircuitBreaker>,
    pub tool_health_tracker: Arc<diapason_core::tools::health::ToolHealthTracker>,
    pub rate_limiter: Arc<diapason_core::tools::adaptive_rate_limiter::AdaptiveRateLimiter>,
    pub validation_cache: Arc<diapason_core::tools::validation_cache::ValidationCache>,

    /// Count of consecutive minimal follow-up prompts (e.g. "continue", "retry")
    follow_up_prompt_streak: usize,
    /// One-shot guard to avoid classifying injected recovery prompts as user follow-ups
    suppress_next_follow_up_prompt: bool,
    /// Whether the last turn ended in a stalled state (aborted/blocked)
    turn_stalled: bool,
    /// Reason associated with the last stalled turn, when available
    turn_stall_reason: Option<String>,
    /// Whether successful mutations still require a verification command.
    /// This survives a blocked turn so a later `continue` cannot claim
    /// completion from inspection-only work.
    verification_pending: bool,
    /// Bounded fix-up edits remaining while `verification_pending` is true.
    /// Granted by a failed verifier so a broken build can be repaired across
    /// `continue` turns; consumed by successful fix-up mutations.
    verification_fix_remaining: u8,
    /// Responses-style continuation state keyed by normalized provider/model pairs.
    previous_response_chains: HashMap<(String, String), ResponsesContinuationState>,
    prompt_cache_profile: Option<PromptCacheProfile>,
    prompt_cache_lineage_id: Option<String>,
    last_prompt_cache_model: Option<String>,
    last_stable_prefix_hash: Option<u64>,
    last_tool_catalogue_hash: Option<u64>,
    last_prompt_cache_change_reason: Option<String>,
    prompt_cache_observations: usize,
    prompt_cache_model_changes: usize,
    prompt_cache_unchanged: usize,
    prompt_cache_stable_prefix_changes: usize,
    prompt_cache_tool_catalogue_changes: usize,
    prompt_cache_combined_changes: usize,
    request_envelope: Option<SessionRequestEnvelope>,
    request_envelope_identity: Option<RequestEnvelopeIdentity>,
    request_envelope_source_tools: Option<Arc<Vec<ToolDefinition>>>,
    request_segment_sequence: u64,
    pending_request_segment_id: Option<String>,
    last_tool_catalogue_observability: Option<ToolCatalogueObservabilityIdentity>,
    recent_touched_files: VecDeque<String>,
    total_usage: HarnessUsage,
    total_cost_usd: Option<f64>,
    cost_warning_emitted: bool,
    budget_warning_emitted: bool,
    stop_reason: Option<String>,
    budget_limit: Option<(f64, f64)>,
    total_turns: usize,
    /// Tracks the idle gap since the last dispatched LLM request, so a long
    /// enough pause can warn that the provider prompt cache has likely
    /// expired. Shared with the headless session state; see
    /// [`RequestGapTracker`].
    request_gap: RequestGapTracker,
    /// Prefire two-pass state: cached NOTE₁ for background pass-1.
    pub prefire: PrefireState,
    /// Auto-compaction suppression state: `SUPPRESS_NONE` allows compaction;
    /// other values gate automatic compaction until cleared by success, model
    /// switch, or explicit `/compact`.
    pub auto_compact_suppressed: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestEnvelopeIdentity {
    model: String,
    provider: String,
    mode: String,
    prefix_hash: u64,
    catalogue_hash: Option<u64>,
    instruction_digest: u64,
    stable_prompt_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolCatalogueObservabilityIdentity {
    ordered_wire_tool_names: Vec<String>,
    catalogue_tool_count: usize,
    wire_tool_count: usize,
    deferred_tool_count: usize,
    active_loaded_skill_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestSegmentTransition {
    pub boundary_reason: SegmentBoundaryReason,
    pub previous_segment_id: Option<String>,
    pub new_segment_id: String,
    pub previous_prefix_hash: Option<String>,
    pub previous_catalogue_hash: Option<String>,
}

impl SessionStats {
    pub(crate) fn begin_request_segment(&mut self, boundary_reason: SegmentBoundaryReason) -> RequestSegmentTransition {
        let previous_segment_id = self.request_envelope.as_ref().map(|envelope| envelope.segment_id().to_string());
        let previous_prefix_hash = self
            .request_envelope
            .as_ref()
            .map(|envelope| format!("{:016x}", envelope.prefix_hash()));
        let previous_catalogue_hash = self
            .request_envelope
            .as_ref()
            .and_then(SessionRequestEnvelope::catalogue_hash)
            .map(|hash| format!("{hash:016x}"));
        self.request_segment_sequence = self.request_segment_sequence.saturating_add(1);
        let new_segment_id = format!("segment-{:08}", self.request_segment_sequence);
        self.pending_request_segment_id = Some(new_segment_id.clone());
        self.request_envelope = None;
        self.request_envelope_identity = None;
        self.request_envelope_source_tools = None;
        RequestSegmentTransition {
            boundary_reason,
            previous_segment_id,
            new_segment_id,
            previous_prefix_hash,
            previous_catalogue_hash,
        }
    }

    #[allow(dead_code, reason = "retained as a Vec-based compatibility wrapper for state tests")]
    pub(crate) fn request_envelope(
        &mut self,
        model: &str,
        provider: &str,
        mode: &str,
        system_prompt: String,
        tools: Vec<ToolDefinition>,
        instruction_digest: u64,
    ) -> SessionRequestEnvelope {
        self.request_envelope_shared(
            model,
            provider,
            mode,
            system_prompt,
            Some(Arc::new(tools)),
            instruction_digest,
            instruction_digest,
        )
    }

    pub(crate) fn request_envelope_shared(
        &mut self,
        model: &str,
        provider: &str,
        mode: &str,
        system_prompt: String,
        tools: Option<Arc<Vec<ToolDefinition>>>,
        instruction_digest: u64,
        stable_prompt_hash: u64,
    ) -> SessionRequestEnvelope {
        let prefix_hash = hash_value(&system_prompt);
        let source_matches = match (&self.request_envelope_source_tools, &tools) {
            (None, None) => true,
            (Some(previous), Some(current)) => Arc::ptr_eq(previous, current),
            _ => false,
        };
        let identity_matches_without_catalogue = self.request_envelope_identity.as_ref().is_some_and(|identity| {
            identity.model == model
                && identity.provider == provider
                && identity.mode == mode
                && identity.prefix_hash == prefix_hash
                && identity.instruction_digest == instruction_digest
                && identity.stable_prompt_hash == stable_prompt_hash
        });
        if source_matches
            && identity_matches_without_catalogue
            && let Some(envelope) = self.request_envelope.as_ref()
        {
            return envelope.clone();
        }

        let candidate = SessionRequestEnvelope::new(
            "candidate",
            system_prompt,
            tools.as_ref().map_or_else(Vec::new, |tools| tools.as_ref().clone()),
            instruction_digest,
        );
        let identity = RequestEnvelopeIdentity {
            model: model.to_string(),
            provider: provider.to_string(),
            mode: mode.to_string(),
            prefix_hash: candidate.prefix_hash(),
            catalogue_hash: candidate.catalogue_hash(),
            instruction_digest,
            stable_prompt_hash,
        };
        if self.request_envelope_identity.as_ref() == Some(&identity)
            && let Some(envelope) = self.request_envelope.as_ref()
        {
            self.request_envelope_source_tools = tools;
            return envelope.clone();
        }

        if let Some(previous_identity) = self.request_envelope_identity.as_ref() {
            let boundary_reason = request_identity_boundary_reason(previous_identity, &identity);
            self.begin_request_segment(boundary_reason);
        }

        let segment_id = if let Some(pending_segment_id) = self.pending_request_segment_id.take() {
            pending_segment_id
        } else {
            self.request_segment_sequence = self.request_segment_sequence.saturating_add(1);
            format!("segment-{:08}", self.request_segment_sequence)
        };
        let envelope = SessionRequestEnvelope::new(
            segment_id,
            candidate.system_prompt(),
            candidate.ordered_tools().as_ref().clone(),
            instruction_digest,
        );
        self.request_envelope_identity = Some(identity);
        self.request_envelope_source_tools = tools;
        self.request_envelope = Some(envelope.clone());
        envelope
    }

    /// Record the wire-level catalogue identity and report whether it differs
    /// from the previously recorded one, so observability emits change-only
    /// records.
    pub(crate) fn note_tool_catalogue_observability_change(
        &mut self,
        ordered_wire_tool_names: &[String],
        catalogue_tool_count: usize,
        wire_tool_count: usize,
        deferred_tool_count: usize,
        active_loaded_skill_names: &[String],
    ) -> bool {
        let identity = ToolCatalogueObservabilityIdentity {
            ordered_wire_tool_names: ordered_wire_tool_names.to_vec(),
            catalogue_tool_count,
            wire_tool_count,
            deferred_tool_count,
            active_loaded_skill_names: active_loaded_skill_names.to_vec(),
        };
        if self.last_tool_catalogue_observability.as_ref() == Some(&identity) {
            return false;
        }
        self.last_tool_catalogue_observability = Some(identity);
        true
    }

    pub(crate) fn record_tool(&mut self, name: &str) {
        let normalized_name =
            diapason_core::tools::tool_intent::canonical_command_session_tool_name(name).unwrap_or(name);
        self.tools.insert(normalized_name.to_string());
    }

    pub(crate) fn has_tool(&self, name: &str) -> bool {
        self.tools.contains(name)
    }

    pub(crate) fn sorted_tools(&self) -> Vec<String> {
        self.tools.iter().cloned().collect()
    }

    pub(crate) fn record_usage(&mut self, provider: &str, usage: &Option<diapason_core::llm::provider::Usage>) {
        let Some(usage) = usage else {
            return;
        };
        self.total_usage.add(&usage_cost::normalized_turn_usage(provider, usage));
    }

    pub(crate) fn total_usage(&self) -> HarnessUsage {
        self.total_usage.clone()
    }

    pub(crate) fn set_total_cost_usd(&mut self, cost: Option<f64>) {
        self.total_cost_usd = cost;
    }

    pub(crate) fn total_cost_usd(&self) -> Option<f64> {
        self.total_cost_usd
    }

    pub(crate) fn set_stop_reason(&mut self, reason: Option<String>) {
        self.stop_reason = reason;
    }

    pub(crate) fn stop_reason(&self) -> Option<&str> {
        self.stop_reason.as_deref()
    }

    pub(crate) fn cost_warning_emitted(&self) -> bool {
        self.cost_warning_emitted
    }

    pub(crate) fn mark_cost_warning_emitted(&mut self) {
        self.cost_warning_emitted = true;
    }

    pub(crate) fn budget_warning_emitted(&self) -> bool {
        self.budget_warning_emitted
    }

    pub(crate) fn mark_budget_warning_emitted(&mut self) {
        self.budget_warning_emitted = true;
    }

    /// Records that an LLM request was just dispatched, so the next call to
    /// [`Self::cache_gap_exceeds`] can measure the idle gap since this request.
    pub(crate) fn note_request_sent(&mut self) {
        self.request_gap.note_request_sent();
    }

    /// Returns whether an LLM request has been dispatched at any point this
    /// session. More precise than inferring from accumulated token usage
    /// (which can be zero even after a request, e.g. an error response).
    pub(crate) fn has_sent_request(&self) -> bool {
        self.request_gap.has_sent_request()
    }

    /// Returns the elapsed time since the last dispatched request when it
    /// exceeds `threshold`, or `None` if there was no prior request or the gap
    /// is still within the threshold. Used to warn that the provider prompt
    /// cache has likely expired before the next request re-pays full input
    /// cost.
    pub(crate) fn cache_gap_exceeds(&self, threshold: Duration) -> Option<Duration> {
        self.request_gap.cache_gap_exceeds(threshold)
    }

    pub(crate) fn mark_budget_limit_reached(&mut self, max_budget_usd: f64, actual_cost_usd: f64) {
        self.budget_limit = Some((max_budget_usd, actual_cost_usd));
    }

    pub(crate) fn budget_limit(&self) -> Option<(f64, f64)> {
        self.budget_limit
    }

    pub(crate) fn set_prompt_cache_profile(&mut self, profile: Option<PromptCacheProfile>) {
        self.prompt_cache_profile = profile;
    }

    pub(crate) fn prompt_cache_profile(&self) -> Option<PromptCacheProfile> {
        self.prompt_cache_profile
    }

    pub(crate) fn record_turn_completed(&mut self) {
        self.total_turns = self.total_turns.saturating_add(1);
    }

    pub(crate) fn total_turns(&self) -> usize {
        self.total_turns
    }

    pub(crate) fn reset_for_planning_workflow_entry(&mut self) {
        self.reset_auto_permission_review_state();
        self.tools.clear();
        self.clear_previous_response_chain();
    }

    pub(crate) fn reset_for_fresh_execution(&mut self) {
        // Preserve aggregate usage/cost and the configured cache profile, but
        // discard every lineage, fingerprint, request-envelope, and response
        // diagnostic that belongs to the cleared conversational context.
        self.tools.clear();
        self.reset_auto_permission_review_state();
        self.follow_up_prompt_streak = 0;
        self.suppress_next_follow_up_prompt = false;
        self.turn_stalled = false;
        self.turn_stall_reason = None;
        self.clear_previous_response_chain();
        self.prompt_cache_lineage_id = None;
        self.last_prompt_cache_model = None;
        self.last_stable_prefix_hash = None;
        self.last_tool_catalogue_hash = None;
        self.last_prompt_cache_change_reason = None;
        self.prompt_cache_observations = 0;
        self.prompt_cache_model_changes = 0;
        self.prompt_cache_unchanged = 0;
        self.prompt_cache_stable_prefix_changes = 0;
        self.prompt_cache_tool_catalogue_changes = 0;
        self.prompt_cache_combined_changes = 0;
        self.request_envelope = None;
        self.request_envelope_identity = None;
        self.request_envelope_source_tools = None;
        self.pending_request_segment_id = None;
        self.last_tool_catalogue_observability = None;
        self.recent_touched_files.clear();
        self.stop_reason = None;
        self.request_gap = RequestGapTracker::default();
        self.prefire = PrefireState::default();
        self.auto_compact_suppressed = diapason_core::compaction::SUPPRESS_NONE;
    }

    pub(crate) fn register_follow_up_prompt(&mut self, input: &str) -> FollowUpPromptAction {
        let suppression_active = self.consume_follow_up_prompt_suppression();
        let is_follow_up = is_follow_up_prompt_like(input);

        if is_follow_up {
            if suppression_active {
                return FollowUpPromptAction::None;
            }
            self.follow_up_prompt_streak = self.follow_up_prompt_streak.saturating_add(1);
        } else {
            self.follow_up_prompt_streak = 0;
            self.turn_stalled = false;
            self.turn_stall_reason = None;
            return FollowUpPromptAction::None;
        }

        let threshold = if self.turn_stalled {
            FOLLOW_UP_STALLED_THRESHOLD
        } else {
            FOLLOW_UP_DEFAULT_THRESHOLD
        };
        if self.follow_up_prompt_streak < threshold {
            return FollowUpPromptAction::None;
        }

        if self.turn_stalled {
            FollowUpPromptAction::RecoverFromStall { stall_reason: self.turn_stall_reason.clone() }
        } else {
            FollowUpPromptAction::ForceConclusion
        }
    }

    pub(crate) fn mark_turn_stalled(&mut self, stalled: bool, reason: Option<String>) {
        self.turn_stalled = stalled;
        if !stalled {
            self.follow_up_prompt_streak = 0;
            self.suppress_next_follow_up_prompt = false;
            self.turn_stall_reason = None;
        } else {
            self.turn_stall_reason = reason;
        }
    }

    /// Bundle counterpart to `LoopTracker::verification_snapshot`. Turn setup
    /// and persistence must move both halves together; threading the tuple
    /// through one call keeps a pending gate from losing its fix window.
    pub(crate) fn verification_snapshot(&self) -> (bool, u8) {
        (self.verification_pending, self.verification_fix_remaining)
    }

    pub(crate) fn set_verification_snapshot(&mut self, snapshot: (bool, u8)) {
        self.verification_pending = snapshot.0;
        self.verification_fix_remaining = if snapshot.0 { snapshot.1 } else { 0 };
    }

    #[cfg(test)]
    fn turn_stalled(&self) -> bool {
        self.turn_stalled
    }

    pub(crate) fn turn_stall_reason(&self) -> Option<&str> {
        self.turn_stall_reason.as_deref()
    }

    pub(crate) fn suppress_next_follow_up_prompt(&mut self) {
        self.suppress_next_follow_up_prompt = true;
    }

    fn consume_follow_up_prompt_suppression(&mut self) -> bool {
        std::mem::take(&mut self.suppress_next_follow_up_prompt)
    }

    pub(crate) fn previous_response_id_for(&self, provider: &str, model: &str) -> Option<String> {
        self.previous_response_chain_for(provider, model)
            .map(|chain| chain.response_id.clone())
    }

    pub(crate) fn previous_response_chain_for(
        &self,
        provider: &str,
        model: &str,
    ) -> Option<&ResponsesContinuationState> {
        responses_continuation_key(provider, model).and_then(|key| self.previous_response_chains.get(&key))
    }

    pub(crate) fn set_prompt_cache_lineage_id(&mut self, lineage_id: Option<String>) {
        self.prompt_cache_lineage_id = lineage_id;
    }

    pub(crate) fn prompt_cache_lineage_id(&self) -> Option<&str> {
        self.prompt_cache_lineage_id.as_deref()
    }

    pub(crate) fn prompt_cache_diagnostics(&self) -> PromptCacheDiagnostics {
        PromptCacheDiagnostics {
            observations: self.prompt_cache_observations,
            model_changes: self.prompt_cache_model_changes,
            unchanged: self.prompt_cache_unchanged,
            stable_prefix_changes: self.prompt_cache_stable_prefix_changes,
            tool_catalogue_changes: self.prompt_cache_tool_catalogue_changes,
            combined_changes: self.prompt_cache_combined_changes,
            last_change_reason: self.last_prompt_cache_change_reason.clone(),
            last_stable_prefix_hash: self.last_stable_prefix_hash,
            last_tool_catalogue_hash: self.last_tool_catalogue_hash,
        }
    }

    pub(crate) fn record_prompt_cache_fingerprint(
        &mut self,
        model: &str,
        stable_prefix_hash: u64,
        tool_catalogue_hash: Option<u64>,
    ) -> &'static str {
        let reason = if self.last_prompt_cache_model.as_deref() != Some(model) {
            "model"
        } else {
            match (
                self.last_stable_prefix_hash == Some(stable_prefix_hash),
                self.last_tool_catalogue_hash == tool_catalogue_hash,
            ) {
                (true, true) => "unchanged",
                (false, true) => "stable_prefix",
                (true, false) => "tool_catalog",
                (false, false) => "stable_prefix+tool_catalog",
            }
        };

        self.prompt_cache_observations = self.prompt_cache_observations.saturating_add(1);
        *self.counter_for_reason(reason) += 1;

        self.last_prompt_cache_model = Some(model.to_string());
        self.last_stable_prefix_hash = Some(stable_prefix_hash);
        self.last_tool_catalogue_hash = tool_catalogue_hash;
        self.last_prompt_cache_change_reason = Some(reason.to_string());

        reason
    }

    fn counter_for_reason(&mut self, reason: &str) -> &mut usize {
        match reason {
            "model" => &mut self.prompt_cache_model_changes,
            "unchanged" => &mut self.prompt_cache_unchanged,
            "stable_prefix" => &mut self.prompt_cache_stable_prefix_changes,
            "tool_catalog" => &mut self.prompt_cache_tool_catalogue_changes,
            "stable_prefix+tool_catalog" => &mut self.prompt_cache_combined_changes,
            _ => &mut self.prompt_cache_unchanged,
        }
    }

    #[allow(
        dead_code,
        reason = "retained as the allocation-owning compatibility setter for tests and callers"
    )]
    pub(crate) fn set_previous_response_chain(
        &mut self,
        provider: &str,
        model: &str,
        response_id: Option<&str>,
        messages: &[Message],
    ) {
        self.set_previous_response_chain_shared(provider, model, response_id, Arc::new(messages.to_vec()));
    }

    pub(crate) fn set_previous_response_chain_shared(
        &mut self,
        provider: &str,
        model: &str,
        response_id: Option<&str>,
        messages: Arc<Vec<Message>>,
    ) {
        let Some(key) = responses_continuation_key(provider, model) else {
            return;
        };
        let Some(response_id) = response_id.map(str::trim).filter(|value| !value.is_empty()) else {
            self.previous_response_chains.remove(&key);
            return;
        };

        self.previous_response_chains
            .insert(key, ResponsesContinuationState { response_id: response_id.to_string(), messages });
    }

    pub(crate) fn clear_previous_response_chain_for(&mut self, provider: &str, model: &str) {
        if let Some(key) = responses_continuation_key(provider, model) {
            self.previous_response_chains.remove(&key);
        }
    }

    pub(crate) fn clear_previous_response_chain(&mut self) {
        self.previous_response_chains.clear();
    }

    pub(crate) fn record_touched_files<I, S>(&mut self, files: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for file in files {
            let file = file.into();
            let normalized = file.trim();
            if normalized.is_empty() {
                continue;
            }

            if let Some(existing) = self.recent_touched_files.iter().position(|entry| entry == normalized) {
                let _ = self.recent_touched_files.remove(existing);
            }

            self.recent_touched_files.push_back(normalized.to_string());
            while self.recent_touched_files.len() > 5 {
                let _ = self.recent_touched_files.pop_front();
            }
        }
    }

    pub(crate) fn recent_touched_files(&self) -> Vec<String> {
        self.recent_touched_files.iter().cloned().collect()
    }

    pub(crate) fn auto_permission_prompt_fallback_active(&self) -> bool {
        self.auto_permission_prompt_fallback
    }

    pub(crate) fn last_auto_permission_denial(&self) -> Option<&AutoPermissionDenial> {
        self.last_auto_permission_denial.as_ref()
    }

    pub(crate) fn reset_auto_permission_review_state(&mut self) {
        self.auto_permission_consecutive_denials = 0;
        self.auto_permission_total_denials = 0;
        self.auto_permission_prompt_fallback = false;
        self.last_auto_permission_denial = None;
    }

    pub(crate) fn record_auto_permission_allow(&mut self) {
        self.auto_permission_consecutive_denials = 0;
        self.last_auto_permission_denial = None;
    }

    pub(crate) fn record_auto_permission_denial(
        &mut self,
        denial: AutoPermissionDenial,
        max_consecutive_denials: u32,
        max_total_denials: u32,
    ) -> bool {
        self.auto_permission_consecutive_denials = self.auto_permission_consecutive_denials.saturating_add(1);
        self.auto_permission_total_denials = self.auto_permission_total_denials.saturating_add(1);
        self.last_auto_permission_denial = Some(denial);
        self.auto_permission_prompt_fallback = self.auto_permission_consecutive_denials
            >= max_consecutive_denials.max(1)
            || self.auto_permission_total_denials >= max_total_denials.max(1);
        self.auto_permission_prompt_fallback
    }
}

/// Classify why a request-identity change forces a new segment. Model, provider,
/// and mode are checked first, then instruction hashes and the tool catalogue;
/// any remaining difference is attributed to the primary agent.
fn request_identity_boundary_reason(
    previous: &RequestEnvelopeIdentity,
    current: &RequestEnvelopeIdentity,
) -> SegmentBoundaryReason {
    if previous.model != current.model {
        SegmentBoundaryReason::Model
    } else if previous.provider != current.provider {
        SegmentBoundaryReason::Provider
    } else if previous.mode != current.mode {
        SegmentBoundaryReason::Mode
    } else if previous.instruction_digest != current.instruction_digest
        || previous.stable_prompt_hash != current.stable_prompt_hash
        || previous.prefix_hash != current.prefix_hash
    {
        SegmentBoundaryReason::Instructions
    } else if previous.catalogue_hash != current.catalogue_hash {
        SegmentBoundaryReason::ToolCatalogueEpoch
    } else {
        SegmentBoundaryReason::PrimaryAgent
    }
}

pub(crate) fn should_enforce_safe_mode_prompts(
    full_auto: bool,
    auto_permission_review_active: bool,
    workspace_trust_level: Option<WorkspaceTrustLevel>,
) -> bool {
    if full_auto || auto_permission_review_active {
        tracing::warn!(
            full_auto,
            auto_permission_review_active,
            "Safe-mode prompts bypassed: auto mode or permission review is active"
        );
        return false;
    }

    !matches!(workspace_trust_level, Some(WorkspaceTrustLevel::FullAuto))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PromptCacheDiagnostics {
    pub observations: usize,
    pub model_changes: usize,
    pub unchanged: usize,
    pub stable_prefix_changes: usize,
    pub tool_catalogue_changes: usize,
    pub combined_changes: usize,
    pub last_change_reason: Option<String>,
    pub last_stable_prefix_hash: Option<u64>,
    pub last_tool_catalogue_hash: Option<u64>,
}

pub(crate) fn is_follow_up_prompt_like(input: &str) -> bool {
    let normalized = input
        .trim()
        .trim_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_punctuation())
        .to_ascii_lowercase();
    if normalized.starts_with("continue autonomously from the last stalled turn") {
        return true;
    }
    let words: Vec<&str> = normalized.split_whitespace().collect();
    matches!(
        words.as_slice(),
        ["continue"]
            | ["retry"]
            | ["proceed"]
            | ["go", "on"]
            | ["go", "ahead"]
            | ["keep", "going"]
            | ["please", "continue"]
            | ["continue", "please"]
            | ["please", "retry"]
            | ["retry", "please"]
            | ["continue", "with", "recommendation"]
            | ["continue", "with", "your", "recommendation"]
    )
}

pub(crate) use crate::interrupt::{CtrlCSignal, CtrlCState};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use super::{
        AutoPermissionDenial, FollowUpPromptAction, PromptCacheDiagnostics, SessionStats, is_follow_up_prompt_like,
        should_enforce_safe_mode_prompts,
    };
    use diapason_core::config::WorkspaceTrustLevel;
    use diapason_core::config::constants::tools;
    use diapason_core::core::agent::request_envelope::SegmentBoundaryReason;
    use diapason_core::llm::provider::ToolDefinition;

    fn function_tool(name: &str) -> ToolDefinition {
        ToolDefinition::function(name.to_string(), name.to_string(), serde_json::json!({"type": "object"}))
    }

    #[test]
    fn equivalent_requests_reuse_the_same_segment_bytes() {
        let mut stats = SessionStats::default();
        let first = stats.request_envelope(
            "model",
            "provider",
            "build",
            "fixed".to_string(),
            vec![function_tool("zeta"), function_tool("exec_command")],
            7,
        );
        let second = stats.request_envelope(
            "model",
            "provider",
            "build",
            "fixed".to_string(),
            vec![function_tool("exec_command"), function_tool("zeta")],
            7,
        );

        assert_eq!(first.segment_id(), second.segment_id());
        assert_eq!(first.system_prompt().as_bytes(), second.system_prompt().as_bytes());
        assert_eq!(first.catalogue_hash(), second.catalogue_hash());
    }

    #[test]
    fn shared_request_envelope_reuses_catalogue_until_segment_boundary() {
        let mut stats = SessionStats::default();
        let tools = Arc::new(vec![function_tool("exec_command"), function_tool("zeta")]);

        let first = stats.request_envelope_shared(
            "model",
            "provider",
            "build",
            "fixed".to_string(),
            Some(Arc::clone(&tools)),
            7,
            11,
        );
        let second = stats.request_envelope_shared(
            "model",
            "provider",
            "build",
            "fixed".to_string(),
            Some(Arc::clone(&tools)),
            7,
            11,
        );

        assert_eq!(first.segment_id(), second.segment_id());
        assert!(Arc::ptr_eq(stats.request_envelope_source_tools.as_ref().expect("source catalogue"), &tools));

        let transition = stats.begin_request_segment(SegmentBoundaryReason::Compaction);
        assert_eq!(transition.previous_segment_id.as_deref(), Some(first.segment_id()));
        assert!(stats.request_envelope_source_tools.is_none());

        let third = stats.request_envelope_shared(
            "model",
            "provider",
            "build",
            "fixed".to_string(),
            Some(Arc::clone(&tools)),
            7,
            11,
        );
        assert_ne!(first.segment_id(), third.segment_id());
    }

    #[test]
    fn shared_request_envelope_preserves_equivalent_distinct_catalogues() {
        let mut stats = SessionStats::default();
        let first_tools = Arc::new(vec![function_tool("zeta"), function_tool("exec_command")]);
        let second_tools = Arc::new(vec![function_tool("exec_command"), function_tool("zeta")]);

        let first =
            stats.request_envelope_shared("model", "provider", "build", "fixed".to_string(), Some(first_tools), 7, 11);
        let second =
            stats.request_envelope_shared("model", "provider", "build", "fixed".to_string(), Some(second_tools), 7, 11);

        assert_eq!(first.segment_id(), second.segment_id());
        assert_eq!(first.catalogue_hash(), second.catalogue_hash());
        assert_eq!(first.ordered_tools(), second.ordered_tools());
    }

    #[test]
    fn compaction_reserves_exactly_one_new_segment() {
        let mut stats = SessionStats::default();
        let first = stats.request_envelope("model", "provider", "build", "fixed".to_string(), vec![], 7);
        let before_bytes = serde_json::to_vec(&(
            first.system_prompt().to_string(),
            first.ordered_tools().as_ref().clone(),
            first.instruction_digest(),
        ))
        .expect("serialize request envelope");
        let transition = stats.begin_request_segment(SegmentBoundaryReason::Compaction);
        let second = stats.request_envelope("model", "provider", "build", "fixed".to_string(), vec![], 7);
        let after_bytes = serde_json::to_vec(&(
            first.system_prompt().to_string(),
            first.ordered_tools().as_ref().clone(),
            first.instruction_digest(),
        ))
        .expect("serialize request envelope");

        assert_eq!(transition.boundary_reason, SegmentBoundaryReason::Compaction);
        assert_eq!(transition.previous_segment_id.as_deref(), Some(first.segment_id()));
        assert_eq!(transition.new_segment_id, second.segment_id());
        assert_ne!(first.segment_id(), second.segment_id());
        assert_eq!(before_bytes, after_bytes);
    }

    #[test]
    fn tool_catalogue_observability_is_change_only() {
        let mut stats = SessionStats::default();
        let tools = vec!["exec_command".to_string(), "search_tools".to_string()];
        let skills = vec!["rust".to_string()];

        assert!(stats.note_tool_catalogue_observability_change(&tools, 5, 2, 3, &skills));
        assert!(!stats.note_tool_catalogue_observability_change(&tools, 5, 2, 3, &skills));
        assert!(stats.note_tool_catalogue_observability_change(&tools, 6, 2, 4, &skills));
    }

    #[test]
    fn record_tool_normalizes_exec_aliases() {
        let mut stats = SessionStats::default();
        stats.record_tool(tools::UNIFIED_EXEC);
        stats.record_tool("shell");
        stats.record_tool("exec_pty_cmd");
        stats.record_tool(tools::EXEC_COMMAND);

        assert_eq!(stats.sorted_tools(), vec![tools::UNIFIED_EXEC.to_string()]);
    }

    /// Thin delegation check: `SessionStats` forwards to the embedded
    /// `RequestGapTracker` correctly. Exhaustive edge-case coverage
    /// (no-prior-request, below-threshold, above-threshold) lives on
    /// `RequestGapTracker`'s own unit tests in
    /// `diapason_core::llm::request_gap`.
    #[test]
    fn cache_gap_exceeds_delegates_to_request_gap_tracker() {
        let mut stats = SessionStats::default();
        assert!(!stats.has_sent_request());
        assert_eq!(stats.cache_gap_exceeds(Duration::from_millis(1)), None);

        stats.note_request_sent();
        assert!(stats.has_sent_request());
        thread::sleep(Duration::from_millis(15));
        let gap = stats.cache_gap_exceeds(Duration::from_millis(5));
        assert!(gap.is_some_and(|elapsed| elapsed >= Duration::from_millis(15)));
    }

    #[test]
    fn follow_up_prompts_force_conclusion_after_stall() {
        let mut stats = SessionStats::default();
        stats.mark_turn_stalled(true, Some("turn blocked".to_string()));

        let action = stats.register_follow_up_prompt("continue");
        assert_eq!(action, FollowUpPromptAction::RecoverFromStall { stall_reason: Some("turn blocked".to_string()) });
        assert!(stats.turn_stalled());
        assert_eq!(stats.turn_stall_reason(), Some("turn blocked"));
    }

    #[test]
    fn verification_pending_survives_stall_recovery_until_explicitly_cleared() {
        let mut stats = SessionStats::default();
        stats.set_verification_snapshot((true, 0));
        stats.mark_turn_stalled(true, Some("verification pending".to_string()));
        stats.mark_turn_stalled(false, None);

        assert!(stats.verification_snapshot().0);
        stats.set_verification_snapshot((false, 0));
        assert!(!stats.verification_snapshot().0);
    }

    #[test]
    fn non_follow_up_resets_follow_up_tracking() {
        let mut stats = SessionStats::default();
        stats.mark_turn_stalled(true, Some("turn aborted".to_string()));
        let _ = stats.register_follow_up_prompt("continue");
        let _ = stats.register_follow_up_prompt("continue");
        assert!(stats.turn_stalled());
        assert_eq!(stats.turn_stall_reason(), Some("turn aborted"));

        assert_eq!(stats.register_follow_up_prompt("run tests and summarize"), FollowUpPromptAction::None);
        assert!(!stats.turn_stalled());
        assert_eq!(stats.turn_stall_reason(), None);
    }

    #[test]
    fn follow_up_prompt_variants_are_detected() {
        let mut stats = SessionStats::default();
        assert_eq!(stats.register_follow_up_prompt("continue."), FollowUpPromptAction::None);
        assert_eq!(stats.register_follow_up_prompt("continue with your recommendation"), FollowUpPromptAction::None);
        assert_eq!(stats.register_follow_up_prompt("please continue"), FollowUpPromptAction::ForceConclusion);
    }

    #[test]
    fn suppressed_follow_up_prompt_is_ignored_once() {
        let mut stats = SessionStats::default();
        stats.mark_turn_stalled(true, Some("turn blocked".to_string()));
        stats.suppress_next_follow_up_prompt();

        assert_eq!(stats.register_follow_up_prompt("continue"), FollowUpPromptAction::None);
        assert!(stats.turn_stalled());
        assert_eq!(stats.turn_stall_reason(), Some("turn blocked"));

        assert!(stats.register_follow_up_prompt("continue").is_stalled_recovery());
    }

    #[test]
    fn suppressed_non_follow_up_still_clears_stall_state() {
        let mut stats = SessionStats::default();
        stats.mark_turn_stalled(true, Some("turn blocked".to_string()));
        stats.suppress_next_follow_up_prompt();

        assert_eq!(stats.register_follow_up_prompt("run tests and summarize"), FollowUpPromptAction::None);
        assert!(!stats.turn_stalled());
        assert_eq!(stats.turn_stall_reason(), None);
    }

    #[test]
    fn follow_up_prompt_action_exposes_stall_reason() {
        let action = FollowUpPromptAction::RecoverFromStall { stall_reason: Some("blocked".to_string()) };

        assert!(action.should_force_autonomous_response());
        assert!(action.is_stalled_recovery());
        assert_eq!(action.stall_reason(), Some("blocked"));
    }

    #[test]
    fn helper_detects_follow_up_variants() {
        assert!(is_follow_up_prompt_like("continue"));
        assert!(is_follow_up_prompt_like("continue."));
        assert!(is_follow_up_prompt_like("please continue"));
        assert!(is_follow_up_prompt_like("Continue autonomously from the last stalled turn. Stall reason: x."));
        assert!(!is_follow_up_prompt_like("run tests and summarize"));
    }

    #[test]
    fn safe_mode_prompts_are_disabled_for_auto_permission() {
        assert!(!should_enforce_safe_mode_prompts(false, true, Some(WorkspaceTrustLevel::ToolsPolicy),));
    }

    #[test]
    fn auto_permission_denials_trigger_prompt_fallback_after_threshold() {
        let mut stats = SessionStats::default();

        assert!(!stats.record_auto_permission_denial(
            AutoPermissionDenial {
                stage: "stage2",
                reason: "blocked".to_string(),
                matched_rule: Some("rule".to_string()),
                matched_exception: None,
            },
            3,
            20,
        ));
        assert!(!stats.auto_permission_prompt_fallback_active());

        assert!(!stats.record_auto_permission_denial(
            AutoPermissionDenial {
                stage: "stage2",
                reason: "blocked".to_string(),
                matched_rule: Some("rule".to_string()),
                matched_exception: None,
            },
            3,
            20,
        ));
        assert!(!stats.auto_permission_prompt_fallback_active());

        assert!(stats.record_auto_permission_denial(
            AutoPermissionDenial {
                stage: "stage2",
                reason: "blocked".to_string(),
                matched_rule: Some("rule".to_string()),
                matched_exception: None,
            },
            3,
            20,
        ));
        assert!(stats.auto_permission_prompt_fallback_active());
    }

    #[test]
    fn prompt_cache_fingerprint_reports_expected_change_reasons() {
        let mut stats = SessionStats::default();

        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5", 11, Some(22)), "model");
        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5", 11, Some(22)), "unchanged");
        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5", 33, Some(22)), "stable_prefix");
        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5", 33, Some(44)), "tool_catalog");
        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5", 55, Some(66)), "stable_prefix+tool_catalog");
        assert_eq!(stats.record_prompt_cache_fingerprint("gpt-5-mini", 55, Some(66)), "model");

        assert_eq!(
            stats.prompt_cache_diagnostics(),
            PromptCacheDiagnostics {
                observations: 6,
                model_changes: 2,
                unchanged: 1,
                stable_prefix_changes: 1,
                tool_catalogue_changes: 1,
                combined_changes: 1,
                last_change_reason: Some("model".to_string()),
                last_stable_prefix_hash: Some(55),
                last_tool_catalogue_hash: Some(66),
            }
        );
    }

    #[test]
    fn fresh_execution_reset_clears_context_lineage_and_diagnostics() {
        let mut stats = SessionStats::default();
        stats.set_prompt_cache_lineage_id(Some("lineage-1".to_string()));
        stats.record_prompt_cache_fingerprint("gpt-5", 11, Some(22));
        stats.request_envelope("model", "provider", "build", "fixed".to_string(), vec![], 7);
        stats.note_request_sent();
        stats.set_stop_reason(Some("length".to_string()));

        stats.reset_for_fresh_execution();

        assert_eq!(stats.prompt_cache_lineage_id(), None);
        assert_eq!(stats.prompt_cache_diagnostics(), PromptCacheDiagnostics::default());
        assert!(!stats.has_sent_request());
        assert_eq!(stats.stop_reason(), None);
        assert!(stats.request_envelope.is_none());
        assert!(stats.request_envelope_identity.is_none());
        assert!(stats.pending_request_segment_id.is_none());
    }

    #[test]
    fn previous_response_chain_clears_only_matching_scope() {
        let mut stats = SessionStats::default();
        let openai_messages = vec![diapason_core::llm::provider::Message::user("hello".to_string())];
        let gemini_messages = vec![diapason_core::llm::provider::Message::user("hi".to_string())];
        stats.set_previous_response_chain("openai", "gpt-5.6-sol", Some("resp_openai"), &openai_messages);
        stats.set_previous_response_chain("gemini", "gemini-2.5-pro", Some("resp_gemini"), &gemini_messages);

        stats.clear_previous_response_chain_for("openai", "gpt-5.6-sol");

        assert_eq!(stats.previous_response_id_for("openai", "gpt-5.6-sol"), None);
        assert_eq!(stats.previous_response_chain_for("openai", "gpt-5.6-sol"), None);
        assert_eq!(stats.previous_response_id_for("gemini", "gemini-2.5-pro"), Some("resp_gemini".to_string()));
        assert_eq!(
            stats
                .previous_response_chain_for("gemini", "gemini-2.5-pro")
                .map(|chain| chain.messages.as_slice()),
            Some(gemini_messages.as_slice())
        );
    }

    #[test]
    fn shared_previous_response_chain_setter_preserves_message_arc() {
        let mut stats = SessionStats::default();
        let messages = Arc::new(vec![diapason_core::llm::provider::Message::user("hello".to_string())]);

        stats.set_previous_response_chain_shared(
            "gemini",
            "gemini-2.5-pro",
            Some("resp_gemini"),
            Arc::clone(&messages),
        );

        let stored_messages = &stats
            .previous_response_chain_for("gemini", "gemini-2.5-pro")
            .expect("shared response chain should be recorded")
            .messages;
        assert!(Arc::ptr_eq(&messages, stored_messages));
    }

    #[test]
    fn safe_mode_prompts_follow_workspace_trust_for_edit_mode() {
        assert!(should_enforce_safe_mode_prompts(false, false, Some(WorkspaceTrustLevel::ToolsPolicy),));
        assert!(!should_enforce_safe_mode_prompts(false, false, Some(WorkspaceTrustLevel::FullAuto),));
        assert!(should_enforce_safe_mode_prompts(false, false, None));
    }
}
