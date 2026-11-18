//! Routing of configured and dynamic model identifiers to providers.
//!
//! Resolution prefers an explicit provider override, then a typed model
//! identifier, the generated catalogue, the caller's dynamic model list, and
//! finally identifier-shape heuristics.

use std::str::FromStr;

use crate::provider::Usage;
use diapason_config::auth::AuthCredentialsStoreMode;
use diapason_config::models::{ModelCatalogueEntry, ModelId, ModelPricing, Provider, model_catalogue_entry};

use super::heuristics::{
    find_catalogue_provider, find_dynamic_provider, has_dynamic_model, heuristic_provider_from_model,
    local_model_requires_remote_auth, parse_provider_override, resolved_api_key_env,
};
use super::{DynamicModelMeta, DynamicModelRef, ModelAvailability, ModelResolver, ResolvedModel};

impl ModelResolver {
    pub fn resolve(
        provider_override: Option<&str>,
        model: &str,
        dynamic_models: &[DynamicModelRef<'_>],
        dynamic_meta: Option<DynamicModelMeta>,
    ) -> Option<ResolvedModel> {
        Self::resolve_with_mode(
            provider_override,
            model,
            dynamic_models,
            dynamic_meta,
            AuthCredentialsStoreMode::default(),
        )
    }

    /// Resolve a model using the caller's configured credential backend.
    ///
    /// Keeping the storage mode explicit at this boundary prevents model
    /// availability from disagreeing with runtime authentication when a
    /// workspace overrides the platform default.
    pub fn resolve_with_mode(
        provider_override: Option<&str>,
        model: &str,
        dynamic_models: &[DynamicModelRef<'_>],
        dynamic_meta: Option<DynamicModelMeta>,
        storage_mode: AuthCredentialsStoreMode,
    ) -> Option<ResolvedModel> {
        Self::resolve_with_mode_and_api_key_env(
            provider_override,
            model,
            dynamic_models,
            dynamic_meta,
            None,
            storage_mode,
        )
    }

    /// Resolve a model while carrying an optional provider-specific API-key
    /// environment override through availability and picker metadata.
    pub fn resolve_with_mode_and_api_key_env(
        provider_override: Option<&str>,
        model: &str,
        dynamic_models: &[DynamicModelRef<'_>],
        dynamic_meta: Option<DynamicModelMeta>,
        api_key_env: Option<&str>,
        storage_mode: AuthCredentialsStoreMode,
    ) -> Option<ResolvedModel> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }

        if let Some(provider) = provider_override.and_then(parse_provider_override) {
            return Some(Self::resolve_for_provider(
                provider,
                model,
                dynamic_models,
                dynamic_meta,
                api_key_env,
                storage_mode,
            ));
        }

        if let Ok(model_id) = ModelId::from_str(model) {
            return Some(Self::resolve_for_model_id(
                model,
                model_id,
                dynamic_models,
                dynamic_meta,
                api_key_env,
                storage_mode,
            ));
        }

        if let Some((provider, entry)) = find_catalogue_provider(model) {
            return Some(ResolvedModel {
                provider,
                model_id: model.to_string(),
                api_key_env: resolved_api_key_env(provider, api_key_env),
                catalogue: Some(entry),
                dynamic: dynamic_meta,
                availability: Self::availability_with_key(provider, model, api_key_env, storage_mode),
            });
        }

        if let Some(provider) = find_dynamic_provider(model, dynamic_models) {
            return Some(Self::resolve_for_provider(
                provider,
                model,
                dynamic_models,
                dynamic_meta,
                api_key_env,
                storage_mode,
            ));
        }

        let provider = heuristic_provider_from_model(model)?;
        Some(Self::resolve_for_provider(provider, model, dynamic_models, dynamic_meta, api_key_env, storage_mode))
    }

    /// Look up a provider's compiled catalogue entry without resolving credentials.
    ///
    /// [`Self::resolve`] also reports availability, which reads environment
    /// variables, the OAuth credential store, and secure storage. A caller that
    /// only needs static metadata - a context window or pricing - uses this
    /// instead, so its answer cannot depend on whether a credential happens to
    /// be present, and it performs no I/O.
    pub fn catalogue_entry(provider: &str, model: &str) -> Option<ModelCatalogueEntry> {
        let provider = parse_provider_override(provider)?;
        // Match [`Self::resolve`], which trims the identifier before routing,
        // so a whitespace-padded spelling keeps its context window and
        // pricing instead of missing the exact-match catalogue lookup.
        model_catalogue_entry(provider.as_ref(), model.trim())
    }

    pub fn resolve_provider(
        provider_override: Option<&str>,
        model: &str,
        dynamic_models: &[DynamicModelRef<'_>],
    ) -> Option<Provider> {
        Self::resolve(provider_override, model, dynamic_models, None).map(|resolved| resolved.provider)
    }

    pub fn availability(provider: Provider, model: &str) -> ModelAvailability {
        Self::availability_with_mode(provider, model, AuthCredentialsStoreMode::default())
    }

    /// Determine model availability using an explicit credential backend.
    pub fn availability_with_mode(
        provider: Provider,
        model: &str,
        storage_mode: AuthCredentialsStoreMode,
    ) -> ModelAvailability {
        Self::availability_with_key(provider, model, None, storage_mode)
    }

    /// Determine availability using a provider-specific credential key name.
    pub fn availability_with_key(
        provider: Provider,
        model: &str,
        api_key_env: Option<&str>,
        storage_mode: AuthCredentialsStoreMode,
    ) -> ModelAvailability {
        if provider.is_local() && !local_model_requires_remote_auth(provider, model) {
            return ModelAvailability::LocalOnly;
        }

        if provider.uses_managed_auth() {
            return ModelAvailability::ManagedAuthAvailable;
        }

        let env_key = resolved_api_key_env(provider, api_key_env);

        if env_key.trim().is_empty() {
            return ModelAvailability::ManagedAuthAvailable;
        }

        match diapason_config::api_keys::resolve_credential_with_mode(provider.as_ref(), &env_key, None, storage_mode) {
            Ok(Some(resolved)) => {
                if matches!(resolved.source, diapason_config::api_keys::CredentialSource::OAuth) {
                    return ModelAvailability::ManagedAuthAvailable;
                }
                if resolved.secret.is_some() {
                    return ModelAvailability::Available;
                }
            }
            Ok(None) => {}
            Err(_) => return ModelAvailability::Misconfigured,
        }

        if std::env::var(&env_key).is_ok() {
            return ModelAvailability::Misconfigured;
        }

        ModelAvailability::MissingCredential
    }

    pub(super) fn estimate_cost(pricing: ModelPricing, usage: &Usage) -> Option<f64> {
        let input_cost = pricing.input?;
        let output_cost = pricing.output?;

        let mut total = (usage.prompt_tokens as f64 * input_cost) + (usage.completion_tokens as f64 * output_cost);

        if let Some(cache_read_cost) = pricing.cache_read {
            total += usage.cache_read_tokens_or_fallback() as f64 * cache_read_cost;
        }

        if let Some(cache_write_cost) = pricing.cache_write {
            total += usage.cache_creation_tokens_or_zero() as f64 * cache_write_cost;
        }

        Some(total)
    }

    fn resolve_for_provider(
        provider: Provider,
        model: &str,
        dynamic_models: &[DynamicModelRef<'_>],
        dynamic_meta: Option<DynamicModelMeta>,
        api_key_env: Option<&str>,
        storage_mode: AuthCredentialsStoreMode,
    ) -> ResolvedModel {
        let catalogue = model_catalogue_entry(provider.as_ref(), model);
        let dynamic = if catalogue.is_some() || !has_dynamic_model(provider, model, dynamic_models) {
            None
        } else {
            dynamic_meta.or_else(|| {
                Some(DynamicModelMeta {
                    display_name: model.to_string(),
                    description: None,
                    context_window: None,
                })
            })
        };

        ResolvedModel {
            provider,
            model_id: model.to_string(),
            api_key_env: resolved_api_key_env(provider, api_key_env),
            catalogue,
            dynamic,
            availability: Self::availability_with_key(provider, model, api_key_env, storage_mode),
        }
    }

    fn resolve_for_model_id(
        requested_model: &str,
        model_id: ModelId,
        dynamic_models: &[DynamicModelRef<'_>],
        dynamic_meta: Option<DynamicModelMeta>,
        api_key_env: Option<&str>,
        storage_mode: AuthCredentialsStoreMode,
    ) -> ResolvedModel {
        let provider = model_id.provider();
        let catalogue = model_catalogue_entry(provider.as_ref(), &model_id.as_str());
        let dynamic = if catalogue.is_some() || !has_dynamic_model(provider, requested_model, dynamic_models) {
            None
        } else {
            dynamic_meta.or_else(|| {
                Some(DynamicModelMeta {
                    display_name: requested_model.to_string(),
                    description: None,
                    context_window: None,
                })
            })
        };

        ResolvedModel {
            provider,
            model_id: requested_model.to_string(),
            api_key_env: resolved_api_key_env(provider, api_key_env),
            catalogue,
            dynamic,
            availability: Self::availability_with_key(provider, requested_model, api_key_env, storage_mode),
        }
    }
}
