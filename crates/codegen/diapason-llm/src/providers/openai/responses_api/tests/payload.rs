//! Payload construction tests for the standard Responses API request.

use super::super::build_standard_responses_payload;
use super::assert_multimodal_tool_result;
use crate::provider::{LLMRequest, Message, ToolCall};
use serde_json::{Value, json};

#[test]
fn standard_payload_normalizes_stringified_reasoning_details_items() {
    let request = LLMRequest {
        model: "gpt-5".to_string(),
        messages: vec![
            Message::assistant("answer".to_string()).with_reasoning_details(Some(vec![
                json!(r#"{"type":"compaction","id":"cmp_1","encrypted_content":"opaque"}"#),
                json!("plain-text"),
            ])),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");
    assert_eq!(payload.input.len(), 2);
    assert_eq!(payload.input[0]["type"], "compaction");
}

#[test]
fn standard_payload_preserves_multimodal_tool_result_content() {
    let request = LLMRequest {
        model: "gpt-5".to_string(),
        messages: vec![
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "call_1".to_string(),
                    "view_image".to_string(),
                    "{\"path\":\"./img.png\"}".to_string(),
                )],
            ),
            Message::tool_response(
                "call_1".to_string(),
                r#"[{"type":"input_text","text":"inline image note"},{"type":"input_image","image_url":"data:image/png;base64,abc"}]"#
                    .to_string(),
            ),
        ].into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");
    assert_multimodal_tool_result(payload);
}

#[test]
fn standard_payload_uses_responses_function_call_items_for_structured_tool_history() {
    let request = LLMRequest {
        model: "gpt-5-codex".to_string(),
        messages: vec![
            Message::user("run cargo fmt".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "direct_exec_command_1".to_string(),
                    "exec_command".to_string(),
                    "{\"command\":\"cargo fmt\"}".to_string(),
                )],
            ),
            Message::tool_response(
                "direct_exec_command_1".to_string(),
                "{\"output\":\"\",\"exit_code\":0,\"backend\":\"pipe\"}".to_string(),
            ),
            Message::assistant("cargo fmt completed successfully.".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");

    assert_eq!(payload.input.len(), 4);
    assert_eq!(payload.input[0]["role"], "user");
    assert_eq!(payload.input[1]["type"], "function_call");
    assert!(payload.input[1].get("id").is_none());
    assert_eq!(payload.input[1]["call_id"], "direct_exec_command_1");
    assert_eq!(payload.input[2]["type"], "function_call_output");
    assert_eq!(payload.input[2]["call_id"], "direct_exec_command_1");
    assert_eq!(payload.input[2]["output"], "{\"output\":\"\",\"exit_code\":0,\"backend\":\"pipe\"}");
    assert_eq!(payload.input[3]["role"], "assistant");
}

#[test]
fn standard_payload_synthesizes_missing_function_call_output_for_orphan_call() {
    let request = LLMRequest {
        model: "gpt-5-codex".to_string(),
        messages: vec![
            Message::user("run cargo fmt".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "call_orphan".to_string(),
                    "exec_command".to_string(),
                    "{\"command\":\"cargo fmt\"}".to_string(),
                )],
            ),
            Message::user("continue".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");

    assert!(payload.input.iter().any(|item| {
        item.get("type").and_then(Value::as_str) == Some("function_call")
            && item.get("call_id").and_then(Value::as_str) == Some("call_orphan")
    }));
    assert!(payload.input.iter().any(|item| {
        item.get("type").and_then(Value::as_str) == Some("function_call_output")
            && item.get("call_id").and_then(Value::as_str) == Some("call_orphan")
            && item.get("output").and_then(Value::as_str) == Some("aborted")
    }));
}

#[test]
fn standard_payload_pairs_deferred_tool_output_when_output_precedes_call() {
    let request = LLMRequest {
        model: "gpt-5-codex".to_string(),
        messages: vec![
            Message::user("continue".to_string()),
            Message::tool_response("call_1".to_string(), "{\"output\":\"late\"}".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "call_1".to_string(),
                    "exec_command".to_string(),
                    "{\"command\":\"echo late\"}".to_string(),
                )],
            ),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");

    let call_index = payload
        .input
        .iter()
        .position(|item| {
            item.get("type").and_then(Value::as_str) == Some("function_call")
                && item.get("call_id").and_then(Value::as_str) == Some("call_1")
        })
        .expect("function_call should exist");
    let output_index = payload
        .input
        .iter()
        .position(|item| {
            item.get("type").and_then(Value::as_str) == Some("function_call_output")
                && item.get("call_id").and_then(Value::as_str) == Some("call_1")
        })
        .expect("function_call_output should exist");

    assert!(output_index > call_index);
    assert_eq!(payload.input[output_index]["output"], "{\"output\":\"late\"}");
    assert_ne!(payload.input[output_index]["output"], "aborted");
}

#[test]
fn standard_payload_omits_function_call_id_for_codex_replay_shape() {
    let request = LLMRequest {
        model: "gpt-5.1-codex".to_string(),
        messages: vec![
            Message::user("run cargo fmt and report".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "call_T4IsdQtJifUHQUXutDlwoFLd".to_string(),
                    "exec_command".to_string(),
                    r#"{"command":"cd /Users/vinhnguyenxuan/Developer/learn-by-doing/diapason && cargo fmt","workdir":"/Users/vinhnguyenxuan/Developer/learn-by-doing/diapason","sandbox_permissions":"use_default","additional_permissions":{"fs_read":[],"fs_write":[]}}"#.to_string(),
                )],
            ),
            Message::tool_response(
                "call_T4IsdQtJifUHQUXutDlwoFLd".to_string(),
                r#"{"output":"","exit_code":0,"backend":"pipe"}"#.to_string(),
            ),
            Message::system(
                "Previous turn already completed tool execution. Reuse the latest tool outputs in history instead of rerunning the same exploration.".to_string(),
            ),
            Message::user("ok".to_string()),
        ].into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");
    let function_call = payload
        .input
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
        .expect("function_call item should exist");

    assert_eq!(function_call.get("call_id").and_then(Value::as_str), Some("call_T4IsdQtJifUHQUXutDlwoFLd"));
    assert!(function_call.get("id").is_none(), "function_call replay items should omit id");
}

#[test]
fn standard_payload_replays_custom_tool_turns_with_custom_items() {
    let request = LLMRequest {
        messages: vec![
            Message::user("Apply patch".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::custom(
                    "call_patch_1".to_string(),
                    "apply_patch".to_string(),
                    "*** Begin Patch\n*** End Patch\n".to_string(),
                )],
            ),
            Message::tool_response("call_patch_1".to_string(), "patched".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, true).expect("payload should build");

    assert_eq!(payload.input.len(), 3);
    assert_eq!(payload.input[1]["type"], "custom_tool_call");
    assert_eq!(payload.input[1]["call_id"], "call_patch_1");
    assert_eq!(payload.input[1]["name"], "apply_patch");
    assert_eq!(payload.input[1]["input"], "*** Begin Patch\n*** End Patch\n");
    assert_eq!(payload.input[2]["type"], "custom_tool_call_output");
    assert_eq!(payload.input[2]["call_id"], "call_patch_1");
    assert_eq!(payload.input[2]["output"], "patched");
}

#[test]
fn standard_payload_can_move_assistant_text_history_into_instructions() {
    let request = LLMRequest {
        model: "gpt-5.2-codex".to_string(),
        messages: vec![
            Message::user("What is this project?".to_string()),
            Message::assistant("Diapason is a Rust Cargo workspace.".to_string()),
            Message::user("Tell me more.".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, false).expect("payload should build");

    assert_eq!(payload.input.len(), 2);
    assert_eq!(payload.input[0]["role"], "user");
    assert_eq!(payload.input[1]["role"], "user");
    assert_eq!(
        payload.instructions.as_deref(),
        Some("Previous assistant response:\nDiapason is a Rust Cargo workspace.")
    );
}

#[test]
fn standard_payload_can_omit_reasoning_details_from_input() {
    let request = LLMRequest {
        model: "gpt-5.2-codex".to_string(),
        messages: vec![
            Message::assistant("answer".to_string()).with_reasoning_details(Some(vec![json!({
                "type": "reasoning",
                "id": "rs_1",
                "summary": [{"type":"summary_text","text":"opaque"}]
            })])),
            Message::user("next".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, false).expect("payload should build");

    assert_eq!(payload.input.len(), 1);
    assert_eq!(payload.input[0]["role"], "user");
}

#[test]
fn standard_payload_can_move_tool_turn_history_into_instructions() {
    let request = LLMRequest {
        model: "gpt-5.2-codex".to_string(),
        messages: vec![
            Message::user("run cargo check".to_string()),
            Message::assistant_with_tools(
                String::new(),
                vec![ToolCall::function(
                    "call_1".to_string(),
                    "exec_command".to_string(),
                    "{\"command\":\"cargo check\"}".to_string(),
                )],
            ),
            Message::tool_response(
                "call_1".to_string(),
                "{\"output\":\"Finished `dev` profile\",\"exit_code\":0}".to_string(),
            ),
            Message::assistant("cargo check completed successfully.".to_string()),
            Message::user("tell me more".to_string()),
        ]
        .into(),
        ..Default::default()
    };

    let payload = build_standard_responses_payload(&request, false).expect("payload should build");

    assert_eq!(payload.input.len(), 2);
    assert_eq!(payload.input[0]["role"], "user");
    assert_eq!(payload.input[1]["role"], "user");
    let instructions = payload.instructions.expect("instructions should exist");
    assert!(instructions.contains("Previous tool result (call_1):"));
    assert!(instructions.contains("Finished `dev` profile"));
    assert!(instructions.contains("Previous assistant response:\ncargo check completed successfully."));
}
