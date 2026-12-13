use crate::agent::runloop::unified::inline_events::harness::HarnessEventEmitter;
use diapason_core::core::agent::events::{
    ToolOutputPayload, error_item_completed_event, tool_invocation_completed_event, tool_output_completed_event,
    tool_output_payload_from_value,
};
use diapason_core::exec::events::{ToolCallStatus, tool_outcome_from_status};
use diapason_core::tools::registry::ToolExecutionError;
use serde_json::Value;

use super::status::ToolExecutionStatus;

/// A poll completes its own call even when its process is still running.
fn completion_event_status(status: &ToolExecutionStatus) -> ToolCallStatus {
    if status.completion_verdict() == Some(false) {
        ToolCallStatus::Failed
    } else {
        ToolCallStatus::Completed
    }
}

fn confirmed_exit_code(name: &str, args: &Value, output: &Value) -> Option<i32> {
    if !super::execution_helpers::reports_process_status(name, args)
        || output.get("is_exited").and_then(Value::as_bool) == Some(false)
    {
        return None;
    }
    i32::try_from(output.get("exit_code")?.as_i64()?).ok()
}

fn tool_error_output_payload(error: &ToolExecutionError) -> ToolOutputPayload {
    let mut payload = tool_output_payload_from_value(&error.to_json_value());
    let user_message = error.user_message();
    if payload.aggregated_output.is_empty() {
        payload.aggregated_output = user_message;
    } else {
        payload.aggregated_output = format!("{user_message}\n{}", payload.aggregated_output);
    }
    payload
}

#[allow(
    clippy::too_many_arguments,
    reason = "Intentional compatibility, platform, or test-only suppression."
)] // event emitter, all identity/status params needed
pub(super) fn emit_tool_completion_status(
    harness_emitter: Option<&HarnessEventEmitter>,
    tool_started_emitted: bool,
    tool_execution_started: bool,
    tool_item_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    args: &Value,
    status: ToolCallStatus,
    exit_code: Option<i32>,
    spool_path: Option<&str>,
    aggregated_output: impl Into<String>,
) {
    if !tool_started_emitted {
        return;
    }

    if let Some(emitter) = harness_emitter {
        let aggregated_output = aggregated_output.into();
        let outcome = tool_outcome_from_status(&status);
        let _ = emitter.emit(tool_invocation_completed_event(
            tool_item_id.to_string(),
            tool_name,
            Some(args),
            Some(tool_call_id),
            status.clone(),
            outcome,
        ));
        if tool_execution_started {
            let _ = emitter.emit(tool_output_completed_event(
                tool_item_id.to_string(),
                Some(tool_call_id),
                status,
                exit_code,
                spool_path,
                aggregated_output,
            ));
        } else if !aggregated_output.is_empty() {
            let _ = emitter.emit(error_item_completed_event(format!("{tool_item_id}:error"), aggregated_output));
        }
    }
}

pub(super) fn emit_tool_completion_for_status(
    harness_emitter: Option<&HarnessEventEmitter>,
    tool_started_emitted: bool,
    tool_execution_started: bool,
    tool_item_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    args: &Value,
    tool_status: &ToolExecutionStatus,
) {
    let event_status = completion_event_status(tool_status);
    let (status, exit_code, output_payload) = match tool_status {
        ToolExecutionStatus::Success { output, .. } => {
            (event_status, confirmed_exit_code(tool_name, args, output), tool_output_payload_from_value(output))
        }
        ToolExecutionStatus::Failure { error } => (ToolCallStatus::Failed, None, tool_error_output_payload(error)),
        ToolExecutionStatus::Timeout { error } => (ToolCallStatus::Failed, None, tool_error_output_payload(error)),
        ToolExecutionStatus::Cancelled => (
            ToolCallStatus::Failed,
            None,
            ToolOutputPayload {
                aggregated_output: "Tool execution cancelled".to_string(),
                spool_path: None,
            },
        ),
    };
    emit_tool_completion_status(
        harness_emitter,
        tool_started_emitted,
        tool_execution_started,
        tool_item_id,
        tool_call_id,
        tool_name,
        args,
        status,
        exit_code,
        output_payload.spool_path.as_deref(),
        output_payload.aggregated_output,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use diapason_core::config::constants::tools;
    use serde_json::{Value, json};

    #[test]
    fn aggregates_command_output_without_duplicates() {
        let output = json!({
            "output": "same",
            "stdout": "same",
            "stderr": "warn"
        });

        let payload = tool_output_payload_from_value(&output);
        assert_eq!(payload.aggregated_output, "same\n[stderr]\nwarn");
        assert_eq!(payload.spool_path, None);
    }

    #[test]
    fn includes_content_when_command_stream_fields_absent() {
        let output = json!({
            "content": "file body",
            "path": "README.md"
        });

        let payload = tool_output_payload_from_value(&output);
        assert!(payload.aggregated_output.starts_with("file body\nStructured output:"));
        assert!(payload.aggregated_output.contains("\"path\": \"README.md\""));
        assert_eq!(payload.spool_path, None);
    }

    #[test]
    fn prefers_spool_reference_over_inline_output() {
        let output = json!({
            "output": "preview",
            "spool_path": ".diapason/context/tool_outputs/run-1.txt"
        });

        let payload = tool_output_payload_from_value(&output);
        assert_eq!(payload.aggregated_output, "");
        assert_eq!(payload.spool_path.as_deref(), Some(".diapason/context/tool_outputs/run-1.txt"));
    }

    #[test]
    fn structured_list_output_emits_compact_summary() {
        let output = json!({
            "items": [
                {"path": "diapason-tui/src/app.rs", "type": "file"},
                {"path": "diapason-tui/src/core_tui", "type": "directory"}
            ],
            "count": 2,
            "total": 11
        });

        let payload = tool_output_payload_from_value(&output);
        assert!(payload.aggregated_output.contains("Listed 11 items"));
        assert!(payload.aggregated_output.contains("diapason-tui/src/app.rs"));
    }

    #[test]
    fn non_zero_command_marks_failed_completion() {
        let status = ToolExecutionStatus::Success {
            output: json!({
                "stdout": "boom",
                "exit_code": 1
            }),
            stdout: Some("boom".to_string()),
            modified_files: vec![],
            command_success: false,
        };

        let (event_status, exit_code, output_payload) = match &status {
            ToolExecutionStatus::Success { output, command_success, .. } => (
                if *command_success {
                    ToolCallStatus::Completed
                } else {
                    ToolCallStatus::Failed
                },
                output
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok()),
                tool_output_payload_from_value(output),
            ),
            _ => panic!("success status expected"),
        };

        assert_eq!(event_status, ToolCallStatus::Failed);
        assert_eq!(exit_code, Some(1));
        assert_eq!(output_payload.aggregated_output, "boom");
        assert_eq!(output_payload.spool_path, None);
    }

    #[test]
    fn completed_poll_does_not_claim_a_process_exit() {
        for output in [json!({"is_exited":false, "process_id":"p"}), json!({"is_exited":true})] {
            let status = ToolExecutionStatus::Success {
                output,
                stdout: None,
                modified_files: vec![],
                command_success: false,
            };
            assert_eq!(status.completion_verdict(), None);
            assert_eq!(completion_event_status(&status), ToolCallStatus::Completed);
        }
        let failed = ToolExecutionStatus::Success {
            output: json!({"is_exited":true, "exit_code":1}),
            stdout: None,
            modified_files: vec![],
            command_success: false,
        };
        assert_eq!(completion_event_status(&failed), ToolCallStatus::Failed);
    }

    #[rstest::rstest]
    #[case("example", json!({}))]
    #[case(tools::UNIFIED_EXEC, json!({"action":"inspect"}))]
    #[case(tools::UNIFIED_EXEC, json!({"action":"list"}))]
    #[case(tools::UNIFIED_EXEC, json!({"action":"close"}))]
    fn ordinary_payload_fields_cannot_fail_the_call(#[case] name: &str, #[case] args: Value) {
        let output = json!({"command":"example","session_id":"data","exit_code":7});
        let status = super::super::execution_helpers::process_typed_tool_success(name, &args, output.clone());
        assert_eq!(status.completion_verdict(), Some(true));
        assert_eq!(completion_event_status(&status), ToolCallStatus::Completed);
        assert_eq!(confirmed_exit_code(name, &args, &output), None);
        assert!(matches!(status, ToolExecutionStatus::Success{output: value,..} if value == output));
    }

    #[rstest::rstest]
    #[case(tools::WRITE_STDIN, "poll")]
    #[case(tools::WRITE_STDIN, "wait")]
    #[case(tools::UNIFIED_EXEC, "write")]
    fn running_process_completes_each_invocation(#[case] name: &str, #[case] action: &str) -> anyhow::Result<()> {
        use crate::agent::runloop::unified::inline_events::harness::tool_started_event;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        let emitter = HarnessEventEmitter::new(path.clone())?;
        let args = json!({"session_id": 9, "action": action});
        let output = json!({"session_id": 9, "is_exited":false, "output":"pending"});
        let status = super::super::execution_helpers::process_typed_tool_success(name, &args, output);
        assert_eq!(status.completion_verdict(), None);
        emitter.emit(tool_started_event("item".into(), name, Some(&args), Some("call")))?;
        emit_tool_completion_for_status(Some(&emitter), true, true, "item", "call", name, &args, &status);
        let log = std::fs::read_to_string(path)?;
        let events = log.lines().map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(events.len(), 3);
        for (event, (phase, kind)) in events.iter().zip([
            ("item.started", "tool_invocation"),
            ("item.completed", "tool_invocation"),
            ("item.completed", "tool_output"),
        ]) {
            let item = &event["event"]["item"];
            assert_eq!(event["event"]["type"], phase);
            assert_eq!(item["type"], kind);
            assert_eq!(item["tool_call_id"], "call");
            assert!(item["exit_code"].is_null());
            if phase == "item.completed" {
                assert_eq!(item["status"], "completed");
            }
        }
        Ok(())
    }

    #[test]
    fn failure_payload_preserves_structured_error_context() {
        let error = ToolExecutionError::new(
            "write_file",
            diapason_core::tools::registry::ToolErrorType::ExecutionError,
            "write failed",
        )
        .with_partial_state(true, false)
        .with_surface("unified_runloop")
        .with_attempt(2);
        let payload = tool_error_output_payload(&error);

        assert!(payload.aggregated_output.contains(&error.user_message()));
        assert!(payload.aggregated_output.contains("\"partial_state_possible\": true"));
        assert!(payload.aggregated_output.contains("\"surface\": \"unified_runloop\""));
        assert!(payload.aggregated_output.contains("\"attempt\": 2"));
        assert!(payload.aggregated_output.contains("\"original_error\": null"));
        assert_eq!(payload.spool_path, None);
    }
}
