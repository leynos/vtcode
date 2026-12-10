//! Request payload construction for the standard OpenAI Responses API.

use super::tool_call::{ResponsesToolCallKind, responses_tool_call_kind, responses_tool_call_output_type};
use crate::error_display;
use crate::provider::{AssistantPhase, ContentPart, LLMError, LLMRequest, Message, MessageContent, MessageRole};
use crate::providers::common::append_normalized_reasoning_detail_items;
use crate::providers::openai::types::OpenAIResponsesPayload;
use crate::providers::shared::{function_output_value_from_message_content, tool_result_content_from_message_content};
use hashbrown::HashMap;
use serde_json::{Value, json};

fn append_user_content_parts(content_parts: &mut Vec<Value>, message_content: &MessageContent) {
    match message_content {
        MessageContent::Text(text) => {
            if !text.trim().is_empty() {
                content_parts.push(json!({
                    "type": "input_text",
                    "text": text
                }));
            }
        }
        MessageContent::Parts(parts) => {
            for part in parts {
                match part {
                    ContentPart::Text { text } => {
                        if !text.trim().is_empty() {
                            content_parts.push(json!({
                                "type": "input_text",
                                "text": text
                            }));
                        }
                    }
                    ContentPart::Image { data, mime_type, .. } => {
                        let image_url = {
                            let mut s = String::with_capacity(13 + mime_type.len() + data.len());
                            s.push_str("data:");
                            s.push_str(mime_type);
                            s.push_str(";base64,");
                            s.push_str(data);
                            s
                        };
                        content_parts.push(json!({
                            "type": "input_image",
                            "image_url": image_url
                        }));
                    }
                    ContentPart::File { filename, file_id, file_data, file_url, .. } => {
                        if file_id.is_none() && file_data.is_none() && file_url.is_none() {
                            continue;
                        }

                        let mut file_part = json!({
                            "type": "input_file"
                        });
                        if let Value::Object(ref mut map) = file_part {
                            if let Some(name) = filename {
                                map.insert("filename".to_owned(), json!(name));
                            }
                            if let Some(id) = file_id {
                                map.insert("file_id".to_owned(), json!(id));
                            }
                            if let Some(data) = file_data {
                                map.insert("file_data".to_owned(), json!(data));
                            }
                            if let Some(url) = file_url {
                                map.insert("file_url".to_owned(), json!(url));
                            }
                        }
                        content_parts.push(file_part);
                    }
                }
            }
        }
    }
}

fn assistant_input_item(content_parts: Vec<Value>, phase: Option<AssistantPhase>) -> Value {
    let mut item = json!({
        "role": "assistant",
        "content": content_parts
    });

    if let Some(phase) = phase
        && let Value::Object(ref mut map) = item
    {
        map.insert("phase".to_string(), json!(phase.as_str()));
    }

    item
}

fn append_assistant_text_to_instructions(instructions_segments: &mut Vec<String>, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }

    let mut s = String::with_capacity(30 + trimmed.len());
    s.push_str("Previous assistant response:\n");
    s.push_str(trimmed);
    instructions_segments.push(s);
}

fn append_output_item_text(value: &Value, text: &mut String) {
    if let Some(part_text) = value.get("text").and_then(|value| value.as_str()) {
        text.push_str(part_text);
    }
    if let Some(part_output) = value.get("output").and_then(|value| value.as_str()) {
        text.push_str(part_output);
    }
    if let Some(refusal) = value.get("refusal").and_then(|value| value.as_str()) {
        text.push_str(refusal);
    }

    match value {
        Value::String(value) => text.push_str(value),
        Value::Array(parts) => {
            for part in parts {
                append_output_item_text(part, text);
            }
        }
        Value::Object(_) => {
            if let Some(content) = value.get("content") {
                append_output_item_text(content, text);
            }
        }
        _ => {}
    }
}

fn tool_result_history_text(message_content: &MessageContent) -> String {
    let tool_content = tool_result_content_from_message_content(message_content);
    if tool_content.is_empty() {
        return String::new();
    }

    let mut text = String::new();
    for item in &tool_content {
        append_output_item_text(item, &mut text);
    }

    let trimmed = text.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }

    Value::Array(tool_content).to_string()
}

fn append_tool_result_to_instructions(
    instructions_segments: &mut Vec<String>,
    tool_call_id: Option<&str>,
    message_content: &MessageContent,
) {
    let text = tool_result_history_text(message_content);
    if text.is_empty() {
        return;
    }

    let (heading_str, heading_cap, nonempty_tool_call_id) = match tool_call_id {
        Some(id) if !id.is_empty() => (None, 26 + id.len(), id),
        _ => (Some("Previous tool result:"), 0, ""),
    };
    let mut s = String::with_capacity(heading_str.map_or(heading_cap, |h| h.len()) + 1 + text.len());
    match heading_str {
        Some(h) => s.push_str(h),
        None => {
            s.push_str("Previous tool result (");
            s.push_str(nonempty_tool_call_id);
            s.push_str("):");
        }
    }
    s.push('\n');
    s.push_str(&text);
    instructions_segments.push(s);
}

/// Outcome of replaying one tool message against the recorded tool-call state.
enum ToolMessageReplay {
    /// Structured history: append this output item to the request input.
    Output(Value),
    /// Flat history: fold the tool result into the system instructions.
    IntoInstructions,
    /// Structured history: hold the output until its call item is replayed.
    Deferred,
    /// Flat history: drop an output whose call was never seen.
    Dropped,
}

/// Replay bookkeeping that pairs Responses API tool calls with their outputs.
#[derive(Default)]
struct ToolCallReplayState {
    active_tool_calls: HashMap<String, ResponsesToolCallKind>,
    pending_tool_call_order: Vec<String>,
    deferred_tool_outputs: HashMap<String, Value>,
}

impl ToolCallReplayState {
    /// Records one assistant message's tool calls and returns the replay items
    /// that structured history requires, pairing deferred outputs in place.
    fn assistant_tool_items(&mut self, message: &Message, include_structured_history_in_input: bool) -> Vec<Value> {
        let Some(tool_calls) = &message.tool_calls else {
            return Vec::new();
        };

        let mut items = Vec::new();
        for call in tool_calls {
            let Some(ref func) = call.function else {
                continue;
            };

            let call_kind = responses_tool_call_kind(call);
            if self.active_tool_calls.insert(call.id.clone(), call_kind).is_none() {
                self.pending_tool_call_order.push(call.id.clone());
            }
            if !include_structured_history_in_input {
                continue;
            }

            let replay_item = match call_kind {
                ResponsesToolCallKind::Function => json!({
                    "type": "function_call",
                    "call_id": &call.id,
                    "name": &func.name,
                    "arguments": &func.arguments
                }),
                ResponsesToolCallKind::Custom => json!({
                    "type": "custom_tool_call",
                    "call_id": &call.id,
                    "name": &func.name,
                    "input": call.text.as_deref().unwrap_or(&func.arguments)
                }),
            };
            items.push(replay_item);

            if let Some(deferred_output) = self.deferred_tool_outputs.remove(&call.id) {
                self.active_tool_calls.remove(&call.id);
                items.push(json!({
                    "type": responses_tool_call_output_type(call_kind),
                    "call_id": &call.id,
                    "output": deferred_output,
                }));
            }
        }
        items
    }

    /// Replays one tool message, pairing it with an active call, deferring it,
    /// or folding it into the instructions according to the wire mode.
    fn replay_tool_message(
        &mut self,
        message: &Message,
        include_structured_history_in_input: bool,
    ) -> Result<ToolMessageReplay, LLMError> {
        let tool_call_id = message.tool_call_id.as_ref().ok_or_else(|| {
            let formatted_error =
                error_display::format_llm_error("OpenAI", "Tool messages must include tool_call_id for Responses API");
            LLMError::InvalidRequest { message: formatted_error, metadata: None }
        })?;

        if !self.active_tool_calls.contains_key(tool_call_id) {
            if !include_structured_history_in_input {
                return Ok(ToolMessageReplay::Dropped);
            }

            self.deferred_tool_outputs
                .insert(tool_call_id.clone(), function_output_value_from_message_content(&message.content));
            return Ok(ToolMessageReplay::Deferred);
        }

        if !include_structured_history_in_input {
            self.active_tool_calls.remove(tool_call_id);
            return Ok(ToolMessageReplay::IntoInstructions);
        }

        let call_kind = self
            .active_tool_calls
            .remove(tool_call_id)
            .unwrap_or(ResponsesToolCallKind::Function);
        Ok(ToolMessageReplay::Output(json!({
            "type": responses_tool_call_output_type(call_kind),
            "call_id": tool_call_id,
            "output": function_output_value_from_message_content(&message.content),
        })))
    }

    /// Synthesizes `aborted` outputs for structured-history calls left unpaired.
    fn aborted_output_items(&mut self, include_structured_history_in_input: bool) -> Vec<Value> {
        if !include_structured_history_in_input {
            return Vec::new();
        }

        let mut items = Vec::new();
        for call_id in std::mem::take(&mut self.pending_tool_call_order) {
            let Some(call_kind) = self.active_tool_calls.remove(&call_id) else {
                continue;
            };
            items.push(json!({
                "type": responses_tool_call_output_type(call_kind),
                "call_id": call_id,
                "output": "aborted",
            }));
        }
        items
    }
}

/// Build a standard (non-Codex) Responses API payload.
pub(crate) fn build_standard_responses_payload(
    request: &LLMRequest,
    include_structured_history_in_input: bool,
) -> Result<OpenAIResponsesPayload, LLMError> {
    let mut input = Vec::new();
    let mut replay = ToolCallReplayState::default();
    let mut instructions_segments = Vec::new();

    if let Some(system_prompt) = &request.system_prompt {
        let trimmed = system_prompt.trim();
        if !trimmed.is_empty() {
            instructions_segments.push(trimmed.to_string());
        }
    }

    for msg in request.messages.iter() {
        match msg.role {
            MessageRole::System => {
                let content_text = msg.content.as_text();
                let trimmed = content_text.trim();
                if !trimmed.is_empty() {
                    instructions_segments.push(trimmed.to_string());
                }
            }
            MessageRole::User => {
                let mut content_parts: Vec<Value> = Vec::new();
                append_user_content_parts(&mut content_parts, &msg.content);

                if !content_parts.is_empty() {
                    input.push(json!({
                        "role": "user",
                        "content": content_parts
                    }));
                }
            }
            MessageRole::Assistant => {
                // Inject any persisted reasoning items from previous turns
                if include_structured_history_in_input && let Some(reasoning_details) = &msg.reasoning_details {
                    append_normalized_reasoning_detail_items(&mut input, reasoning_details);
                }

                let mut content_parts = Vec::new();
                if !msg.content.is_empty() {
                    if include_structured_history_in_input {
                        content_parts.push(json!({
                            "type": "output_text",
                            "text": msg.content.as_text()
                        }));
                    } else {
                        append_assistant_text_to_instructions(&mut instructions_segments, &msg.content.as_text());
                    }
                }

                let tool_call_items = replay.assistant_tool_items(msg, include_structured_history_in_input);

                if !content_parts.is_empty() {
                    input.push(assistant_input_item(content_parts, msg.phase));
                }
                input.extend(tool_call_items);
            }
            MessageRole::Tool => match replay.replay_tool_message(msg, include_structured_history_in_input)? {
                ToolMessageReplay::Output(item) => input.push(item),
                ToolMessageReplay::IntoInstructions => {
                    append_tool_result_to_instructions(
                        &mut instructions_segments,
                        msg.tool_call_id.as_deref(),
                        &msg.content,
                    );
                }
                ToolMessageReplay::Deferred | ToolMessageReplay::Dropped => {}
            },
        }
    }

    // Responses API requires every tool call item to have a paired output item.
    // Synthesize any missing outputs so replay cannot
    // fail on partially paired history.
    input.extend(replay.aborted_output_items(include_structured_history_in_input));

    let instructions = if instructions_segments.is_empty() {
        None
    } else {
        Some(instructions_segments.join("\n\n"))
    };

    Ok(OpenAIResponsesPayload { input, instructions })
}
