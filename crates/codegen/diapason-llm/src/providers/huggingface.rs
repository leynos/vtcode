//! Hugging Face Inference API provider client and streaming support.

#![allow(
    clippy::bind_instead_of_map,
    clippy::collapsible_if,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]

use diapason_config::TimeoutsConfig;
use diapason_config::constants::{env_vars, models, urls};
use diapason_config::core::{AnthropicConfig, ModelConfig, PromptCachingConfig};
use reqwest::Client as HttpClient;

// Child modules reach the shared provider helpers as `super::common`.
use super::common;
use super::common::{impl_llm_client, override_base_url, resolve_model};

mod chat;
mod provider_impl;
mod responses;
mod transport;

const PROVIDER_NAME: &str = "HuggingFace";
const PROVIDER_KEY: &str = "huggingface";
const JSON_INSTRUCTION: &str = "Return JSON that matches the provided schema.";

pub struct HuggingFaceProvider {
    api_key: String,
    http_client: HttpClient,
    base_url: String,
    model: String,
    _timeouts: TimeoutsConfig,
    model_behaviour: Option<ModelConfig>,
}

impl HuggingFaceProvider {
    pub fn new(api_key: String) -> Self {
        Self::with_model_internal(api_key, models::huggingface::DEFAULT_MODEL.to_string(), None, None, None)
    }

    fn with_model(api_key: String, model: String) -> Self {
        Self::with_model_internal(api_key, model, None, None, None)
    }

    pub fn with_timeouts(api_key: String, timeouts: TimeoutsConfig) -> Self {
        Self::with_model_internal(api_key, models::huggingface::DEFAULT_MODEL.to_string(), None, Some(timeouts), None)
    }

    fn with_model_internal(
        api_key: String,
        model: String,
        base_url: Option<String>,
        timeouts: Option<TimeoutsConfig>,
        model_behaviour: Option<ModelConfig>,
    ) -> Self {
        use crate::http_client::HttpClientFactory;

        let timeouts = timeouts.unwrap_or_default();

        Self {
            api_key,
            http_client: HttpClientFactory::for_llm(&timeouts),
            base_url: override_base_url(urls::HUGGINGFACE_API_BASE, base_url, Some(env_vars::HUGGINGFACE_BASE_URL)),
            model,
            _timeouts: timeouts,
            model_behaviour,
        }
    }

    pub fn from_config(
        api_key: Option<String>,
        model: Option<String>,
        base_url: Option<String>,
        _prompt_cache: Option<PromptCachingConfig>,
        timeouts: Option<TimeoutsConfig>,
        _anthropic: Option<AnthropicConfig>,
        model_behaviour: Option<ModelConfig>,
    ) -> Self {
        let api_key_value = api_key.unwrap_or_default();
        let model_value = resolve_model(model, models::huggingface::DEFAULT_MODEL);
        Self::with_model_internal(api_key_value, model_value, base_url, timeouts, model_behaviour)
    }
}

impl_llm_client!(HuggingFaceProvider);

#[cfg(test)]
#[path = "huggingface/tests.rs"]
mod tests;
