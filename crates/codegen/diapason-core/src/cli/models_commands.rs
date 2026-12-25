//! Model management command handlers with concise, actionable output

use super::args::{Cli, ModelCommands};
use crate::config::models::supported_models_for_provider;
use crate::llm::factory::{ProviderConfig, create_provider_with_config, get_factory};
use crate::utils::colours::{bold, cyan, dimmed, green, red, underline, yellow};
use crate::utils::dot_config::{DotConfig, DotManager};
use anyhow::{Result, anyhow};

/// Handle model management commands with concise output
pub async fn handle_models_command(cli: &Cli, command: &ModelCommands, store: &DotManager) -> Result<()> {
    match command {
        ModelCommands::List => handle_list_models(cli, store).await,
        ModelCommands::SetProvider { provider } => handle_set_provider(cli, provider, store).await,
        ModelCommands::SetModel { model } => handle_set_model(cli, model, store).await,
        ModelCommands::Config { provider, api_key, base_url, model } => {
            let overrides = ProviderOverrides {
                api_key: api_key.as_deref(),
                base_url: base_url.as_deref(),
                model: model.as_deref(),
            };
            handle_config_provider(provider, overrides, store).await
        }
        ModelCommands::Test { provider } => handle_test_provider(cli, provider, store).await,
        ModelCommands::Compare => handle_compare_models(cli).await,
        ModelCommands::Info { model } => handle_model_info(cli, model).await,
    }
}

/// Display available providers and models with status
async fn handle_list_models(_cli: &Cli, store: &DotManager) -> Result<()> {
    println!("{}", underline(&bold("Available Providers & Models")));
    println!();
    println!("{}", dimmed("Loading available providers and models..."));

    let config = store.load_config().await.unwrap_or_default();
    let factory = {
        let guard = get_factory()
            .lock()
            .map_err(|err| anyhow!("LLM factory lock poisoned while listing providers: {err}"))?;
        guard.list_providers()
    }; // Lock is released here when guard goes out of scope
    let providers = factory;

    for provider_name in &providers {
        let is_current = config.preferences.default_provider == *provider_name;
        let status = if is_current { "✦" } else { "  " };
        let provider_display = format!("{}{}", status, provider_name.to_uppercase());

        let coloured_provider = if is_current {
            green(&bold(&provider_display))
        } else {
            bold(&provider_display)
        };
        println!("{coloured_provider}");

        if let Some(models) = supported_models_for_provider(provider_name) {
            let current_model = &config.preferences.default_model;

            for model in models.iter().take(3) {
                let is_current_model = current_model == model;
                let model_status = if is_current_model { "*" } else { "  " };
                let coloured_model = if is_current_model {
                    cyan(&bold(model))
                } else {
                    cyan(model)
                };
                println!("  {model_status}{coloured_model}");
            }
            if models.len() > 3 {
                println!("  {} +{} more models", dimmed("..."), models.len() - 3);
            }
        } else {
            println!("  {}", yellow("・  Setup required"));
        }

        let configured = is_provider_configured(&config, provider_name);
        let config_status = if configured {
            green("✓ Configured")
        } else {
            yellow("・  Not configured")
        };
        println!("  {config_status}");
        println!();
    }

    println!("{}", underline(&bold("・ Current Config")));
    println!("Provider: {}", cyan(&config.preferences.default_provider));
    println!("Model: {}", cyan(&config.preferences.default_model));

    Ok(())
}

/// Check if provider is configured
fn is_provider_configured(config: &DotConfig, provider: &str) -> bool {
    let (provider_config, default_enabled) = match provider {
        "openai" => (config.providers.openai.as_ref(), false),
        "anthropic" => (config.providers.anthropic.as_ref(), false),
        "gemini" => (config.providers.gemini.as_ref(), false),
        "deepseek" => (config.providers.deepseek.as_ref(), false),
        "meta" => (config.providers.meta.as_ref(), false),
        "openrouter" => (config.providers.openrouter.as_ref(), false),
        "ollama" => (config.providers.ollama.as_ref(), true),
        "lmstudio" => (config.providers.lmstudio.as_ref(), true),
        "llamacpp" => (config.providers.llamacpp.as_ref(), true),
        "stepfun" => (config.providers.stepfun.as_ref(), false),
        "evolink" => (config.providers.evolink.as_ref(), false),
        "merge-gateway" => (config.providers.merge_gateway.as_ref(), false),
        _ => return false,
    };
    provider_config.map(|p| p.enabled).unwrap_or(default_enabled)
}

/// Set default provider
async fn handle_set_provider(_cli: &Cli, provider: &str, store: &DotManager) -> Result<()> {
    let available = {
        let factory = get_factory()
            .lock()
            .map_err(|err| anyhow!("LLM factory lock poisoned while setting provider: {err}"))?;
        factory.list_providers()
    }; // Lock is released here when factory guard goes out of scope

    if !available.iter().any(|p| p == provider) {
        return Err(anyhow!("Unknown provider '{}'. Available: {}", provider, available.join(", ")));
    }

    store
        .update_config(|config| {
            config.preferences.default_provider = provider.to_string();
        })
        .await?;

    println!("{} Provider set to: {}", green("✓"), green(&bold(provider)));
    println!(
        "{} Configure: {}",
        cyan("・"),
        dimmed(&format!("diapason models config {provider} --api-key YOUR_KEY"))
    );

    Ok(())
}

/// Set default model
async fn handle_set_model(_cli: &Cli, model: &str, store: &DotManager) -> Result<()> {
    store
        .update_config(|config| {
            config.preferences.default_model = model.to_string();
        })
        .await?;

    println!("{} Model set to: {}", green("✓"), green(&bold(model)));
    Ok(())
}

/// The provider settings that `models config` was asked to change.
struct ProviderOverrides<'a> {
    api_key: Option<&'a str>,
    base_url: Option<&'a str>,
    model: Option<&'a str>,
}

/// Configure provider settings
async fn handle_config_provider(provider: &str, overrides: ProviderOverrides<'_>, store: &DotManager) -> Result<()> {
    let mut config = store.load_config().await?;

    match provider {
        "openai" | "anthropic" | "gemini" | "deepseek" | "meta" | "openrouter" | "ollama" | "lmstudio" | "llamacpp"
        | "stepfun" | "evolink" | "merge-gateway" => {
            let ProviderOverrides { api_key, base_url, model } = overrides;
            configure_standard_provider(&mut config, provider, api_key, base_url, model)?;
        }
        _ => return Err(anyhow!("Unsupported provider: {provider}")),
    }

    store.save_config(&config).await?;

    Ok(())
}

/// Configure standard providers
fn configure_standard_provider(
    config: &mut DotConfig,
    provider: &str,
    api_key: Option<&str>,
    base_url: Option<&str>,
    model: Option<&str>,
) -> Result<()> {
    // Helper macro to reduce boilerplate
    macro_rules! get_provider_config {
        ($field:ident) => {
            config.providers.$field.get_or_insert_with(Default::default)
        };
    }

    let provider_config = match provider {
        "openai" => get_provider_config!(openai),
        "anthropic" => get_provider_config!(anthropic),
        "gemini" => get_provider_config!(gemini),
        "deepseek" => get_provider_config!(deepseek),
        "meta" => get_provider_config!(meta),
        "openrouter" => get_provider_config!(openrouter),
        "ollama" => get_provider_config!(ollama),
        "lmstudio" => get_provider_config!(lmstudio),
        "llamacpp" => get_provider_config!(llamacpp),
        "minimax" => get_provider_config!(anthropic), // Note: maps to anthropic
        "stepfun" => get_provider_config!(stepfun),
        "evolink" => get_provider_config!(evolink),
        "merge-gateway" => get_provider_config!(merge_gateway),
        _ => return Err(anyhow!("Unknown provider: {provider}")),
    };

    if let Some(key) = api_key {
        provider_config.api_key = Some(key.to_owned());
    }
    if let Some(url) = base_url {
        provider_config.base_url = Some(url.to_owned());
    }
    if let Some(m) = model {
        provider_config.model = Some(m.to_owned());
    }

    // Local providers are enabled by default; others require an API key
    provider_config.enabled = matches!(provider, "ollama" | "lmstudio" | "llamacpp")
        || api_key.is_some()
        || provider_config.api_key.is_some();

    Ok(())
}

/// Test provider connectivity
async fn handle_test_provider(_cli: &Cli, provider: &str, store: &DotManager) -> Result<()> {
    println!("{} Testing {}...", cyan("・"), bold(provider));

    let config = store.load_config().await?;
    let (api_key, base_url, model) = get_provider_credentials(&config, provider)?;

    let provider_instance = create_provider_with_config(
        provider,
        ProviderConfig {
            api_key,
            openai_chatgpt_auth: None,
            copilot_auth: None,
            base_url,
            model: model.clone(),
            prompt_cache: None,
            timeouts: None,
            openai: None,
            anthropic: None,
            model_behaviour: None,
            workspace_root: None,
        },
    )?;

    let test_request = crate::llm::provider::LLMRequest {
        messages: std::sync::Arc::new(vec![crate::llm::provider::Message::user("test".to_owned())]),
        model: model.clone().unwrap_or_else(|| "test".to_owned()),
        max_tokens: Some(10),
        temperature: Some(0.0),
        ..Default::default()
    };

    match provider_instance.generate(test_request).await {
        Ok(response) => {
            let content = response.content.unwrap_or_default();
            if content.to_lowercase().contains("ok") {
                println!("{} {} test successful!", green("✓"), green(&bold(provider)));
            } else {
                println!("{} {} responded unexpectedly", yellow("・"), yellow(&bold(provider)));
            }
        }
        Err(e) => {
            println!("{} {} test failed: {}", red("✦"), red(&bold(provider)), e);
        }
    }

    Ok(())
}

/// Get provider credentials
fn get_provider_credentials(
    config: &DotConfig,
    provider: &str,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let provider_config = match provider {
        "openai" => config.providers.openai.as_ref(),
        "anthropic" => config.providers.anthropic.as_ref(),
        "gemini" => config.providers.gemini.as_ref(),
        "deepseek" => config.providers.deepseek.as_ref(),
        "meta" => config.providers.meta.as_ref(),
        "openrouter" => config.providers.openrouter.as_ref(),
        "ollama" => config.providers.ollama.as_ref(),
        "lmstudio" => config.providers.lmstudio.as_ref(),
        "llamacpp" => config.providers.llamacpp.as_ref(),
        "stepfun" => config.providers.stepfun.as_ref(),
        "evolink" => config.providers.evolink.as_ref(),
        "merge-gateway" => config.providers.merge_gateway.as_ref(),
        _ => return Err(anyhow!("Unknown provider: {provider}")),
    };

    Ok(provider_config
        .map(|c| (c.api_key.clone(), c.base_url.clone(), c.model.clone()))
        .unwrap_or((None, None, None)))
}

/// Compare model performance (placeholder)
async fn handle_compare_models(_cli: &Cli) -> Result<()> {
    println!("{}", underline(&bold("✦ Model Performance Comparison")));
    println!();
    println!("{} Coming soon! Will compare:", yellow("✦"));
    println!("• Response times • Token usage • Cost • Quality");
    println!();
    println!("{} Use 'diapason models list' for available models", cyan("・"));

    Ok(())
}

/// Show model information
async fn handle_model_info(_cli: &Cli, model: &str) -> Result<()> {
    let resolved = crate::llm::ModelResolver::resolve(None, model, &[], None);
    println!("{} Model Info: {}", cyan("・"), underline(&bold(model)));
    println!();

    println!("Model: {}", cyan(model));
    if let Some(resolved) = resolved {
        println!("Provider: {}", resolved.provider.label());
        if let Some(context_window) = resolved.context_window() {
            println!("Context: {context_window}");
        }
        println!(
            "Reasoning: {}",
            if resolved.reasoning_supported() {
                green("Yes")
            } else {
                yellow("No")
            }
        );
        println!(
            "Tools: {}",
            if resolved.supports_tool_calls() {
                green("Yes")
            } else {
                yellow("No")
            }
        );
        println!("Availability: {}", model_availability_label(&resolved.availability));
    } else {
        println!("Provider: {}", infer_provider_from_model(model));
        println!("Availability: {}", yellow("Unknown"));
    }
    println!();
    println!("{} Check docs/models.json for specs", cyan("・"));

    Ok(())
}

/// Infer provider from model name
fn infer_provider_from_model(model: &str) -> &'static str {
    crate::llm::factory::infer_provider(None, model)
        .map(|provider| provider.label())
        .unwrap_or("Unknown")
}

fn model_availability_label(availability: &crate::llm::ModelAvailability) -> &'static str {
    match availability {
        crate::llm::ModelAvailability::Available => "Available",
        crate::llm::ModelAvailability::MissingCredential => "Missing credential",
        crate::llm::ModelAvailability::ManagedAuthAvailable => "Managed auth",
        crate::llm::ModelAvailability::Misconfigured => "Misconfigured",
        crate::llm::ModelAvailability::LocalOnly => "Local only",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_model_commands_configure_merge_gateway() {
        let mut config = DotConfig::default();

        configure_standard_provider(
            &mut config,
            "merge-gateway",
            Some("merge-key"),
            Some("https://merge-proxy.example/v1/openai"),
            Some("default_routing"),
        )
        .expect("Merge Gateway should be accepted by model configuration");

        let provider = config.providers.merge_gateway.as_ref().expect("Merge Gateway config");
        assert!(provider.enabled);
        assert_eq!(provider.api_key.as_deref(), Some("merge-key"));
        assert_eq!(provider.base_url.as_deref(), Some("https://merge-proxy.example/v1/openai"));
        assert_eq!(provider.model.as_deref(), Some("default_routing"));
        assert_eq!(
            get_provider_credentials(&config, "merge-gateway").expect("Merge Gateway credentials"),
            (
                Some("merge-key".to_owned()),
                Some("https://merge-proxy.example/v1/openai".to_owned()),
                Some("default_routing".to_owned()),
            )
        );
        assert!(is_provider_configured(&config, "merge-gateway"));
    }
}
