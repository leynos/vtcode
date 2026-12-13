//! Compose local and provider-compacted histories from summaries and source turns.
//!
//! Continuity selection owns latest steering, retention owns optional prefix
//! history, and source user messages remain authoritative over provider rewrites.
//! This module does not admit model requests or publish live history.

use super::protocol::{complete_protocol_prefix, continuity_tail, continuity_tail_selection, split_continuity_history};
use super::{CompactionConfig, SUMMARY_PREFIX};
use crate::llm::provider::{Message, MessageRole};
use crate::llm::utils::truncate_to_token_limit;
use chrono::{DateTime, Utc};
use diapason_commons::sanitizer::redact_secrets;
use retention::{UserRetentionPolicy, collect_retained_user_messages};
use std::fmt::Write;

pub(super) mod retention;

const SUMMARY_TOOL_ARGUMENT_TOKENS: usize = 256;
const SUMMARY_ARGUMENT_OMISSION: &str = " [tool arguments truncated]";

pub(super) struct FormattedSummaryPrompt {
    pub(super) text: String,
    pub(super) has_loss: bool,
}

/// Format visible history for summarization without provider reasoning traces.
/// Include the provided work independently of later retention decisions;
/// request-budget admission remains the caller's responsibility. The timestamp
/// is supplied by the caller so this formatter stays deterministic.
pub(super) fn build_summary_prompt(
    history: &[Message],
    instructions: &str,
    now: DateTime<Utc>,
) -> FormattedSummaryPrompt {
    // Pre-size for the header plus every (non-empty) message body, avoiding
    // repeated reallocations while the summary prompt is assembled.
    let estimated_len =
        instructions.len() + history.iter().map(|m| m.content.as_text().len()).sum::<usize>() + history.len() * 16;
    let mut formatted = String::with_capacity(estimated_len);
    let mut has_loss = false;
    let _ = writeln!(&mut formatted, "Summary requested at {}.\n{}", now.to_rfc3339(), instructions);

    for message in history {
        let role = match message.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        };
        let content = message.content.as_text();
        let has_calls = message.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty());
        if content.trim().is_empty() && !has_calls {
            continue;
        }
        let _ = writeln!(&mut formatted, "\n[{role}]");
        if !content.trim().is_empty() {
            let _ = writeln!(&mut formatted, "{}", content.trim());
        }
        if let Some(calls) = &message.tool_calls {
            for call in calls {
                let name = call.tool_name().unwrap_or(&call.call_type);
                let _ = writeln!(
                    &mut formatted,
                    "tool call id={} name={}",
                    redact_secrets(call.id.clone()),
                    redact_secrets(name.to_string())
                );
                if let Some(arguments) = call.raw_input() {
                    let redacted = redact_secrets(arguments.to_string());
                    let bounded = truncate_to_token_limit(&redacted, SUMMARY_TOOL_ARGUMENT_TOKENS);
                    let marker = if bounded.len() < redacted.len() {
                        has_loss = true;
                        SUMMARY_ARGUMENT_OMISSION
                    } else {
                        ""
                    };
                    let _ = writeln!(&mut formatted, "arguments: {bounded}{marker}");
                }
            }
        }
        if let Some(call_id) = &message.tool_call_id {
            let _ = writeln!(&mut formatted, "tool result for id={}", redact_secrets(call_id.clone()));
        }
    }

    FormattedSummaryPrompt { text: formatted, has_loss }
}

/// Assemble a summary, optional retained prefix and complete continuity tail.
/// Read optional retention settings from the resolved compaction configuration.
/// When the tail owns the latest user turn, only the prefix's original task is
/// protected; its other user turns remain subject to optional retention limits.
pub(crate) fn build_local_compacted_history(
    history: &[Message],
    summary: &str,
    config: &CompactionConfig,
    include_continuity_tail: bool,
) -> Vec<Message> {
    let (retention_history, continuity) = if include_continuity_tail {
        split_continuity_history(history)
    } else {
        (history, Vec::new())
    };
    let retention_policy = if continuity.is_empty() {
        UserRetentionPolicy::WholeHistory
    } else {
        UserRetentionPolicy::BeforeContinuityTail
    };
    let retained_users = collect_retained_user_messages(
        retention_history,
        config.retained_user_message_tokens,
        config.retained_user_messages,
        retention_policy,
    );
    let mut new_history = Vec::with_capacity(retained_users.len().saturating_add(1));
    new_history.push(Message::system(format!("{SUMMARY_PREFIX}{}", summary.trim())));
    new_history.extend(retained_users);

    // Continuity anchor: retain the newest complete protocol groups verbatim
    // within the fixed tail budget. Duplicate message text is still valid
    // across turns, so preserve the sequence by index rather than deduplicating
    // on role/content.
    if include_continuity_tail {
        for message in continuity {
            new_history.push(message);
        }
    }
    new_history
}

/// Apply the resolved retention configuration to a generated local summary.
pub(super) fn build_summary_compacted_history(
    history: &[Message],
    summary: impl AsRef<str>,
    config: &CompactionConfig,
    include_continuity_tail: bool,
) -> Vec<Message> {
    build_local_compacted_history(history, summary.as_ref(), config, include_continuity_tail)
}

/// Keep the provider's compacted prefix, but apply the same bounded protocol
/// tail rules used by local compaction. A provider may return a summary only;
/// that remains valid, while malformed trailing tool calls are discarded.
pub(super) fn normalize_provider_compacted_history(
    compacted: Vec<Message>,
    fallback_history: &[Message],
) -> Vec<Message> {
    // Echoing the source is a provider no-op. Preserve its exact ordering,
    // repeated tool reads and metadata so callers can recognize that no
    // compaction occurred. Incomplete echoed tool batches still require
    // normalization, and the caller still enforces the model budget.
    let echoed = compacted == fallback_history;
    if echoed && complete_protocol_prefix(fallback_history) == fallback_history.len() {
        return compacted;
    }

    // Provider compaction may rewrite or omit user instructions. Its prefix is
    // useful summary state, but the source history owns the authoritative task
    // and sequence of steering messages. An echoed source contributes only its
    // system messages and the source tail owns the retained turns; only a
    // provider-authored prefix may also contribute its plain assistant reports.
    let mut normalized = compacted
        .into_iter()
        .filter(|message| {
            message.role == MessageRole::System
                || (!echoed
                    && message.role == MessageRole::Assistant
                    && message.tool_calls.as_ref().is_none_or(Vec::is_empty))
        })
        .collect::<Vec<_>>();
    let tail_start = continuity_tail_selection(fallback_history)
        .map(|selection| selection.range.start)
        .unwrap_or(fallback_history.len());
    if let Some(first) = fallback_history.iter().position(|message| message.role == MessageRole::User)
        && first < tail_start
    {
        normalized.push(fallback_history[first].clone());
    }
    normalized.extend(continuity_tail(fallback_history));
    normalized
}
