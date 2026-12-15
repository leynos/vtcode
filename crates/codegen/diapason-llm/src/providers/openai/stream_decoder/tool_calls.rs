//! Tool-call assembly for the Responses stream decoder.
//!
//! Tracks provider item and call ids so function-call deltas land on stable
//! builders.

use crate::provider;
use crate::providers::shared::StreamAssemblyError;
use crate::providers::shared::responses_tool_calls::CompletedFunctionArguments;
use hashbrown::{HashMap, HashSet};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct ResponsesToolCallState {
    item_id_to_call_id: HashMap<String, String>,
    tool_call_indexes: HashMap<String, usize>,
    next_tool_call_index: usize,
    fabricated_ids: HashMap<usize, String>,
    fabricated_fallback_id: Option<String>,
    received_arguments: HashSet<String>,
    completed_arguments: CompletedFunctionArguments,
}

impl ResponsesToolCallState {
    pub(super) fn capture_metadata(
        &mut self,
        aggregator: &mut crate::providers::shared::StreamAggregator,
        item: &Value,
        output_index: Option<usize>,
    ) {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            return;
        }

        let item_id = item.get("id").and_then(Value::as_str).filter(|value| !value.is_empty());
        let provider_call_id = item.get("call_id").and_then(Value::as_str).filter(|value| !value.is_empty());
        let Some(call_id) = provider_call_id.or(item_id) else {
            return;
        };
        let Some(name) = item.get("name").and_then(Value::as_str).or_else(|| {
            item.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
        }) else {
            return;
        };

        self.capture_item_call_id_mapping(item_id, provider_call_id);

        let output_index =
            output_index.or_else(|| item_id.and_then(|item_id| self.tool_call_indexes.get(item_id).copied()));
        let index = self.resolve_tool_call_index(call_id, output_index);
        // Metadata may replace the fabricated ID of an earlier indexed delta.
        // Keep the fact that argument bytes arrived under the provider ID.
        if self
            .tool_call_indexes
            .iter()
            .any(|(known_id, known_index)| *known_index == index && self.received_arguments.contains(known_id))
        {
            self.received_arguments.insert(call_id.to_string());
        }
        aggregator.handle_tool_calls(&[json!({
            "index": index,
            "id": call_id,
            "function": {
                "name": name,
            }
        })]);
        if item.get("status").and_then(Value::as_str) == Some("completed")
            && let Some(arguments) = item.get("arguments").and_then(Value::as_str).filter(|value| !value.is_empty())
            && self.received_arguments.insert(call_id.to_string())
        {
            aggregator.handle_tool_calls(&[json!({
                "index": index,
                "id": call_id,
                "function": { "arguments": arguments }
            })]);
        }
    }

    pub(super) fn record_item_done(&mut self, item: &Value) {
        if item.get("type").and_then(Value::as_str) == Some("function_call")
            && item.get("status").and_then(Value::as_str) == Some("completed")
            && let Some(call_id) = self.resolve_provider_call_id(
                item.get("id").and_then(Value::as_str),
                item.get("call_id").and_then(Value::as_str),
            )
            && let Some(arguments) = item.get("arguments").and_then(Value::as_str)
        {
            self.completed_arguments.record(call_id, arguments);
        }
    }

    pub(super) fn record_arguments_done(&mut self, payload: &Value) {
        let item_id = payload.get("item_id").and_then(Value::as_str);
        let explicit_id = payload.get("call_id").and_then(Value::as_str).filter(|id| !id.is_empty());
        let mapped_id = item_id.and_then(|item_id| self.item_id_to_call_id.get(item_id).map(String::as_str));
        if explicit_id.zip(mapped_id).is_some_and(|(explicit, mapped)| explicit != mapped) {
            return;
        }
        if let Some(call_id) = self.resolve_provider_call_id(item_id, explicit_id)
            && let Some(arguments) = payload.get("arguments").and_then(Value::as_str)
        {
            self.completed_arguments.record(call_id, arguments);
        }
    }

    pub(super) fn recover_empty_output(
        &self,
        streamed_calls: Option<&mut [provider::ToolCall]>,
    ) -> Result<(), provider::LLMError> {
        self.completed_arguments
            .recover_empty_output("OpenAI", streamed_calls, &self.received_arguments)
    }

    pub(super) fn handle_arguments_delta(
        &mut self,
        aggregator: &mut crate::providers::shared::StreamAggregator,
        payload: &Value,
    ) -> Result<Option<(String, String)>, provider::LLMError> {
        let delta = payload
            .get("delta")
            .and_then(Value::as_str)
            .ok_or_else(|| StreamAssemblyError::MissingField("delta").into_llm_error("OpenAI"))?;
        let item_id = payload.get("item_id").and_then(Value::as_str);
        let payload_call_id = payload.get("call_id").and_then(Value::as_str);
        self.capture_item_call_id_mapping(item_id, payload_call_id);
        let output_index = payload.get("output_index").and_then(Value::as_u64).map(|value| value as usize);
        let call_id = match self.resolve_provider_call_id(item_id, payload_call_id) {
            Some(call_id) => call_id,
            None => self.fabricated_call_id(output_index),
        };
        let index = self.resolve_tool_call_index(&call_id, output_index);

        let progress = if delta.is_empty() {
            None
        } else {
            self.received_arguments.insert(call_id.clone());
            aggregator.handle_tool_calls(&[json!({
                "index": index,
                "id": call_id,
                "function": {
                    "arguments": delta,
                }
            })]);
            Some((call_id, delta.to_string()))
        };

        Ok(progress)
    }

    fn capture_item_call_id_mapping(&mut self, item_id: Option<&str>, call_id: Option<&str>) {
        let Some(item_id) = item_id.filter(|value| !value.is_empty()) else {
            return;
        };
        let Some(call_id) = call_id.filter(|value| !value.is_empty()) else {
            return;
        };
        self.item_id_to_call_id.insert(item_id.to_string(), call_id.to_string());
    }

    fn resolve_provider_call_id(&self, item_id: Option<&str>, call_id: Option<&str>) -> Option<String> {
        call_id
            .filter(|value| !value.is_empty())
            .or_else(|| item_id.and_then(|value| self.item_id_to_call_id.get(value).map(String::as_str)))
            .or_else(|| item_id.filter(|value| !value.is_empty()))
            .map(ToOwned::to_owned)
    }

    /// Fabricate an id once per logical call and reuse it across deltas.
    /// Recomputing a fallback per delta fragments one id-less call into
    /// several builders, and index-based ids collide across responses.
    fn fabricated_call_id(&mut self, output_index: Option<usize>) -> String {
        match output_index {
            Some(index) => self
                .fabricated_ids
                .entry(index)
                .or_insert_with(crate::providers::shared::generate_tool_call_id)
                .clone(),
            None => self
                .fabricated_fallback_id
                .get_or_insert_with(crate::providers::shared::generate_tool_call_id)
                .clone(),
        }
    }

    /// Ids this decoder invented because the stream omitted them.
    ///
    /// A fabricated id never appears in the completed response, so
    /// reconciliation must correlate those calls by output position instead of
    /// by identity.
    pub(super) fn fabricated_tool_call_ids(&self) -> HashSet<String> {
        self.fabricated_ids
            .values()
            .cloned()
            .chain(self.fabricated_fallback_id.iter().cloned())
            .collect()
    }

    pub(super) fn received_arguments(&self) -> &HashSet<String> {
        &self.received_arguments
    }

    pub(super) fn fabricated_call_output_indexes(&self) -> HashMap<String, usize> {
        self.fabricated_ids.iter().map(|(index, id)| (id.clone(), *index)).collect()
    }

    fn resolve_tool_call_index(&mut self, call_id: &str, output_index: Option<usize>) -> usize {
        if let Some(index) = output_index {
            self.tool_call_indexes.insert(call_id.to_string(), index);
            self.next_tool_call_index = self.next_tool_call_index.max(index + 1);
            return index;
        }

        if let Some(index) = self.tool_call_indexes.get(call_id).copied() {
            return index;
        }

        let index = self.next_tool_call_index;
        self.tool_call_indexes.insert(call_id.to_string(), index);
        self.next_tool_call_index += 1;
        index
    }
}

#[cfg(test)]
mod tests {
    use super::ResponsesToolCallState;
    use crate::provider::ToolCall;
    use crate::providers::shared::StreamAggregator;
    use serde_json::json;

    #[test]
    fn completed_argument_snapshot_is_distinct_from_missing_arguments() {
        let mut aggregator = StreamAggregator::new("gpt-5".to_string());
        let mut state = ResponsesToolCallState::default();
        state.capture_metadata(
            &mut aggregator,
            &json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "search",
                "arguments": "",
                "status": "in_progress"
            }),
            Some(0),
        );
        assert!(!state.received_arguments().contains("call_1"));

        let item = json!({
            "type": "function_call",
            "call_id": "call_1",
            "name": "search",
            "arguments": "{}",
            "status": "completed"
        });
        state.capture_metadata(&mut aggregator, &item, Some(0));
        state.record_item_done(&item);
        assert!(state.received_arguments().contains("call_1"));
        let mut calls = aggregator.finalize().tool_calls.expect("completed call");
        state
            .recover_empty_output(Some(&mut calls))
            .expect("completed item can recover without deltas");
        assert_eq!(calls[0].raw_input(), Some("{}"));
    }

    #[test]
    fn empty_output_recovery_uses_only_a_matching_completion_snapshot() {
        let arguments = r#"{"query":"complete-looking"}"#;
        let mut aggregator = StreamAggregator::new("gpt-5".into());
        let mut state = ResponsesToolCallState::default();
        state.capture_metadata(
            &mut aggregator,
            &json!({
                "type": "function_call", "id": "fc_1", "call_id": "call_1",
                "name": "search", "status": "in_progress"
            }),
            Some(0),
        );
        state
            .handle_arguments_delta(
                &mut aggregator,
                &json!({
                    "type": "response.function_call_arguments.delta", "item_id": "fc_1",
                    "output_index": 0, "delta": arguments
                }),
            )
            .expect("valid JSON delta is progress");

        let mut response = aggregator.finalize();
        let calls = response.tool_calls.as_deref_mut().expect("streamed call");
        assert!(state.recover_empty_output(Some(calls)).is_err());

        state.record_arguments_done(&json!({"item_id": "fc_1", "arguments": arguments}));
        state.recover_empty_output(Some(calls)).expect("matching argument completion");
        assert_eq!(calls[0].raw_input(), Some(arguments));

        state.record_item_done(&json!({
            "type": "function_call", "id": "fc_1", "call_id": "call_1",
            "name": "search", "status": "completed", "arguments": r#"{"query":"contradictory"}"#
        }));
        assert!(
            state.recover_empty_output(Some(calls)).is_err(),
            "conflicting completions must not recover the call"
        );
    }

    #[test]
    fn responses_tool_call_state_uses_provider_call_id_when_item_id_differs() {
        let mut aggregator = StreamAggregator::new("gpt-5".to_string());
        let mut tool_call_state = ResponsesToolCallState::default();

        tool_call_state.capture_metadata(
            &mut aggregator,
            &json!({
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "name": "search_workspace"
            }),
            Some(0),
        );
        tool_call_state
            .handle_arguments_delta(
                &mut aggregator,
                &json!({
                    "type": "response.function_call_arguments.delta",
                    "item_id": "fc_1",
                    "delta": "{\"query\":\"diapason\"}"
                }),
            )
            .expect("tool delta should parse");

        let response = aggregator.finalize();
        assert_eq!(
            response.tool_calls.as_ref(),
            Some(&vec![ToolCall::function(
                "call_1".to_string(),
                "search_workspace".to_string(),
                "{\"query\":\"diapason\"}".to_string(),
            )])
        );
    }

    #[test]
    fn responses_tool_call_state_reuses_fabricated_id_across_deltas() {
        let mut aggregator = StreamAggregator::new("gpt-5".to_string());
        let mut tool_call_state = ResponsesToolCallState::default();

        let delta = |fragment: &str| {
            json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "delta": fragment
            })
        };
        tool_call_state
            .handle_arguments_delta(&mut aggregator, &delta("{\"query\":"))
            .expect("tool delta should parse");
        tool_call_state
            .handle_arguments_delta(&mut aggregator, &delta("\"diapason\"}"))
            .expect("tool delta should parse");

        // Supply the name the way metadata would, without an id, so finalize
        // keeps the builder created by the id-less deltas.
        aggregator.handle_tool_calls(&[json!({
            "index": 0,
            "function": {"name": "search_workspace"}
        })]);

        let calls = aggregator.finalize().tool_calls.expect("tool call expected");
        assert_eq!(calls.len(), 1, "both deltas must land on one builder");
        assert!(calls[0].id.starts_with("call_"));
        assert_ne!(calls[0].id, "call_0");
        assert_eq!(tool_call_state.fabricated_call_output_indexes().get(&calls[0].id), Some(&0));
        assert!(tool_call_state.received_arguments().contains(&calls[0].id));
        let function = calls[0].function.as_ref().expect("function expected");
        assert_eq!(function.arguments, "{\"query\":\"diapason\"}");
    }

    #[test]
    fn responses_tool_call_state_fabricates_distinct_ids_per_decoder() {
        let mut ids = Vec::new();
        for _ in 0..2 {
            let mut aggregator = StreamAggregator::new("gpt-5".to_string());
            let mut tool_call_state = ResponsesToolCallState::default();
            tool_call_state
                .handle_arguments_delta(
                    &mut aggregator,
                    &json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": 0,
                        "delta": "{}"
                    }),
                )
                .expect("tool delta should parse");
            aggregator.handle_tool_calls(&[json!({
                "index": 0,
                "function": {"name": "search_workspace"}
            })]);
            let calls = aggregator.finalize().tool_calls.expect("tool call expected");
            ids.push(calls[0].id.clone());
        }
        assert_ne!(ids[0], ids[1], "fabricated ids must differ across responses");
    }
}
