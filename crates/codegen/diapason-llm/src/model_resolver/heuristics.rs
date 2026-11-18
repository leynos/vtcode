//! Parsing and provider-routing heuristics for model resolution.
//!
//! These free functions interpret provider overrides and model identifiers,
//! search the generated catalogue and the caller's dynamic model list, and
//! fall back to identifier shape when nothing else matches.

use std::str::FromStr;

use diapason_config::api_keys::api_key_env_var;
use diapason_config::models::{ModelCatalogueEntry, Provider, catalogue_provider_keys, model_catalogue_entry};

use super::DynamicModelRef;

pub(super) fn parse_provider_override(value: &str) -> Option<Provider> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Provider::from_str(trimmed).ok()
    }
}

/// Finds the provider for a model by searching the generated catalogue and
/// selecting the highest-precedence match. Returns `None` when no catalogue
/// provider lists the model.
pub(super) fn find_catalogue_provider(model: &str) -> Option<(Provider, ModelCatalogueEntry)> {
    let mut matches: Vec<(Provider, ModelCatalogueEntry)> = catalogue_provider_keys()
        .iter()
        .filter_map(|provider_key| {
            let provider = Provider::from_str(provider_key).ok()?;
            model_catalogue_entry(provider_key, model).map(|entry| (provider, entry))
        })
        .collect();
    matches.sort_by_key(|(provider, _)| provider_precedence(*provider));
    matches.into_iter().next()
}

pub(super) fn find_dynamic_provider(model: &str, dynamic_models: &[DynamicModelRef<'_>]) -> Option<Provider> {
    let mut matches = dynamic_models
        .iter()
        .filter(|candidate| candidate.model_id.eq_ignore_ascii_case(model))
        .map(|candidate| candidate.provider);
    let first = matches.next()?;
    if matches.all(|provider| provider == first) {
        Some(first)
    } else {
        None
    }
}

pub(super) fn has_dynamic_model(provider: Provider, model: &str, dynamic_models: &[DynamicModelRef<'_>]) -> bool {
    dynamic_models
        .iter()
        .any(|candidate| candidate.provider == provider && candidate.model_id.eq_ignore_ascii_case(model))
}

fn provider_precedence(provider: Provider) -> usize {
    match provider {
        Provider::OpenAI => 0,
        Provider::Anthropic => 1,
        Provider::Gemini => 2,
        Provider::DeepSeek => 3,
        Provider::ZAI => 4,
        Provider::Minimax => 5,
        Provider::Mistral => 6,
        Provider::Moonshot => 7,
        Provider::Meta => 8,
        Provider::OpenRouter => 9,
        Provider::HuggingFace => 10,
        Provider::Copilot => 11,
        Provider::Ollama => 12,
        Provider::OllamaCloud => 13,
        Provider::LmStudio => 14,
        Provider::LlamaCpp => 15,
        Provider::OpenCodeZen => 16,
        Provider::OpenCodeGo => 17,
        Provider::MiMo => 18,
        Provider::Qwen => 19,
        Provider::StepFun => 20,
        Provider::Evolink => 21,
        Provider::Poolside => 22,
        Provider::XAI => 23,
        Provider::NVIDIA => 24,
        Provider::MergeGateway => 25,
    }
}

pub(super) fn local_model_requires_remote_auth(provider: Provider, model: &str) -> bool {
    provider == Provider::OllamaCloud
        || (provider == Provider::Ollama && (model.contains(":cloud") || model.contains("-cloud")))
}

pub(super) fn resolved_api_key_env(provider: Provider, api_key_env: Option<&str>) -> String {
    api_key_env
        .map(str::trim)
        .filter(|env_key| !env_key.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| api_key_env_var(provider.as_ref()))
}

pub fn heuristic_provider_from_model(model: &str) -> Option<Provider> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.contains(':') && !trimmed.contains('/') && !trimmed.contains('@') {
        return Some(Provider::Ollama);
    }

    let model = trimmed.to_ascii_lowercase();
    if model.starts_with("muse-spark-") {
        Some(Provider::Meta)
    } else if model.starts_with("gpt-oss-")
        || model.starts_with("gpt-")
        || model.starts_with("o1")
        || model.starts_with("o3")
        || model.starts_with("o4")
        || model.starts_with("codex")
    {
        Some(Provider::OpenAI)
    } else if model == "copilot" || model.starts_with("copilot-") {
        Some(Provider::Copilot)
    } else if model.starts_with("claude-") {
        Some(Provider::Anthropic)
    } else if model.starts_with("deepseek-") {
        Some(Provider::DeepSeek)
    } else if model.starts_with("mistral-") || model.starts_with("ministral-") || model.starts_with("codestral-") {
        Some(Provider::Mistral)
    } else if model.contains("gemini") || model.starts_with("palm") {
        Some(Provider::Gemini)
    } else if model.starts_with("glm-") {
        Some(Provider::ZAI)
    } else if model.starts_with("lmstudio-community/") {
        Some(Provider::LmStudio)
    } else if model.starts_with("mimo-") {
        Some(Provider::MiMo)
    } else if model.starts_with("qwen3.") || model.starts_with("qwen-") {
        Some(Provider::Qwen)
    } else if model.starts_with("step-") {
        Some(Provider::StepFun)
    } else if model.starts_with("moonshot-") || model.starts_with("kimi-") {
        Some(Provider::Moonshot)
    } else if model.starts_with("opencode/") || model.starts_with("opencode-zen/") {
        Some(Provider::OpenCodeZen)
    } else if model.starts_with("opencode-go/") {
        Some(Provider::OpenCodeGo)
    } else if model.starts_with("poolside/") {
        Some(Provider::Poolside)
    } else if model.starts_with("nvidia/") {
        Some(Provider::NVIDIA)
    } else if model.starts_with("deepseek-ai/")
        || model.starts_with("openai/gpt-oss-")
        || model.starts_with("zai-org/")
        || model.starts_with("moonshotai/")
        || model.starts_with("minimaxai/")
    {
        Some(Provider::HuggingFace)
    } else if model.starts_with("mixtral-")
        || model.starts_with("qwen-")
        || model.starts_with("meta-")
        || model.starts_with("llama-")
        || model.starts_with("command-")
        || model.contains('/')
        || model.contains('@')
    {
        Some(Provider::OpenRouter)
    } else {
        None
    }
}
