//! Response parsing for the OpenAI Responses API.

use super::tool_call::parse_responses_tool_call;
use crate::error_display;
use crate::provider::{FinishReason, LLMError, LLMResponse, ToolCall};
use crate::providers::shared::collect_tool_references_from_tool_search_output;
use serde_json::Value;

fn append_unique_replay_item(replay_items: &mut Vec<Value>, item: &Value) {
    if !replay_items.iter().any(|existing| existing == item) {
        replay_items.push(item.clone());
    }
}

fn reasoning_entry_needs_replay_preservation(entry: &Value) -> bool {
    let Some(entry_obj) = entry.as_object() else {
        return false;
    };

    entry_obj.contains_key("encrypted_content")
        || entry_obj.keys().any(|key| key != "type" && key != "text" && key != "summary")
}

/// Accumulates the fragments and replay items extracted from a response.
#[derive(Default)]
struct ResponseItems {
    content_fragments: Vec<String>,
    reasoning_text_fragments: Vec<String>,
    reasoning_items: Vec<Value>,
    tool_calls: Vec<ToolCall>,
    tool_references: Vec<String>,
}

impl ResponseItems {
    /// Dispatches one top-level output item to its fragment or replay collector.
    fn append_item(&mut self, item: &Value) {
        let item_type = item.get("type").and_then(|value| value.as_str()).unwrap_or("");

        match item_type {
            "message" => self.append_message_content(item),
            "function_call" | "tool_call" | "custom_tool_call" => self.append_tool_call(item),
            "tool_search_output" => {
                collect_tool_references_from_tool_search_output(item, &mut self.tool_references);
            }
            "web_search" | "file_search" => self.append_search_citations(item),
            "reasoning" => self.append_reasoning_item(item),
            _ => {
                if !item_type.is_empty() {
                    append_unique_replay_item(&mut self.reasoning_items, item);
                }
            }
        }
    }

    /// Dispatches the nested content entries of a message item.
    fn append_message_content(&mut self, item: &Value) {
        let Some(content_array) = item.get("content").and_then(|value| value.as_array()) else {
            return;
        };

        for entry in content_array {
            self.append_content_entry(entry);
        }
    }

    fn append_content_entry(&mut self, entry: &Value) {
        let entry_type = entry.get("type").and_then(|value| value.as_str()).unwrap_or("");

        match entry_type {
            "text" | "output_text" => {
                if let Some(text) = entry.get("text").and_then(|value| value.as_str())
                    && !text.is_empty()
                {
                    self.content_fragments.push(text.to_string());
                }
            }
            "reasoning" => self.append_reasoning_entry(entry),
            "function_call" | "tool_call" | "custom_tool_call" => self.append_tool_call(entry),
            "refusal" => self.append_refusal(entry),
            _ => {}
        }
    }

    fn append_reasoning_entry(&mut self, entry: &Value) {
        if let Some(text) = entry.get("text").and_then(|value| value.as_str())
            && !text.is_empty()
        {
            self.reasoning_text_fragments.push(text.to_string());
        }
        if reasoning_entry_needs_replay_preservation(entry) {
            append_unique_replay_item(&mut self.reasoning_items, entry);
        }
    }

    fn append_refusal(&mut self, entry: &Value) {
        if let Some(refusal_text) = entry.get("refusal").and_then(|value| value.as_str())
            && !refusal_text.is_empty()
        {
            self.content_fragments.push(format!("[Refusal: {refusal_text}]"));
        }
    }

    fn append_tool_call(&mut self, item: &Value) {
        if let Some(call) = parse_responses_tool_call(item) {
            self.tool_calls.push(call);
        }
    }

    fn append_search_citations(&mut self, item: &Value) {
        let Some(results) = item.get("results").and_then(|value| value.as_array()) else {
            return;
        };
        if let Some(fragment) = search_citations_fragment(results) {
            self.content_fragments.push(fragment);
        }
    }

    fn append_reasoning_item(&mut self, item: &Value) {
        append_unique_replay_item(&mut self.reasoning_items, item);

        let Some(summary_array) = item.get("summary").and_then(|value| value.as_array()) else {
            return;
        };
        for summary_part in summary_array {
            if let Some(text) = summary_part.get("text").and_then(|value| value.as_str())
                && !text.is_empty()
            {
                self.reasoning_text_fragments.push(text.to_string());
            }
        }
    }
}

/// Formats search results as a single `Sources` markdown fragment.
fn search_citations_fragment(results: &[Value]) -> Option<String> {
    let citations: Vec<String> = results.iter().filter_map(format_search_citation).collect();
    if citations.is_empty() {
        return None;
    }
    Some(format!("\n\nSources:\n{}", citations.join("\n")))
}

fn format_search_citation(result: &Value) -> Option<String> {
    let title = result.get("title").and_then(|value| value.as_str()).unwrap_or("Untitled");
    let url = result.get("url").and_then(|value| value.as_str()).unwrap_or("");
    if url.is_empty() {
        return None;
    }
    Some(format!("[{title}]({url})"))
}

pub(crate) fn parse_responses_payload(
    response_json: Value,
    model: String,
    include_cached_prompt_metrics: bool,
) -> Result<LLMResponse, LLMError> {
    let output = response_json.get("output").and_then(|value| value.as_array()).ok_or_else(|| {
        let formatted_error =
            error_display::format_llm_error("OpenAI", "Invalid Responses API format: missing output array");
        LLMError::Provider { message: formatted_error, metadata: None }
    })?;

    if output.is_empty() {
        let formatted_error = error_display::format_llm_error("OpenAI", "No output in response");
        return Err(LLMError::Provider { message: formatted_error, metadata: None });
    }

    let mut items = ResponseItems::default();

    for item in output {
        items.append_item(item);
    }

    let ResponseItems {
        content_fragments,
        reasoning_text_fragments,
        reasoning_items,
        tool_calls: tool_calls_vec,
        tool_references,
    } = items;

    let content = if content_fragments.is_empty() {
        None
    } else {
        Some(content_fragments.join(""))
    };

    let reasoning = if reasoning_text_fragments.is_empty() {
        None
    } else {
        Some(reasoning_text_fragments.join("\n\n"))
    };

    let reasoning_details = if reasoning_items.is_empty() {
        None
    } else {
        Some(reasoning_items.into_iter().map(|v| v.to_string()).collect())
    };

    let finish_reason = if !tool_calls_vec.is_empty() {
        FinishReason::ToolCalls
    } else {
        FinishReason::Stop
    };

    let tool_calls = if tool_calls_vec.is_empty() {
        None
    } else {
        Some(tool_calls_vec)
    };

    if let Some(usage_value) = response_json.get("usage") {
        crate::providers::shared::usage::openai(usage_value, include_cached_prompt_metrics);
    }
    let usage = crate::providers::common::parse_usage_openai_format_for(
        crate::providers::common::OpenAiUsageWireFormat::Responses,
        &response_json,
        include_cached_prompt_metrics,
    );

    Ok(LLMResponse {
        content,
        tool_calls,
        model,
        usage,
        finish_reason,
        reasoning,
        reasoning_details,
        tool_references,
        request_id: response_json
            .get("id")
            .and_then(|value| value.as_str())
            .map(ToOwned::to_owned)
            .or_else(|| {
                response_json
                    .get("request_id")
                    .and_then(|value| value.as_str())
                    .map(ToOwned::to_owned)
            }),
        organization_id: None,
        compaction: None,
    })
}
