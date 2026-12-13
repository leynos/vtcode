//! Correlation of streamed tool calls with their completed-response copies.

use hashbrown::{HashMap, HashSet};
use serde_json::Value;

use super::responses_tool_call_remap::{
    ToolCallCorrelation, ToolCallCorrelationError, correlate_streamed_function_calls,
};
use crate::provider::{LLMError, ToolCall};

/// Locate the completed-output call that corresponds to one streamed call.
///
/// Provider-issued ids are authoritative. A fabricated id with a wire output
/// index must match the completed item at that index, even when other output
/// items are not tool calls. Indexless fabricated ids retain name matching.
pub(crate) fn correlated_response_call(
    response_calls: &[ToolCall],
    claimed: &[bool],
    streamed_call: &ToolCall,
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_index: Option<usize>,
    final_response: &Value,
) -> Option<usize> {
    let fabricated = fabricated_tool_call_ids.contains(streamed_call.id.as_str());
    let completed_id = if fabricated {
        fabricated_output_index.map(|index| {
            final_response
                .get("output")
                .and_then(Value::as_array)
                .and_then(|output| output.get(index))
                .and_then(|item| {
                    item.get("call_id")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("id").and_then(Value::as_str))
                })
        })
    } else {
        None
    };
    response_calls.iter().enumerate().find_map(|(position, call)| {
        if claimed.get(position).copied().unwrap_or(true) {
            return None;
        }
        if fabricated {
            let matches = if let Some(wire_id) = completed_id {
                wire_id.is_some_and(|wire_id| call.id == wire_id)
            } else {
                true
            };
            (matches && call.call_type == streamed_call.call_type && call.tool_name() == streamed_call.tool_name())
                .then_some(position)
        } else {
            (call.id == streamed_call.id).then_some(position)
        }
    })
}

/// Correlate a complete call list before either decoder mutates terminal calls.
pub(crate) fn correlate_response_calls(
    response_calls: &[ToolCall],
    streamed_calls: &[ToolCall],
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_indexes: &hashbrown::HashMap<String, usize>,
    received_arguments: &HashSet<String>,
    final_response: &Value,
    allow_function_call_id_remap: bool,
) -> Result<Vec<ToolCallCorrelation>, ToolCallCorrelationError> {
    let (strict_matches, adjusted) = strict_response_matches(
        response_calls,
        streamed_calls,
        fabricated_tool_call_ids,
        fabricated_output_indexes,
        final_response,
    )?;
    if !allow_function_call_id_remap {
        return if strict_matches.len() == streamed_calls.len() {
            Ok(strict_matches)
        } else {
            Err(ToolCallCorrelationError::IdentityMismatch)
        };
    }
    for (streamed_index, streamed_call) in streamed_calls.iter().enumerate() {
        if !strict_matches.iter().any(|matched| matched.streamed_index == streamed_index)
            && !received_arguments.contains(streamed_call.id.as_str())
        {
            return Err(ToolCallCorrelationError::MissingArguments);
        }
    }
    correlate_streamed_function_calls(response_calls, &adjusted, true)
}

fn strict_response_matches(
    response_calls: &[ToolCall],
    streamed_calls: &[ToolCall],
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_indexes: &hashbrown::HashMap<String, usize>,
    final_response: &Value,
) -> Result<(Vec<ToolCallCorrelation>, Vec<ToolCall>), ToolCallCorrelationError> {
    let mut adjusted = streamed_calls.to_vec();
    let mut claimed = vec![false; response_calls.len()];
    let mut strict_matches = Vec::with_capacity(streamed_calls.len());
    for (streamed_index, streamed_call) in streamed_calls.iter().enumerate() {
        let fabricated = fabricated_tool_call_ids.contains(streamed_call.id.as_str());
        let matched = correlated_response_call(
            response_calls,
            &claimed,
            streamed_call,
            fabricated_tool_call_ids,
            fabricated_output_indexes.get(streamed_call.id.as_str()).copied(),
            final_response,
        );
        if fabricated {
            let final_index = matched.ok_or(ToolCallCorrelationError::IdentityMismatch)?;
            claimed[final_index] = true;
            adjusted[streamed_index].id = response_calls[final_index].id.clone();
            strict_matches.push(ToolCallCorrelation {
                streamed_index,
                final_index,
                apply_streamed_payload: true,
            });
        } else if let Some(final_index) = matched {
            claimed[final_index] = true;
            strict_matches.push(ToolCallCorrelation {
                streamed_index,
                final_index,
                apply_streamed_payload: true,
            });
        }
    }
    Ok((strict_matches, adjusted))
}

/// Function input snapshots observed on admitted arguments/item completion frames.
#[derive(Default)]
pub(crate) struct CompletedFunctionArguments {
    // Conflicting snapshots invalidate recovery for that ID.
    by_call_id: HashMap<String, Option<String>>,
}

impl CompletedFunctionArguments {
    pub(crate) fn record(&mut self, call_id: String, arguments: &str) {
        if call_id.is_empty() || arguments.is_empty() {
            return;
        }
        self.by_call_id
            .entry(call_id)
            .and_modify(|completed| {
                if completed
                    .as_deref()
                    .is_some_and(|previous| previous != arguments && !equivalent_arguments(previous, arguments))
                {
                    *completed = None;
                }
            })
            .or_insert_with(|| Some(arguments.to_owned()));
    }

    /// An empty completed response can recover function input from a matching
    /// completion snapshot. Deltas alone are advisory progress.
    pub(crate) fn recover_empty_output(
        &self,
        provider: &str,
        streamed_calls: Option<&mut [ToolCall]>,
        received_arguments: &HashSet<String>,
    ) -> Result<(), LLMError> {
        let incomplete =
            |diagnostic| super::responses_tool_call_error(provider, "responses_tool_call_incomplete", diagnostic);
        for call in streamed_calls.into_iter().flatten().filter(|call| !call.is_custom()) {
            let completed = self.by_call_id.get(&call.id).and_then(Option::as_ref).ok_or_else(|| {
                incomplete("empty completed response lacks a consistent function argument completion snapshot")
            })?;
            let function = call
                .function
                .as_mut()
                .ok_or_else(|| incomplete("completed function metadata is missing"))?;
            if serde_json::from_str::<Value>(completed).is_err() {
                return Err(incomplete("completed function arguments are not valid JSON"));
            }
            if received_arguments.contains(call.id.as_str())
                && !completed.starts_with(&function.arguments)
                && !equivalent_arguments(&function.arguments, completed)
            {
                return Err(incomplete("completed function arguments contradict the streamed prefix"));
            }
            function.arguments.clone_from(completed);
        }
        Ok(())
    }
}

fn equivalent_arguments(left: &str, right: &str) -> bool {
    serde_json::from_str::<Value>(left)
        .is_ok_and(|left| serde_json::from_str::<Value>(right).is_ok_and(|right| left == right))
}

#[cfg(test)]
mod tests {
    //! Coverage for the call-correlation predicate both Responses decoders use.
    //!
    //! The tests pin the rule that a streamed call is adopted only when exactly
    //! one completed response call matches its identifiers, so fabricated or
    //! ambiguous identifiers never select a tool-call slot.

    use super::{ToolCallCorrelationError, correlate_response_calls, correlated_response_call};
    use crate::provider::ToolCall;
    use hashbrown::HashSet;
    use proptest::prelude::*;
    use serde_json::{Value, json};

    #[test]
    fn remap_requires_opt_in_and_streamed_argument_evidence() {
        let completed = [ToolCall::function(
            "final".into(),
            "search".into(),
            r#"{"q":"x"}"#.into(),
        )];
        let streamed = [ToolCall::function(
            "stream".into(),
            "search".into(),
            r#"{"q":"x"}"#.into(),
        )];
        let output = json!({"output": [{"type": "function_call", "call_id": "final", "name": "search"}]});
        let empty = HashSet::new();
        let indexes = hashbrown::HashMap::new();

        assert_eq!(
            correlate_response_calls(&completed, &streamed, &empty, &indexes, &empty, &output, false),
            Err(ToolCallCorrelationError::IdentityMismatch)
        );
        assert_eq!(
            correlate_response_calls(&completed, &streamed, &empty, &indexes, &empty, &output, true),
            Err(ToolCallCorrelationError::MissingArguments)
        );
        let received = HashSet::from(["stream".to_string()]);
        let pairs = correlate_response_calls(&completed, &streamed, &empty, &indexes, &received, &output, true)
            .expect("unique remap with streamed arguments");
        assert_eq!((pairs[0].streamed_index, pairs[0].final_index), (0, 0));
        assert!(!pairs[0].apply_streamed_payload);
    }

    #[test]
    fn remap_preserves_fabricated_output_index_pairing() {
        let completed = [
            ToolCall::function("first".into(), "search".into(), r#"{"q":"wrong"}"#.into()),
            ToolCall::function("second".into(), "search".into(), r#"{"q":"right"}"#.into()),
        ];
        let streamed = [ToolCall::function(
            "generated".into(),
            "search".into(),
            r#"{"q":"right"}"#.into(),
        )];
        let output = json!({"output": [
            {"type": "function_call", "call_id": "first", "name": "search"},
            {"type": "function_call", "call_id": "second", "name": "search"}
        ]});
        let fabricated = HashSet::from(["generated".to_string()]);
        let indexes = hashbrown::HashMap::from([("generated".to_string(), 1)]);
        let received = HashSet::from(["generated".to_string()]);
        let pairs = correlate_response_calls(&completed, &streamed, &fabricated, &indexes, &received, &output, true)
            .expect("fabricated output index remains authoritative");
        assert_eq!((pairs[0].streamed_index, pairs[0].final_index), (0, 1));
        assert!(pairs[0].apply_streamed_payload);
    }

    /// Collect fabricated call ids for the correlation predicate.
    fn fabricated_ids(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    /// Prove a fabricated call correlates by type and name position.
    #[test]
    fn fabricated_call_is_correlated_by_type_and_name_position() {
        let response_calls = vec![
            ToolCall::function("call_read".to_string(), "read_file".to_string(), "{}".to_string()),
            ToolCall::function("call_search".to_string(), "search_workspace".to_string(), "{}".to_string()),
        ];
        let streamed_call =
            ToolCall::function("call_generated".to_string(), "search_workspace".to_string(), "{}".to_string());

        assert_eq!(
            correlated_response_call(
                &response_calls,
                &[false, false],
                &streamed_call,
                &fabricated_ids(&["call_generated"]),
                None,
                &Value::Null,
            ),
            Some(1)
        );
    }

    /// Prove provider-issued ids take precedence over name and position.
    #[test]
    fn provider_issued_ids_take_precedence_over_name_position() {
        let response_calls = vec![
            ToolCall::function("call_name_match".to_string(), "search_workspace".to_string(), "{}".to_string()),
            ToolCall::function("call_id_match".to_string(), "read_file".to_string(), "{}".to_string()),
        ];
        let streamed_call =
            ToolCall::function("call_id_match".to_string(), "search_workspace".to_string(), "{}".to_string());

        assert_eq!(
            correlated_response_call(
                &response_calls,
                &[false, false],
                &streamed_call,
                &HashSet::new(),
                None,
                &Value::Null
            ),
            Some(1)
        );
    }

    /// Prove a claimed completed call is never correlated twice.
    #[test]
    fn claimed_completed_calls_are_never_correlated_twice() {
        let response_calls = vec![ToolCall::function(
            "call_search".to_string(),
            "search_workspace".to_string(),
            "{}".to_string(),
        )];
        let streamed_call =
            ToolCall::function("call_generated".to_string(), "search_workspace".to_string(), "{}".to_string());

        assert_eq!(
            correlated_response_call(
                &response_calls,
                &[true],
                &streamed_call,
                &fabricated_ids(&["call_generated"]),
                None,
                &Value::Null
            ),
            None
        );
    }

    #[test]
    fn fabricated_index_pairs_second_same_name_call() {
        let response_calls = vec![
            ToolCall::function("call_0".into(), "search".into(), r#"{"query":"wrong"}"#.into()),
            ToolCall::function("call_1".into(), "search".into(), r#"{"query":"right"}"#.into()),
        ];
        let streamed = ToolCall::function("generated".into(), "search".into(), r#"{"query":"right"}"#.into());
        let final_response = json!({"output": [
            {"type": "message", "content": []},
            {"type": "function_call", "call_id": "call_0", "name": "search"},
            {"type": "function_call", "call_id": "call_1", "name": "search"}
        ]});
        assert_eq!(
            correlated_response_call(
                &response_calls,
                &[false, false],
                &streamed,
                &fabricated_ids(&["generated"]),
                Some(2),
                &final_response,
            ),
            Some(1)
        );
    }

    proptest! {
        /// Both Responses decoders share this predicate, so the property is
        /// the one-to-one adoption rule for the final tool-call reconciliation:
        /// a streamed call never consumes a claimed slot, provider-issued ids
        /// match only by id, fabricated ids match only the first unclaimed call
        /// with the same tool name, and repeated names or reused ids never let
        /// two streamed calls adopt the same completed call.
        #[test]
        fn streamed_calls_adopt_completed_calls_one_to_one(
            completed in prop::collection::vec((0u8..4, 0u8..3), 0..8),
            streamed in prop::collection::vec((0u8..4, 0u8..3, any::<bool>()), 0..8),
        ) {
            let response_calls: Vec<ToolCall> = completed
                .iter()
                .map(|(id, name)| ToolCall::function(format!("call_{id}"), format!("tool_{name}"), "{}".to_string()))
                .collect();
            let mut claimed = vec![false; response_calls.len()];

            for (id, name, fabricated) in streamed {
                let streamed_call =
                    ToolCall::function(format!("call_{id}"), format!("tool_{name}"), "{}".to_string());
                let fabricated_ids = if fabricated {
                    fabricated_ids(&[streamed_call.id.as_str()])
                } else {
                    HashSet::new()
                };
                let actual = correlated_response_call(&response_calls, &claimed, &streamed_call, &fabricated_ids, None, &Value::Null);
                // Independent formulation of the same documented rule.
                let expected = response_calls.iter().enumerate().position(|(position, completed_call)| {
                    !claimed[position]
                        && if fabricated {
                            completed_call.tool_name() == streamed_call.tool_name()
                        } else {
                            completed_call.id == streamed_call.id
                        }
                });

                prop_assert_eq!(actual, expected);
                if let Some(position) = actual {
                    prop_assert!(!claimed[position], "a completed call was adopted twice");
                    claimed[position] = true;
                }
            }
        }
    }
}
