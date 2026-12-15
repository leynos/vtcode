//! Prompt-scoped cumulative usage snapshots for Lody version 1.

use super::*;

struct FixedUsageScopeSource(&'static str);

impl UsageScopeSource for FixedUsageScopeSource {
    fn scope_id(&self) -> String {
        self.0.to_string()
    }
}

fn prompt_snapshot(accumulated: &mut LodyPromptUsage, model: &str, usage: TurnUsage) -> serde_json::Value {
    let notification =
        cumulative_usage_notification(&acp::SessionId::new(Arc::from("prompt-session")), model, usage, accumulated)
            .expect("cumulative usage notification");
    serde_json::from_str(notification.params.get()).expect("usage JSON")
}

#[test]
fn v1_snapshots_accumulate_responses_and_keep_model_attribution() {
    let mut prompt = LodyPromptUsage::new(FixedUsageScopeSource("829cfeeb-bc4f-4e91-b524-d69ffdf86794").scope_id());
    let first = prompt_snapshot(
        &mut prompt,
        "served-a",
        TurnUsage {
            input_tokens: 10,
            output_tokens: 5,
            reasoning_output_tokens: Some(3),
            cache_read_input_tokens: 2,
            cache_creation_input_tokens: Some(1),
            cost_usd: Some(0.5),
            context_window: Some(100),
        },
    );
    assert_eq!(first["usage"]["outputTokens"], 8, "v1 output includes reasoning");
    assert_eq!(first["modelUsage"]["served-a"], first["usage"]);

    let second = prompt_snapshot(
        &mut prompt,
        "served-b",
        TurnUsage {
            input_tokens: 20,
            output_tokens: 7,
            reasoning_output_tokens: Some(4),
            cache_read_input_tokens: 3,
            cache_creation_input_tokens: Some(2),
            cost_usd: Some(0.75),
            context_window: Some(200),
        },
    );
    // Replay these same two snapshots through the pinned Lody tracker before one flush.
    let staged: serde_json::Value = serde_json::from_str(include_str!("v1-prompt.json")).expect("v1 tracking fixture");
    assert_eq!(serde_json::json!([first, second]), staged);
    assert_eq!(second["sessionId"], "prompt-session");
    assert_eq!(second["usage"]["inputTokens"], 30);
    assert_eq!(second["usage"]["outputTokens"], 19);
    assert_eq!(second["usage"]["reasoningOutputTokens"], 7);
    assert_eq!(second["usage"]["cacheReadInputTokens"], 5);
    assert_eq!(second["usage"]["cacheCreationInputTokens"], 3);
    assert_eq!(second["usage"]["contextWindow"], 200);
    assert_eq!(second["usage"]["costUSD"], 1.25);
    assert_eq!(second["modelUsage"]["served-a"], first["usage"]);
    assert_eq!(second["modelUsage"]["served-b"]["outputTokens"], 11);
    assert_eq!(second["modelUsage"]["served-b"]["contextWindow"], 200);

    let third = prompt_snapshot(
        &mut prompt,
        "served-a",
        TurnUsage {
            input_tokens: 4,
            output_tokens: 2,
            reasoning_output_tokens: Some(1),
            cache_read_input_tokens: 0,
            cache_creation_input_tokens: None,
            cost_usd: Some(0.25),
            context_window: Some(100),
        },
    );
    assert_eq!(third["usage"]["inputTokens"], 34);
    assert_eq!(third["modelUsage"]["served-a"]["inputTokens"], 14);
    assert_eq!(third["modelUsage"]["served-a"]["outputTokens"], 11);
    assert_eq!(third["modelUsage"]["served-a"]["costUSD"], 0.75);
}

#[test]
fn prompt_accumulators_are_isolated_and_unknown_cost_stays_absent() {
    let first_scope = FixedUsageScopeSource("829cfeeb-bc4f-4e91-b524-d69ffdf86794");
    let mut first_prompt = LodyPromptUsage::new(first_scope.scope_id());
    let initial = TurnUsage {
        input_tokens: 9,
        output_tokens: 2,
        cost_usd: Some(0.1),
        context_window: Some(100),
        ..TurnUsage::default()
    };
    let first = prompt_snapshot(&mut first_prompt, "model-a", initial);
    assert_eq!(first["_meta"]["lody"]["usageScopeId"], first_scope.0);
    let later = prompt_snapshot(
        &mut first_prompt,
        "model-a",
        TurnUsage {
            input_tokens: 3,
            output_tokens: 1,
            cost_usd: None,
            ..TurnUsage::default()
        },
    );
    assert_eq!(later["usage"]["inputTokens"], 12);
    assert!(later["usage"].get("costUSD").is_none());
    assert!(later["usage"].get("contextWindow").is_none(), "do not retain an obsolete window");
    let mut second_prompt =
        LodyPromptUsage::new(FixedUsageScopeSource("fda51264-01af-4f0f-a9a4-8c02ef6d4712").scope_id());
    let isolated = prompt_snapshot(&mut second_prompt, "model-a", initial);
    assert_eq!(first["_meta"]["lody"]["usageScopeId"], later["_meta"]["lody"]["usageScopeId"]);
    assert_ne!(first["_meta"]["lody"]["usageScopeId"], isolated["_meta"]["lody"]["usageScopeId"]);
    assert_eq!(isolated["usage"]["inputTokens"], 9);
}

#[test]
fn system_usage_scope_source_returns_uuid() {
    let source = usage_scope_source();
    let first = uuid::Uuid::parse_str(&source.scope_id()).expect("first system scope UUID");
    let second = uuid::Uuid::parse_str(&source.scope_id()).expect("second system scope UUID");
    assert_ne!(first, second, "separate prompts receive separate system scopes");
}
