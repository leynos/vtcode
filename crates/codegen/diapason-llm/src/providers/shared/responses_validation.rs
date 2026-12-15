//! Validate explicit provider terminal state before accepting a completion.

use super::ToolCallCorrelationError;
use crate::error_display;
use crate::provider::LLMError;
use serde_json::Value;

/// Reject an explicit non-completed provider status, preserving its reason.
pub(crate) fn validate_completed_response(response: &Value) -> Result<(), LLMError> {
    match response.get("status") {
        None => Ok(()),
        Some(Value::String(status)) if status == "completed" => Ok(()),
        Some(status) => {
            let reason = response
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| response.pointer("/incomplete_details/reason").and_then(Value::as_str))
                .unwrap_or("expected a completed response");
            Err(LLMError::Provider {
                message: error_display::format_llm_error(
                    "Responses",
                    &format!("Response has non-completed status {status}: {reason}"),
                ),
                metadata: None,
            })
        }
    }
}

/// Check raw evidence before parsing can default absent arguments to `{}`.
pub(crate) fn validate_stream_completion(response: &Value, provider: &str, allow_remap: bool) -> Result<(), LLMError> {
    validate_completed_response(response)?;
    if !allow_remap {
        return Ok(());
    }
    for item in response.get("output").and_then(Value::as_array).into_iter().flatten() {
        if item.get("type").and_then(Value::as_str) == Some("message") {
            for entry in item.get("content").and_then(Value::as_array).into_iter().flatten() {
                validate_terminal_function(entry).map_err(|error| error.into_llm_error(provider, allow_remap))?;
            }
        } else {
            validate_terminal_function(item).map_err(|error| error.into_llm_error(provider, allow_remap))?;
        }
    }
    Ok(())
}

fn validate_terminal_function(item: &Value) -> Result<(), ToolCallCorrelationError> {
    if !matches!(item.get("type").and_then(Value::as_str), Some("function_call" | "tool_call")) {
        return Ok(());
    }
    if item.get("status").is_some_and(|status| status != "completed") {
        return Err(ToolCallCorrelationError::IncompleteFunction);
    }
    let arguments = item
        .get("arguments")
        .and_then(Value::as_str)
        .filter(|args| !args.trim().is_empty())
        .ok_or(ToolCallCorrelationError::MissingArguments)?;
    // An exact-ID call can share a terminal response with a rewritten call.
    // Validate both before any streamed input can replace terminal evidence.
    super::responses_tool_call_remap::parse_function_arguments(arguments).map(drop)
}

#[cfg(test)]
mod tests {
    //! Completion-boundary tests for the shared Responses validation helper.
    //!
    //! Each case pins one way a payload can look complete without being a
    //! valid `response.completed`, so every decoder rejects the same inputs for
    //! the same reason instead of accepting a truncated or failed response.

    use super::validate_completed_response;
    use serde_json::json;

    /// Prove an explicit incomplete status is never accepted as completion.
    #[test]
    fn explicit_incomplete_status_is_not_a_completion() {
        for status in [
            json!("incomplete"),
            json!("failed"),
            json!("in_progress"),
            json!("cancelled"),
            json!(null),
            json!(1),
        ] {
            let error = validate_completed_response(
                &json!({"status":status,"incomplete_details":{"reason":"max_output_tokens"}}),
            )
            .unwrap_err();
            assert!(error.to_string().contains("max_output_tokens"));
        }
        assert!(validate_completed_response(&json!({"status":"completed"})).is_ok());
        assert!(validate_completed_response(&json!({})).is_ok());
    }
}
