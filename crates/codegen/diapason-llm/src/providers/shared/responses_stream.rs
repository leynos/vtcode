//! Shared server-sent-event decoding for OpenAI-compatible Responses streams,
//! including reasoning and cache-usage accounting.

use super::{StreamAggregator, generate_tool_call_id};
use crate::error_display;
use crate::provider::{LLMError, LLMNormalizedStream, LLMResponse, NormalizedStreamEvent, ToolCall};
use crate::providers::shared::responses_adapter::{ResponsesStreamAdapter, ResponsesStreamEvent};
use crate::providers::shared::responses_reconciler::{
    FinalInputPreference, ReasoningChannel, ResponsesItemIdentity, ResponsesStreamReconciler, ResponsesTerminalState,
    reconcile_final_input,
};
use crate::providers::shared::responses_usage;
use crate::providers::shared::responses_validation;
use crate::providers::shared::responses_wire::ResponsesSseDecoder;
use async_stream::try_stream;
use futures::StreamExt;
use hashbrown::{HashMap, HashSet};
use serde_json::{Value, json};
use std::sync::Arc;

use super::responses_observability::{
    ResponsesOutcomeRecorder, ResponsesStreamOutcome, ResponsesStreamPath, ResponsesTelemetrySink,
    observe_responses_stream,
};
use super::responses_tool_call_remap::ToolCallCorrelationError;
use super::responses_tool_calls::{CompletedFunctionArguments, correlate_response_calls};

// Retained shared Responses stream processor.
// Rig 0.40 can consume SSE, but Diapason needs a provider-agnostic
// NormalizedStreamEvent contract: text/refusal/reasoning deltas, tool-call
// start and argument deltas, tolerant empty-final-response recovery, and
// backend error text. Protected by this module's `responses_stream` tests.
// Remove only when Rig exposes an event adapter with the same normalized
// surface for all Diapason providers that use Responses-style streaming.
pub struct ResponsesNormalizedStreamOptions {
    pub(crate) provider_name: &'static str,
    pub(crate) model: String,
    pub(crate) emit_reasoning: bool,
    pub(crate) include_cached_prompt_metrics: bool,
    pub(crate) allow_function_call_id_remap: bool,
    pub(crate) telemetry: Arc<dyn ResponsesTelemetrySink>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponsesStreamEventPolicy {
    MeaningfulConversion,
    DocumentedStatusMarkerNoop,
    DocumentedValueBearingRigGap,
    Unsupported,
}

struct ReasoningFragment {
    text: String,
    identity: ResponsesItemIdentity,
}

pub(crate) fn response_stream_event_policy(payload: &Value) -> Result<ResponsesStreamEventPolicy, &'static str> {
    let Some(event_type) = payload.get("type") else {
        return Err("missing Responses stream event type");
    };
    let Some(event_type) = event_type.as_str() else {
        return Err("Responses stream event type must be a string");
    };

    Ok(response_stream_event_policy_for_type(event_type))
}

fn response_stream_event_policy_for_type(event_type: &str) -> ResponsesStreamEventPolicy {
    match event_type {
        "response.output_text.delta"
        | "response.refusal.delta"
        | "response.reasoning_text.delta"
        | "response.reasoning_summary_text.delta"
        | "response.reasoning_content.delta"
        | "response.reasoning_text.done"
        | "response.reasoning_summary_text.done"
        | "response.reasoning_part.added"
        | "response.reasoning_part.done"
        | "response.output_item.added"
        | "response.output_item.done"
        | "response.function_call_arguments.delta"
        | "response.function_call_arguments.done"
        | "response.completed"
        | "response.failed"
        | "response.incomplete"
        | "error" => ResponsesStreamEventPolicy::MeaningfulConversion,
        "response.created"
        | "response.in_progress"
        | "keepalive"
        | "response.queued"
        | "response.content_part.added"
        | "response.content_part.done"
        | "response.output_text.done"
        | "response.refusal.done"
        | "response.reasoning_summary_part.added"
        | "response.reasoning_summary_part.done"
        | "response.file_search_call.in_progress"
        | "response.file_search_call.searching"
        | "response.file_search_call.completed"
        | "response.web_search_call.in_progress"
        | "response.web_search_call.searching"
        | "response.web_search_call.completed"
        | "response.image_generation_call.in_progress"
        | "response.image_generation_call.generating"
        | "response.image_generation_call.completed"
        | "response.mcp_call.in_progress"
        | "response.mcp_call.completed"
        | "response.mcp_list_tools.in_progress"
        | "response.mcp_list_tools.completed"
        | "response.code_interpreter_call.in_progress"
        | "response.code_interpreter_call.interpreting"
        | "response.code_interpreter_call.completed" => ResponsesStreamEventPolicy::DocumentedStatusMarkerNoop,
        "response.code_interpreter_call_code.delta"
        | "response.code_interpreter_call_code.done"
        | "response.mcp_call_arguments.delta"
        | "response.mcp_call_arguments.done"
        | "response.image_generation_call.partial_image"
        | "response.custom_tool_call_input.delta"
        | "response.custom_tool_call_input.done"
        | "response.output_text.annotation.added" => ResponsesStreamEventPolicy::DocumentedValueBearingRigGap,
        _ => ResponsesStreamEventPolicy::Unsupported,
    }
}

struct ResponsesNormalizedStreamProcessor<P> {
    options: ResponsesNormalizedStreamOptions,
    parse_final_response: P,
    aggregator: StreamAggregator,
    seen_tool_calls: HashSet<String>,
    tool_call_indexes: HashMap<String, usize>,
    tool_call_names: HashMap<String, String>,
    tool_call_ids_by_item_id: HashMap<String, String>,
    next_tool_call_index: usize,
    fabricated_ids: HashMap<usize, String>,
    fabricated_fallback_id: Option<String>,
    received_arguments: HashSet<String>,
    completed_arguments: CompletedFunctionArguments,
    final_response: Option<Value>,
    reconciler: ResponsesStreamReconciler,
    recorder: Arc<ResponsesOutcomeRecorder>,
}

impl<P> ResponsesNormalizedStreamProcessor<P>
where
    P: Fn(Value) -> Result<LLMResponse, LLMError>,
{
    /// Build a processor that records into the options' telemetry sink.
    #[cfg(test)]
    fn new(options: ResponsesNormalizedStreamOptions, parse_final_response: P) -> Self {
        let recorder = ResponsesOutcomeRecorder::new(
            ResponsesStreamPath::Shared,
            options.provider_name,
            Arc::clone(&options.telemetry),
        );
        Self::with_recorder(options, parse_final_response, recorder)
    }

    /// Build a processor that shares the stream driver's outcome recorder.
    fn with_recorder(
        options: ResponsesNormalizedStreamOptions,
        parse_final_response: P,
        recorder: Arc<ResponsesOutcomeRecorder>,
    ) -> Self {
        Self {
            aggregator: StreamAggregator::new(options.model.clone()),
            options,
            recorder,
            parse_final_response,
            seen_tool_calls: HashSet::new(),
            tool_call_indexes: HashMap::new(),
            tool_call_names: HashMap::new(),
            tool_call_ids_by_item_id: HashMap::new(),
            next_tool_call_index: 0,
            fabricated_ids: HashMap::new(),
            fabricated_fallback_id: None,
            received_arguments: HashSet::new(),
            completed_arguments: CompletedFunctionArguments::default(),
            final_response: None,
            reconciler: ResponsesStreamReconciler::default(),
        }
    }

    /// Fabricate an id once per logical call and reuse it across deltas.
    /// Recomputing a fallback per delta fragments one id-less call into
    /// several builders, and index-based ids collide across responses.
    fn fabricated_call_id(&mut self, output_index: Option<usize>) -> String {
        match output_index {
            Some(index) => self.fabricated_ids.entry(index).or_insert_with(generate_tool_call_id).clone(),
            None => self.fabricated_fallback_id.get_or_insert_with(generate_tool_call_id).clone(),
        }
    }

    /// Ids this decoder invented because the stream omitted them.
    ///
    /// A fabricated id never appears in the completed response, so
    /// reconciliation must correlate those calls by output position instead of
    /// by identity.
    fn fabricated_tool_call_ids(&self) -> HashSet<String> {
        self.fabricated_ids
            .values()
            .cloned()
            .chain(self.fabricated_fallback_id.iter().cloned())
            .collect()
    }

    fn is_done(&self) -> bool {
        self.reconciler.terminal_state() != ResponsesTerminalState::Active
    }

    #[cfg(test)]
    fn handle_payload(&mut self, payload: Value) -> Result<Vec<NormalizedStreamEvent>, LLMError> {
        let serialized = serde_json::to_string(&payload)
            .map_err(|err| provider_error(self.options.provider_name, format!("invalid stream payload: {err}")))?;
        self.handle_payload_data(&serialized)
    }

    fn handle_payload_data(&mut self, payload: &str) -> Result<Vec<NormalizedStreamEvent>, LLMError> {
        let event = ResponsesStreamAdapter::parse_ordered(self.options.provider_name, payload, |seq| {
            self.reconciler.ignores(seq)
        })
        .inspect_err(|_| {
            self.recorder.record(ResponsesStreamOutcome::MalformedEvent);
        })?;
        self.handle_event(event)
    }

    fn handle_event(&mut self, event: ResponsesStreamEvent) -> Result<Vec<NormalizedStreamEvent>, LLMError> {
        let mut events = Vec::new();
        if !self.reconciler.admit(event.sequence_number()) {
            return Ok(events);
        }

        match event {
            ResponsesStreamEvent::TextDelta { delta, .. } => {
                for event in self.aggregator.handle_content(&delta) {
                    match event {
                        crate::provider::LLMStreamEvent::Token { delta } => {
                            events.push(NormalizedStreamEvent::TextDelta { delta });
                        }
                        crate::provider::LLMStreamEvent::Reasoning { delta } if self.options.emit_reasoning => {
                            events.push(NormalizedStreamEvent::ReasoningDelta { delta });
                        }
                        _ => {}
                    }
                }
            }
            ResponsesStreamEvent::RefusalDelta { delta, .. } => {
                if !delta.is_empty() {
                    self.aggregator.content.push_str(&delta);
                    events.push(NormalizedStreamEvent::TextDelta { delta });
                }
            }
            ResponsesStreamEvent::ReasoningDelta {
                delta,
                item_id,
                output_index,
                sub_index,
                reasoning_channel,
                ..
            } => self.handle_reasoning_delta(
                &mut events,
                ReasoningFragment {
                    text: delta,
                    identity: reasoning_identity(item_id, output_index, sub_index, reasoning_channel),
                },
            )?,
            ResponsesStreamEvent::ReasoningDone {
                text,
                item_id,
                output_index,
                sub_index,
                reasoning_channel,
                ..
            } => self.handle_reasoning_done(
                &mut events,
                ReasoningFragment {
                    text,
                    identity: reasoning_identity(item_id, output_index, sub_index, reasoning_channel),
                },
            )?,
            ResponsesStreamEvent::FunctionCallNameDelta { call_id, item_id, name, output_index, .. } => {
                self.record_tool_call_item_id(item_id.as_deref(), &call_id);
                self.record_tool_call_name(&call_id, &name, output_index);
                self.push_tool_call_start(&mut events, call_id, Some(name));
            }
            ResponsesStreamEvent::FunctionCallArgumentsDelta { call_id, item_id, delta, output_index, .. } => {
                let call_id = self.provider_tool_call_id(item_id.as_deref(), call_id);
                let call_id = if call_id.is_empty() {
                    self.fabricated_call_id(output_index)
                } else {
                    call_id
                };
                let index = self.resolve_tool_call_index(&call_id, output_index);

                let name = self.tool_call_names.get(&call_id).cloned();
                self.push_tool_call_start(&mut events, call_id.clone(), name);

                if !delta.is_empty() {
                    self.received_arguments.insert(call_id.clone());
                    self.aggregator.handle_tool_calls(&[json!({
                        "index": index,
                        "id": call_id,
                        "function": {
                            "arguments": delta,
                        }
                    })]);
                    events.push(NormalizedStreamEvent::ToolCallDelta { call_id, delta });
                }
            }
            ResponsesStreamEvent::FunctionCallArgumentsDone { call_id, item_id, arguments, .. } => {
                let explicit_id = call_id.unwrap_or_default();
                let mapped_id = self.provider_tool_call_id(item_id.as_deref(), explicit_id.clone());
                if let Some(arguments) = arguments
                    && (explicit_id.is_empty() || mapped_id == explicit_id)
                {
                    self.completed_arguments.record(mapped_id, &arguments);
                }
            }
            ResponsesStreamEvent::CompletedToolCall {
                call_id,
                item_id,
                name,
                arguments,
                output_index,
                item_done,
                ..
            } => {
                self.record_tool_call_item_id(item_id.as_deref(), &call_id);
                let index = self.record_tool_call_name(&call_id, &name, output_index);
                self.push_tool_call_start(&mut events, call_id.clone(), Some(name));
                if item_done {
                    self.completed_arguments.record(call_id, &arguments);
                } else if !arguments.is_empty() {
                    self.received_arguments.insert(call_id.clone());
                    self.aggregator.handle_tool_calls(&[json!({
                        "index": index,
                        "id": call_id,
                        "function": { "arguments": arguments }
                    })]);
                }
            }
            ResponsesStreamEvent::CustomToolCall {
                item_id,
                call_id,
                name,
                input,
                output_index,
                input_complete,
                ..
            } => {
                let identity = ResponsesItemIdentity::new(item_id, call_id, output_index);
                let progress_call_id = self.reconciler.preview_id(&identity);
                self.reconciler
                    .capture_custom_call(identity, name.as_deref(), input.as_deref(), input_complete)
                    .inspect_err(|_| {
                        self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                    })
                    .map_err(|message| provider_error(self.options.provider_name, message))?;
                if let Some(call_id) = progress_call_id {
                    self.push_tool_call_start(&mut events, call_id, name);
                }
            }
            ResponsesStreamEvent::CustomToolCallInputDelta { item_id, call_id, delta, output_index, .. } => {
                let identity = ResponsesItemIdentity::new(item_id, call_id, output_index);
                let progress_call_id = self.reconciler.preview_id(&identity).ok_or_else(|| {
                    self.recorder.record(ResponsesStreamOutcome::MalformedEvent);
                    provider_error(self.options.provider_name, "custom tool input has no call id")
                })?;
                let delta = self
                    .reconciler
                    .custom_input_delta(identity, &delta)
                    .inspect_err(|_| {
                        self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                    })
                    .map_err(|message| provider_error(self.options.provider_name, message))?;
                self.push_tool_call_start(&mut events, progress_call_id.clone(), None);
                if !delta.is_empty() {
                    events.push(NormalizedStreamEvent::ToolCallDelta { call_id: progress_call_id, delta });
                }
            }
            ResponsesStreamEvent::CustomToolCallInputDone { item_id, call_id, input, output_index, .. } => {
                let identity = ResponsesItemIdentity::new(item_id, call_id, output_index);
                let progress_call_id = self.reconciler.preview_id(&identity).ok_or_else(|| {
                    self.recorder.record(ResponsesStreamOutcome::MalformedEvent);
                    provider_error(self.options.provider_name, "custom tool input has no call id")
                })?;
                let delta = self
                    .reconciler
                    .custom_input_done(identity, &input)
                    .inspect_err(|_| {
                        self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                    })
                    .map_err(|message| provider_error(self.options.provider_name, message))?;
                self.push_tool_call_start(&mut events, progress_call_id.clone(), None);
                if let Some(delta) = delta
                    && !delta.is_empty()
                {
                    events.push(NormalizedStreamEvent::ToolCallDelta { call_id: progress_call_id, delta });
                }
            }
            ResponsesStreamEvent::CompletedResponse { response, .. } => {
                responses_validation::validate_stream_completion(
                    &response,
                    self.options.provider_name,
                    self.options.allow_function_call_id_remap,
                )
                .inspect_err(|_| {
                    self.recorder.record(ResponsesStreamOutcome::FinalResponseInvalid);
                })?;
                self.final_response = Some(response);
                self.reconciler.mark_completed();
            }
            ResponsesStreamEvent::Error { message, .. } => {
                self.reconciler.mark_failed();
                self.recorder.record(ResponsesStreamOutcome::ProviderFailure);
                return Err(provider_error(self.options.provider_name, message));
            }
            ResponsesStreamEvent::Lifecycle { .. }
            | ResponsesStreamEvent::ProviderValueBearingRigGap { .. }
            | ResponsesStreamEvent::Unknown { .. } => {}
        }

        Ok(events)
    }

    /// Reconcile one reasoning delta and emit it when reasoning output is enabled.
    fn handle_reasoning_delta(
        &mut self,
        events: &mut Vec<NormalizedStreamEvent>,
        reasoning: ReasoningFragment,
    ) -> Result<(), LLMError> {
        let delta = self
            .reconciler
            .reasoning_delta(reasoning.identity, &reasoning.text)
            .inspect_err(|_| {
                self.recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
            })
            .map_err(|message| provider_error(self.options.provider_name, message))?;
        self.emit_reasoning_delta(events, delta);
        Ok(())
    }

    /// Reconcile a reasoning `*.done` snapshot and emit only its unreplayed suffix.
    fn handle_reasoning_done(
        &mut self,
        events: &mut Vec<NormalizedStreamEvent>,
        reasoning: ReasoningFragment,
    ) -> Result<(), LLMError> {
        let delta = self
            .reconciler
            .reasoning_done(reasoning.identity, &reasoning.text)
            .inspect_err(|_| {
                self.recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
            })
            .map_err(|message| provider_error(self.options.provider_name, message))?;
        if let Some(delta) = delta {
            self.emit_reasoning_delta(events, delta);
        }
        Ok(())
    }

    /// Append an emitted reasoning delta to the aggregate and record it as an event.
    fn emit_reasoning_delta(&mut self, events: &mut Vec<NormalizedStreamEvent>, delta: String) {
        if self.options.emit_reasoning && !delta.is_empty() {
            self.aggregator.reasoning.push_str(&delta);
            events.push(NormalizedStreamEvent::ReasoningDelta { delta });
        }
    }

    fn record_tool_call_name(&mut self, call_id: &str, name: &str, output_index: Option<usize>) -> usize {
        self.tool_call_names
            .entry(call_id.to_string())
            .or_insert_with(|| name.to_string());
        let index = self.resolve_tool_call_index(call_id, output_index);
        // A later provider ID names the same indexed builder as an earlier
        // ID-less delta. Preserve its argument-presence evidence.
        if self
            .tool_call_indexes
            .iter()
            .any(|(known_id, known_index)| *known_index == index && self.received_arguments.contains(known_id))
        {
            self.received_arguments.insert(call_id.to_string());
        }
        self.aggregator.handle_tool_calls(&[json!({
            "index": index,
            "id": call_id,
            "function": {
                "name": name,
            }
        })]);
        index
    }

    fn finish(self) -> Result<Vec<NormalizedStreamEvent>, LLMError> {
        let provider_name = self.options.provider_name;
        if let Err(message) = self.reconciler.require_completed() {
            self.recorder.record(ResponsesStreamOutcome::Incomplete);
            return Err(provider_error(provider_name, message));
        }
        let fabricated_tool_call_ids = self.fabricated_tool_call_ids();
        let fabricated_output_indexes: HashMap<String, usize> =
            self.fabricated_ids.iter().map(|(index, id)| (id.clone(), *index)).collect();
        let received_arguments = self.received_arguments;
        let Some(final_response) = self.final_response else {
            self.recorder.record(ResponsesStreamOutcome::MissingFinalResponse);
            return Err(provider_error(provider_name, "response.completed event did not contain a response"));
        };
        let final_output_empty = final_response_output_is_empty(&final_response);
        let mut streamed = self.aggregator.finalize();
        merge_reconciled_custom_calls(&mut streamed, &self.reconciler, provider_name).inspect_err(|_| {
            self.recorder.record(ResponsesStreamOutcome::ReconciliationFailed);
        })?;
        if final_output_empty {
            self.completed_arguments
                .recover_empty_output(provider_name, streamed.tool_calls.as_deref_mut(), &received_arguments)
                .inspect_err(|_| {
                    self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                })?;
        }
        let mut response = match (self.parse_final_response)(final_response.clone()) {
            Ok(response) => response,
            Err(_) if final_output_empty && streamed_response_is_usable(&streamed) => streamed.clone(),
            Err(err) => {
                self.recorder.record(ResponsesStreamOutcome::FinalResponseInvalid);
                return Err(err);
            }
        };
        merge_final_response_metadata(&mut response, &final_response, self.options.include_cached_prompt_metrics)
            .inspect_err(|_| {
                self.recorder.record(ResponsesStreamOutcome::MetadataInvalid);
            })?;

        if !final_output_empty {
            ensure_streamed_custom_calls_are_accounted(&response, &self.reconciler, provider_name).inspect_err(
                |_| {
                    self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
                },
            )?;
        }
        merge_streamed_response(
            &mut response,
            streamed,
            &fabricated_tool_call_ids,
            &fabricated_output_indexes,
            &received_arguments,
            &final_response,
            provider_name,
            self.options.allow_function_call_id_remap,
        )
        .inspect_err(|_| {
            self.recorder.record(ResponsesStreamOutcome::ToolCallReconciliationFailed);
        })?;
        self.recorder.record(ResponsesStreamOutcome::Completed);

        let mut events = Vec::new();
        if let Some(usage) = response.usage.clone() {
            events.push(NormalizedStreamEvent::Usage { usage });
        }
        events.push(NormalizedStreamEvent::Done { response: Box::new(response) });
        Ok(events)
    }

    fn record_tool_call_item_id(&mut self, item_id: Option<&str>, call_id: &str) {
        let Some(item_id) = item_id.filter(|item_id| !item_id.is_empty()) else {
            return;
        };

        self.tool_call_ids_by_item_id
            .entry(item_id.to_string())
            .or_insert_with(|| call_id.to_string());
    }

    fn provider_tool_call_id(&self, item_id: Option<&str>, call_id: String) -> String {
        item_id
            .and_then(|item_id| self.tool_call_ids_by_item_id.get(item_id))
            .or_else(|| self.tool_call_ids_by_item_id.get(call_id.as_str()))
            .cloned()
            .unwrap_or(call_id)
    }

    fn push_tool_call_start(&mut self, events: &mut Vec<NormalizedStreamEvent>, call_id: String, name: Option<String>) {
        if self.seen_tool_calls.insert(call_id.clone()) {
            events.push(NormalizedStreamEvent::ToolCallStart { call_id, name });
        }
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

/// Build the identity that correlates a reasoning part across lifecycle events.
fn reasoning_identity(
    item_id: Option<String>,
    output_index: Option<usize>,
    sub_index: Option<usize>,
    reasoning_channel: ReasoningChannel,
) -> ResponsesItemIdentity {
    ResponsesItemIdentity::new(item_id, None, output_index)
        .with_sub_index(sub_index)
        .with_reasoning_channel(reasoning_channel)
}

pub fn create_responses_normalized_stream<P>(
    response: reqwest::Response,
    options: ResponsesNormalizedStreamOptions,
    parse_final_response: P,
) -> LLMNormalizedStream
where
    P: Fn(Value) -> Result<LLMResponse, LLMError> + Send + 'static,
{
    let recorder = ResponsesOutcomeRecorder::new(
        ResponsesStreamPath::Shared,
        options.provider_name,
        Arc::clone(&options.telemetry),
    );
    let stream_recorder = Arc::clone(&recorder);
    let stream = try_stream! {
        let provider_name = options.provider_name;
        let mut processor =
            ResponsesNormalizedStreamProcessor::with_recorder(options, parse_final_response, Arc::clone(&stream_recorder));
        let mut body_stream = response.bytes_stream();
        let mut decoder = ResponsesSseDecoder::default();

        while let Some(chunk_result) = body_stream.next().await {
            let chunk = chunk_result.map_err(|err| provider_error(
                provider_name,
                format!("streaming error: {err}"),
            )).inspect_err(|_| {
                stream_recorder.record(ResponsesStreamOutcome::TransportFailure);
            })?;
            let data_payloads = decoder.push(&chunk);

            for data_payload in data_payloads {
                let data_payload = data_payload
                    .map_err(|error| error.into_llm_error(provider_name))
                    .inspect_err(|_| {
                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                    })?;
                let trimmed_payload = data_payload.trim();
                if trimmed_payload.is_empty() || trimmed_payload == "[DONE]" {
                    continue;
                }

                // The processor records the precise outcome at each failure
                // site; this fallback only covers an unclassified error.
                let events = processor
                    .handle_payload_data(trimmed_payload)
                    .inspect_err(|_| {
                        stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                    })?;
                for event in events {
                    yield event;
                }

                if processor.is_done() {
                    break;
                }
            }

            if processor.is_done() {
                break;
            }
        }

        if !processor.is_done() {
            decoder
                .finish()
                .map_err(|error| error.into_llm_error(provider_name))
                .inspect_err(|_| {
                    stream_recorder.record(ResponsesStreamOutcome::MalformedEvent);
                })?;
        }

        for event in processor.finish()? {
            yield event;
        }
    };

    Box::pin(observe_responses_stream(stream, recorder))
}

fn streamed_response_is_usable(response: &LLMResponse) -> bool {
    response.content.as_deref().is_some_and(|content| !content.is_empty())
        || response.tool_calls.as_ref().is_some_and(|tool_calls| !tool_calls.is_empty())
        || response.reasoning.as_deref().is_some_and(|reasoning| !reasoning.is_empty())
        || response.reasoning_details.as_ref().is_some_and(|details| !details.is_empty())
}

fn final_response_output_is_empty(final_response: &Value) -> bool {
    final_response
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

/// Fill an incomplete completed response from the streamed aggregate.
///
/// An empty completed output is the only state in which streamed tool calls may be
/// adopted wholesale: an empty completed output is the documented recovery
/// case, while a non-empty output that omits a streamed call is a contract
/// violation and must not become executable input.
fn merge_streamed_response(
    response: &mut LLMResponse,
    streamed: LLMResponse,
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_indexes: &HashMap<String, usize>,
    received_arguments: &HashSet<String>,
    final_response: &Value,
    provider_name: &str,
    allow_function_call_id_remap: bool,
) -> Result<(), LLMError> {
    if response.content.as_deref().unwrap_or_default().is_empty() {
        response.content = streamed.content;
    } else if let (Some(content), Some(streamed_content)) = (&mut response.content, streamed.content)
        && !streamed_content.is_empty()
        && !content.contains(&streamed_content)
    {
        content.push_str(&streamed_content);
    }

    reconcile_streamed_tool_calls(
        response,
        streamed.tool_calls.as_deref(),
        fabricated_tool_call_ids,
        fabricated_output_indexes,
        received_arguments,
        final_response,
        provider_name,
        allow_function_call_id_remap,
    )?;

    if response.usage.is_none() {
        response.usage = streamed.usage;
    }

    if response.reasoning.is_none() {
        response.reasoning = streamed.reasoning;
    }

    if response.reasoning_details.is_none() {
        response.reasoning_details = streamed.reasoning_details;
    }

    if response.tool_references.is_empty() && !streamed.tool_references.is_empty() {
        response.tool_references = streamed.tool_references;
    }

    if response.request_id.is_none() {
        response.request_id = streamed.request_id;
    }

    if response.organization_id.is_none() {
        response.organization_id = streamed.organization_id;
    }
    Ok(())
}

/// Merge reconciled custom-tool calls into the completed response.
fn merge_reconciled_custom_calls(
    response: &mut LLMResponse,
    reconciler: &ResponsesStreamReconciler,
    provider_name: &str,
) -> Result<(), LLMError> {
    let streamed_calls = reconciler.completed_custom_tool_calls();
    if streamed_calls.is_empty() {
        return Ok(());
    }

    let response_calls = response.tool_calls.get_or_insert_default();
    for streamed_call in streamed_calls {
        let tool_call = ToolCall::custom(streamed_call.call_id, streamed_call.name, streamed_call.input);
        if let Some(existing) = response_calls.iter_mut().find(|call| call.id == tool_call.id) {
            reconcile_tool_call(existing, &tool_call, true, provider_name)?;
        } else {
            response_calls.push(tool_call);
        }
    }
    Ok(())
}

/// Reject announced custom calls that a non-empty completed output omits.
///
/// A streamed `ToolCallStart` is a promise to the consumer. When the provider
/// completes a non-empty response that never names the call, the stream and the
/// completed response contradict each other, so the attempt fails instead of
/// silently dropping a call the consumer already saw.
pub(crate) fn ensure_streamed_custom_calls_are_accounted(
    response: &LLMResponse,
    reconciler: &ResponsesStreamReconciler,
    provider_name: &str,
) -> Result<(), LLMError> {
    let accounted: HashSet<&str> = response.tool_calls.iter().flatten().map(|call| call.id.as_str()).collect();
    let omitted = reconciler
        .announced_custom_tool_calls()
        .iter()
        .any(|call| !accounted.contains(call.call_id.as_str()));
    if omitted {
        return Err(super::tool_call_identity_mismatch_error(provider_name));
    }
    Ok(())
}

/// Pair each streamed tool call with its completed counterpart and reconcile it.
///
/// Streamed calls are adopted only when the completed output is empty. If the
/// provider completed a non-empty response that names one of the streamed
/// calls, that call's input is authoritative; a non-empty output that names
/// none of them contradicts the stream and is rejected.
fn reconcile_streamed_tool_calls(
    response: &mut LLMResponse,
    streamed_calls: Option<&[ToolCall]>,
    fabricated_tool_call_ids: &HashSet<String>,
    fabricated_output_indexes: &HashMap<String, usize>,
    received_arguments: &HashSet<String>,
    final_response: &Value,
    provider_name: &str,
    allow_function_call_id_remap: bool,
) -> Result<(), LLMError> {
    let final_output_empty = final_response_output_is_empty(final_response);
    let Some(streamed_calls) = streamed_calls.filter(|calls| !calls.is_empty()) else {
        return Ok(());
    };
    let Some(response_calls) = response.tool_calls.as_mut() else {
        if !final_output_empty {
            return Err(
                ToolCallCorrelationError::IdentityMismatch.into_llm_error(provider_name, allow_function_call_id_remap)
            );
        }
        response.tool_calls = Some(streamed_calls.to_vec());
        return Ok(());
    };

    let correlations = correlate_response_calls(
        response_calls,
        streamed_calls,
        fabricated_tool_call_ids,
        fabricated_output_indexes,
        received_arguments,
        final_response,
        allow_function_call_id_remap,
    )
    .map_err(|error| error.into_llm_error(provider_name, allow_function_call_id_remap))?;
    for correlation in correlations {
        let streamed_call = &streamed_calls[correlation.streamed_index];
        let final_call = &mut response_calls[correlation.final_index];
        if correlation.apply_streamed_payload {
            reconcile_tool_call(
                final_call,
                streamed_call,
                received_arguments.contains(streamed_call.id.as_str()),
                provider_name,
            )?;
        }
    }
    Ok(())
}

/// Reconcile one streamed tool call with its completed counterpart.
fn reconcile_tool_call(
    final_call: &mut ToolCall,
    streamed_call: &ToolCall,
    received_arguments: bool,
    provider_name: &str,
) -> Result<(), LLMError> {
    if final_call.call_type != streamed_call.call_type || final_call.tool_name() != streamed_call.tool_name() {
        return Err(provider_error(provider_name, "completed tool metadata contradicts streamed metadata"));
    }
    if !received_arguments {
        return Ok(());
    }
    let final_input = final_call.raw_input().unwrap_or_default();
    let streamed_input = streamed_call.raw_input().unwrap_or_default();
    match reconcile_final_input(streamed_input, final_input)
        .map_err(|message| provider_error(provider_name, message))?
    {
        FinalInputPreference::Final => {}
        FinalInputPreference::Streamed => {
            if let Some(function) = final_call.function.as_mut() {
                function.arguments = streamed_call.raw_input().unwrap_or_default().to_owned();
            }
            if final_call.is_custom() {
                final_call.text = Some(streamed_call.raw_input().unwrap_or_default().to_owned());
            }
        }
    }
    Ok(())
}

fn merge_final_response_metadata(
    response: &mut LLMResponse,
    final_response: &Value,
    include_cached_prompt_metrics: bool,
) -> Result<(), LLMError> {
    if let Some(usage) = responses_usage::parse_usage(final_response, include_cached_prompt_metrics)? {
        response.usage = Some(usage);
    }

    if let Some(request_id) = final_response
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| final_response.get("request_id").and_then(Value::as_str))
    {
        response.request_id = Some(request_id.to_string());
    }
    Ok(())
}

fn provider_error(provider_name: &str, message: impl Into<String>) -> LLMError {
    let message = error_display::format_llm_error(provider_name, &message.into());
    LLMError::Provider { message, metadata: None }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the shared Responses stream processor.
    //!
    //! Each test drives the processor with synthetic wire payloads and pins one
    //! contract: emitted events, terminal outcomes, or the reconciliation rules
    //! that decide when streamed tool input becomes executable.

    use super::{
        ResponsesNormalizedStreamOptions, ResponsesNormalizedStreamProcessor, ResponsesStreamEventPolicy,
        merge_streamed_response, provider_error, reconcile_streamed_tool_calls, response_stream_event_policy,
    };
    use crate::provider::{FinishReason, LLMResponse, NormalizedStreamEvent, ToolCall};
    use crate::providers::shared::{
        ResponsesObservation, ResponsesStreamOutcome, ResponsesStreamPath, ResponsesTelemetrySink,
    };
    use hashbrown::{HashMap, HashSet};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    #[test]
    fn final_arguments_replace_missing_streamed_arguments_but_not_explicit_empty_object() {
        let streamed = vec![ToolCall::function("call_1".into(), "search".into(), "{}".into())];
        let final_call = ToolCall::function("call_1".into(), "search".into(), r#"{"query":"x"}"#.into());
        let final_response = json!({"output": [{"type": "function_call", "call_id": "call_1", "name": "search"}]});
        let mut response = LLMResponse {
            tool_calls: Some(vec![final_call.clone()]),
            ..Default::default()
        };
        reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &HashSet::new(),
            &final_response,
            "TestProvider",
            false,
        )
        .expect("missing streamed arguments should use final arguments");
        assert_eq!(response.tool_calls.as_ref().unwrap()[0], final_call);

        let received = HashSet::from(["call_1".to_string()]);
        let mut response = LLMResponse {
            tool_calls: Some(vec![final_call]),
            ..Default::default()
        };
        let error = reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::new(),
            &HashMap::new(),
            &received,
            &final_response,
            "TestProvider",
            false,
        )
        .expect_err("explicit streamed empty object must be checked");
        assert!(error.to_string().contains("diverges from streamed prefix"));
    }

    #[test]
    fn shorter_final_input_keeps_completed_call_metadata() {
        let mut final_call = ToolCall::function_with_namespace(
            "call_final".into(),
            Some("provider_namespace".into()),
            "search".into(),
            String::new(),
        );
        final_call.thought_signature = Some("provider_signature".into());
        let mut expected = final_call.clone();
        let streamed = ToolCall::function("generated".into(), "search".into(), r#"{"query":"x"}"#.into());
        expected.function.as_mut().expect("function call").arguments =
            streamed.raw_input().expect("streamed input").into();

        super::reconcile_tool_call(&mut final_call, &streamed, true, "TestProvider")
            .expect("streamed input should extend the completed input");
        assert_eq!(final_call, expected);
    }

    #[test]
    fn fabricated_index_reconciles_second_same_name_call() {
        let final_calls = vec![
            ToolCall::function("call_0".into(), "search".into(), r#"{"query":"wrong"}"#.into()),
            ToolCall::function("call_1".into(), "search".into(), r#"{"query":"right"}"#.into()),
        ];
        let streamed = vec![ToolCall::function(
            "generated".into(),
            "search".into(),
            r#"{"query":"right"}"#.into(),
        )];
        let final_response = json!({"output": [
            {"type": "function_call", "call_id": "call_0", "name": "search"},
            {"type": "function_call", "call_id": "call_1", "name": "search"}
        ]});
        let mut response = LLMResponse {
            tool_calls: Some(final_calls.clone()),
            ..Default::default()
        };
        reconcile_streamed_tool_calls(
            &mut response,
            Some(&streamed),
            &HashSet::from(["generated".into()]),
            &HashMap::from([("generated".into(), 1)]),
            &HashSet::from(["generated".into()]),
            &final_response,
            "TestProvider",
            false,
        )
        .expect("wire index should select the second call");
        assert_eq!(response.tool_calls.as_ref().unwrap(), &final_calls);
    }

    /// Prove reasoning-part events carry text and reconciliation metadata.
    #[test]
    fn reasoning_part_events_are_meaningful_conversions() {
        for event_type in ["response.reasoning_part.added", "response.reasoning_part.done"] {
            assert_eq!(
                response_stream_event_policy(&json!({"type": event_type})),
                Ok(ResponsesStreamEventPolicy::MeaningfulConversion)
            );
        }
    }

    fn options() -> ResponsesNormalizedStreamOptions {
        ResponsesNormalizedStreamOptions {
            provider_name: "TestProvider",
            model: "gpt-5".to_string(),
            emit_reasoning: true,
            include_cached_prompt_metrics: false,
            allow_function_call_id_remap: false,
            telemetry: Arc::new(TestSink::default()),
        }
    }

    #[derive(Debug, Default)]
    struct TestSink {
        observations: Mutex<Vec<ResponsesObservation>>,
    }

    impl ResponsesTelemetrySink for TestSink {
        fn record(&self, observation: &ResponsesObservation) {
            self.observations.lock().expect("test sink lock").push(observation.clone());
        }
    }

    /// Build options that record terminal outcomes into a test sink.
    fn recording_options() -> (ResponsesNormalizedStreamOptions, Arc<TestSink>) {
        let sink = Arc::new(TestSink::default());
        let mut options = options();
        options.telemetry = sink.clone();
        (options, sink)
    }

    fn observations(sink: &TestSink) -> Vec<ResponsesObservation> {
        sink.observations.lock().expect("test sink lock").clone()
    }

    fn parse_response(value: Value) -> Result<LLMResponse, crate::provider::LLMError> {
        let content = value
            .get("output")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("content"))
            .and_then(Value::as_array)
            .and_then(|content| content.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(LLMResponse {
            content,
            model: "gpt-5".to_string(),
            finish_reason: FinishReason::Stop,
            ..Default::default()
        })
    }

    fn response_fixture(status: &str, output: Value, usage: Value) -> Value {
        json!({
            "id": "resp_test",
            "object": "response",
            "created_at": 1,
            "status": status,
            "error": null,
            "incomplete_details": null,
            "instructions": null,
            "max_output_tokens": null,
            "model": "gpt-5",
            "usage": usage,
            "output": output,
            "tools": []
        })
    }

    fn completed_response_fixture(output: Value) -> Value {
        response_fixture("completed", output, Value::Null)
    }

    /// Build the completed-response event used by stream tests.
    fn completion_event(sequence_number: u64, output: Value) -> Value {
        json!({
            "type": "response.completed",
            "sequence_number": sequence_number,
            "response": completed_response_fixture(output)
        })
    }

    /// Build the `output_item.added` frame that names a streamed custom call.
    fn custom_tool_call_started_fixture(sequence_number: u64) -> Value {
        json!({
            "type": "response.output_item.added",
            "sequence_number": sequence_number,
            "item_id": "ct_1",
            "output_index": 0,
            "item": {
                "type": "custom_tool_call",
                "id": "ct_1",
                "call_id": "call_patch_1",
                "name": "apply_patch",
                "input": "",
                "status": "in_progress"
            }
        })
    }

    fn text_delta_fixture(delta: &str) -> Value {
        json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "sequence_number": 1,
            "delta": delta
        })
    }

    fn refusal_delta_fixture(delta: &str) -> Value {
        json!({
            "type": "response.refusal.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "sequence_number": 1,
            "delta": delta
        })
    }

    #[test]
    fn text_delta_and_completed_yield_text_then_done() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);

        let events = processor
            .handle_payload(text_delta_fixture("hello"))
            .expect("text delta should parse");
        assert!(matches!(
            events.as_slice(),
            [NormalizedStreamEvent::TextDelta { delta }] if delta == "hello"
        ));

        let completed_events = processor
            .handle_payload(json!({
                "type": "response.completed",
                "sequence_number": 2,
                "response": completed_response_fixture(json!([{
                        "type": "message",
                        "id": "msg_1",
                        "status": "completed",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": "hello"}]
                    }]))
            }))
            .expect("completed event should parse");
        assert!(completed_events.is_empty());

        let finished = processor.finish().expect("finish should succeed");
        assert!(matches!(
            finished.as_slice(),
            [NormalizedStreamEvent::Done { response }]
                if response.content.as_deref() == Some("hello")
        ));
    }

    #[test]
    fn stale_malformed_event_is_ignored_before_body_validation() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| Ok(LLMResponse::default()));
        processor.handle_payload(json!({"type":"response.output_text.delta","sequence_number":7,"delta":"first","output_index":0,"content_index":0,"item_id":"m"})).expect("accepted");
        for sequence in [6, 7] {
            assert!(
                processor
                    .handle_payload(json!({"type":"response.output_text.delta","sequence_number":sequence,"delta":42}))
                    .expect("stale")
                    .is_empty()
            );
        }
        assert!(
            processor
                .handle_payload(json!({"type":"response.output_text.delta","sequence_number":8,"delta":42}))
                .is_err()
        );
    }

    #[test]
    fn empty_final_response_uses_streamed_text_and_preserves_metadata() {
        let mut options = options();
        options.include_cached_prompt_metrics = true;
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, |value| {
            let output = value
                .get("output")
                .and_then(Value::as_array)
                .ok_or_else(|| provider_error("TestProvider", "missing output"))?;
            if output.is_empty() {
                return Err(provider_error("TestProvider", "No output in response"));
            }
            parse_response(value)
        });

        processor
            .handle_payload(text_delta_fixture("streamed answer"))
            .expect("text delta should parse");
        processor
            .handle_payload(json!({
                "type": "response.completed",
                "sequence_number": 2,
                "response": {
                    "id": "resp_streamed",
                    "object": "response",
                    "created_at": 1,
                    "status": "completed",
                    "error": null,
                    "incomplete_details": null,
                    "instructions": null,
                    "max_output_tokens": null,
                    "model": "gpt-5",
                    "usage": {
                        "input_tokens": 11,
                        "output_tokens": 7,
                        "total_tokens": 18,
                        "input_tokens_details": {
                            "cached_tokens": 5
                        },
                        "output_tokens_details": {
                            "reasoning_tokens": 2
                        }
                    },
                    "output": [],
                    "tools": []
                }
            }))
            .expect("completed event should parse");

        let finished = processor.finish().expect("finish should succeed");
        let [
            NormalizedStreamEvent::Usage { usage },
            NormalizedStreamEvent::Done { response },
        ] = finished.as_slice()
        else {
            panic!("expected usage then done");
        };
        assert_eq!(usage.prompt_tokens, 11);
        assert_eq!(usage.completion_tokens, 7);
        assert_eq!(usage.total_tokens, 18);
        assert_eq!(usage.cached_prompt_tokens, Some(5));
        assert_eq!(
            usage.reasoning_output_tokens,
            Some(2),
            "a reported reasoning count must survive the completed-event parse"
        );
        assert_eq!(response.content.as_deref(), Some("streamed answer"));
        assert_eq!(response.request_id.as_deref(), Some("resp_streamed"));
    }

    #[test]
    fn tool_call_deltas_emit_start_and_finish_with_assembled_tool_call() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| {
            Ok(LLMResponse { model: "gpt-5".to_string(), ..Default::default() })
        });

        let started = processor
            .handle_payload(json!({
                "type": "response.output_item.added",
                "item_id": "call_1",
                "output_index": 0,
                "sequence_number": 1,
                "item": {
                    "type": "function_call",
                    "id": "call_1",
                    "call_id": "call_1",
                    "name": "search_workspace",
                    "arguments": "",
                    "status": "in_progress"
                }
            }))
            .expect("output item metadata should parse");
        assert!(matches!(
            started.as_slice(),
            [NormalizedStreamEvent::ToolCallStart { call_id, name }]
                if call_id == "call_1" && name.as_deref() == Some("search_workspace")
        ));

        let first = processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "call_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 2,
                "delta": "{\"query\":\"dia"
            }))
            .expect("first tool delta should parse");
        assert!(matches!(
            first.as_slice(),
            [NormalizedStreamEvent::ToolCallDelta { call_id: delta_call_id, delta }]
            if delta_call_id == "call_1"
                && delta == "{\"query\":\"dia"
        ));

        let second = processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "call_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 3,
                "delta": "pason\"}"
            }))
            .expect("second tool delta should parse");
        assert!(matches!(
            second.as_slice(),
            [NormalizedStreamEvent::ToolCallDelta { call_id, delta }]
                if call_id == "call_1" && delta == "pason\"}"
        ));

        processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.done",
                "item_id": "call_1",
                "output_index": 0,
                "sequence_number": 4,
                "arguments": r#"{"query":"diapason"}"#
            }))
            .expect("arguments completion should parse");
        processor
            .handle_payload(completion_event(5, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("finish should succeed");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            _ => panic!("expected done event"),
        };
        let tool_calls = response.tool_calls.as_ref().expect("tool call should be assembled");
        assert_eq!(
            tool_calls,
            &vec![ToolCall::function(
                "call_1".to_string(),
                "search_workspace".to_string(),
                "{\"query\":\"diapason\"}".to_string(),
            )]
        );
    }

    #[test]
    fn tool_call_delta_without_ids_fabricates_and_reuses_id() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| {
            Ok(LLMResponse { model: "gpt-5".to_string(), ..Default::default() })
        });

        let delta_payload = |sequence_number: u64, fragment: &str| {
            json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": sequence_number,
                "delta": fragment
            })
        };

        let first = processor
            .handle_payload(delta_payload(1, "{\"query\":"))
            .expect("first tool delta should parse");
        let first_id = match first.as_slice() {
            [
                NormalizedStreamEvent::ToolCallStart { call_id, .. },
                NormalizedStreamEvent::ToolCallDelta { call_id: delta_id, .. },
            ] => {
                assert_eq!(call_id, delta_id);
                call_id.clone()
            }
            other => panic!("unexpected events: {other:?}"),
        };
        assert!(first_id.starts_with("call_"));

        let second = processor
            .handle_payload(delta_payload(2, "\"diapason\"}"))
            .expect("second tool delta should parse");
        assert!(matches!(
            second.as_slice(),
            [NormalizedStreamEvent::ToolCallDelta { call_id, .. }] if *call_id == first_id
        ));
    }

    #[test]
    fn tool_call_delta_without_ids_fabricates_distinct_ids_per_processor() {
        let make_id = || {
            let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| {
                Ok(LLMResponse { model: "gpt-5".to_string(), ..Default::default() })
            });
            let events = processor
                .handle_payload(json!({
                    "type": "response.function_call_arguments.delta",
                    "output_index": 0,
                    "content_index": 0,
                    "sequence_number": 1,
                    "delta": "{}"
                }))
                .expect("tool delta should parse");
            match events.as_slice() {
                [NormalizedStreamEvent::ToolCallStart { call_id, .. }, ..] => call_id.clone(),
                other => panic!("unexpected events: {other:?}"),
            }
        };

        assert_ne!(make_id(), make_id(), "fabricated ids must differ across responses");
    }

    #[test]
    fn idless_delta_then_provider_id_rejects_divergent_final_arguments() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| {
            Ok(LLMResponse {
                tool_calls: Some(vec![ToolCall::function(
                    "call_final".into(),
                    "search_workspace".into(),
                    r#"{"query":"different"}"#.into(),
                )]),
                ..Default::default()
            })
        });
        processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "sequence_number": 1,
                "delta": "{\"query\":\"streamed\"}"
            }))
            .expect("id-less delta");
        processor
            .handle_payload(json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "sequence_number": 2,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_final",
                    "name": "search_workspace",
                    "arguments": "",
                    "status": "in_progress"
                }
            }))
            .expect("provider ID metadata");
        processor
            .handle_payload(completion_event(
                3,
                json!([{
                    "type": "function_call",
                    "call_id": "call_final",
                    "name": "search_workspace",
                    "arguments": "{\"query\":\"different\"}"
                }]),
            ))
            .expect("completed event");

        let error = processor.finish().expect_err("streamed arguments must still be checked");
        assert!(error.to_string().contains("diverges from streamed prefix"));
    }

    /// Prove a fabricated call ID pairs with the completed call at the same position.
    #[test]
    fn fabricated_tool_call_reconciles_with_completed_call_by_position() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |value| {
            let tool_calls: Vec<ToolCall> = value
                .get("output")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
                .filter_map(|item| {
                    Some(ToolCall::function(
                        item.get("call_id").and_then(Value::as_str)?.to_string(),
                        item.get("name").and_then(Value::as_str)?.to_string(),
                        item.get("arguments").and_then(Value::as_str).unwrap_or_default().to_string(),
                    ))
                })
                .collect();

            Ok(LLMResponse {
                model: "gpt-5".to_string(),
                tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                ..Default::default()
            })
        });

        processor
            .handle_payload(json!({
                "type": "response.output_item.added",
                "item_id": "fc_1",
                "output_index": 0,
                "sequence_number": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "",
                    "name": "search_workspace",
                    "arguments": "",
                    "status": "in_progress"
                }
            }))
            .expect("output item metadata should parse");

        let fabricated = processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 2,
                "delta": "{\"query\":\"vtcode\"}"
            }))
            .expect("id-less argument delta should parse");
        let fabricated_id = match fabricated.as_slice() {
            [
                NormalizedStreamEvent::ToolCallStart { call_id, .. },
                NormalizedStreamEvent::ToolCallDelta { call_id: delta_id, .. },
            ] => {
                assert_eq!(call_id, delta_id);
                call_id.clone()
            }
            other => panic!("unexpected events: {other:?}"),
        };

        processor
            .handle_payload(completion_event(
                3,
                json!([{
                    "type": "function_call",
                    "id": "fc_final",
                    "call_id": "call_final",
                    "name": "search_workspace",
                    "arguments": "{\"query\":\"vtcode\"}",
                    "status": "completed"
                }]),
            ))
            .expect("completion should parse");

        let finished = processor
            .finish()
            .expect("fabricated call should reconcile with the completed call");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            other => panic!("unexpected events: {other:?}"),
        };
        let tool_calls = response.tool_calls.as_ref().expect("tool call should be present");
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].id, "call_final");
        assert_ne!(tool_calls[0].id, fabricated_id);
        assert_eq!(tool_calls[0].raw_input(), Some("{\"query\":\"vtcode\"}"));
    }

    #[test]
    fn tool_call_deltas_use_provider_call_id_when_item_id_differs() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |_| {
            Ok(LLMResponse { model: "gpt-5".to_string(), ..Default::default() })
        });

        let started = processor
            .handle_payload(json!({
                "type": "response.output_item.added",
                "item_id": "fc_1",
                "output_index": 0,
                "sequence_number": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "search_workspace",
                    "arguments": "",
                    "status": "in_progress"
                }
            }))
            .expect("output item metadata should parse");
        assert!(matches!(
            started.as_slice(),
            [NormalizedStreamEvent::ToolCallStart { call_id, name }]
                if call_id == "call_1" && name.as_deref() == Some("search_workspace")
        ));

        let first = processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 2,
                "delta": "{\"query\":\"dia"
            }))
            .expect("first tool delta should parse");
        assert!(matches!(
            first.as_slice(),
            [NormalizedStreamEvent::ToolCallDelta { call_id, delta }]
                if call_id == "call_1" && delta == "{\"query\":\"dia"
        ));

        processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": "fc_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 3,
                "delta": "pason\"}"
            }))
            .expect("second tool delta should parse");

        processor
            .handle_payload(json!({
                "type": "response.function_call_arguments.done",
                "item_id": "fc_1",
                "output_index": 0,
                "sequence_number": 4,
                "arguments": r#"{"query":"diapason"}"#
            }))
            .expect("arguments completion should parse");
        processor
            .handle_payload(completion_event(5, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("finish should succeed");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            _ => panic!("expected done event"),
        };
        let tool_calls = response.tool_calls.as_ref().expect("tool call should be assembled");
        assert_eq!(
            tool_calls,
            &vec![ToolCall::function(
                "call_1".to_string(),
                "search_workspace".to_string(),
                "{\"query\":\"diapason\"}".to_string(),
            )]
        );
    }

    #[test]
    fn custom_tool_input_stream_events_wait_for_completed_response_replay() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |value| {
            let custom_call = value
                .get("output")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .expect("custom tool output should exist");

            Ok(LLMResponse {
                model: "gpt-5".to_string(),
                finish_reason: FinishReason::ToolCalls,
                tool_calls: Some(vec![ToolCall::custom(
                    custom_call
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    custom_call.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    custom_call.get("input").and_then(Value::as_str).unwrap_or_default().to_string(),
                )]),
                ..Default::default()
            })
        });

        let delta_events = processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 1,
                "item_id": "ct_1",
                "call_id": "call_patch_1",
                "output_index": 0,
                "delta": "*** Begin"
            }))
            .expect("custom tool input delta should parse");
        assert!(matches!(
            delta_events.as_slice(),
            [
                NormalizedStreamEvent::ToolCallStart { call_id, name: None },
                NormalizedStreamEvent::ToolCallDelta { call_id: delta_call_id, delta },
            ] if call_id == "call_patch_1" && delta_call_id == call_id && delta == "*** Begin"
        ));

        let done_events = processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.done",
                "sequence_number": 2,
                "item_id": "ct_1",
                "call_id": "call_patch_1",
                "output_index": 0,
                "input": "*** Begin Patch\n*** End Patch\n"
            }))
            .expect("custom tool input done should parse");
        assert!(matches!(
            done_events.as_slice(),
            [NormalizedStreamEvent::ToolCallDelta { call_id, delta }]
                if call_id == "call_patch_1" && delta == " Patch\n*** End Patch\n"
        ));

        let completed_events = processor
            .handle_payload(json!({
                "type": "response.completed",
                "sequence_number": 3,
                "response": completed_response_fixture(json!([{
                    "type": "custom_tool_call",
                    "id": "ct_1",
                    "call_id": "call_patch_1",
                    "name": "apply_patch",
                    "input": "*** Begin Patch\n*** End Patch\n"
                }]))
            }))
            .expect("completed event should parse");
        assert!(completed_events.is_empty());

        let finished = processor.finish().expect("finish should succeed");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            _ => panic!("expected final done event"),
        };
        let tool_calls = response
            .tool_calls
            .as_ref()
            .expect("custom tool call should be replayed from final response");
        assert_eq!(tool_calls.len(), 1);
        assert!(tool_calls[0].is_custom());
        assert_eq!(tool_calls[0].id, "call_patch_1");
        assert_eq!(tool_calls[0].tool_name(), Some("apply_patch"));
        assert_eq!(tool_calls[0].raw_input(), Some("*** Begin Patch\n*** End Patch\n"));
    }

    #[test]
    fn refusal_delta_streams_visible_output() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);

        let events = processor
            .handle_payload(refusal_delta_fixture("I can't help with that"))
            .expect("refusal delta should parse");
        assert!(matches!(
            events.as_slice(),
            [NormalizedStreamEvent::TextDelta { delta }]
                if delta == "I can't help with that"
        ));

        processor
            .handle_payload(completion_event(2, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("finish should succeed");
        assert!(matches!(
            finished.as_slice(),
            [NormalizedStreamEvent::Done { response }]
                if response.content.as_deref() == Some("I can't help with that")
        ));
    }

    #[test]
    fn failed_incomplete_and_error_events_surface_backend_message() {
        for payload in [
            json!({
                "type": "response.failed",
                "sequence_number": 1,
                "response": {
                    "id": "resp_failed",
                    "object": "response",
                    "created_at": 1,
                    "status": "failed",
                    "error": {"code": "failed", "message": "failed"},
                    "incomplete_details": null,
                    "instructions": null,
                    "max_output_tokens": null,
                    "model": "gpt-5",
                    "usage": null,
                    "output": [],
                    "tools": []
                }
            }),
            json!({
                "type": "response.incomplete",
                "sequence_number": 1,
                "response": {
                    "id": "resp_incomplete",
                    "object": "response",
                    "created_at": 1,
                    "status": "incomplete",
                    "error": {"code": "incomplete", "message": "incomplete"},
                    "incomplete_details": {"reason": "incomplete"},
                    "instructions": null,
                    "max_output_tokens": null,
                    "model": "gpt-5",
                    "usage": null,
                    "output": [],
                    "tools": []
                }
            }),
            json!({"type": "error", "error": {"message": "errored"}}),
        ] {
            let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
            let error = processor.handle_payload(payload).expect_err("error payload should fail");
            assert!(
                error.to_string().contains("failed")
                    || error.to_string().contains("incomplete")
                    || error.to_string().contains("errored")
            );
        }
    }

    /// Prove a completed event whose status contradicts the payload is rejected.
    #[test]
    fn completed_event_rejects_contradictory_response_status() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        let error = processor
            .handle_payload(json!({
                "type": "response.completed",
                "sequence_number": 1,
                "response": response_fixture("incomplete", json!([]), Value::Null)
            }))
            .expect_err("explicit incomplete status cannot become a successful terminal");

        assert!(error.to_string().contains("incomplete"));
        assert!(processor.finish().is_err(), "rejected status must not mark completion");
    }

    #[test]
    fn documented_non_runtime_events_are_ignored() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        let events = processor
            .handle_payload(json!({
                "type": "response.file_search_call.searching",
                "query": "needle"
            }))
            .expect("documented status event should be ignored");
        assert!(events.is_empty());
        processor
            .handle_payload(json!({
                "type": "response.code_interpreter_call_code.delta",
                "item_id": "ci_1",
                "output_index": 0,
                "sequence_number": 2,
                "delta": "print(1)"
            }))
            .expect("documented code interpreter value-bearing event should be ignored downstream");

        processor
            .handle_payload(completion_event(3, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("finish should succeed");
        assert!(matches!(finished.as_slice(), [NormalizedStreamEvent::Done { .. }]));
    }

    #[rstest::rstest]
    #[case(json!({"arguments": "{}", "status": "in_progress"}), "not completed")]
    #[case(json!({"status": "completed"}), "arguments are missing")]
    #[case(json!({"type":"tool_call"}), "arguments are missing")]
    #[case(json!({"type":"tool_call","status":"in_progress","arguments":"{}"}), "not completed")]
    #[case(json!({"arguments":"{"}), "truncated JSON")]
    fn remap_rejects_incomplete_terminal_function_before_parsing(#[case] mut item: Value, #[case] diagnostic: &str) {
        let mut settings = options();
        settings.allow_function_call_id_remap = true;
        let mut processor =
            ResponsesNormalizedStreamProcessor::new(settings, |_| panic!("invalid call reached parser"));
        if item.get("type").is_none() {
            item["type"] = json!("function_call");
        }
        item["name"] = json!("list_files");
        item["call_id"] = json!("rewritten");
        let error = processor
            .handle_payload(json!({
                "type": "response.completed",
                "response": {"status":"completed","output":[{"type":"function_call","arguments":"{}","call_id":"other","name":"list_files"},item]}
            }))
            .expect_err("invalid function must fail before completion");
        assert!(error.to_string().contains(diagnostic), "{error}");
    }

    /// Replay the captured ID rewrite through the normalized decoder and real
    /// OpenAI final-response parser. Only the opt-in path may emit a terminal call.
    #[test]
    fn issue35_normalized_decoder_remaps_only_with_explicit_opt_in() {
        const STREAMED_ID: &str = "call_8b72964ed25d90d0";
        const TERMINAL_ID: &str = "chatcmpl-tool-aec11d97912311ee";
        let fixture = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/friendli/issue35/function-response.sse"),
        )
        .expect("read sanitized Friendli capture");

        for allow_remap in [false, true] {
            let mut settings = options();
            settings.allow_function_call_id_remap = allow_remap;
            let mut processor = ResponsesNormalizedStreamProcessor::new(settings, |value| {
                crate::providers::openai::responses_api::parse_responses_payload(value, "fixture-model".into(), false)
            });
            let mut observed_streamed_id = false;
            for payload in fixture.lines().filter_map(|line| line.strip_prefix("data: ")) {
                let frame: Value = serde_json::from_str(payload).expect("captured SSE frame");
                for event in processor.handle_payload(frame).expect("captured frame decodes") {
                    if let NormalizedStreamEvent::ToolCallStart { call_id, .. } = &event {
                        observed_streamed_id |= call_id == STREAMED_ID;
                    }
                    assert!(!matches!(event, NormalizedStreamEvent::Done { .. }), "partial input is not executable");
                }
            }
            assert!(observed_streamed_id, "the normalized path must observe the streamed call");
            if !allow_remap {
                let error = processor.finish().expect_err("strict mode rejects the rewritten ID");
                assert!(error.to_string().contains("completed response omitted a streamed tool call"));
                continue;
            }
            let finished = processor.finish().expect("opt-in remap accepts the completed call");
            let calls = match finished.as_slice() {
                [.., NormalizedStreamEvent::Done { response }] => {
                    response.tool_calls.as_deref().expect("terminal tool call")
                }
                other => panic!("expected terminal response, got {other:?}"),
            };
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].id, TERMINAL_ID);
            assert_eq!(calls[0].tool_name(), Some("fixture_echo"));
            assert_eq!(
                serde_json::from_str::<Value>(calls[0].raw_input().expect("arguments")).unwrap(),
                json!({"text":"OK"})
            );
        }
    }

    #[test]
    fn missing_delta_reports_provider_error() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        let error = processor
            .handle_payload(json!({
                "type": "response.output_text.delta",
                "item_id": "msg_1",
                "output_index": 0,
                "content_index": 0,
                "sequence_number": 1
            }))
            .expect_err("missing delta should fail");
        assert!(error.to_string().contains("TestProvider"));
        assert!(error.to_string().contains("invalid stream payload"));
    }

    /// Prove EOF without a completed terminal fails even after valid deltas.
    #[test]
    fn eof_without_completed_terminal_is_an_error_even_after_valid_deltas() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        processor
            .handle_payload(text_delta_fixture("partial"))
            .expect("text delta should parse");

        let error = processor.finish().expect_err("EOF without response.completed must fail");
        assert!(error.to_string().contains("response.completed"));
    }

    /// Prove an incomplete EOF is counted once, with no payload-derived labels.
    #[test]
    fn shared_processor_records_incomplete_outcome_for_eof() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        processor
            .handle_payload(text_delta_fixture("sensitive provider detail"))
            .expect("text delta should parse");

        processor.finish().expect_err("EOF without response.completed must fail");

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::Incomplete);
        assert!(!format!("{observations:?}").contains("sensitive provider detail"));
    }

    /// Prove a completed response records exactly one success outcome.
    #[test]
    fn shared_processor_records_completed_outcome() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        processor
            .handle_payload(completion_event(
                1,
                json!([{
                    "type": "message",
                    "content": [{"type": "output_text", "text": "final"}]
                }]),
            ))
            .expect("completion should parse");

        processor.finish().expect("completed stream should finish");

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::Completed);
    }

    /// Prove an admitted `response.failed` is recorded as a provider failure.
    #[test]
    fn shared_processor_records_provider_failure_for_response_failed() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        let error = processor
            .handle_payload(json!({
                "type": "response.failed",
                "sequence_number": 1,
                "response": response_fixture("failed", json!([]), Value::Null)
            }))
            .expect_err("response.failed must fail the stream");

        assert!(error.to_string().contains("TestProvider"));
        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ProviderFailure);
    }

    /// Prove streamed custom input cannot be silently replaced by a message-only
    /// completed output.
    #[test]
    fn completed_output_omitting_streamed_custom_input_is_rejected() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        processor
            .handle_payload(custom_tool_call_started_fixture(1))
            .expect("custom tool call start should parse");
        processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 2,
                "item_id": "ct_1",
                "call_id": "call_patch_1",
                "output_index": 0,
                "delta": "*** Begin"
            }))
            .expect("custom tool input delta should parse");
        processor
            .handle_payload(completion_event(
                3,
                json!([{
                    "type": "message",
                    "content": [{"type": "output_text", "text": "answered without the tool"}]
                }]),
            ))
            .expect("completion should parse");

        let error = processor
            .finish()
            .expect_err("a non-empty completed output must account for streamed calls");
        assert!(error.to_string().contains("completed response omitted a streamed tool call"));

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ToolCallReconciliationFailed);
    }

    #[test]
    fn empty_completed_output_requires_function_completion_despite_valid_json_delta() {
        let arguments = r#"{"query":"complete-looking"}"#;
        for (completion, should_recover) in [
            (None, false),
            (
                Some(json!({
                    "type": "response.function_call_arguments.done",
                    "item_id": "fc_1",
                    "output_index": 0,
                    "sequence_number": 3,
                    "arguments": arguments
                })),
                true,
            ),
            (
                Some(json!({
                    "type": "response.output_item.done",
                    "item_id": "fc_1",
                    "output_index": 0,
                    "sequence_number": 3,
                    "item": {
                        "type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "search_workspace", "arguments": arguments, "status": "completed"
                    }
                })),
                true,
            ),
            (
                Some(json!({
                    "type": "response.function_call_arguments.done",
                    "item_id": "unrelated_item",
                    "output_index": 0,
                    "sequence_number": 3,
                    "arguments": arguments
                })),
                false,
            ),
        ] {
            let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
            processor
                .handle_payload(json!({
                    "type": "response.output_item.added",
                    "item_id": "fc_1",
                    "output_index": 0,
                    "sequence_number": 1,
                    "item": {
                        "type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "search_workspace", "arguments": "", "status": "in_progress"
                    }
                }))
                .expect("function was announced");
            processor
                .handle_payload(json!({
                    "type": "response.function_call_arguments.delta",
                    "item_id": "fc_1",
                    "output_index": 0,
                    "sequence_number": 2,
                    "delta": arguments
                }))
                .expect("valid JSON delta is progress");
            if let Some(completion) = completion {
                processor.handle_payload(completion).expect("completion frame parses");
            }
            processor
                .handle_payload(completion_event(4, json!([])))
                .expect("terminal frame parses");

            if should_recover {
                let finished = processor.finish().expect("complete function is recovered");
                let [NormalizedStreamEvent::Done { response }] = finished.as_slice() else {
                    panic!("expected one completed response");
                };
                let calls = response.tool_calls.as_deref().expect("recovered function");
                assert_eq!(
                    calls,
                    [ToolCall::function(
                        "call_1".into(),
                        "search_workspace".into(),
                        arguments.into()
                    )]
                );
            } else {
                let error = processor
                    .finish()
                    .expect_err("valid JSON alone leaves the function unconfirmed");
                assert!(
                    error
                        .to_string()
                        .contains("lacks a consistent function argument completion snapshot")
                );
            }
        }
    }

    /// Prove an empty completed output still recovers completed custom input.
    #[test]
    fn empty_completed_output_recovers_completed_streamed_custom_input() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        processor
            .handle_payload(custom_tool_call_started_fixture(1))
            .expect("custom tool call start should parse");
        processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 2,
                "item_id": "ct_1",
                "call_id": "call_patch_1",
                "output_index": 0,
                "delta": "*** Begin"
            }))
            .expect("custom tool input delta should parse");
        processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.done",
                "sequence_number": 3,
                "item_id": "ct_1",
                "call_id": "call_patch_1",
                "output_index": 0,
                "input": "*** Begin Patch\n*** End Patch\n"
            }))
            .expect("custom tool input done should parse");
        processor
            .handle_payload(completion_event(4, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("completed custom input should be recovered");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            other => panic!("unexpected events: {other:?}"),
        };
        let tool_calls = response.tool_calls.as_ref().expect("recovered custom call");
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].id, "call_patch_1");
        assert_eq!(tool_calls[0].raw_input(), Some("*** Begin Patch\n*** End Patch\n"));
    }

    /// Prove a bridging alias that matches two custom-call tracks is rejected
    /// before it can assign input, on the shared path.
    #[test]
    fn shared_processor_rejects_bridging_custom_call_aliases_before_assignment() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 1,
                "call_id": "call_a",
                "delta": "first"
            }))
            .expect("a call-id-only delta should register one track");
        processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 2,
                "item_id": "item_b",
                "delta": "second"
            }))
            .expect("an item-id-only delta should register a distinct track");

        let error = processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 3,
                "item_id": "item_b",
                "call_id": "call_a",
                "delta": "bridge"
            }))
            .expect_err("an event matching both tracks must be rejected");
        assert!(error.to_string().contains("TestProvider"));

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ToolCallReconciliationFailed);
        assert!(!format!("{observations:?}").contains("bridge"));

        let terminated = processor
            .finish()
            .expect_err("the rejected bridge must not complete the stream");
        assert!(!terminated.to_string().contains("bridge"));
    }

    /// Prove the completed terminal absorbs every later frame.
    #[test]
    fn terminal_completion_absorbs_later_frames() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        processor
            .handle_payload(completion_event(
                1,
                json!([{
                    "type": "message",
                    "content": [{"type": "output_text", "text": "final"}]
                }]),
            ))
            .expect("completion should parse");

        let late = processor
            .handle_payload(json!({
                "type": "response.output_text.delta",
                "sequence_number": 2,
                "item_id": "msg_1",
                "output_index": 0,
                "content_index": 0,
                "delta": "late"
            }))
            .expect("late frame should be absorbed");
        assert!(late.is_empty());

        let finished = processor.finish().expect("completed stream should finish");
        assert!(matches!(
            finished.as_slice(),
            [NormalizedStreamEvent::Done { response }] if response.content.as_deref() == Some("final")
        ));
    }

    /// Prove a done snapshot extends equal real deltas without dropping them.
    #[test]
    fn reasoning_done_reconciles_snapshot_without_dropping_equal_real_deltas() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        for sequence_number in [1, 2] {
            let events = processor
                .handle_payload(json!({
                    "type": "response.reasoning_text.delta",
                    "sequence_number": sequence_number,
                    "item_id": "reasoning_1",
                    "output_index": 0,
                    "delta": "ha"
                }))
                .expect("reasoning delta should parse");
            assert!(matches!(
                events.as_slice(),
                [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "ha"
            ));
        }

        let done = processor
            .handle_payload(json!({
                "type": "response.reasoning_text.done",
                "sequence_number": 3,
                "item_id": "reasoning_1",
                "output_index": 0,
                "text": "haha"
            }))
            .expect("reasoning done should parse");
        assert!(done.is_empty(), "done snapshot must not replay streamed reasoning");
        processor
            .handle_payload(completion_event(4, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("completed stream should finish");
        assert!(matches!(
            finished.as_slice(),
            [NormalizedStreamEvent::Done { response }] if response.reasoning.as_deref() == Some("haha")
        ));
    }

    /// Prove a divergent reasoning snapshot is reported as a reconciliation
    /// failure on the shared path, not as a malformed frame, exactly once.
    #[test]
    fn shared_processor_records_reconciliation_failure_for_divergent_reasoning_snapshot() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);
        processor
            .handle_payload(json!({
                "type": "response.reasoning_text.delta",
                "sequence_number": 1,
                "item_id": "reasoning_1",
                "output_index": 0,
                "delta": "streamed prefix"
            }))
            .expect("reasoning delta should parse");

        let error = processor
            .handle_payload(json!({
                "type": "response.reasoning_text.done",
                "sequence_number": 2,
                "item_id": "reasoning_1",
                "output_index": 0,
                "text": "different snapshot"
            }))
            .expect_err("a divergent snapshot must fail reconciliation");
        assert!(error.to_string().contains("TestProvider"));

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::ReconciliationFailed);
        assert!(!format!("{observations:?}").contains("streamed prefix"));
    }

    /// Prove a malformed reasoning frame stays distinct from a reconciliation
    /// failure on the shared path.
    #[test]
    fn shared_processor_keeps_malformed_reasoning_frames_distinct() {
        let (options, sink) = recording_options();
        let mut processor = ResponsesNormalizedStreamProcessor::new(options, parse_response);

        processor
            .handle_payload(json!({
                "type": "response.reasoning_text.delta",
                "sequence_number": 1,
                "item_id": "reasoning_1",
                "output_index": 0
            }))
            .expect_err("a reasoning delta without text is malformed");

        let observations = observations(&sink);
        assert_eq!(observations.len(), 1, "one terminal outcome per attempt");
        assert_eq!(observations[0].path, ResponsesStreamPath::Shared);
        assert_eq!(observations[0].outcome, ResponsesStreamOutcome::MalformedEvent);
    }

    /// Prove part snapshots keep an emitted prefix without replaying done text.
    #[test]
    fn reasoning_part_snapshots_preserve_prefix_without_replaying_done_text() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        let frames = [
            json!({"type":"response.reasoning_part.added","sequence_number":0,"item_id":"r","output_index":0,"content_index":0,"part":{"type":"reasoning_text","text":"some"}}),
            json!({"type":"response.reasoning_text.delta","sequence_number":1,"item_id":"r","output_index":0,"content_index":0,"delta":"thing"}),
            json!({"type":"response.reasoning_text.done","sequence_number":2,"item_id":"r","output_index":0,"content_index":0,"text":"something"}),
            json!({"type":"response.reasoning_part.done","sequence_number":3,"item_id":"r","output_index":0,"content_index":0,"part":{"type":"reasoning_text","text":"something"}}),
        ];
        let mut visible = String::new();
        for frame in frames {
            for event in processor.handle_payload(frame).expect("reasoning part frame") {
                if let NormalizedStreamEvent::ReasoningDelta { delta } = event {
                    visible.push_str(&delta);
                }
            }
        }
        assert_eq!(visible, "something");
        processor.handle_payload(completion_event(4, json!([]))).expect("completion");
        let finished = processor.finish().expect("completed stream");
        assert!(matches!(finished.as_slice(), [NormalizedStreamEvent::Done { response }]
            if response.reasoning.as_deref() == Some("something")));
    }

    /// Prove interleaved summary parts reconcile by summary index.
    #[test]
    fn interleaved_reasoning_summary_parts_reconcile_by_summary_index() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        for (sequence_number, summary_index, delta) in [(1, 0, "first"), (2, 1, "second")] {
            processor
                .handle_payload(json!({
                    "type": "response.reasoning_summary_text.delta",
                    "sequence_number": sequence_number,
                    "item_id": "reasoning_1",
                    "output_index": 0,
                    "summary_index": summary_index,
                    "delta": delta
                }))
                .expect("summary delta should parse");
        }

        let first_done = processor
            .handle_payload(json!({
                "type": "response.reasoning_summary_text.done",
                "sequence_number": 3,
                "item_id": "reasoning_1",
                "output_index": 0,
                "summary_index": 0,
                "delta": "first+"
            }))
            .expect("first summary done should parse");
        let second_done = processor
            .handle_payload(json!({
                "type": "response.reasoning_summary_text.done",
                "sequence_number": 4,
                "item_id": "reasoning_1",
                "output_index": 0,
                "summary_index": 1,
                "delta": "second+"
            }))
            .expect("second summary done should parse");

        assert!(matches!(
            first_done.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "+"
        ));
        assert!(matches!(
            second_done.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "+"
        ));
    }

    /// Prove raw and summary reasoning tracks reconcile independently at index zero.
    #[test]
    fn raw_and_summary_reasoning_tracks_reconcile_independently_at_zero_indexes() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);

        let raw_delta = processor
            .handle_payload(json!({
                "type": "response.reasoning_text.delta",
                "sequence_number": 1,
                "item_id": "reasoning_1",
                "output_index": 0,
                "content_index": 0,
                "delta": "raw"
            }))
            .expect("raw reasoning delta should parse");
        assert!(matches!(
            raw_delta.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "raw"
        ));

        let summary_delta = processor
            .handle_payload(json!({
                "type": "response.reasoning_summary_text.delta",
                "sequence_number": 2,
                "item_id": "reasoning_1",
                "output_index": 0,
                "summary_index": 0,
                "delta": "summary"
            }))
            .expect("reasoning summary delta should parse");
        assert!(matches!(
            summary_delta.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "summary"
        ));

        let raw_done = processor
            .handle_payload(json!({
                "type": "response.reasoning_text.done",
                "sequence_number": 3,
                "item_id": "reasoning_1",
                "output_index": 0,
                "content_index": 0,
                "text": "raw+"
            }))
            .expect("raw reasoning done should parse");
        assert!(matches!(
            raw_done.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "+"
        ));

        let summary_done = processor
            .handle_payload(json!({
                "type": "response.reasoning_summary_text.done",
                "sequence_number": 4,
                "item_id": "reasoning_1",
                "output_index": 0,
                "summary_index": 0,
                "delta": "summary+"
            }))
            .expect("reasoning summary done should parse");
        assert!(matches!(
            summary_done.as_slice(),
            [NormalizedStreamEvent::ReasoningDelta { delta }] if delta == "+"
        ));
    }

    /// Prove streamed custom input recovers an empty completed output without early dispatch.
    #[test]
    fn streamed_custom_input_recovers_empty_completed_output_without_early_dispatch() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), |value| {
            if value.get("output").and_then(Value::as_array).is_some_and(Vec::is_empty) {
                return Err(provider_error("TestProvider", "No output in response"));
            }
            parse_response(value)
        });
        for (position, payload) in [
            json!({
                "type": "response.output_item.added",
                "sequence_number": 1,
                "item_id": "custom_1",
                "output_index": 0,
                "item": {
                    "type": "custom_tool_call",
                    "id": "custom_1",
                    "call_id": "call_custom_1",
                    "name": "apply_patch",
                    "input": "",
                    "status": "in_progress"
                }
            }),
            json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 2,
                "item_id": "custom_1",
                "call_id": "call_custom_1",
                "output_index": 0,
                "delta": "*** Begin"
            }),
            json!({
                "type": "response.custom_tool_call_input.done",
                "sequence_number": 3,
                "item_id": "custom_1",
                "call_id": "call_custom_1",
                "output_index": 0,
                "input": "*** Begin Patch\n*** End Patch\n"
            }),
        ]
        .into_iter()
        .enumerate()
        {
            let events = processor.handle_payload(payload).expect("custom stream event should parse");
            assert!(
                events.iter().all(|event| matches!(
                    event,
                    NormalizedStreamEvent::ToolCallStart { .. } | NormalizedStreamEvent::ToolCallDelta { .. }
                )),
                "custom input may report progress but is not a terminal dispatch"
            );
            assert!(!events.is_empty(), "fixture {position} should report progress");
        }
        processor
            .handle_payload(completion_event(4, json!([])))
            .expect("completion should parse");

        let finished = processor.finish().expect("completed stream should finish");
        let response = match finished.as_slice() {
            [NormalizedStreamEvent::Done { response }] => response,
            other => panic!("unexpected events: {other:?}"),
        };
        let calls = response.tool_calls.as_ref().expect("reconciled custom call");
        assert_eq!(calls.len(), 1);
        assert!(calls[0].is_custom());
        assert_eq!(calls[0].id, "call_custom_1");
        assert_eq!(calls[0].tool_name(), Some("apply_patch"));
        assert_eq!(calls[0].raw_input(), Some("*** Begin Patch\n*** End Patch\n"));
    }

    /// Prove contradictory custom-call aliases fail before completion.
    #[test]
    fn contradictory_custom_call_aliases_fail_before_completion() {
        let mut processor = ResponsesNormalizedStreamProcessor::new(options(), parse_response);
        processor
            .handle_payload(json!({
                "type": "response.output_item.added",
                "sequence_number": 1,
                "item_id": "custom_1",
                "output_index": 0,
                "item": {
                    "type": "custom_tool_call",
                    "id": "custom_1",
                    "call_id": "call_original",
                    "name": "apply_patch",
                    "input": "",
                    "status": "in_progress"
                }
            }))
            .expect("custom metadata should parse");

        let error = processor
            .handle_payload(json!({
                "type": "response.custom_tool_call_input.delta",
                "sequence_number": 2,
                "item_id": "custom_1",
                "call_id": "call_changed",
                "output_index": 0,
                "delta": "unsafe"
            }))
            .expect_err("conflicting aliases must fail");
        assert!(error.to_string().contains("correlation aliases conflict"));
    }

    /// Prove completed function and custom inputs cannot diverge from streamed prefixes.
    #[test]
    fn completed_function_and_custom_inputs_cannot_diverge_from_streamed_prefixes() {
        for (final_call, streamed_call) in [
            (
                ToolCall::function("call_1".to_string(), "search".to_string(), "abX".to_string()),
                ToolCall::function("call_1".to_string(), "search".to_string(), "abc".to_string()),
            ),
            (
                ToolCall::custom("call_2".to_string(), "patch".to_string(), "abX".to_string()),
                ToolCall::custom("call_2".to_string(), "patch".to_string(), "abc".to_string()),
            ),
        ] {
            let mut response = LLMResponse {
                tool_calls: Some(vec![final_call.clone()]),
                ..Default::default()
            };
            let received_arguments = HashSet::from([streamed_call.id.clone()]);
            let streamed = LLMResponse {
                tool_calls: Some(vec![streamed_call]),
                ..Default::default()
            };
            let error = merge_streamed_response(
                &mut response,
                streamed,
                &HashSet::new(),
                &HashMap::new(),
                &received_arguments,
                &Value::Null,
                "TestProvider",
                false,
            )
            .expect_err("divergent completed input must fail");
            assert!(error.to_string().contains("diverges from streamed prefix"));
            assert_eq!(response.tool_calls.as_mut().and_then(|calls| calls.pop()), Some(final_call));
        }
    }
}
