//! Observe numeric provider fields before legacy conversion can replace
//! missing values with zero. Never derive billable usage from generated text.
use diapason_telemetry::{Tokens, UsageFrame, UsageRecorder, usage_recorder};
use serde_json::Value;

fn number(value: Option<&Value>) -> Option<Option<u64>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(count) => count.as_u64().map(Some),
    }
}

fn openai_counts(value: &Value, cache: bool) -> Option<Tokens> {
    let input_details = value.get("input_tokens_details").or_else(|| value.get("prompt_tokens_details"));
    let output_details = value
        .get("output_tokens_details")
        .or_else(|| value.get("completion_tokens_details"));
    let input = number(value.get("input_tokens").or_else(|| value.get("prompt_tokens")))?;
    let output = number(value.get("output_tokens").or_else(|| value.get("completion_tokens")))?;
    if let (Some(input), Some(output), Some(total)) = (input, output, number(value.get("total_tokens"))?)
        && input.checked_add(output) != Some(total)
    {
        return None;
    }
    let mut counts = Tokens {
        input,
        output,
        reasoning: number(output_details.and_then(|details| details.get("reasoning_tokens")))?,
        ..Tokens::default()
    };
    if cache {
        counts.cache_read = number(
            input_details
                .and_then(|details| details.get("cached_tokens"))
                .or_else(|| value.get("prompt_cache_read_tokens"))
                .or_else(|| value.get("prompt_cache_hit_tokens"))
                .or_else(|| value.get("cached_tokens")),
        )?;
        counts.cache_write = number(
            input_details
                .and_then(|details| details.get("cache_write_tokens"))
                .or_else(|| value.get("prompt_cache_write_tokens")),
        )?;
    }
    Some(counts)
}

pub(crate) fn openai(value: &Value, cache: bool) {
    if let Some(recorder) = usage_recorder() {
        record_openai(&recorder, value, cache);
    }
}

pub(crate) fn record_openai(recorder: &UsageRecorder, value: &Value, cache: bool) {
    if !value.is_null() {
        recorder.record(openai_counts(value, cache).map_or(UsageFrame::Invalid, UsageFrame::Snapshot));
    }
}

/// Decode only totals defined by the native Merge usage envelope. A cost
/// field or an unreported token count supplies no token evidence.
pub(crate) fn merge_native_frame(value: Option<&Value>) -> Option<UsageFrame> {
    let value = value.filter(|value| !value.is_null())?;
    let counts = (|| {
        value.as_object()?;
        let input = number(value.get("input_tokens").or_else(|| value.get("prompt_tokens")))?;
        let output = number(value.get("output_tokens").or_else(|| value.get("completion_tokens")))?;
        let total = number(value.get("total_tokens"))?;
        match (input, output, total) {
            (Some(input), Some(output), total)
                if input
                    .checked_add(output)
                    .is_none_or(|sum| total.is_some_and(|total| sum != total)) =>
            {
                return None;
            }
            (Some(known), None, Some(total)) | (None, Some(known), Some(total)) if known > total => {
                return None;
            }
            _ => {}
        }
        Some(Tokens { input, output, ..Tokens::default() })
    })();
    Some(counts.map_or(UsageFrame::Invalid, UsageFrame::Final))
}

pub(crate) fn merge_native(value: &Value) {
    if let (Some(recorder), Some(frame)) = (usage_recorder(), merge_native_frame(Some(value))) {
        recorder.record(frame);
    }
}

pub(crate) fn failed_counts(payload: &Value) -> Option<&Value> {
    payload.get("usage").or_else(|| payload.get("response")?.get("usage"))
}

pub(crate) fn failed_response(payload: &Value) {
    if let Some(value) = failed_counts(payload) {
        openai(value, false);
    }
}

/// Preserve the existing bounded error path. Error text never leaves this
/// adapter and no additional response bytes are requested.
pub(crate) async fn compatible_error_body(response: reqwest::Response) -> String {
    error_body_with_usage(response, |value| openai(value, false)).await
}

pub(crate) async fn error_body_with_usage(response: reqwest::Response, record: fn(&Value)) -> String {
    let body = crate::providers::common::read_provider_error_body(response).await;
    if usage_recorder().is_some()
        && let Ok(payload) = serde_json::from_str::<Value>(&body)
        && let Some(value) = failed_counts(&payload)
    {
        record(value);
    }
    body
}

pub(crate) fn anthropic(value: &Value) {
    if let Some(recorder) = usage_recorder() {
        let counts = (|| {
            Some(Tokens {
                input: number(value.get("input_tokens"))?,
                output: number(value.get("output_tokens"))?,
                cache_read: number(value.get("cache_read_input_tokens"))?,
                cache_write: number(value.get("cache_creation_input_tokens"))?,
                ..Tokens::default()
            })
        })();
        recorder.record(counts.map_or(UsageFrame::Invalid, UsageFrame::UncachedInput));
    }
}

pub(crate) fn ollama(prompt: Option<u32>, completion: Option<u32>) {
    if let Some(recorder) = usage_recorder() {
        recorder.record(UsageFrame::Snapshot(Tokens {
            input: prompt.map(u64::from),
            output: completion.map(u64::from),
            ..Tokens::default()
        }));
    }
}

fn gemini_counts(value: &Value) -> Option<Tokens> {
    let candidates = number(value.get("candidatesTokenCount"))?;
    let reasoning = number(value.get("thoughtsTokenCount"))?;
    let output = match (candidates, reasoning) {
        (Some(visible), Some(hidden)) => Some(visible.checked_add(hidden)?),
        _ => candidates,
    };
    Some(Tokens {
        input: number(value.get("promptTokenCount"))?,
        output,
        cache_read: number(value.get("cachedContentTokenCount"))?,
        reasoning,
        ..Tokens::default()
    })
}

pub(crate) fn gemini(recorder: Option<UsageRecorder>, metadata: Option<&Value>) {
    if let (Some(recorder), Some(metadata)) = (recorder, metadata) {
        recorder.record(gemini_counts(metadata).map_or(UsageFrame::Invalid, UsageFrame::Snapshot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    fn error_envelope_excludes_embedded_diagnostic_fields() {
        let error = json!({"error":{"message":"untrusted","usage":{"input_tokens":999}}});
        assert!(failed_counts(&error).is_none());
        let event = json!({"type":"response.incomplete","response":{"usage":{"input_tokens":17}}});
        let usage = failed_counts(&event).and_then(|u| openai_counts(u, false)).unwrap();
        assert_eq!(usage.input, Some(17));
        assert_eq!(usage.output, None);
    }

    #[rstest]
    fn chat_cache_miss_is_not_a_write() {
        let counts = openai_counts(
            &json!({"prompt_tokens":30,"prompt_cache_read_tokens":10,"prompt_cache_miss_tokens":20}),
            true,
        )
        .unwrap();
        assert_eq!(counts.cache_read, Some(10));
        assert_eq!(counts.cache_write, None);
    }

    #[rstest]
    #[case(true, Some(3))]
    #[case(false, None)]
    fn cache_gate_preserves_inclusive_totals(#[case] cache: bool, #[case] read: Option<u64>) {
        let value = json!({"input_tokens":10,"output_tokens":8,"total_tokens":18,"input_tokens_details":{"cached_tokens":3},"output_tokens_details":{"reasoning_tokens":5}});
        let counts = openai_counts(&value, cache).unwrap();
        assert_eq!(counts.input, Some(10));
        assert_eq!(counts.output, Some(8));
        assert_eq!(counts.reasoning, Some(5));
        assert_eq!(counts.cache_read, read);
    }

    #[rstest]
    #[case(json!({"completion_tokens":-1}))]
    #[case(json!({"prompt_tokens":0.5}))]
    #[case(json!({"input_tokens":7,"output_tokens":10,"total_tokens":8}))]
    fn reject_invalid_counts(#[case] value: Value) {
        assert!(openai_counts(&value, true).is_none());
    }

    #[rstest]
    fn merge_keeps_reported_zero_and_missing_output_distinct() {
        let value = json!({"input_tokens":0,"total_tokens":5,"cost":"ignored"});
        assert!(matches!(
            merge_native_frame(Some(&value)),
            Some(UsageFrame::Final(Tokens { input: Some(0), output: None, .. }))
        ));
    }

    #[rstest]
    #[case(json!({"input_tokens":11,"total_tokens":10}))]
    #[case(json!({"input_tokens":1,"total_tokens":"invalid"}))]
    #[case(json!({"input_tokens":1,"output_tokens":2,"total_tokens":4}))]
    fn merge_rejects_invalid_totals_even_before_legacy_conversion(#[case] value: Value) {
        assert!(matches!(merge_native_frame(Some(&value)), Some(UsageFrame::Invalid)));
    }

    #[rstest]
    fn gemini_keeps_missing_input_and_includes_reasoning_once() {
        let value = json!({"candidatesTokenCount":10,"thoughtsTokenCount":4});
        let counts = gemini_counts(&value).unwrap();
        assert_eq!(counts.input, None);
        assert_eq!(counts.output, Some(14));
        assert_eq!(counts.reasoning, Some(4));
    }
}
