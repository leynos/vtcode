//! Opt-in, bounded Friendli Responses compatibility probe.
//!
//! The probe exercises the live Friendli `openai-responses` endpoint with four
//! bounded checks: a buffered text response, a streamed text response, a
//! function tool call, and a raw custom tool call. It confirms that both text
//! transports complete, that streamed tool progress is observable through
//! `LLMStreamEvent`, and that the function/custom wire kind survives the round
//! trip. No workspace tools are executed and nothing is written outside the
//! process.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use diapason_config::core::{AnthropicConfig, CustomProviderApiFormat, CustomProviderConfig};
use diapason_llm::provider::{
    LLMProvider, LLMRequest, LLMResponse, LLMStreamEvent, Message, ToolChoice, ToolDefinition,
};
use diapason_llm::providers::CustomProviderBackendRouter;
use futures::StreamExt;
use serde_json::json;

const MODEL: &str = "zai-org/GLM-5.3-Flash";
const OUTPUT_CAP: u32 = 1024;
const PROBE_COUNT: u32 = 4;

/// Build the opt-in Friendli Responses provider from the required environment.
fn live_provider() -> Result<CustomProviderBackendRouter> {
    ensure!(std::env::var("VTCODE_FRIENDLI_LIVE").as_deref() == Ok("1"), "explicit live opt-in is required");
    let key_path = PathBuf::from(std::env::var_os("VTCODE_FRIENDLI_LIVE_KEY_FILE").context("set key-file path")?);
    let key = std::fs::read_to_string(key_path).context("read Friendli key file")?;
    ensure!(!key.trim().is_empty(), "Friendli key file is empty");
    let config = CustomProviderConfig {
        name: "friendli-live-responses".into(),
        display_name: "Friendli bounded Responses probe".into(),
        base_url: "https://api.friendli.ai/serverless/v1".into(),
        api_format: CustomProviderApiFormat::OpenAIResponses,
        model: MODEL.into(),
        models: vec![MODEL.into()],
        supports_tools: Some(true),
        supports_reasoning: Some(true),
        supports_reasoning_effort: Some(false),
        responses_allow_function_call_id_remap: Some(true),
        ..Default::default()
    };
    let base_url = config.base_url.clone();
    Ok(CustomProviderBackendRouter::from_config(
        config,
        Some(key.trim().into()),
        Some(MODEL.into()),
        base_url,
        None,
        None,
        None,
        Some(AnthropicConfig::default()),
        None,
        None,
    ))
}

/// Consume a streamed probe response, reporting its first output latency.
async fn streamed_response(
    provider: &CustomProviderBackendRouter,
    request: LLMRequest,
) -> Result<(LLMResponse, Vec<String>)> {
    let started = Instant::now();
    let mut first_output_ms = None;
    let mut fragments = 0_usize;
    let mut streamed_call_ids = Vec::new();
    let mut stream = provider.stream(request).await?;
    while let Some(event) = stream.next().await {
        match event? {
            LLMStreamEvent::Completed { response } => {
                println!("stream first_output_ms={first_output_ms:?} fragments={fragments}");
                return Ok((*response, streamed_call_ids));
            }
            LLMStreamEvent::Token { .. } | LLMStreamEvent::Reasoning { .. } => {
                let _first_output = first_output_ms.get_or_insert(started.elapsed().as_millis());
                fragments += 1;
            }
            LLMStreamEvent::ToolCallStart { call_id, .. } => {
                if !streamed_call_ids.contains(&call_id) {
                    streamed_call_ids.push(call_id);
                }
            }
            _ => {}
        }
    }
    anyhow::bail!("Friendli stream ended without completion")
}

/// Run the opt-in bounded Friendli Responses compatibility probe.
///
/// The probe checks buffered text, streamed text, a function call, and a raw
/// custom call through the live Friendli Responses endpoint. It is ignored by
/// default because it spends paid API budget and needs an explicit key file.
#[tokio::test]
#[ignore = "paid Friendli API; explicit opt-in/key-file required; at most 4096 requested output tokens"]
async fn friendli_responses_bounded_compatibility() -> Result<()> {
    ensure!(OUTPUT_CAP * PROBE_COUNT <= 10_000, "live probe output budget exceeded");
    let provider = live_provider()?;
    let cases = [
        ("buffered", "Reply with exactly OK.", None),
        ("streamed", "Reply with exactly OK.", None),
        (
            "function",
            "Call fixture_echo once with text equal to OK. Do not answer in prose.",
            Some(ToolDefinition::function(
                "fixture_echo".into(),
                "Return a synthetic test string; no external effects.".into(),
                json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false}),
            )),
        ),
        (
            "custom",
            "Call fixture_raw once with the raw text OK. Do not answer in prose.",
            Some(ToolDefinition::custom(
                "fixture_raw".into(),
                "Accept the raw string OK; this is a synthetic fixture, not a real command.".into(),
            )),
        ),
    ];
    ensure!(cases.len() == usize::try_from(PROBE_COUNT)?, "probe count changed; reassess the live budget");
    for (label, prompt, tool) in cases {
        let request = LLMRequest {
            model: MODEL.into(),
            messages: vec![Message::user(prompt.into())].into(),
            tool_choice: tool.as_ref().map(|_| ToolChoice::Any),
            tools: tool.map(|tool| vec![tool].into()),
            max_tokens: Some(OUTPUT_CAP),
            stream: label != "buffered",
            ..Default::default()
        };
        let started = Instant::now();
        let (response, streamed_call_ids) = tokio::time::timeout(Duration::from_secs(180), async {
            if label == "buffered" {
                Ok((provider.generate(request).await?, Vec::new()))
            } else {
                streamed_response(&provider, request).await
            }
        })
        .await
        .context("live probe deadline; no automatic retry")??;
        println!(
            "{}",
            json!({"probe":label,"elapsed_ms":started.elapsed().as_millis(),"actual_usage":response.usage,"requested_output_cap":OUTPUT_CAP,"finish_reason":format!("{:?}",response.finish_reason),"tool_count":response.tool_calls.as_ref().map_or(0,Vec::len)})
        );
        if matches!(label, "function" | "custom") {
            let calls = response.tool_calls.context("expected synthetic tool call")?;
            ensure!(calls.len() == 1, "expected exactly one synthetic tool call");
            let call = &calls[0];
            ensure!(call.is_custom() == (label == "custom"), "tool wire kind was not preserved");
            ensure!(!call.id.is_empty(), "terminal tool call has no ID");
            ensure!(streamed_call_ids.len() == 1, "expected one streamed synthetic tool call");
            if label == "function" {
                ensure!(call.tool_name() == Some("fixture_echo"), "function name changed");
                ensure!(
                    serde_json::from_str::<serde_json::Value>(call.raw_input().context("function arguments")?)?
                        == json!({"text":"OK"}),
                    "function arguments changed"
                );
                let rewritten = streamed_call_ids[0] != call.id;
                println!("function_id_rewritten={rewritten}");
                ensure!(rewritten, "live response did not exercise function ID remapping");
            } else {
                ensure!(call.tool_name() == Some("fixture_raw"), "custom tool name changed");
            }
        } else {
            ensure!(
                response.content.as_deref().is_some_and(|text| text.contains("OK")),
                "expected synthetic OK response"
            );
        }
    }
    Ok(())
}
