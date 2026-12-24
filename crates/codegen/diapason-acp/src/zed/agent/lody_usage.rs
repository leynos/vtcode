//! Publishes prompt usage and advertises the Lody usage capability, including
//! the `_lody/session/usage_update` extension notification.

use crate::acp;
#[cfg(test)]
use crate::zed::connection::ConnectionHandle;
use diapason_core::llm::Usage;
use diapason_core::llm::usage_cost::{TurnUsage, UsageProfile, resolve_turn_usage};
use diapason_core::usage_profile;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use tracing::{field, info_span, warn};

use super::redaction::{detail_correlation, elapsed_millis};
use super::task_lifecycle::bounded_session_correlation;
use super::{ZedAgent, lody::lody_capabilities_mut};

pub(super) const LODY_SESSION_USAGE_UPDATE_METHOD: &str = "_lody/session/usage_update";

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LodyUsage {
    input_tokens: u32,
    output_tokens: u32,
    cache_read_input_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_creation_input_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_output_tokens: Option<u32>,
    #[serde(rename = "costUSD", skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LodySessionUsageUpdate<'a> {
    session_id: &'a str,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    meta: Option<serde_json::Value>,
    usage: LodyUsage,
    model_usage: BTreeMap<&'a str, LodyUsage>,
}

/// Usage accumulated only for the current ACP prompt. Lody v1 replaces staged
/// updates before flush, so each v1 notification is a cumulative snapshot.
pub(super) struct LodyPromptUsage {
    // Scope the cumulative baseline to one prompt, including across restarts.
    scope_id: String,
    total: Option<LodyUsage>,
    by_model: BTreeMap<String, LodyUsage>,
}

/// Supplies a new identity when an ACP prompt starts.
pub(super) trait UsageScopeSource: Send + Sync {
    fn scope_id(&self) -> String;
}

struct SystemUsageScopeSource;

impl UsageScopeSource for SystemUsageScopeSource {
    fn scope_id(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

pub(super) fn usage_scope_source() -> Arc<dyn UsageScopeSource> {
    Arc::new(SystemUsageScopeSource)
}

impl LodyUsage {
    fn from_turn(usage: TurnUsage, version: u8) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            output_tokens: if version == 1 {
                usage
                    .output_tokens
                    .saturating_add(usage.reasoning_output_tokens.unwrap_or_default())
            } else {
                usage.output_tokens
            },
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            reasoning_output_tokens: usage.reasoning_output_tokens,
            cost_usd: usage.cost_usd,
            context_window: usage.context_window,
        }
    }

    fn add(&mut self, next: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(next.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(next.output_tokens);
        self.cache_read_input_tokens = self.cache_read_input_tokens.saturating_add(next.cache_read_input_tokens);
        self.cache_creation_input_tokens =
            sum_optional_count(self.cache_creation_input_tokens, next.cache_creation_input_tokens);
        self.reasoning_output_tokens = sum_optional_count(self.reasoning_output_tokens, next.reasoning_output_tokens);
        self.cost_usd = match (self.cost_usd, next.cost_usd) {
            (Some(previous), Some(current)) => Some(previous + current).filter(|cost| cost.is_finite()),
            _ => None,
        };
        self.context_window = next.context_window;
    }
}

fn sum_optional_count(previous: Option<u32>, next: Option<u32>) -> Option<u32> {
    match (previous, next) {
        (None, None) => None,
        (previous, next) => Some(previous.unwrap_or_default().saturating_add(next.unwrap_or_default())),
    }
}

impl LodyPromptUsage {
    pub(super) fn new(scope_id: String) -> Self {
        Self { scope_id, total: None, by_model: BTreeMap::new() }
    }

    fn observe<'a>(&'a mut self, session_id: &'a str, model: &str, usage: TurnUsage) -> LodySessionUsageUpdate<'a> {
        let next = LodyUsage::from_turn(usage, 1);
        let total = match &mut self.total {
            Some(total) => {
                total.add(&next);
                total.clone()
            }
            None => {
                self.total = Some(next.clone());
                next.clone()
            }
        };
        let _model_total = self
            .by_model
            .entry(model.to_string())
            .and_modify(|total| total.add(&next))
            .or_insert(next);
        LodySessionUsageUpdate {
            session_id,
            meta: Some(serde_json::json!({"lody": {"usageScopeId": self.scope_id}})),
            usage: total,
            model_usage: self
                .by_model
                .iter()
                .map(|(model, usage)| (model.as_str(), usage.clone()))
                .collect(),
        }
    }
}

pub(super) fn add_lody_usage_capability(capabilities: &mut acp::AgentCapabilities, version: u8) {
    let usage = serde_json::json!({ "version": version });
    if let Some(lody) = lody_capabilities_mut(capabilities) {
        let _ = lody.insert("usage".to_string(), usage);
    }
}

/// Project one turn's resolved usage into the Lody delta contract.
///
/// The domain boundary has already decided input semantics, reasoning/output
/// split, and cost; this function only names those values on the wire. Every
/// optional field stays absent when the domain resolved none, so the payload
/// never claims a window or cost the provider did not supply.
fn usage_notification(
    session_id: &acp::SessionId,
    model: &str,
    usage: TurnUsage,
) -> anyhow::Result<acp::ExtNotification> {
    let delta = LodyUsage::from_turn(usage, 2);
    let payload = LodySessionUsageUpdate {
        session_id: session_id.0.as_ref(),
        meta: None,
        usage: delta.clone(),
        model_usage: BTreeMap::from([(model, delta)]),
    };
    let params = serde_json::value::to_raw_value(&payload)?;
    Ok(acp::ExtNotification::new(LODY_SESSION_USAGE_UPDATE_METHOD, Arc::from(params)))
}

fn cumulative_usage_notification(
    session_id: &acp::SessionId,
    model: &str,
    usage: TurnUsage,
    accumulated: &mut LodyPromptUsage,
) -> anyhow::Result<acp::ExtNotification> {
    let payload = accumulated.observe(session_id.0.as_ref(), model, usage);
    let params = serde_json::value::to_raw_value(&payload)?;
    Ok(acp::ExtNotification::new(LODY_SESSION_USAGE_UPDATE_METHOD, Arc::from(params)))
}

/// The model a provider actually served.
///
/// A router can answer a request with a different model than the one it was
/// asked for, so the response wins whenever it names one. Resolving this once
/// keeps the reported attribution and the pricing profile describing the same
/// model.
fn effective_model<'a>(session_model: &'a str, response: &'a diapason_core::llm::provider::LLMResponse) -> &'a str {
    if response.model.is_empty() {
        session_model
    } else {
        response.model.as_str()
    }
}

/// Resolve the usage profile for one turn, separating the two questions a
/// profile answers.
///
/// Pricing and the context window describe the model that produced the
/// response, so they follow the served model the provider reported. Input-token
/// semantics describe how that provider shaped the counts, which the request's
/// routing decided: a gateway can answer with a dated snapshot or alias that is
/// not a configured profile key, and looking semantics up by the served name
/// would then fall back to the provider default and misreport whether cache
/// tokens are already inside `prompt_tokens`. The routed profile supplies the
/// semantics; the served profile supplies everything else.
fn publication_profile(
    custom_providers: &[diapason_config::core::CustomProviderConfig],
    provider: &str,
    routed_model: &str,
    served_model: &str,
) -> UsageProfile {
    let served = usage_profile(custom_providers, provider, served_model);
    let routed = usage_profile(custom_providers, provider, routed_model);
    UsageProfile { exclusive_input: routed.exclusive_input, ..served }
}

pub(super) fn response_usage_notification(
    session_id: &acp::SessionId,
    fallback_model: &str,
    response: &diapason_core::llm::provider::LLMResponse,
    profile: UsageProfile,
) -> anyhow::Result<Option<acp::ExtNotification>> {
    let Some(usage) = response.usage.as_ref() else {
        return Ok(None);
    };
    usage_notification(session_id, effective_model(fallback_model, response), resolve_turn_usage(usage, profile))
        .map(Some)
}

#[cfg(test)]
fn send_usage_update(
    client: &ConnectionHandle,
    session_id: &acp::SessionId,
    model: &str,
    usage: &Usage,
    profile: UsageProfile,
) -> anyhow::Result<()> {
    client
        .send_ext_notification(usage_notification(session_id, model, resolve_turn_usage(usage, profile))?)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

/// Records a failed usage publication on its span and in the bounded metrics.
///
/// The session is identified only by its bounded correlation hash. The
/// transport or serialization error may embed provider payload, paths, URLs or
/// personal data, so the warning carries fixed fields and a bounded digest
/// rather than the error's rendering.
///
/// Both instants come from the agent's publication clock, so the reported
/// elapsed time is a function of explicit inputs rather than the ambient
/// process clock.
fn record_usage_failure(
    span: &tracing::Span,
    started_at: Instant,
    finished_at: Instant,
    metrics: &diapason_core::metrics::MetricsCollector,
    error_category: &'static str,
    session_correlation: &str,
    error: &dyn std::fmt::Display,
) {
    let elapsed_ms = elapsed_millis(started_at, finished_at);
    let detail = error.to_string();
    let _outcome_recorded = span.record("outcome", "failed");
    let _elapsed_ms_recorded = span.record("elapsed_ms", elapsed_ms);
    let _error_category_recorded = span.record("error_category", error_category);
    metrics.record_acp_usage_notification(false);
    warn!(
        session_correlation,
        error_category,
        elapsed_ms,
        error_bytes = detail.len(),
        detail_correlation = %detail_correlation(&detail),
        "Failed to publish Lody ACP usage update"
    );
}

impl ZedAgent {
    /// Publish a v1 prompt snapshot or a negotiated v2 response delta.
    ///
    /// `provider_key` is the provider the session selected — `anthropic`, a
    /// custom provider's configured name, and so on. It is deliberately not the
    /// telemetry label from [`ProviderRequestRuntime::provider_name`], which is
    /// `default` for every built-in provider: a usage profile resolved against
    /// that label would take the wrong input-token semantics and could attach a
    /// custom provider's pricing to an unrelated response.
    pub(super) fn publish_lody_usage(
        &self,
        session_id: &acp::SessionId,
        provider_key: &str,
        fallback_model: &str,
        response: &diapason_core::llm::provider::LLMResponse,
        accumulated: &mut LodyPromptUsage,
    ) {
        let Some(client) = self.client() else {
            return;
        };
        let metrics = self.local_tool_registry.metrics_collector();
        let session_correlation = bounded_session_correlation(session_id);
        let span = info_span!(
            "acp_lody_usage_notification",
            session_correlation = %session_correlation,
            outcome = field::Empty,
            elapsed_ms = field::Empty,
            error_category = field::Empty
        );
        let _span_entered = span.enter();
        let started_at = self.publication_clock.now();
        let model = effective_model(fallback_model, response);
        let profile =
            publication_profile(&self.workspace_runtime_config.custom_providers, provider_key, fallback_model, model);
        let notification = match response.usage.as_ref() {
            Some(usage) if self.lody_usage_version() == 1 => {
                cumulative_usage_notification(session_id, model, resolve_turn_usage(usage, profile), accumulated)
                    .map(Some)
            }
            _ => response_usage_notification(session_id, model, response, profile),
        };
        let notification = match notification {
            Ok(Some(notification)) => notification,
            Ok(None) => {
                let finished_at = self.publication_clock.now();
                let _outcome_recorded = span.record("outcome", "no_usage");
                let _elapsed_ms_recorded = span.record("elapsed_ms", elapsed_millis(started_at, finished_at));
                return;
            }
            Err(error) => {
                let finished_at = self.publication_clock.now();
                record_usage_failure(
                    &span,
                    started_at,
                    finished_at,
                    &metrics,
                    "serialization_failed",
                    &session_correlation,
                    &error,
                );
                return;
            }
        };
        let send_result = client.send_ext_notification(notification);
        let finished_at = self.publication_clock.now();
        if let Err(error) = send_result {
            record_usage_failure(
                &span,
                started_at,
                finished_at,
                &metrics,
                "notification_send_failed",
                &session_correlation,
                &error,
            );
            return;
        }
        let _outcome_recorded = span.record("outcome", "sent");
        let _elapsed_ms_recorded = span.record("elapsed_ms", elapsed_millis(started_at, finished_at));
        metrics.record_acp_usage_notification(true);
    }
}

#[cfg(test)]
#[path = "lody_usage/tests.rs"]
mod tests;
