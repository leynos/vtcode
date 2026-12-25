//! Loading of the global configuration: the system and user layers only.

use super::{ConfigManager, push_unique_layer_source};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::defaults::{self, ConfigDefaultsProvider};
use crate::loader::config::DiapasonConfig;
use crate::loader::layers::{ConfigLayerSource, ConfigLayerStack};

impl ConfigManager {
    /// Load only the system and user configuration layers.
    ///
    /// This is used by global configuration commands that must honour legacy
    /// and XDG search precedence without accidentally importing the current
    /// workspace's `config.toml`. The layers come from the installed
    /// [`ConfigDefaultsProvider`]; see [`Self::load_global_with_defaults`].
    pub fn load_global() -> Result<Self> {
        Self::load_global_with_defaults(defaults::current_config_defaults().as_ref())
    }

    /// Load only the system and user configuration layers named by `defaults_provider`.
    ///
    /// Behaves like [`Self::load_global`], but takes every path from the supplied
    /// provider instead of the installed one. Callers that must read and write the
    /// same user configuration file pass one provider to both operations.
    ///
    /// # Errors
    /// Returns an error when the provider cannot resolve its layer paths, or when
    /// an enabled layer fails to load or validate.
    pub fn load_global_with_defaults(defaults_provider: &dyn ConfigDefaultsProvider) -> Result<Self> {
        let config_file_name = defaults_provider.config_file_name().to_string();
        let canonical_user_config_path = defaults_provider.canonical_user_config_path(&config_file_name)?;
        let mut tracked_user_config_paths = defaults_provider.home_config_paths(&config_file_name);
        if let Some(path) = &canonical_user_config_path
            && !tracked_user_config_paths.iter().any(|existing| existing == path)
        {
            tracked_user_config_paths.push(path.clone());
        }

        let layer_stack = Self::global_layer_stack(defaults_provider, &config_file_name, &tracked_user_config_paths)?;

        if let Some((layer, error)) = layer_stack.first_layer_error() {
            bail!("Configuration layer '{}' failed to load: {}", layer.source.label(), error.message);
        }

        let (config, config_path) = if layer_stack.layers().is_empty() {
            let config = DiapasonConfig::default();
            config.validate().context("Default configuration failed validation")?;
            (config, None)
        } else {
            let (effective_toml, origins) = layer_stack.effective_config_with_origins();
            let mut config: DiapasonConfig = effective_toml
                .try_into()
                .context("Failed to deserialize effective global configuration")?;
            Self::validate_restricted_agent_fields(&layer_stack, &origins)?;
            Self::validate_provider_security_fields(&layer_stack, &origins, &config, false)?;
            config.validate().context("Global configuration failed validation")?;
            config.workspace_lifecycle_hooks =
                Some(Self::collect_workspace_lifecycle_hooks(&layer_stack, &config.hooks));
            let config_path = layer_stack
                .layers()
                .iter()
                .rev()
                .find(|layer| layer.is_enabled())
                .and_then(|layer| match &layer.source {
                    ConfigLayerSource::System { file } | ConfigLayerSource::User { file } => Some(file.clone()),
                    _ => None,
                });
            (config, config_path)
        };

        Ok(Self {
            config,
            config_path,
            canonical_user_config_path,
            tracked_user_config_paths,
            write_global_config_to_canonical: false,
            explicit_config_is_trusted: false,
            workspace_root: None,
            config_file_name,
            layer_stack,
            phase_timing: None,
        })
    }

    /// Loads the system layers, then the user layers, skipping absent files.
    fn global_layer_stack(
        defaults_provider: &dyn ConfigDefaultsProvider,
        config_file_name: &str,
        user_config_paths: &[PathBuf],
    ) -> Result<ConfigLayerStack> {
        let mut layer_sources = Vec::new();
        for system_config_path in defaults_provider.system_config_paths(config_file_name)? {
            push_unique_layer_source(&mut layer_sources, ConfigLayerSource::System { file: system_config_path });
        }
        for home_config_path in user_config_paths {
            push_unique_layer_source(&mut layer_sources, ConfigLayerSource::User { file: home_config_path.clone() });
        }

        let mut layer_stack = ConfigLayerStack::default();
        for source in layer_sources {
            if let Some(layer) = Self::load_optional_layer(source) {
                layer_stack.push(layer);
            }
        }
        Ok(layer_stack)
    }
}
