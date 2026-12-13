//! Admit complete user instructions and bounded history against the model window.
//!
//! This module owns shared compaction request/output budgets and the typed
//! protected-instruction refusal. History composition stays in `history`;
//! optional-message selection stays in `bounded_history`.

use super::CompactionConfig;
use super::bounded_history::{bound_summary_source, protected_user_indices, select_bounded_history};
use super::history::build_summary_prompt;
use super::protocol::continuity_tail;
use crate::llm::provider::{LLMProvider, LLMRequest, Message, MessageRole};
use anyhow::{Result, anyhow};
use chrono::Utc;
use std::borrow::Cow;

/// Reserve model capacity for framing, memory and the next response.
const COMPACTION_CONTEXT_OVERHEAD_FRACTION_DENOMINATOR: usize = 8;
const COMPACTION_CONTEXT_FIXED_OVERHEAD_TOKENS: usize = 512;
const MAX_SUMMARY_ADMISSION_ATTEMPTS: usize = 3;
pub(super) const COMPACTION_LOSS_NOTICE: &str = "[Compaction loss: source messages were shortened or omitted before summarization; some original details are unavailable.]";

/// Reserve model-window space for framing and the next response. A provider
/// capacity of zero is unknown, so no hard history budget can be imposed here.
pub(super) fn compaction_history_budget(provider: &dyn LLMProvider, model: &str) -> Option<usize> {
    summary_request_budget(provider, model, None)
}

/// Limit optional prefix retention to capacity left after the continuity tail;
/// complete protected instructions are checked separately against the hard budget.
pub(super) fn context_bounded_compaction_config(
    provider: &dyn LLMProvider,
    model: &str,
    history: &[Message],
    config: &CompactionConfig,
) -> CompactionConfig {
    let mut bounded = config.clone();
    if let Some(history_budget) = compaction_history_budget(provider, model) {
        let continuity_tokens = continuity_tail(history).iter().map(Message::estimate_tokens).sum::<usize>();
        bounded.retained_user_message_tokens = bounded
            .retained_user_message_tokens
            .min(history_budget.saturating_sub(continuity_tokens));
    }
    bounded
}

/// Apply the model-window budget to provider-native results as well as local
/// results. Native providers can return a large prefix or metadata-heavy tool
/// calls, so retaining the tail alone is not sufficient to guarantee that the
/// next request fits.
pub(super) fn bound_compacted_history_to_context(
    mut compacted: Vec<Message>,
    provider: &dyn LLMProvider,
    model: &str,
    has_loss: bool,
) -> Result<Vec<Message>> {
    let notice = (has_loss || history_has_loss_notice(&compacted)).then(|| {
        compacted.retain(|message| !is_loss_notice(message));
        Message::system(COMPACTION_LOSS_NOTICE.to_owned())
    });

    if let Some(history_budget) = compaction_history_budget(provider, model) {
        ensure_protected_user_budget(&compacted, provider, model)?;
        let notice_tokens = notice.as_ref().map_or(0, Message::estimate_tokens);
        let available = history_budget.saturating_sub(notice_tokens);
        if notice_tokens > history_budget || (notice.is_some() && protected_user_tokens(&compacted) > available) {
            return Err(anyhow!("Cannot compact history: no context length budget remains for the loss notice"));
        }
        if history_tokens(&compacted) > available {
            compacted = select_bounded_history(&compacted, available, true);
        }
    }

    if let Some(notice) = notice {
        compacted.insert(0, notice);
    }
    Ok(compacted)
}

pub(super) fn history_has_loss_notice(history: &[Message]) -> bool {
    history
        .iter()
        .any(|message| is_loss_notice(message) || has_legacy_loss_notice(message))
}

fn is_loss_notice(message: &Message) -> bool {
    message.role == MessageRole::System && message.content.as_text() == COMPACTION_LOSS_NOTICE
}

fn has_legacy_loss_notice(message: &Message) -> bool {
    if message.role != MessageRole::System {
        return false;
    }
    let text = message.content.as_text();
    text.strip_prefix(super::SUMMARY_PREFIX)
        .or_else(|| text.strip_prefix(super::DETAIL_PREFIX))
        .and_then(|summary| summary.lines().next())
        .is_some_and(|line| {
            line.starts_with("[Compaction omitted ")
                && line.ends_with(" source messages before summarization; their contents are unavailable.]")
        })
}

fn protected_user_tokens(history: &[Message]) -> usize {
    protected_user_indices(history)
        .into_iter()
        .map(|index| history[index].estimate_tokens())
        .sum()
}

fn history_tokens(history: &[Message]) -> usize {
    history.iter().map(Message::estimate_tokens).sum()
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Cannot compact history: original task and latest user instructions require {protected_tokens} tokens, \
     exceeding the model context length budget of {history_budget}; user instructions were left unchanged"
)]
struct ProtectedUserBudgetExceeded {
    protected_tokens: usize,
    history_budget: usize,
}

/// Identify our own protected-instruction refusal through error context without
/// interpreting provider-controlled error text as an internal budget failure.
pub(crate) fn is_protected_user_budget_error(error: &anyhow::Error) -> bool {
    error.is::<ProtectedUserBudgetExceeded>()
}

/// Refuse before provider work if the complete first/latest source user turns
/// exceed the known model budget. This check never clips or mutates either turn.
pub(super) fn ensure_protected_user_budget(history: &[Message], provider: &dyn LLMProvider, model: &str) -> Result<()> {
    if let Some(history_budget) = compaction_history_budget(provider, model) {
        let protected_tokens = protected_user_tokens(history);
        if protected_tokens > history_budget {
            return Err(ProtectedUserBudgetExceeded { protected_tokens, history_budget }.into());
        }
    }
    Ok(())
}

/// Bounded summary source and whether any earlier work was shortened or omitted.
pub(super) struct SummaryHistory<'a> {
    pub(super) messages: Cow<'a, [Message]>,
    pub(super) has_loss: bool,
}

impl<'a> SummaryHistory<'a> {
    pub(super) fn bounded(history: &'a [Message], budget: Option<usize>) -> Self {
        let inherited_loss = history_has_loss_notice(history);
        if let Some(budget) = budget
            && history_tokens(history) > budget
        {
            let notice = Message::system(COMPACTION_LOSS_NOTICE.to_owned());
            let selected = bound_summary_source(history, budget.saturating_sub(notice.estimate_tokens()));
            let has_loss = selected.has_loss || inherited_loss;
            let mut messages = selected.messages;
            if has_loss && !messages.iter().any(is_loss_notice) {
                messages.insert(0, notice);
            }
            return Self { messages: Cow::Owned(messages), has_loss };
        }
        Self {
            messages: Cow::Borrowed(history),
            has_loss: inherited_loss,
        }
    }
}

#[derive(Debug)]
pub(super) struct FlatSummaryRequest {
    pub(super) message: Message,
    pub(super) has_loss: bool,
}

pub(super) fn prepare_flat_summary(
    history: &[Message],
    provider: &dyn LLMProvider,
    model: &str,
    instructions: &str,
    max_output_tokens: Option<u32>,
) -> Result<FlatSummaryRequest> {
    ensure_protected_user_budget(history, provider, model)?;
    let request_budget = summary_request_budget(provider, model, max_output_tokens);
    let mut source_budget = request_budget;
    let now = Utc::now();
    for _ in 0..MAX_SUMMARY_ADMISSION_ATTEMPTS {
        let source = SummaryHistory::bounded(history, source_budget);
        let prompt = build_summary_prompt(&source.messages, instructions, now);
        let admitted = FlatSummaryRequest {
            message: Message::user(prompt.text),
            has_loss: source.has_loss || prompt.has_loss,
        };
        let Some(budget) = request_budget else {
            return Ok(admitted);
        };
        let excess = admitted.message.estimate_tokens().saturating_sub(budget);
        if excess == 0 {
            return Ok(admitted);
        }
        // Recover optional space without clipping user instructions or tool IDs.
        // The formatted message must still pass admission on the next attempt.
        source_budget =
            source_budget.map(|current| current.min(history_tokens(&source.messages)).saturating_sub(excess));
    }
    Err(summary_request_budget_error())
}

/// Check the exact formatted messages before dispatching a hierarchical pass.
pub(super) fn ensure_summary_request_budget(provider: &dyn LLMProvider, request: &LLMRequest) -> Result<()> {
    if summary_request_budget(provider, &request.model, request.max_tokens)
        .is_some_and(|budget| history_tokens(&request.messages) > budget)
    {
        return Err(summary_request_budget_error());
    }
    Ok(())
}

fn summary_request_budget(provider: &dyn LLMProvider, model: &str, max_output_tokens: Option<u32>) -> Option<usize> {
    let context_size = provider.effective_context_size(model);
    // Preserve the usual response allowance unless the request asks for more.
    let reserve =
        (context_size / COMPACTION_CONTEXT_OVERHEAD_FRACTION_DENOMINATOR).max(max_output_tokens.unwrap_or(0) as usize);
    (context_size > 0).then(|| {
        context_size
            .saturating_sub(reserve)
            .saturating_sub(COMPACTION_CONTEXT_FIXED_OVERHEAD_TOKENS)
    })
}

fn summary_request_budget_error() -> anyhow::Error {
    anyhow!("Cannot compact history: formatted summary request exceeds the model context length budget")
}
