//! Sanitized LLM error metadata and error wire types.

use serde::{Deserialize, Serialize, ser::SerializeStruct};
use std::fmt;
use std::time::{Duration, SystemTime};

use crate::sanitizer::sanitize_provider_diagnostic;

/// Quota window to which a provider reset interval applies.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitResetDimension {
    /// Request count in a minute window.
    RequestsPerMinute,
    /// Token count in a minute window.
    TokensPerMinute,
    /// Request count in a second window.
    RequestsPerSecond,
    /// Token count in a second window.
    TokensPerSecond,
}

/// Typed, provider-neutral quota metadata captured from response headers.
///
/// Field names include their units so callers cannot accidentally treat a
/// per-second limit as a per-minute limit. Missing or malformed provider
/// headers remain `None`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RateLimitMetadata {
    /// Maximum number of requests per minute.
    pub requests_limit_per_minute: Option<u64>,
    /// Requests left in the current minute.
    pub requests_remaining_per_minute: Option<u64>,
    /// Maximum number of tokens per minute.
    pub tokens_limit_per_minute: Option<u64>,
    /// Tokens left in the current minute.
    pub tokens_remaining_per_minute: Option<u64>,
    /// Maximum number of requests per second.
    pub requests_limit_per_second: Option<u64>,
    /// Requests left in the current second.
    pub requests_remaining_per_second: Option<u64>,
    /// Maximum number of tokens per second.
    pub tokens_limit_per_second: Option<u64>,
    /// Tokens left in the current second.
    pub tokens_remaining_per_second: Option<u64>,
    /// Prompt token throughput ceiling per second.
    pub prompt_tokens_limit_per_second: Option<u64>,
    /// Prompt token throughput ceiling per second after cache adjustment.
    pub cache_adjusted_prompt_tokens_limit_per_second: Option<u64>,
    /// Generated token throughput ceiling per second.
    pub generated_tokens_limit_per_second: Option<u64>,
    /// Number of prompt tokens consumed by this request.
    pub prompt_tokens: Option<u64>,
    /// Cached subset of [`Self::prompt_tokens`] for this request.
    pub cached_prompt_tokens: Option<u64>,
    /// Provider-suggested reset interval, rounded up to whole milliseconds.
    pub reset_after_millis: Option<u64>,
    /// Quota window established for the reset interval; absent for retry hints.
    pub reset_dimension: Option<RateLimitResetDimension>,
}

impl RateLimitMetadata {
    /// Whether the provider supplied no quota information.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A parsed provider `Retry-After` hint.
///
/// The provider adapter owns the header grammar and produces this value, so the
/// domain never re-parses a wire format. The two forms stay distinct because
/// only a relative delay is a durable provider minimum.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub enum RetryHint {
    /// A relative delay the provider asked for.
    Delay(Duration),
    /// An absolute instant by which the provider expects the retry.
    Deadline(SystemTime),
}

impl RetryHint {
    /// The wait this hint asks for when observed at `now`.
    ///
    /// A deadline already in the past asks for no additional wait.
    #[must_use]
    pub fn wait_from(self, now: SystemTime) -> Duration {
        match self {
            Self::Delay(delay) => delay,
            Self::Deadline(deadline) => deadline.duration_since(now).unwrap_or(Duration::ZERO),
        }
    }

    /// Whether the hint may be retained as a provider minimum for later
    /// attempts that omit the header.
    ///
    /// An absolute deadline may not: it describes one point in time, not a
    /// duration the provider is asking for.
    #[must_use]
    pub const fn is_retained_floor(self) -> bool {
        matches!(self, Self::Delay(_))
    }
}

/// Input details attached to an LLM provider error.
///
/// This structure groups provider response identity, retry guidance, and the
/// raw diagnostic before [`LLMErrorMetadata::new`] sanitizes the diagnostic.
#[derive(Clone, Deserialize, PartialEq, Eq)]
pub struct LLMErrorMetadata {
    provider: Option<String>,
    /// HTTP status code returned by the provider.
    pub status: Option<u16>,
    /// Provider-specific error code.
    pub code: Option<String>,
    request_id: Option<String>,
    organization_id: Option<String>,
    /// Raw retry delay reported by the provider, if any.
    ///
    /// Kept for the serialized error contract and for display. A retry decision
    /// reads [`Self::retry_floor`] instead, so the domain never re-parses an
    /// HTTP wire format.
    pub retry_after: Option<String>,
    /// Parsed `Retry-After` hint, resolved by the adapter that owns the
    /// headers.
    ///
    /// `None` means the provider supplied no usable hint. The hint stays typed
    /// because [`RetryHint::Deadline`] is absolute and only becomes a wait once
    /// resolved against an observation instant; it is also the only form that
    /// must not be retained as a provider minimum.
    ///
    /// `retry_hint` is not part of the serialized error contract, so a
    /// deserialized payload leaves it unset.
    #[serde(default, skip_serializing)]
    pub retry_hint: Option<RetryHint>,
    /// Typed quota metadata from response headers.
    pub rate_limit: Option<RateLimitMetadata>,
    /// Sanitized provider diagnostic message.
    pub message: Option<String>,
}

impl fmt::Debug for LLMErrorMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LLMErrorMetadata")
            .field("provider", &self.provider)
            .field("status", &self.status)
            .field("code", &self.code)
            .field("request_id", &self.request_id)
            .field("organization_id", &self.organization_id)
            .field("retry_after", &self.retry_after)
            .field("retry_hint", &self.retry_hint)
            .field("rate_limit", &self.rate_limit)
            .field(
                "message",
                &self
                    .message
                    .as_deref()
                    .map(|message| sanitize_provider_diagnostic(message.as_bytes())),
            )
            .finish()
    }
}

impl Serialize for LLMErrorMetadata {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut state = serializer.serialize_struct("LLMErrorMetadata", 8)?;
        state.serialize_field("provider", &self.provider)?;
        state.serialize_field("status", &self.status)?;
        state.serialize_field("code", &self.code)?;
        state.serialize_field("request_id", &self.request_id)?;
        state.serialize_field("organization_id", &self.organization_id)?;
        state.serialize_field("retry_after", &self.retry_after)?;
        state.serialize_field("rate_limit", &self.rate_limit)?;
        let message = self
            .message
            .as_deref()
            .map(|message| sanitize_provider_diagnostic(message.as_bytes()));
        state.serialize_field("message", &message)?;
        state.end()
    }
}

impl LLMErrorMetadata {
    /// Boxed constructor because metadata is always stored inside `Option<Box<LLMErrorMetadata>>`
    /// in the LLMError enum variants.
    #[must_use]
    pub fn new(
        provider: impl Into<String>,
        status: Option<u16>,
        code: Option<String>,
        request_id: Option<String>,
        organization_id: Option<String>,
        retry_after: Option<String>,
        message: Option<String>,
    ) -> Box<Self> {
        Box::new(Self {
            provider: Some(provider.into()),
            status,
            code,
            request_id,
            organization_id,
            retry_after,
            retry_hint: None,
            rate_limit: None,
            message: message.map(|message| sanitize_provider_diagnostic(message.as_bytes())),
        })
    }

    /// Attach the retry hint parsed by the header-owning adapter.
    #[must_use]
    pub fn with_retry_hint(mut self: Box<Self>, retry_hint: Option<RetryHint>) -> Box<Self> {
        self.retry_hint = retry_hint;
        self
    }

    /// Attach bounded, typed rate-limit response metadata.
    #[must_use]
    pub fn with_rate_limit(mut self: Box<Self>, rate_limit: Option<RateLimitMetadata>) -> Box<Self> {
        self.rate_limit = rate_limit;
        self
    }
}

/// LLM error types with optional provider metadata.
#[derive(Deserialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LLMError {
    /// The provider rejected the credentials.
    Authentication {
        /// Human-readable description of the failure.
        message: String,
        /// Provider metadata for the failure.
        metadata: Option<Box<LLMErrorMetadata>>,
    },
    /// The provider throttled the request.
    RateLimit {
        /// Provider metadata for the failure.
        metadata: Option<Box<LLMErrorMetadata>>,
    },
    /// The request was rejected as malformed.
    InvalidRequest {
        /// Human-readable description of the failure.
        message: String,
        /// Provider metadata for the failure.
        metadata: Option<Box<LLMErrorMetadata>>,
    },
    /// A transport-level failure occurred.
    Network {
        /// Human-readable description of the failure.
        message: String,
        /// Provider metadata for the failure.
        metadata: Option<Box<LLMErrorMetadata>>,
    },
    /// The provider reported an error.
    Provider {
        /// Human-readable description of the failure.
        message: String,
        /// Provider metadata for the failure.
        metadata: Option<Box<LLMErrorMetadata>>,
    },
}

impl fmt::Debug for LLMError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication { message, metadata } => formatter
                .debug_struct("Authentication")
                .field("message", &sanitize_provider_diagnostic(message.as_bytes()))
                .field("metadata", metadata)
                .finish(),
            Self::RateLimit { metadata } => formatter.debug_struct("RateLimit").field("metadata", metadata).finish(),
            Self::InvalidRequest { message, metadata } => formatter
                .debug_struct("InvalidRequest")
                .field("message", &sanitize_provider_diagnostic(message.as_bytes()))
                .field("metadata", metadata)
                .finish(),
            Self::Network { message, metadata } => formatter
                .debug_struct("Network")
                .field("message", &sanitize_provider_diagnostic(message.as_bytes()))
                .field("metadata", metadata)
                .finish(),
            Self::Provider { message, metadata } => formatter
                .debug_struct("Provider")
                .field("message", &sanitize_provider_diagnostic(message.as_bytes()))
                .field("metadata", metadata)
                .finish(),
        }
    }
}

impl fmt::Display for LLMError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication { message, .. } => {
                write!(formatter, "Authentication failed: {}", sanitize_provider_diagnostic(message.as_bytes()))
            }
            Self::RateLimit { .. } => formatter.write_str("Rate limit exceeded"),
            Self::InvalidRequest { message, .. } => {
                write!(formatter, "Invalid request: {}", sanitize_provider_diagnostic(message.as_bytes()))
            }
            Self::Network { message, .. } => {
                write!(formatter, "Network error: {}", sanitize_provider_diagnostic(message.as_bytes()))
            }
            Self::Provider { message, .. } => {
                write!(formatter, "Provider error: {}", sanitize_provider_diagnostic(message.as_bytes()))
            }
        }
    }
}

impl std::error::Error for LLMError {}

impl Serialize for LLMError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Authentication { message, metadata } => {
                let mut state = serializer.serialize_struct("LLMError", 3)?;
                state.serialize_field("type", "authentication")?;
                state.serialize_field("message", &sanitize_provider_diagnostic(message.as_bytes()))?;
                state.serialize_field("metadata", metadata)?;
                state.end()
            }
            Self::RateLimit { metadata } => {
                let mut state = serializer.serialize_struct("LLMError", 2)?;
                state.serialize_field("type", "rate_limit")?;
                state.serialize_field("metadata", metadata)?;
                state.end()
            }
            Self::InvalidRequest { message, metadata } => {
                let mut state = serializer.serialize_struct("LLMError", 3)?;
                state.serialize_field("type", "invalid_request")?;
                state.serialize_field("message", &sanitize_provider_diagnostic(message.as_bytes()))?;
                state.serialize_field("metadata", metadata)?;
                state.end()
            }
            Self::Network { message, metadata } => {
                let mut state = serializer.serialize_struct("LLMError", 3)?;
                state.serialize_field("type", "network")?;
                state.serialize_field("message", &sanitize_provider_diagnostic(message.as_bytes()))?;
                state.serialize_field("metadata", metadata)?;
                state.end()
            }
            Self::Provider { message, metadata } => {
                let mut state = serializer.serialize_struct("LLMError", 3)?;
                state.serialize_field("type", "provider")?;
                state.serialize_field("message", &sanitize_provider_diagnostic(message.as_bytes()))?;
                state.serialize_field("metadata", metadata)?;
                state.end()
            }
        }
    }
}
