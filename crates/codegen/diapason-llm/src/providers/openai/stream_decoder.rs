//! Streaming decoders for OpenAI Chat Completions and Responses APIs.
//!
//! Retained custom decoder boundary: Rig's SSE parser does not currently prove
//! parity for Diapason's legacy `LLMStreamEvent` shape, fallback from empty final
//! Responses output to streamed deltas, cached prompt usage overlay, and
//! provider-specific error mapping. Protected by this module's
//! `stream_decoder` tests and provider mock streaming tests. Remove only once a
//! Rig stream adapter preserves the same final `LLMResponse` and runtime event
//! behaviour.

mod chat;
mod responses;
mod responses_reasoning;
mod tool_calls;

pub(crate) use chat::create_chat_stream;
pub(crate) use responses::create_responses_stream;

use crate::provider;
use crate::providers::shared::StreamAssemblyError;
use serde_json::Value;

fn streaming_network_error(provider_name: &str, error: reqwest::Error) -> provider::LLMError {
    crate::providers::error_handling::format_reqwest_network_error(provider_name, &error)
}

fn parse_stream_payload(payload: &str) -> Result<Value, provider::LLMError> {
    serde_json::from_str(payload)
        .map_err(|error| StreamAssemblyError::InvalidPayload(error.to_string()).into_llm_error("OpenAI"))
}

fn strip_reasoning(retain_reasoning: bool, mut response: provider::LLMResponse) -> provider::LLMResponse {
    if !retain_reasoning {
        response.reasoning = None;
        response.reasoning_details = None;
    }

    response
}

#[cfg(test)]
mod stream_transport_error_tests;
