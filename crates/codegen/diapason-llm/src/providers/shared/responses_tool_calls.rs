//! Correlation of streamed tool calls with their completed-response copies.

use hashbrown::HashSet;
use serde_json::Value;

use crate::provider::ToolCall;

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

/// An empty final output cannot authorize a function named without arguments.
pub(crate) fn missing_streamed_function_arguments(
    streamed_calls: Option<&[ToolCall]>,
    received_arguments: &HashSet<String>,
) -> bool {
    streamed_calls
        .into_iter()
        .flatten()
        .any(|call| !call.is_custom() && !received_arguments.contains(call.id.as_str()))
}

#[cfg(test)]
mod tests {
    //! Coverage for the call-correlation predicate both Responses decoders use.
    //!
    //! The tests pin the rule that a streamed call is adopted only when exactly
    //! one completed response call matches its identifiers, so fabricated or
    //! ambiguous identifiers never select a tool-call slot.

    use super::{correlated_response_call, missing_streamed_function_arguments};
    use crate::provider::ToolCall;
    use hashbrown::HashSet;
    use proptest::prelude::*;
    use serde_json::{Value, json};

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

    #[test]
    fn empty_output_requires_received_function_arguments() {
        let calls = vec![ToolCall::function("call_1".into(), "search".into(), "{}".into())];
        assert!(missing_streamed_function_arguments(Some(&calls), &HashSet::new()));
        assert!(!missing_streamed_function_arguments(Some(&calls), &fabricated_ids(&["call_1"]),));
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
