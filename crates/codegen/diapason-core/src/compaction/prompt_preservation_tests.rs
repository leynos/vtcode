//! Regression coverage for complete task instructions, bounded protocol work,
//! and continuity summaries across repeated compaction and model-budget limits.

use super::context_budget::COMPACTION_LOSS_NOTICE;
use super::*;
use crate::llm::provider::{LLMError, LLMResponse};
use async_trait::async_trait;
use diapason_commons::llm::ToolCall;
use diapason_commons::message_metadata::MessageMetadata;
use std::sync::Mutex;

mod protocol_tests;

pub(super) struct RecordingProvider {
    context_size: usize,
    requests: Mutex<Vec<LLMRequest>>,
}

#[async_trait]
impl LLMProvider for RecordingProvider {
    fn name(&self) -> &str {
        "prompt-preservation"
    }
    fn supported_models(&self) -> Vec<String> {
        vec!["test".into()]
    }
    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }
    fn effective_context_size(&self, _model: &str) -> usize {
        self.context_size
    }
    async fn generate(&self, request: LLMRequest) -> Result<LLMResponse, LLMError> {
        self.requests.lock().expect("requests lock").push(request);
        Ok(LLMResponse::new("test", "Goal: preserve original instructions. Recent work: checked boundary."))
    }
}

pub(super) fn provider(context_size: usize) -> RecordingProvider {
    RecordingProvider { context_size, requests: Mutex::new(Vec::new()) }
}

pub(super) fn task_message(content: String, intent_id: &str) -> Message {
    let mut message = Message::user(content);
    message.metadata = Some(MessageMetadata::user_input(1, message.estimate_tokens()).with_intent_id(intent_id));
    message
}

/// Append correlated read work until the history reaches `target_len`.
fn append_work(history: &mut Vec<Message>, target_len: usize) {
    while history.len() + 1 < target_len {
        let call_id = format!("boundary-{}", history.len());
        history.push(Message::assistant_with_tools(
            "Inspecting boundary".into(),
            vec![ToolCall::function(call_id.clone(), "read_file".into(), "{}".into())],
        ));
        history
            .push(Message::tool_response(call_id, format!("Recent work: checked boundary. {}", "output ".repeat(400))));
    }
    if history.len() < target_len {
        history.push(Message::assistant("Boundary checked".into()));
    }
}

/// Assert every tool call has a matching result and every result a matching
/// call.
pub(super) fn assert_correlated(history: &[Message]) {
    for (index, message) in history.iter().enumerate() {
        if let Some(calls) = message.tool_calls.as_ref() {
            let result_ids = history[index + 1..]
                .iter()
                .take_while(|next| next.role == MessageRole::Tool)
                .filter_map(|next| next.tool_call_id.as_deref())
                .collect::<Vec<_>>();
            assert_eq!(result_ids.len(), calls.len());
            for call in calls {
                assert!(result_ids.contains(&call.id.as_str()));
            }
        }
        if let Some(result_id) = message.tool_call_id.as_deref() {
            assert!(
                history[..index]
                    .iter()
                    .rev()
                    .find(|prior| prior.role != MessageRole::Tool)
                    .and_then(|prior| prior.tool_calls.as_ref())
                    .is_some_and(|calls| calls.iter().any(|call| call.id == result_id))
            );
        }
    }
}

/// Repeated compaction at 152 and 457 messages must retain the complete task.
#[tokio::test]
async fn repeated_compaction_retains_complete_task_after_152_and_457_messages() {
    let provider = provider(200_000);
    let original = task_message(
        format!("Implement the complete task. {}\nEND-OF-TASK-SENTINEL", "requirement ".repeat(1_220)),
        "original-task",
    );
    let config = CompactionConfig {
        always_summarize: true,
        retained_user_message_tokens: 8,
        ..Default::default()
    };
    let mut history = vec![original.clone()];
    for target_len in [152, 457] {
        append_work(&mut history, target_len);
        assert_eq!(history.len(), target_len);
        history = compact_history_manual(&provider, "test", &history, &config, &Default::default())
            .await
            .expect("compaction")
            .0;
        let users = history
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .collect::<Vec<_>>();
        assert_eq!(users, vec![&original]);
        assert_correlated(&history);
        assert!(
            history.iter().map(Message::estimate_tokens).sum::<usize>()
                <= compaction_history_budget(&provider, "test").unwrap()
        );
    }
    for request in provider.requests.lock().expect("requests lock").iter() {
        let prompt = request.messages[0].content.as_text();
        assert!(prompt.contains("END-OF-TASK-SENTINEL"));
        assert!(prompt.contains("Recent work: checked boundary."), "summary must see active-turn work");
    }
}

#[tokio::test]
async fn prompt_larger_than_continuity_budget_survives_when_model_can_admit_it() {
    let provider = provider(200_000);
    let original = task_message(format!("{}END-LARGE-TASK", "constraint boundary ".repeat(12_000)), "large-task");
    assert!(original.estimate_tokens() > CONTINUITY_TAIL_TARGET_TOKENS);
    let mut history = vec![original.clone()];
    append_work(&mut history, 20);
    let config = CompactionConfig { always_summarize: true, ..Default::default() };
    let compacted = compact_history(&provider, "test", &history, &config)
        .await
        .expect("large task fits model");
    assert_eq!(compacted.iter().find(|message| message.role == MessageRole::User), Some(&original));
    assert!(
        compacted.iter().map(Message::estimate_tokens).sum::<usize>()
            <= compaction_history_budget(&provider, "test").unwrap()
    );
}

#[tokio::test]
async fn impossible_task_fails_before_provider_call_without_mutating_history() {
    let provider = provider(4_096);
    let history = vec![task_message("must keep every instruction ".repeat(2_000), "oversized")];
    let before = history.clone();
    let error = compact_history_manual(&provider, "test", &history, &Default::default(), &Default::default())
        .await
        .expect_err("task cannot fit");
    assert!(error.to_string().contains("user instructions were left unchanged"));
    assert_eq!(history, before);
    assert!(provider.requests.lock().expect("requests lock").is_empty());
}

#[tokio::test]
async fn original_task_and_latest_steering_keep_identity_and_chronology() {
    let provider = provider(32_768);
    let original =
        task_message(format!("Original acceptance criteria {}END-ORIGINAL", "requirement ".repeat(800)), "original");
    let steering = task_message("Keep the task scope and verify the latest boundary".into(), "steering");
    let mut history = vec![original.clone()];
    append_work(&mut history, 153);
    history.push(steering.clone());
    append_work(&mut history, 300);
    let config = CompactionConfig { always_summarize: true, ..Default::default() };
    let compacted = compact_history(&provider, "test", &history, &config).await.expect("compaction");
    let users = compacted
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .collect::<Vec<_>>();
    assert_eq!(users, vec![&original, &steering]);
    assert_correlated(&compacted);
    assert!(
        compacted.iter().map(Message::estimate_tokens).sum::<usize>()
            <= compaction_history_budget(&provider, "test").unwrap()
    );
    let requests = provider.requests.lock().expect("requests lock");
    assert!(requests[0].messages[0].estimate_tokens() < provider.context_size, "summary request must fit too");
}

#[tokio::test]
async fn prefix_user_before_continuity_tail_stays_subject_to_optional_budget() {
    let provider = provider(1_000_000);
    let original = task_message("Original task END-ORIGINAL-TASK".into(), "original");
    let optional =
        task_message(format!("{}END-OPTIONAL-STEERING", "historical instruction ".repeat(30_000)), "historical");
    let latest = task_message("Latest steering END-LATEST-TURN".into(), "latest");
    let history = vec![
        original.clone(),
        Message::assistant("Earlier completed work".into()),
        optional.clone(),
        Message::assistant("Discarded turn work: INTERMEDIATE-VERIFICATION".into()),
        latest.clone(),
        Message::assistant("Latest completed work".into()),
    ];
    let config = CompactionConfig {
        always_summarize: true,
        retained_user_message_tokens: 64,
        ..Default::default()
    };
    assert!(optional.estimate_tokens() > CONTINUITY_TAIL_TARGET_TOKENS);
    assert!(optional.estimate_tokens() > config.retained_user_message_tokens);

    let compacted = compact_history_manual(&provider, "test", &history, &config, &Default::default())
        .await
        .expect("optional history is summarized")
        .0;

    let users = compacted
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .collect::<Vec<_>>();
    assert_eq!(users, vec![&original, &latest], "prefix steering must not gain latest-user protection");
    let requests = provider.requests.lock().expect("requests lock");
    let summary_input = requests[0].messages[0].content.as_text();
    assert!(summary_input.contains("END-OPTIONAL-STEERING"), "the omitted user turn still reaches summarization");
    assert!(
        summary_input.contains("INTERMEDIATE-VERIFICATION"),
        "discarded turn work still reaches summarization"
    );
}

#[tokio::test]
async fn hierarchical_summary_includes_active_work_and_keeps_complete_task() {
    let provider = provider(32_768);
    let original = task_message("Complete task END-HIERARCHICAL-TASK".into(), "hierarchical-task");
    let mut history = vec![original.clone()];
    append_work(&mut history, 60);
    let config = CompactionConfig { hierarchical: true, ..Default::default() };
    let compacted = compact_history_manual(&provider, "test", &history, &config, &Default::default())
        .await
        .expect("hierarchical compaction")
        .0;
    assert_eq!(compacted.iter().find(|message| message.role == MessageRole::User), Some(&original));
    let requests = provider.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].messages[0]
            .content
            .as_text()
            .contains("Recent work: checked boundary.")
    );
}

#[test]
fn final_context_bound_fails_closed_for_protected_instructions() {
    let provider = provider(4_096);
    let original = task_message("preserve instruction ".repeat(2_000), "task");
    let compacted = vec![Message::system("summary".into()), original.clone()];
    let error = bound_compacted_history_to_context(compacted, &provider, "test", false)
        .expect_err("protected prompt cannot fit");
    assert!(error.to_string().contains("exceeding the model context length budget"));
    assert!(original.content.as_text().ends_with("preserve instruction "));
}

#[tokio::test]
async fn hierarchical_detail_survives_when_context_requires_bounding() {
    let provider = provider(4_096);
    let original = task_message("Complete task END-BOUNDED-HIERARCHICAL-TASK".into(), "bounded-hierarchical-task");
    let mut history = vec![original.clone()];
    append_work(&mut history, 30);
    let history_budget = compaction_history_budget(&provider, "test").expect("bounded model");
    assert!(history.iter().map(Message::estimate_tokens).sum::<usize>() > history_budget);
    let config = CompactionConfig { hierarchical: true, ..Default::default() };

    let compacted = compact_history_manual(&provider, "test", &history, &config, &Default::default())
        .await
        .expect("hierarchical compaction fits model")
        .0;

    let summaries = compacted
        .iter()
        .take_while(|message| message.role == MessageRole::System)
        .filter(|message| message.content.as_text() != COMPACTION_LOSS_NOTICE)
        .collect::<Vec<_>>();
    assert_eq!(summaries.len(), 2, "context bounding must retain both summary tiers");
    assert!(summaries[0].content.as_text().starts_with(ABSTRACT_PREFIX));
    assert!(summaries[1].content.as_text().starts_with(DETAIL_PREFIX));
    assert!(summaries[1].content.as_text().contains("Recent work: checked boundary."));
    assert!(summaries.iter().map(|message| message.estimate_tokens()).sum::<usize>() <= 4_096);
    assert_eq!(compacted.iter().find(|message| message.role == MessageRole::User), Some(&original));
    assert!(compacted.iter().map(Message::estimate_tokens).sum::<usize>() <= history_budget);
    assert_correlated(&compacted);
}

/// Work excluded before the summary request must be disclosed in both the
/// summarizer input and the retained, model-admitted history.
#[tokio::test]
async fn bounded_summary_reports_older_work_omitted_before_summarization() {
    let provider = provider(4_096);
    let original = task_message("Keep the original task END-TASK".into(), "bounded-task");
    let mut history = vec![original.clone()];
    history.push(Message::assistant_with_tools(
        "".into(),
        vec![ToolCall::function("early-call".into(), "read_file".into(), "{}".into())],
    ));
    history.push(Message::tool_response(
        "early-call".into(),
        format!("{} EARLY-RESULT-SENTINEL", "early result ".repeat(400)),
    ));
    append_work(&mut history, 220);
    history.push(Message::assistant("LATE-WORK-SENTINEL".into()));
    let budget = compaction_history_budget(&provider, "test").expect("known budget");
    assert!(history.iter().map(Message::estimate_tokens).sum::<usize>() > budget);

    let compacted = compact_history_manual(
        &provider,
        "test",
        &history,
        &CompactionConfig { always_summarize: true, ..Default::default() },
        &Default::default(),
    )
    .await
    .expect("bounded summary")
    .0;
    let requests = provider.requests.lock().expect("requests lock");
    let summary_input = requests[0].messages[0].content.as_text();
    assert!(summary_input.contains("LATE-WORK-SENTINEL"));
    assert!(!summary_input.contains("EARLY-RESULT-SENTINEL"));
    assert!(summary_input.contains(COMPACTION_LOSS_NOTICE));
    assert!(requests[0].messages[0].estimate_tokens() < provider.context_size);
    assert_eq!(compacted[0], Message::system(COMPACTION_LOSS_NOTICE.to_owned()));
    assert_eq!(compacted.iter().find(|message| message.role == MessageRole::User), Some(&original));
    assert!(compacted.iter().map(Message::estimate_tokens).sum::<usize>() <= budget);
    assert_correlated(&compacted);
}

#[tokio::test]
async fn summary_request_includes_redacted_tool_identity_and_arguments_from_discarded_turn() {
    let provider = provider(100_000);
    let original = task_message("Original task".into(), "original");
    let mut history = vec![original];
    history.push(Message::assistant_with_tools(
        "".into(),
        vec![ToolCall::function(
            "write-rare".into(),
            "write_file".into(),
            r#"{"path":"src/rare_impl.rs","api_key":"sk-1234567890abcdefghijklmnop"}"#.into(),
        )],
    ));
    history.push(Message::tool_response("write-rare".into(), "ok".into()));
    history.push(task_message("Continue the work".into(), "latest"));
    // A single complete latest turn exceeds the 20k continuity target
    // but still fits the model, so the preceding call is summary-only.
    history.push(Message::assistant("recent progress ".repeat(16_000)));
    assert!(history.last().expect("latest work").estimate_tokens() > CONTINUITY_TAIL_TARGET_TOKENS);

    // Reserve the sole pre-tail retention slot for the original user. Otherwise
    // scored non-user messages can restore the discarded call independently.
    let config = CompactionConfig {
        always_summarize: true,
        retained_user_messages: 1,
        ..Default::default()
    };
    let compacted = compact_history_manual(&provider, "test", &history, &config, &Default::default())
        .await
        .expect("summarize tool work")
        .0;
    let requests = provider.requests.lock().expect("requests lock");
    let summary_input = requests[0].messages[0].content.as_text();
    assert!(summary_input.contains("tool call id=write-rare name=write_file"));
    assert!(summary_input.contains("src/rare_impl.rs"));
    assert!(summary_input.contains("tool result for id=write-rare"));
    assert!(!summary_input.contains("sk-1234567890abcdefghijklmnop"));
    assert!(summary_input.contains("[REDACTED_SECRET]"));
    assert!(
        !compacted
            .iter()
            .any(|message| message.tool_call_id.as_deref() == Some("write-rare"))
    );
    assert!(
        compacted.iter().map(Message::estimate_tokens).sum::<usize>()
            <= compaction_history_budget(&provider, "test").expect("known budget")
    );
    assert_correlated(&compacted);
}

/// A complete assistant/result batch can fit as previews with no message loss.
#[tokio::test]
async fn preview_only_loss_notice_survives_a_second_compaction() {
    let first_provider = provider(4_096);
    let original = task_message("Keep the complete task".into(), "preview-task");
    let history = vec![
        original.clone(),
        Message::assistant_with_tools(
            "Inspecting output".into(),
            vec![ToolCall::function(
                "preview-call".into(),
                "read_file".into(),
                "{}".into(),
            )],
        ),
        Message::tool_response("preview-call".into(), format!("{} END-OF-RESULT", "older output ".repeat(8_000))),
    ];
    let source = SummaryHistory::bounded(&history, compaction_history_budget(&first_provider, "test"));
    assert!(source.has_loss);
    assert_eq!(source.messages.len(), history.len() + 1, "all source messages plus the loss notice fit");
    assert_correlated(&source.messages);

    let config = CompactionConfig { always_summarize: true, ..Default::default() };
    let compacted = compact_history(&first_provider, "test", &history, &config)
        .await
        .expect("preview only");
    let second_provider = provider(128_000);
    let repeated = compact_history(&second_provider, "test", &compacted, &config)
        .await
        .expect("repeat with room");
    let notice = Message::system(COMPACTION_LOSS_NOTICE.to_owned());
    for output in [&compacted, &repeated] {
        assert_eq!(output.iter().filter(|message| *message == &notice).count(), 1);
        assert_eq!(
            output
                .iter()
                .filter(|message| message.role == MessageRole::User)
                .collect::<Vec<_>>(),
            [&original]
        );
        assert_correlated(output);
    }
    let requests = second_provider.requests.lock().expect("requests lock");
    assert!(requests[0].messages[0].content.as_text().contains(COMPACTION_LOSS_NOTICE));
}

#[rstest::rstest]
#[case::flat(false)]
#[case::hierarchical(true)]
#[tokio::test]
async fn formatter_only_argument_loss_survives_repeated_compaction(#[case] hierarchical: bool) {
    let first_provider = provider(128_000);
    let original = task_message(
        format!("Preserve the complete original task. {} END-ORIGINAL-TASK", "requirement ".repeat(450)),
        "original-task",
    );
    let latest = task_message("Keep the current instructions complete.".into(), "latest-task");
    let old_call_id = "older-call";
    let lost_detail = "src/formatter_loss_sentinel.rs";
    let arguments = json!({"note": format!("{} {lost_detail}", "argument ".repeat(600))}).to_string();
    let old_result =
        Message::tool_response(old_call_id.into(), "output ".repeat(CONTINUITY_TAIL_TARGET_TOKENS + 1_000));
    assert!(old_result.estimate_tokens() > CONTINUITY_TAIL_TARGET_TOKENS);
    let current_call = Message::assistant_with_tools(
        "Check current work".into(),
        vec![ToolCall::function(
            "current-call".into(),
            "read_file".into(),
            r#"{"path":"current.rs"}"#.into(),
        )],
    );
    let current_result = Message::tool_response("current-call".into(), "Current result".into());
    let history = vec![
        original.clone(),
        Message::assistant_with_tools(
            "Inspect earlier work".into(),
            vec![ToolCall::function(old_call_id.into(), "read_file".into(), arguments)],
        ),
        old_result,
        latest.clone(),
        current_call.clone(),
        current_result.clone(),
    ];
    let budget = compaction_history_budget(&first_provider, "test");
    let source = SummaryHistory::bounded(&history, budget);
    assert!(!source.has_loss, "the entire source must fit before formatting");
    assert_eq!(source.messages.as_ref(), history.as_slice());
    let config = CompactionConfig {
        hierarchical,
        always_summarize: true,
        // Keep only protected instructions and the continuity tail after summarization.
        retained_user_messages: 0,
        ..Default::default()
    };
    let compacted = compact_history_manual(&first_provider, "test", &history, &config, &Default::default())
        .await
        .expect("first compaction")
        .0;

    {
        let requests = first_provider.requests.lock().expect("first summary requests");
        let prompts = requests
            .iter()
            .map(|request| request.messages[0].content.as_text())
            .collect::<Vec<_>>();
        assert!(
            prompts
                .iter()
                .any(|prompt| prompt.contains(original.content.as_text().as_ref()))
        );
        assert!(prompts.iter().any(|prompt| {
            prompt.contains("tool call id=older-call")
                && prompt.contains("arguments: ")
                && prompt.contains("[tool arguments truncated]")
        }));
        assert!(prompts.iter().any(|prompt| prompt.contains("tool result for id=older-call")));
        assert!(
            prompts
                .iter()
                .all(|prompt| !prompt.contains(lost_detail) && !prompt.contains(COMPACTION_LOSS_NOTICE))
        );
    }

    let second_provider = provider(128_000);
    let repeated = compact_history_manual(&second_provider, "test", &compacted, &config, &Default::default())
        .await
        .expect("second compaction")
        .0;
    let notice = Message::system(COMPACTION_LOSS_NOTICE.to_owned());
    for output in [&compacted, &repeated] {
        assert_eq!(output.iter().filter(|message| *message == &notice).count(), 1);
        assert_eq!(
            output
                .iter()
                .filter(|message| message.role == MessageRole::User)
                .collect::<Vec<_>>(),
            [&original, &latest]
        );
        assert!(output.ends_with(&[current_call.clone(), current_result.clone()]));
        assert!(
            output
                .iter()
                .all(|message| message.tool_call_id.as_deref() != Some(old_call_id))
        );
        assert_correlated(output);
    }
    let requests = second_provider.requests.lock().expect("second summary requests");
    assert!(
        requests
            .iter()
            .any(|request| request.messages[0].content.as_text().contains(COMPACTION_LOSS_NOTICE))
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.messages[0].content.as_text().contains("[tool arguments truncated]"))
    );
}

#[test]
fn compacted_history_refuses_when_only_the_protected_prompt_fits() {
    let original = task_message("keep this instruction ".repeat(1_000), "near-full");
    let required = original.estimate_tokens();
    let capacity = (required..)
        .find(|capacity| capacity - capacity / 8 >= required + 512)
        .expect("model window");
    let provider = provider(capacity);
    assert_eq!(compaction_history_budget(&provider, "test"), Some(required));
    let error = bound_compacted_history_to_context(vec![original], &provider, "test", true)
        .expect_err("required notice must fit alongside the complete prompt");
    assert!(error.to_string().contains("budget remains for the loss notice"));
}

#[rstest::rstest]
#[case::flat_instructions(false, "instruction ".repeat(8_000), None)]
#[case::hierarchical_instructions(true, "instruction ".repeat(8_000), None)]
#[case::output_reservation(false, "Summarize".into(), Some(4_000))]
#[tokio::test]
async fn oversized_formatted_summary_fails_before_dispatch(
    #[case] hierarchical: bool,
    #[case] instructions: String,
    #[case] max_output_tokens: Option<u32>,
) {
    let provider = provider(4_096);
    let history = vec![
        task_message("Keep the complete task".into(), "original"),
        Message::assistant("progress".into()),
    ];
    let before = history.clone();
    let config = CompactionConfig { hierarchical, ..Default::default() };
    let options = ManualCompactionOptions {
        instructions: Some(instructions),
        max_output_tokens,
        ..Default::default()
    };
    let error = compact_history_manual(&provider, "test", &history, &config, &options)
        .await
        .expect_err("formatted request exceeds the reserved window");
    assert!(error.to_string().contains("formatted summary request exceeds"));
    assert!(provider.requests.lock().expect("requests lock").is_empty());
    assert_eq!(history, before);
}

#[tokio::test]
async fn formatted_summary_charges_both_copies_of_tool_call_id() {
    let provider = provider(4_096);
    let budget = compaction_history_budget(&provider, "test").expect("known model window");
    let id = crate::llm::utils::truncate_to_token_limit(&"call-".repeat(8_000), budget * 2 / 3);
    let original = task_message("Keep the complete task".into(), "large-id-task");
    let history = vec![
        original.clone(),
        Message::assistant_with_tools(
            "Inspecting".into(),
            vec![ToolCall::function(id.clone(), "read_file".into(), "{}".into())],
        ),
        Message::tool_response(id, "Result".into()),
    ];
    let config = CompactionConfig { always_summarize: true, ..Default::default() };
    assert!(history.iter().map(Message::estimate_tokens).sum::<usize>() < budget);
    let unbounded_prompt = Message::user(build_summary_prompt(&history, &config.summary_prompt, Utc::now()).text);
    assert!(unbounded_prompt.estimate_tokens() > budget);

    let compacted = compact_history(&provider, "test", &history, &config)
        .await
        .expect("optional batch can be omitted");
    let requests = provider.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages[0].estimate_tokens() <= budget);
    assert!(requests[0].messages[0].content.as_text().contains(COMPACTION_LOSS_NOTICE));
    assert_eq!(compacted.iter().find(|message| message.role == MessageRole::User), Some(&original));
    assert_correlated(&compacted);
}
