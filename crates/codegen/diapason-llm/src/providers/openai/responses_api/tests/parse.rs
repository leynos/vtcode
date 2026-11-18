//! Response parsing tests for the Responses API payload converter.

use super::super::{build_standard_responses_payload, parse_responses_payload};
use super::parsed_reasoning_details;
use crate::provider::{LLMRequest, Message};
use serde_json::json;

#[test]
fn parse_responses_payload_prefers_call_id_for_tool_correlation() {
    let response = json!({
        "output": [
            {
                "type": "function_call",
                "id": "fc_123",
                "call_id": "call_123",
                "name": "exec_command",
                "arguments": "{\"command\":\"cargo fmt\"}"
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    let tool_calls = parsed.tool_calls.expect("tool calls should exist");
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0].id, "call_123");
    assert_eq!(tool_calls[0].function.as_ref().map(|function| function.name.as_str()), Some("exec_command"));
}

#[test]
fn parse_responses_payload_preserves_function_namespace() {
    let response = json!({
        "output": [
            {
                "type": "function_call",
                "id": "fc_456",
                "call_id": "call_456",
                "namespace": "repo_browser",
                "name": "code_search",
                "arguments": "{\"query\":\"Widget\",\"path\":\".\"}"
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    let tool_calls = parsed.tool_calls.expect("tool calls should exist");
    let namespace = tool_calls[0]
        .function
        .as_ref()
        .and_then(|function| function.namespace.as_deref());

    assert_eq!(namespace, Some("repo_browser"));
}

#[test]
fn parse_responses_payload_parses_custom_tool_calls() {
    let response = json!({
        "output": [
            {
                "type": "custom_tool_call",
                "id": "ct_123",
                "call_id": "call_patch_1",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** End Patch\n"
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    let tool_calls = parsed.tool_calls.expect("tool calls should exist");
    assert_eq!(tool_calls.len(), 1);
    assert!(tool_calls[0].is_custom());
    assert_eq!(tool_calls[0].id, "call_patch_1");
    assert_eq!(tool_calls[0].tool_name(), Some("apply_patch"));
    assert_eq!(tool_calls[0].raw_input(), Some("*** Begin Patch\n*** End Patch\n"));
}

#[test]
fn parse_responses_payload_preserves_nested_encrypted_reasoning_for_replay() {
    let encrypted_reasoning = json!({
        "type": "reasoning",
        "id": "rs_msg_1",
        "text": "checked constraints",
        "encrypted_content": "opaque_reasoning_blob",
        "future_state": {"provider": "openai"}
    });
    let response = json!({
        "output": [
            {
                "type": "message",
                "content": [
                    encrypted_reasoning.clone(),
                    {"type": "output_text", "text": "done"}
                ]
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    assert_eq!(parsed.content.as_deref(), Some("done"));
    assert_eq!(parsed.reasoning.as_deref(), Some("checked constraints"));

    let reasoning_details = parsed_reasoning_details(&parsed);
    assert!(
        reasoning_details.iter().any(|item| item == &encrypted_reasoning),
        "encrypted reasoning item should be preserved verbatim"
    );

    let payload = build_standard_responses_payload(
        &LLMRequest {
            model: "gpt-5-codex".to_string(),
            messages: vec![
                Message::assistant(parsed.content.unwrap_or_default()).with_reasoning_details(Some(reasoning_details)),
            ]
            .into(),
            ..Default::default()
        },
        true,
    )
    .expect("payload should replay encrypted reasoning");

    assert_eq!(payload.input[0], encrypted_reasoning);
    assert_eq!(payload.input[1]["role"], "assistant");
}

#[test]
fn parse_responses_payload_preserves_unknown_replay_items() {
    let unknown_replay_item = json!({
        "type": "provider_replay_state",
        "id": "prs_1",
        "encrypted_content": "opaque_provider_state",
        "future_field": {"preserve": true}
    });
    let response = json!({
        "output": [
            unknown_replay_item.clone(),
            {
                "type": "message",
                "content": [{"type": "output_text", "text": "done"}]
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    let preserved_items = parsed_reasoning_details(&parsed);
    assert!(preserved_items.iter().any(|item| item == &unknown_replay_item));

    let payload = build_standard_responses_payload(
        &LLMRequest {
            model: "gpt-5-codex".to_string(),
            messages: vec![
                Message::assistant(parsed.content.unwrap_or_default()).with_reasoning_details(Some(preserved_items)),
            ]
            .into(),
            ..Default::default()
        },
        true,
    )
    .expect("payload should replay unknown item");

    assert_eq!(payload.input[0], unknown_replay_item);
    assert_eq!(payload.input[1]["role"], "assistant");
}

#[test]
fn parse_responses_payload_tool_calls_replay_with_result_linkage() {
    let response = json!({
        "output": [
            {
                "type": "function_call",
                "id": "fc_789",
                "call_id": "call_789",
                "name": "exec_command",
                "arguments": "{\"command\":\"cargo test\"}"
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");
    let tool_calls = parsed.tool_calls.expect("tool calls should exist");

    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0].id, "call_789");
    let function = tool_calls[0].function.as_ref().expect("function call");
    assert_eq!(function.name, "exec_command");
    assert_eq!(function.arguments, "{\"command\":\"cargo test\"}");

    let payload = build_standard_responses_payload(
        &LLMRequest {
            model: "gpt-5-codex".to_string(),
            messages: vec![
                Message::assistant_with_tools(String::new(), tool_calls),
                Message::tool_response("call_789".to_string(), "{\"exit_code\":0}".to_string()),
            ]
            .into(),
            ..Default::default()
        },
        true,
    )
    .expect("payload should replay tool call and output");

    assert_eq!(payload.input[0]["type"], "function_call");
    assert_eq!(payload.input[0]["call_id"], "call_789");
    assert_eq!(payload.input[0]["name"], "exec_command");
    assert_eq!(payload.input[0]["arguments"], "{\"command\":\"cargo test\"}");
    assert_eq!(payload.input[1]["type"], "function_call_output");
    assert_eq!(payload.input[1]["call_id"], "call_789");
    assert_eq!(payload.input[1]["output"], "{\"exit_code\":0}");
}

#[test]
fn parse_responses_payload_extracts_tool_search_references() {
    let response = json!({
        "output": [
            {
                "type": "tool_search_output",
                "execution": "client",
                "status": "completed",
                "tools": [
                    {
                        "name": "exec_command",
                        "description": "Read a file"
                    },
                    {
                        "name": "namespace_group",
                        "tools": [
                            {
                                "name": "write_file",
                                "description": "Write a file"
                            }
                        ]
                    }
                ]
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5-codex".to_string(), false).expect("payload should parse");

    assert_eq!(parsed.tool_references, vec!["exec_command".to_string(), "write_file".to_string()]);
}

#[test]
fn parse_responses_payload_ignores_hosted_shell_trace_items() {
    let response = json!({
        "output": [
            {
                "type": "shell_call",
                "id": "sh_1",
                "status": "completed",
                "action": { "type": "command", "command": ["pwd"] }
            },
            {
                "type": "shell_call_output",
                "id": "sho_1",
                "call_id": "sh_1",
                "output": "workspace\n"
            },
            {
                "type": "message",
                "content": [
                    { "type": "output_text", "text": "Done." }
                ]
            }
        ]
    });

    let parsed = parse_responses_payload(response, "gpt-5".to_string(), false).expect("should parse");

    assert_eq!(parsed.content.as_deref(), Some("Done."));
    assert!(parsed.tool_calls.unwrap_or_default().is_empty());
}
