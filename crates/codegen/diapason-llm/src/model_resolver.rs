//! Resolution of configured and dynamic models into provider-ready selections.
//!
//! Reports credential availability, merges catalogue and dynamic metadata, and
//! exposes the pricing and context-window facts used by model pickers.

use std::borrow::Cow;

#[cfg(test)]
use crate::provider::Usage;
#[cfg(test)]
use diapason_config::auth::AuthCredentialsStoreMode;
use diapason_config::models::{ModelCatalogueEntry, ModelPricing, Provider, ProviderModelSupport};

mod heuristics;
mod routing;

pub use heuristics::heuristic_provider_from_model;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelAvailability {
    Available,
    MissingCredential,
    ManagedAuthAvailable,
    Misconfigured,
    LocalOnly,
}

impl ModelAvailability {
    pub fn requires_api_key(&self) -> bool {
        matches!(self, Self::MissingCredential | Self::Misconfigured)
    }

    pub fn uses_managed_auth(&self) -> bool {
        matches!(self, Self::ManagedAuthAvailable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicModelMeta {
    pub display_name: String,
    pub description: Option<String>,
    pub context_window: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct DynamicModelRef<'a> {
    pub provider: Provider,
    pub model_id: &'a str,
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub provider: Provider,
    pub model_id: String,
    pub api_key_env: String,
    pub catalogue: Option<ModelCatalogueEntry>,
    pub dynamic: Option<DynamicModelMeta>,
    pub availability: ModelAvailability,
}

impl ResolvedModel {
    pub fn known_model(&self) -> bool {
        self.catalogue.is_some()
    }

    pub fn reasoning_supported(&self) -> bool {
        self.catalogue
            .map(|entry| entry.reasoning)
            .unwrap_or_else(|| self.provider.supports_reasoning_effort(&self.model_id))
    }

    pub fn service_tier_supported(&self) -> bool {
        self.provider.supports_service_tier(&self.model_id)
    }

    pub fn supports_tool_calls(&self) -> bool {
        self.catalogue.map(|entry| entry.tool_call).unwrap_or(true)
    }

    pub fn context_window(&self) -> Option<usize> {
        self.catalogue
            .map(|entry| entry.context_window)
            .filter(|value| *value > 0)
            .or_else(|| self.dynamic.as_ref().and_then(|dynamic| dynamic.context_window))
    }

    pub fn input_modalities(&self) -> &'static [&'static str] {
        self.catalogue.map(|entry| entry.input_modalities).unwrap_or(&[])
    }

    pub fn display_name(&self) -> Cow<'_, str> {
        if let Some(catalogue) = self.catalogue {
            return Cow::Borrowed(catalogue.display_name);
        }
        if let Some(dynamic) = &self.dynamic {
            return Cow::Borrowed(dynamic.display_name.as_str());
        }
        Cow::Borrowed(self.model_id.as_str())
    }

    pub fn description(&self) -> Option<Cow<'_, str>> {
        if let Some(catalogue) = self.catalogue {
            return (!catalogue.description.is_empty()).then_some(Cow::Borrowed(catalogue.description));
        }
        self.dynamic.as_ref().and_then(|dynamic| {
            dynamic
                .description
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(Cow::Borrowed)
        })
    }

    pub fn pricing(&self) -> Option<ModelPricing> {
        self.catalogue.map(|entry| entry.pricing).filter(|pricing| {
            pricing.input.is_some()
                || pricing.output.is_some()
                || pricing.cache_read.is_some()
                || pricing.cache_write.is_some()
        })
    }

    pub fn env_key(&self) -> String {
        self.api_key_env.clone()
    }
}

pub struct ModelResolver;

#[cfg(test)]
#[path = "model_resolver/availability_tests.rs"]
mod availability_tests;

#[cfg(test)]
#[path = "model_resolver/catalogue_tests.rs"]
mod catalogue_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolver_prefers_catalogue_match_over_heuristic() {
        let resolved = ModelResolver::resolve(None, "gpt-5.6-sol", &[], None).expect("model");

        assert_eq!(resolved.provider, Provider::OpenAI);
        assert!(resolved.known_model());
        assert_eq!(resolved.display_name(), "GPT-5.6 Sol");
    }

    #[test]
    fn resolver_disambiguates_shared_openai_opencode_go_slug() {
        let bare = ModelResolver::resolve(None, "gpt-5.6-luna", &[], None).expect("bare model");
        assert_eq!(bare.provider, Provider::OpenAI);
        assert!(bare.known_model());
        assert_eq!(bare.display_name(), "GPT-5.6 Luna");

        let go = ModelResolver::resolve(None, "opencode-go/gpt-5.6-luna", &[], None).expect("opencode go");
        assert_eq!(go.provider, Provider::OpenCodeGo);
        assert!(go.known_model());
        assert_eq!(go.display_name(), "GPT-5.6 Luna (OpenCode Go)");
    }

    #[test]
    fn resolver_routes_opencode_zen_prefix_to_provider() {
        let zen = ModelResolver::resolve(None, "opencode/gpt-5.6-luna", &[], None).expect("opencode zen");

        assert_eq!(zen.provider, Provider::OpenCodeZen);
        assert_eq!(zen.model_id, "opencode/gpt-5.6-luna");
    }

    #[test]
    fn resolver_routes_nvidia_namespace_to_nvidia_provider() {
        let resolved = ModelResolver::resolve(None, "nvidia/nemotron-3-ultra-550b-a55b", &[], None).expect("model");

        assert_eq!(resolved.provider, Provider::NVIDIA);
        assert!(resolved.known_model());
    }

    #[test]
    fn resolver_uses_explicit_merge_gateway_provider_for_arbitrary_route() {
        let resolved =
            ModelResolver::resolve(Some("merge-gateway"), "deepseek/deepseek-v4-pro", &[], None).expect("route");

        assert_eq!(resolved.provider, Provider::MergeGateway);
        assert_eq!(resolved.model_id, "deepseek/deepseek-v4-pro");
        assert!(!resolved.known_model());
    }

    #[test]
    fn resolver_advertises_reasoning_only_for_known_merge_reasoning_routes() {
        let reasoning =
            ModelResolver::resolve(Some("merge-gateway"), "openai/gpt-5.5", &[], None).expect("Merge route");
        assert!(reasoning.known_model());
        assert!(reasoning.reasoning_supported());

        let routing = ModelResolver::resolve(Some("merge-gateway"), "default_routing", &[], None).expect("Merge route");
        assert!(routing.known_model());
        assert!(!routing.reasoning_supported());
    }

    #[test]
    fn resolver_keeps_official_meta_and_openrouter_meta_models_distinct() {
        let official = ModelResolver::resolve(None, "muse-spark-1.2", &[], None).expect("official Meta model");
        assert_eq!(official.provider, Provider::Meta);
        assert!(official.known_model());

        let marketplace = ModelResolver::resolve(None, "meta/muse-spark-1.2", &[], None).expect("OpenRouter model");
        assert_eq!(marketplace.provider, Provider::OpenRouter);
        assert!(marketplace.known_model());
    }

    #[test]
    fn resolver_uses_provider_override_for_dynamic_model() {
        let dynamic_models = [DynamicModelRef {
            provider: Provider::Ollama,
            model_id: "custom-local-model",
        }];
        let resolved = ModelResolver::resolve(
            Some("ollama"),
            "custom-local-model",
            &dynamic_models,
            Some(DynamicModelMeta {
                display_name: "Custom Local Model".to_string(),
                description: Some("dynamic".to_string()),
                context_window: Some(32_000),
            }),
        )
        .expect("resolved model");

        assert_eq!(resolved.provider, Provider::Ollama);
        assert!(!resolved.known_model());
        assert_eq!(resolved.context_window(), Some(32_000));
    }

    #[test]
    fn resolver_carries_provider_api_key_override() {
        let resolved = ModelResolver::resolve_with_mode_and_api_key_env(
            Some("openai"),
            "gpt-5.6-sol",
            &[],
            None,
            Some("CORPORATE_OPENAI_KEY"),
            AuthCredentialsStoreMode::File,
        )
        .expect("model");

        assert_eq!(resolved.api_key_env, "CORPORATE_OPENAI_KEY");
        assert_eq!(resolved.env_key(), "CORPORATE_OPENAI_KEY");
    }

    #[test]
    fn estimate_cost_uses_usage_totals() {
        let pricing = ModelPricing {
            input: Some(0.001),
            output: Some(0.002),
            cache_read: Some(0.0001),
            cache_write: Some(0.0002),
        };
        let usage = Usage {
            prompt_tokens: 100,
            completion_tokens: 50,
            reasoning_output_tokens: None,
            total_tokens: 150,
            cached_prompt_tokens: Some(20),
            cache_creation_tokens: Some(10),
            cache_read_tokens: None,
            iterations: None,
        };

        let total = ModelResolver::estimate_cost(pricing, &usage).expect("cost");
        assert!(total > 0.0);
    }
}
