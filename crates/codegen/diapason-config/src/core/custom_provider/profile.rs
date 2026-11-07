//! Sparse per-provider/per-model capability profiles and their resolved form.
use serde::{Deserialize, Serialize};

use crate::models::ModelPricing;
use crate::types::ReasoningEffortLevel;

use super::api_format::{CustomProviderApiFormat, skip_serializing_custom_provider_api_format};

/// Optional per-token pricing for a custom provider model.
///
/// Values are configured in USD per million tokens and converted to the
/// per-token representation used by the runtime cost estimator.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
pub struct CustomProviderPricingConfig {
    /// USD charged per million input tokens. `costUSD` is omitted from ACP
    /// usage updates unless both this and the output rate are configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_per_million_usd: Option<f64>,

    /// USD charged per million output tokens. Required alongside the input
    /// rate before usage updates carry `costUSD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_per_million_usd: Option<f64>,

    /// USD charged per million cache-read tokens. Used only when the provider
    /// reports cache-read token counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million_usd: Option<f64>,

    /// USD charged per million cache-write tokens. Used only when the provider
    /// reports cache-creation token counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million_usd: Option<f64>,
}

impl CustomProviderPricingConfig {
    const TOKENS_PER_MILLION: f64 = 1_000_000.0;

    /// Overlay one layer's pricing onto another's, field by field.
    ///
    /// A rate set on the overlay wins; an unset rate inherits the base value.
    pub(super) fn from_layers(defaults: Self, profile: Self) -> Self {
        Self {
            input_per_million_usd: profile.input_per_million_usd.or(defaults.input_per_million_usd),
            output_per_million_usd: profile.output_per_million_usd.or(defaults.output_per_million_usd),
            cache_read_per_million_usd: profile.cache_read_per_million_usd.or(defaults.cache_read_per_million_usd),
            cache_write_per_million_usd: profile.cache_write_per_million_usd.or(defaults.cache_write_per_million_usd),
        }
    }

    /// Convert the configured per-million rates to per-token pricing.
    ///
    /// Returns `None` until both input and output rates are configured, since
    /// a partial price cannot describe a complete model cost.
    pub fn model_pricing(self) -> Option<ModelPricing> {
        let input = self.input_per_million_usd? / Self::TOKENS_PER_MILLION;
        let output = self.output_per_million_usd? / Self::TOKENS_PER_MILLION;
        Some(ModelPricing {
            input: Some(input),
            output: Some(output),
            cache_read: self.cache_read_per_million_usd.map(|rate| rate / Self::TOKENS_PER_MILLION),
            cache_write: self.cache_write_per_million_usd.map(|rate| rate / Self::TOKENS_PER_MILLION),
        })
    }

    /// Reject rates that are negative or not finite.
    ///
    /// `subject` prefixes the error so the report names the configuration
    /// layer the invalid rate came from.
    pub(super) fn validate(self, subject: &str) -> Result<(), String> {
        let rates = [
            ("input_per_million_usd", self.input_per_million_usd),
            ("output_per_million_usd", self.output_per_million_usd),
            ("cache_read_per_million_usd", self.cache_read_per_million_usd),
            ("cache_write_per_million_usd", self.cache_write_per_million_usd),
        ];
        for (name, rate) in rates {
            if rate.is_some_and(|rate| !rate.is_finite() || rate < 0.0) {
                return Err(format!("{subject}.pricing: `{name}` must be a finite non-negative number"));
            }
        }
        Ok(())
    }

    /// Report whether no rate is configured at all.
    pub(super) fn is_empty(&self) -> bool {
        self.input_per_million_usd.is_none()
            && self.output_per_million_usd.is_none()
            && self.cache_read_per_million_usd.is_none()
            && self.cache_write_per_million_usd.is_none()
    }
}

/// Sparse per-provider or per-model capability/profile settings.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct CustomProviderProfileConfig {
    /// Typed API format for this provider/profile.
    #[serde(default, skip_serializing_if = "skip_serializing_custom_provider_api_format")]
    pub api_format: CustomProviderApiFormat,

    /// Optional context window size in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,

    /// Optional pricing override for this exact model profile.
    #[serde(default, skip_serializing_if = "CustomProviderPricingConfig::is_empty")]
    pub pricing: CustomProviderPricingConfig,

    /// Optional sampling temperature override (0.0-2.0) sent with requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,

    /// Optional nucleus-sampling override (0.0-1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,

    /// Optional top-k override (>= 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<i32>,

    /// Optional presence penalty override (-2.0-2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>,

    /// Optional frequency penalty override (-2.0-2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f32>,

    /// Optional max output tokens override (> 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,

    /// Optional reasoning effort override sent with requests for this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffortLevel>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning_effort: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_structured_output: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_parallel_tool_calls: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_context_caching: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_responses_compaction: Option<bool>,

    /// Whether streaming requests should ask the provider to return usage.
    ///
    /// The opt-in applies only to custom providers using the OpenAI Chat
    /// Completions API format. A profile value overrides the provider default,
    /// so an omitted value inherits it. Native OpenAI streams are unaffected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_stream_usage: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_context_edits: Option<bool>,
}

impl CustomProviderProfileConfig {
    /// Validate this profile's bounds, pricing, and reasoning level.
    pub(super) fn validate(&self, provider_name: &str, profile_key: &str) -> Result<(), String> {
        if self.context_window == Some(0) {
            return Err(format!(
                "custom_providers[{provider_name}].profiles[{profile_key}]: `context_window` must be greater than 0"
            ));
        }

        self.pricing
            .validate(&format!("custom_providers[{provider_name}].profiles[{profile_key}]"))?;

        if let Some(temperature) = self.temperature
            && !(0.0..=2.0).contains(&temperature)
        {
            return Err(format!(
                "custom_providers[{provider_name}].profiles[{profile_key}]: `temperature` must be between 0.0 and 2.0"
            ));
        }

        if let Some(top_p) = self.top_p
            && !(0.0..=1.0).contains(&top_p)
        {
            return Err(format!(
                "custom_providers[{provider_name}].profiles[{profile_key}]: `top_p` must be between 0.0 and 1.0"
            ));
        }

        if let Some(top_k) = self.top_k
            && top_k < 0
        {
            return Err(format!("custom_providers[{provider_name}].profiles[{profile_key}]: `top_k` must be >= 0"));
        }

        for (field, value) in [
            ("`presence_penalty`", self.presence_penalty),
            ("`frequency_penalty`", self.frequency_penalty),
        ] {
            if let Some(value) = value
                && !(-2.0..=2.0).contains(&value)
            {
                return Err(format!(
                    "custom_providers[{provider_name}].profiles[{profile_key}]: {field} must be between -2.0 and 2.0"
                ));
            }
        }

        if self.max_tokens == Some(0) {
            return Err(format!(
                "custom_providers[{provider_name}].profiles[{profile_key}]: `max_tokens` must be greater than 0"
            ));
        }

        if self.reasoning_effort == Some(ReasoningEffortLevel::Unknown) {
            return Err(format!(
                "custom_providers[{provider_name}].profiles[{profile_key}]: `reasoning_effort` is not a recognized level (use none, minimal, low, medium, high, xhigh, or max)"
            ));
        }

        Ok(())
    }
}

/// Resolved capability/profile settings after applying provider defaults and
/// exact model-specific overrides.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedCustomProviderProfile {
    pub api_format: Option<CustomProviderApiFormat>,
    pub context_window: Option<usize>,
    pub pricing: CustomProviderPricingConfig,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<i32>,
    pub presence_penalty: Option<f32>,
    pub frequency_penalty: Option<f32>,
    pub max_tokens: Option<u32>,
    pub reasoning_effort: Option<ReasoningEffortLevel>,
    pub supports_tools: Option<bool>,
    pub supports_reasoning: Option<bool>,
    pub supports_reasoning_effort: Option<bool>,
    pub supports_vision: Option<bool>,
    pub supports_structured_output: Option<bool>,
    pub supports_parallel_tool_calls: Option<bool>,
    pub supports_context_caching: Option<bool>,
    pub supports_responses_compaction: Option<bool>,
    pub supports_stream_usage: Option<bool>,
    pub supports_context_edits: Option<bool>,
}

impl ResolvedCustomProviderProfile {
    /// Layer a profile over provider defaults, preferring profile values.
    pub(super) fn from_layers(
        defaults: &CustomProviderProfileConfig,
        profile: Option<&CustomProviderProfileConfig>,
    ) -> Self {
        let fallback_profile;
        let profile = match profile {
            Some(profile) => profile,
            None => {
                fallback_profile = CustomProviderProfileConfig::default();
                &fallback_profile
            }
        };

        Self {
            api_format: profile.api_format.resolved().or(defaults.api_format.resolved()),
            context_window: profile.context_window.or(defaults.context_window),
            pricing: CustomProviderPricingConfig::from_layers(defaults.pricing, profile.pricing),
            temperature: profile.temperature.or(defaults.temperature),
            top_p: profile.top_p.or(defaults.top_p),
            top_k: profile.top_k.or(defaults.top_k),
            presence_penalty: profile.presence_penalty.or(defaults.presence_penalty),
            frequency_penalty: profile.frequency_penalty.or(defaults.frequency_penalty),
            max_tokens: profile.max_tokens.or(defaults.max_tokens),
            reasoning_effort: profile.reasoning_effort.or(defaults.reasoning_effort),
            supports_tools: profile.supports_tools.or(defaults.supports_tools),
            supports_reasoning: profile.supports_reasoning.or(defaults.supports_reasoning),
            supports_reasoning_effort: profile.supports_reasoning_effort.or(defaults.supports_reasoning_effort),
            supports_vision: profile.supports_vision.or(defaults.supports_vision),
            supports_structured_output: profile.supports_structured_output.or(defaults.supports_structured_output),
            supports_parallel_tool_calls: profile
                .supports_parallel_tool_calls
                .or(defaults.supports_parallel_tool_calls),
            supports_context_caching: profile.supports_context_caching.or(defaults.supports_context_caching),
            supports_responses_compaction: profile
                .supports_responses_compaction
                .or(defaults.supports_responses_compaction),
            supports_stream_usage: profile.supports_stream_usage.or(defaults.supports_stream_usage),
            supports_context_edits: profile.supports_context_edits.or(defaults.supports_context_edits),
        }
    }
}
