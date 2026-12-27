//! Native Merge Gateway HTTP generation and streaming transport.

use crate::provider::{LLMError, LLMNormalizedStream, LLMProvider, LLMRequest, LLMResponse, NormalizedStreamEvent};
use crate::providers::common::InferenceHttp;
use crate::providers::error_handling::{format_network_error, format_parse_error};
use crate::providers::shared::{Utf8StreamDecoder, extract_data_payload, find_sse_boundary_bytes, usage};
use async_stream::try_stream;
use diapason_telemetry::usage_recorder;
use futures::StreamExt;
use serde_json::Value;

use super::MergeGatewayProvider;
use super::provider_error;
use super::stream_state::MergeStreamState;

impl MergeGatewayProvider {
    fn prepare_native_request(&self, request: &mut LLMRequest) {
        if request.model.trim().is_empty() {
            request.model = self.native.model.clone();
        }
    }

    fn responses_url(&self) -> String {
        format!("{}/responses", self.native.base_url.trim_end_matches('/'))
    }

    pub(super) async fn generate_native(&self, mut request: LLMRequest) -> Result<LLMResponse, LLMError> {
        self.prepare_native_request(&mut request);
        LLMProvider::validate_request(self, &request)?;
        let payload = self.build_native_payload(&request, false)?;
        let response = self
            .native
            .http_client
            .post(self.responses_url())
            .bearer_auth(&self.native.api_key)
            .json(&payload)
            .send_inference()
            .await
            .map_err(|e| format_network_error("Merge Gateway", &e))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = usage::error_body_with_usage(response, usage::merge_native).await;
            return Err(provider_error(format!("HTTP {status}: {body}")));
        }

        let json: Value = response.json().await.map_err(|e| format_parse_error("Merge Gateway", &e))?;
        if let Some(counts) = json.get("usage") {
            usage::merge_native(counts);
        }
        Self::parse_native_response_payload(json, request.model)
    }

    pub(super) async fn stream_native_normalized(
        &self,
        mut request: LLMRequest,
    ) -> Result<LLMNormalizedStream, LLMError> {
        self.prepare_native_request(&mut request);
        LLMProvider::validate_request(self, &request)?;
        request.stream = true;

        let payload = self.build_native_payload(&request, true)?;
        let response = self
            .native
            .http_client
            .post(self.responses_url())
            .bearer_auth(&self.native.api_key)
            .json(&payload)
            .send_inference()
            .await
            .map_err(|e| format_network_error("Merge Gateway", &e))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = usage::error_body_with_usage(response, usage::merge_native).await;
            return Err(provider_error(format!("HTTP {status}: {body}")));
        }

        let model = request.model.clone();
        let recorder = usage_recorder();
        let stream = try_stream! {
            let mut body_stream = response.bytes_stream();
            let mut decoder = Utf8StreamDecoder::new();
            let mut buffer: Vec<u8> = Vec::new();
            let mut offset = 0usize;
            let mut state = MergeStreamState::new(model.clone());
            let mut done_sentinel = false;

            while let Some(chunk_result) = body_stream.next().await {
                let chunk = chunk_result.map_err(|e| format_network_error("Merge Gateway", &e))?;
                decoder.push_bytes(&chunk, &mut buffer);

                while let Some((split_idx, delimiter_len)) = find_sse_boundary_bytes(&buffer, offset) {
                    let raw_event = std::str::from_utf8(&buffer[offset..split_idx])
                        .map_err(|error| format_parse_error("Merge Gateway", &error))?;
                    offset = split_idx + delimiter_len;

                    let payload_text = match extract_data_payload(raw_event) {
                        Some(payload) => payload.into_owned(),
                        None => {
                            let trimmed = raw_event.trim();
                            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                                trimmed.to_string()
                            } else {
                                continue;
                            }
                        }
                    };

                    if payload_text.trim() == "[DONE]" {
                        done_sentinel = true;
                        state.done = true;
                        break;
                    }

                    let events = Self::handle_native_stream_payload(raw_event, &payload_text, &mut state, recorder.as_ref())?;
                    for event in events {
                        yield event;
                    }

                    if state.done {
                        break;
                    }
                }

                if offset > 0 {
                    buffer.drain(..offset);
                    offset = 0;
                }

                if state.done {
                    break;
                }
            }

            if !state.done {
                Err(provider_error("Merge Gateway stream ended before a terminal response event"))?;
            }

            if let Some(snapshot) = state.native_snapshot.take() {
                // An explicit terminal frame owns its own usage. Only a bare
                // sentinel selects the buffered snapshot as evidence.
                if done_sentinel {
                    state.usage_frame = snapshot.usage_frame;
                }
                for event in state.apply_native_snapshot(snapshot.response)? {
                    yield event;
                }
            }

            let frame = state.usage_frame;
            let response = state.finish()?;
            if let (Some(recorder), Some(frame)) = (recorder.as_ref(), frame) {
                recorder.record(frame);
            }
            if let Some(usage) = response.usage.clone() {
                yield NormalizedStreamEvent::Usage { usage };
            }
            yield NormalizedStreamEvent::Done { response: Box::new(response) };
        };

        Ok(Box::pin(stream))
    }
}
