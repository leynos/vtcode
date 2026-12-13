//! Merge Gateway provider.
//!
//! The provider is split by responsibility: gateway construction and trait
//! wiring, native request payloads, reasoning routing, response parsing, and
//! the native streaming transport with its accumulator.

mod gateway;
mod payload;
mod response;
mod routing;
mod stream;
mod stream_events;
mod stream_state;

pub use gateway::{MergeGatewayProvider, MergeGatewaySpec};

use crate::error_display;
use crate::provider::LLMError;

/// Builds a provider-scoped error carrying the Merge Gateway label.
fn provider_error(message: impl Into<String>) -> LLMError {
    LLMError::Provider {
        message: error_display::format_llm_error("Merge Gateway", &message.into()),
        metadata: None,
    }
}

#[cfg(test)]
#[path = "merge_gateway/telemetry_tests.rs"]
mod telemetry_tests;

#[cfg(test)]
#[path = "merge_gateway/tests.rs"]
mod tests;
