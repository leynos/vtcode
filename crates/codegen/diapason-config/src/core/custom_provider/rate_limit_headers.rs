//! Response-header mappings for custom-provider quota metadata.
use serde::{Deserialize, Serialize};

/// Semantic mapping from provider response metadata to rate-limit headers.
///
/// Header names are configurable because OpenAI-compatible providers expose
/// equivalent quota information under different names. The default mapping
/// covers the four Baseten/OpenAI-style per-minute headers.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RateLimitHeaderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_limit_per_minute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_remaining_per_minute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_limit_per_minute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_remaining_per_minute: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_limit_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_remaining_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_limit_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_remaining_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_limit_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_adjusted_prompt_tokens_limit_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_tokens_limit_per_second: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_prompt_tokens: Option<String>,
    /// Header containing a provider-suggested reset interval in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_after_seconds: Option<String>,
}

impl Default for RateLimitHeaderConfig {
    fn default() -> Self {
        Self {
            requests_limit_per_minute: Some("x-ratelimit-limit-requests".to_string()),
            requests_remaining_per_minute: Some("x-ratelimit-remaining-requests".to_string()),
            tokens_limit_per_minute: Some("x-ratelimit-limit-tokens".to_string()),
            tokens_remaining_per_minute: Some("x-ratelimit-remaining-tokens".to_string()),
            requests_limit_per_second: None,
            requests_remaining_per_second: None,
            tokens_limit_per_second: None,
            tokens_remaining_per_second: None,
            prompt_tokens_limit_per_second: None,
            cache_adjusted_prompt_tokens_limit_per_second: None,
            generated_tokens_limit_per_second: None,
            prompt_tokens: None,
            cached_prompt_tokens: None,
            reset_after_seconds: None,
        }
    }
}

impl RateLimitHeaderConfig {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    fn fireworks_defaults() -> Self {
        Self {
            prompt_tokens_limit_per_second: Some("x-ratelimit-limit-tokens-prompt".to_string()),
            cache_adjusted_prompt_tokens_limit_per_second: Some(
                "x-ratelimit-limit-tokens-cache-adjusted-prompt".to_string(),
            ),
            generated_tokens_limit_per_second: Some("x-ratelimit-limit-tokens-generated".to_string()),
            prompt_tokens: Some("fireworks-prompt-tokens".to_string()),
            cached_prompt_tokens: Some("fireworks-cached-prompt-tokens".to_string()),
            ..Self::default()
        }
    }

    fn together_defaults() -> Self {
        Self {
            requests_limit_per_second: Some("x-ratelimit-limit".to_string()),
            requests_remaining_per_second: Some("x-ratelimit-remaining".to_string()),
            tokens_limit_per_second: Some("x-tokenlimit-limit".to_string()),
            tokens_remaining_per_second: Some("x-tokenlimit-remaining".to_string()),
            reset_after_seconds: Some("x-ratelimit-reset".to_string()),
            ..Self::default()
        }
    }

    /// Return default mappings for a provider name.
    ///
    /// The four per-minute mappings are universal custom-provider defaults;
    /// recognized Fireworks and Together aliases add their documented fields.
    pub fn for_provider_name(provider_name: &str) -> Self {
        let normalized_name = provider_name.to_ascii_lowercase();
        if normalized_name.contains("fireworks") {
            Self::fireworks_defaults()
        } else if normalized_name.contains("together") {
            Self::together_defaults()
        } else {
            Self::default()
        }
    }

    pub(super) fn fill_missing_from(&mut self, defaults: &Self) {
        macro_rules! fill_missing {
            ($($field:ident),+ $(,)?) => {
                $(
                    if self.$field.is_none() {
                        self.$field.clone_from(&defaults.$field);
                    }
                )+
            };
        }

        fill_missing!(
            requests_limit_per_minute,
            requests_remaining_per_minute,
            tokens_limit_per_minute,
            tokens_remaining_per_minute,
            requests_limit_per_second,
            requests_remaining_per_second,
            tokens_limit_per_second,
            tokens_remaining_per_second,
            prompt_tokens_limit_per_second,
            cache_adjusted_prompt_tokens_limit_per_second,
            generated_tokens_limit_per_second,
            prompt_tokens,
            cached_prompt_tokens,
            reset_after_seconds,
        );
    }

    pub(super) fn validate(&self, provider_name: &str) -> Result<(), String> {
        let headers = [
            ("requests_limit_per_minute", &self.requests_limit_per_minute),
            ("requests_remaining_per_minute", &self.requests_remaining_per_minute),
            ("tokens_limit_per_minute", &self.tokens_limit_per_minute),
            ("tokens_remaining_per_minute", &self.tokens_remaining_per_minute),
            ("requests_limit_per_second", &self.requests_limit_per_second),
            ("requests_remaining_per_second", &self.requests_remaining_per_second),
            ("tokens_limit_per_second", &self.tokens_limit_per_second),
            ("tokens_remaining_per_second", &self.tokens_remaining_per_second),
            ("prompt_tokens_limit_per_second", &self.prompt_tokens_limit_per_second),
            ("cache_adjusted_prompt_tokens_limit_per_second", &self.cache_adjusted_prompt_tokens_limit_per_second),
            ("generated_tokens_limit_per_second", &self.generated_tokens_limit_per_second),
            ("prompt_tokens", &self.prompt_tokens),
            ("cached_prompt_tokens", &self.cached_prompt_tokens),
            ("reset_after_seconds", &self.reset_after_seconds),
        ];

        for (field, header) in headers {
            if header.as_deref().is_some_and(|header| !is_valid_header_name(header)) {
                return Err(format!(
                    "custom_providers[{provider_name}].rate_limit_headers: `{field}` must be a valid HTTP header name"
                ));
            }
        }
        Ok(())
    }
}

fn is_valid_header_name(header: &str) -> bool {
    !header.is_empty()
        && header.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}
