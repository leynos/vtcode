//! Skill discovery and loading for the Diapason runtime.
//!
//! Walks repository, user, administrator, and bundled system skill roots,
//! deduplicates and orders the results, and resolves a requested skill to an
//! enhanced representation. Name lookups for the `cmd-analyse`/`cmd-analyze`
//! compatibility pair delegate to
//! `diapason-skills::command_skills::select_by_name_or_alias`, which ranks
//! matches by scope so the bundled canonical spelling cannot shadow a
//! higher-precedence user or repository override.
//!
//! The enhanced loader applies disabled-skill selectors from its configured
//! codex home to both discovery listings and single-skill lookups.

use crate::skills::cli_bridge::{CliToolBridge, CliToolConfig, discover_cli_tools};
use crate::skills::command_skills::{command_skill_id_alias, select_by_name_or_alias};
use crate::skills::container_validation::{
    ContainerSkillsValidator, ContainerValidationReport, ContainerValidationResult,
};
use crate::skills::discovery::{DiscoveryConfig, DiscoveryResult, SkillDiscovery};
use crate::skills::model::{SkillErrorInfo, SkillLoadOutcome, SkillMetadata, SkillScope};
use crate::skills::system::{install_system_skills, system_cache_root_dir};
use crate::skills::types::{Skill, SkillContext, SkillManifest};
use crate::tools::error_messages::skill_ops;
use anyhow::{Context, Result};
use diapason_agent_plugins::LoadedPlugin;
use diapason_commons::DiapasonPaths;
use hashbrown::{HashMap, HashSet};
use serde::Deserialize;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime};
use tracing::{error, warn};

// Config for loader
#[derive(Debug, Clone)]
pub struct SkillLoaderConfig {
    pub codex_home: PathBuf,
    pub cwd: PathBuf,
    pub project_root: Option<PathBuf>,
    pub include_bundled_system_skills: bool,
}

pub struct SkillRoot {
    pub path: PathBuf,
    pub scope: SkillScope,
    pub is_tool_root: bool,
    pub is_plugin_root: bool,
}

const LIGHTWEIGHT_SKILL_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const LIGHTWEIGHT_SKILL_CACHE_MAX_ENTRIES: usize = 32;

static LIGHTWEIGHT_SKILL_METADATA_CACHE: OnceLock<
    RwLock<HashMap<LightweightSkillCacheKey, CachedLightweightSkillOutcome>>,
> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LightweightSkillCacheKey {
    codex_home: PathBuf,
    cwd: PathBuf,
    project_root: Option<PathBuf>,
    include_bundled_system_skills: bool,
    home_dir: Option<PathBuf>,
}

impl LightweightSkillCacheKey {
    fn new(config: &SkillLoaderConfig, home_dir: Option<&Path>) -> Self {
        Self {
            codex_home: normalize_cache_path(&config.codex_home),
            cwd: normalize_cache_path(&config.cwd),
            project_root: config.project_root.as_deref().map(normalize_cache_path),
            include_bundled_system_skills: config.include_bundled_system_skills,
            home_dir: home_dir.map(normalize_cache_path),
        }
    }
}

#[derive(Clone)]
struct CachedLightweightSkillOutcome {
    outcome: SkillLoadOutcome,
    timestamp: SystemTime,
}

impl CachedLightweightSkillOutcome {
    fn is_expired(&self) -> bool {
        self.timestamp.elapsed().unwrap_or(LIGHTWEIGHT_SKILL_CACHE_TTL) > LIGHTWEIGHT_SKILL_CACHE_TTL
    }
}

fn normalize_cache_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn lightweight_skill_metadata_cache()
-> &'static RwLock<HashMap<LightweightSkillCacheKey, CachedLightweightSkillOutcome>> {
    LIGHTWEIGHT_SKILL_METADATA_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn get_cached_lightweight_skill_outcome(key: &LightweightSkillCacheKey) -> Option<SkillLoadOutcome> {
    match lightweight_skill_metadata_cache().read() {
        Ok(cache) => cache
            .get(key)
            .filter(|cached| !cached.is_expired())
            .map(|cached| cached.outcome.clone()),
        Err(_) => {
            warn!("lightweight skill metadata cache lock poisoned while reading cache");
            None
        }
    }
}

fn cache_lightweight_skill_outcome(key: LightweightSkillCacheKey, outcome: &SkillLoadOutcome) {
    match lightweight_skill_metadata_cache().write() {
        Ok(mut cache) => {
            if cache.len() >= LIGHTWEIGHT_SKILL_CACHE_MAX_ENTRIES && !cache.contains_key(&key) {
                let expired: Vec<_> = cache
                    .iter()
                    .filter(|(_, value)| value.is_expired())
                    .map(|(cache_key, _)| cache_key.clone())
                    .collect();

                for cache_key in expired {
                    cache.remove(&cache_key);
                }

                if cache.len() >= LIGHTWEIGHT_SKILL_CACHE_MAX_ENTRIES {
                    let oldest_key = cache
                        .iter()
                        .min_by_key(|(_, value)| value.timestamp)
                        .map(|(cache_key, _)| cache_key.clone());
                    if let Some(oldest_key) = oldest_key {
                        cache.remove(&oldest_key);
                    }
                }
            }

            cache.insert(
                key,
                CachedLightweightSkillOutcome {
                    outcome: outcome.clone(),
                    timestamp: SystemTime::now(),
                },
            );
        }
        Err(_) => warn!("lightweight skill metadata cache lock poisoned while writing cache"),
    }
}

pub(crate) fn clear_lightweight_skill_metadata_cache() {
    match lightweight_skill_metadata_cache().write() {
        Ok(mut cache) => cache.clear(),
        Err(_) => warn!("lightweight skill metadata cache lock poisoned while clearing cache"),
    }
}

pub fn load_skills(config: &SkillLoaderConfig) -> SkillLoadOutcome {
    let home_dir = dirs::home_dir();
    load_skills_with_home_dir(config, home_dir.as_deref())
}

/// Lightweight metadata discovery that avoids parsing SKILL.md files.
/// Returns skill stubs with only name, description, and path (no manifest parsing).
/// This is much faster for listing available skills.
pub fn discover_skill_metadata_lightweight(config: &SkillLoaderConfig) -> SkillLoadOutcome {
    let home_dir = dirs::home_dir();
    discover_skill_metadata_lightweight_with_home_dir(config, home_dir.as_deref())
}

/// Internal helper that allows specifying an explicit home directory.
/// This is useful for testing to avoid picking up real user skills from ~/.agents/skills.
fn load_skills_with_home_dir(config: &SkillLoaderConfig, home_dir: Option<&Path>) -> SkillLoadOutcome {
    let mut outcome = SkillLoadOutcome::default();
    let roots = skill_roots_with_home_dir(config, home_dir);

    for root in roots {
        discover_skills_under_root(&root, &mut outcome);
    }

    add_system_cli_tools(&mut outcome);
    dedup_and_sort(&mut outcome);
    filter_disabled_skills(&mut outcome, home_dir);
    outcome
}

/// Internal helper for lightweight discovery with explicit home directory.
/// Useful for hermetic tests.
fn discover_skill_metadata_lightweight_with_home_dir(
    config: &SkillLoaderConfig,
    home_dir: Option<&Path>,
) -> SkillLoadOutcome {
    let cache_key = LightweightSkillCacheKey::new(config, home_dir);
    if let Some(cached) = get_cached_lightweight_skill_outcome(&cache_key) {
        return cached;
    }

    let outcome = discover_skill_metadata_lightweight_uncached(config, home_dir);
    cache_lightweight_skill_outcome(cache_key, &outcome);
    outcome
}

fn discover_skill_metadata_lightweight_uncached(
    config: &SkillLoaderConfig,
    home_dir: Option<&Path>,
) -> SkillLoadOutcome {
    let mut outcome = SkillLoadOutcome::default();
    let roots = skill_roots_with_home_dir(config, home_dir);

    for root in roots {
        discover_metadata_under_root(&root, &mut outcome);
    }

    add_system_cli_tools(&mut outcome);
    dedup_and_sort(&mut outcome);
    filter_disabled_skills(&mut outcome, home_dir);
    outcome
}

fn add_system_cli_tools(outcome: &mut SkillLoadOutcome) {
    if let Ok(system_tools) = discover_cli_tools() {
        for tool in system_tools {
            if let Ok(skill) = tool_config_to_metadata(&tool, SkillScope::System) {
                outcome.skills.push(skill);
            }
        }
    }
}

fn dedup_and_sort(outcome: &mut SkillLoadOutcome) {
    let mut seen: HashSet<String> = HashSet::new();
    outcome.skills.retain(|skill| seen.insert(skill.name.clone()));
    // Sort by the alias-normalized skill ID so the two `cmd-analyse` spellings
    // compare as one family. Rust's sort is stable, so skills in one family
    // keep discovery order; the shared `select_by_name_or_alias` selector then
    // ranks by scope and keeps the first-discovered skill within a rank.
    outcome
        .skills
        .sort_by(|a, b| skill_sort_key(&a.name).cmp(skill_sort_key(&b.name)));
}

/// Sort key that folds the legacy `cmd-analyze` spelling onto the canonical
/// `cmd-analyse` ID; every other name is returned unchanged.
fn skill_sort_key(name: &str) -> &str {
    command_skill_id_alias(name).unwrap_or(name)
}

#[derive(Debug, Default, Deserialize)]
struct CodexConfig {
    #[serde(default)]
    skills: CodexSkillsConfig,
}

#[derive(Debug, Default, Deserialize)]
struct CodexSkillsConfig {
    #[serde(default)]
    config: Vec<CodexSkillToggle>,
}

#[derive(Debug, Deserialize)]
struct CodexSkillToggle {
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "default_skill_toggle_enabled")]
    enabled: bool,
}

#[derive(Debug, Default)]
struct DisabledSkillSelectors {
    paths: HashSet<PathBuf>,
    names: HashSet<String>,
}

fn default_skill_toggle_enabled() -> bool {
    true
}

fn filter_disabled_skills(outcome: &mut SkillLoadOutcome, home_dir: Option<&Path>) {
    let Some(home_dir) = home_dir else {
        return;
    };
    filter_disabled_skills_from_codex_home(outcome, &home_dir.join(".codex"));
}

/// Remove skills disabled by the `config.toml` under an explicit codex home.
fn filter_disabled_skills_from_codex_home(outcome: &mut SkillLoadOutcome, codex_home: &Path) {
    let disabled = disabled_skill_selectors(codex_home);
    if disabled.paths.is_empty() && disabled.names.is_empty() {
        return;
    }

    outcome.skills.retain(|skill| !disabled.selects(&skill.name, &skill.path));
}

/// Remove disabled skills from a discovery result's traditional skill list.
fn filter_disabled_skill_contexts_from_codex_home(skills: &mut Vec<SkillContext>, codex_home: &Path) {
    let disabled = disabled_skill_selectors(codex_home);
    if disabled.paths.is_empty() && disabled.names.is_empty() {
        return;
    }

    skills.retain(|skill| !disabled.selects(skill.manifest().name.as_str(), skill.path()));
}

impl DisabledSkillSelectors {
    fn selects(&self, name: &str, path: &Path) -> bool {
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.paths.contains(&canonical)
            || self.names.contains(name)
            || command_skill_id_alias(name).is_some_and(|alias| self.names.contains(alias))
    }
}

fn disabled_skill_selectors(codex_home: &Path) -> DisabledSkillSelectors {
    let config_path = codex_home.join("config.toml");
    let Ok(content) = fs::read_to_string(&config_path) else {
        return DisabledSkillSelectors::default();
    };
    let Ok(config) = toml::from_str::<CodexConfig>(&content) else {
        return DisabledSkillSelectors::default();
    };

    let mut selectors = DisabledSkillSelectors::default();
    for entry in config.skills.config.into_iter().filter(|entry| !entry.enabled) {
        if let Some(path) = entry.path {
            selectors.paths.insert(dunce::canonicalize(&path).unwrap_or(path));
        }
        if let Some(name) = entry.name.map(|name| name.trim().to_string())
            && !name.is_empty()
        {
            selectors.names.insert(name);
        }
    }

    selectors
}

fn skill_roots_with_home_dir(config: &SkillLoaderConfig, home_dir: Option<&Path>) -> Vec<SkillRoot> {
    let mut roots = Vec::new();

    for repo_dir in repo_skill_search_dirs(config) {
        roots.push(SkillRoot {
            path: repo_dir.join(".agents/skills"),
            scope: SkillScope::Repo,
            is_tool_root: false,
            is_plugin_root: false,
        });
    }

    if let Some(project_root) = &config.project_root {
        roots.push(SkillRoot {
            path: project_root.join(".agents/plugins"),
            scope: SkillScope::Repo,
            is_tool_root: false,
            is_plugin_root: true,
        });
        roots.push(SkillRoot {
            path: project_root.join("tools"),
            scope: SkillScope::Repo,
            is_tool_root: true,
            is_plugin_root: false,
        });
        roots.push(SkillRoot {
            path: project_root.join("vendor/tools"),
            scope: SkillScope::Repo,
            is_tool_root: true,
            is_plugin_root: false,
        });
    }

    if let Some(home) = home_dir {
        roots.push(SkillRoot {
            path: home.join(".agents/plugins"),
            scope: SkillScope::User,
            is_tool_root: false,
            is_plugin_root: true,
        });
        roots.push(SkillRoot {
            path: home.join(".agents/skills"),
            scope: SkillScope::User,
            is_tool_root: false,
            is_plugin_root: false,
        });

        if let Ok(paths) = DiapasonPaths::resolve()
            && dirs::home_dir().as_deref() == Some(home)
        {
            roots.push(SkillRoot {
                path: paths.data_dir().join("skills"),
                scope: SkillScope::User,
                is_tool_root: false,
                is_plugin_root: false,
            });
            roots.push(SkillRoot {
                path: paths.plugins_dir(),
                scope: SkillScope::User,
                is_tool_root: false,
                is_plugin_root: true,
            });
        }
    }

    #[cfg(unix)]
    roots.push(SkillRoot {
        path: PathBuf::from("/etc/codex/skills"),
        scope: SkillScope::Admin,
        is_tool_root: false,
        is_plugin_root: false,
    });

    if config.include_bundled_system_skills {
        roots.push(SkillRoot {
            path: system_cache_root_dir(&config.codex_home),
            scope: SkillScope::System,
            is_tool_root: false,
            is_plugin_root: false,
        });
    }

    roots
}

fn repo_skill_search_dirs(config: &SkillLoaderConfig) -> Vec<PathBuf> {
    let stop = config.project_root.clone().unwrap_or_else(|| config.cwd.clone());
    let mut dirs = Vec::new();
    let mut current = config.cwd.clone();

    loop {
        dirs.push(current.clone());
        if current == stop {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent.to_path_buf();
    }

    dirs
}

fn find_git_root(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        current = dir.parent();
    }
    None
}

fn discover_skills_under_root(root: &SkillRoot, outcome: &mut SkillLoadOutcome) {
    walk_skills_dir(root, outcome, WalkMode::Full)
}

fn discover_metadata_under_root(root: &SkillRoot, outcome: &mut SkillLoadOutcome) {
    walk_skills_dir(root, outcome, WalkMode::Metadata)
}

#[derive(Clone, Copy)]
enum WalkMode {
    Full,
    Metadata,
}

fn walk_skills_dir(root: &SkillRoot, outcome: &mut SkillLoadOutcome, mode: WalkMode) {
    let Ok(root_path) = dunce::canonicalize(&root.path) else {
        return;
    };

    if !root_path.is_dir() {
        return;
    }

    let mut queue: VecDeque<PathBuf> = VecDeque::from([root_path]);
    while let Some(dir) = queue.pop_front() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                if matches!(mode, WalkMode::Full) {
                    error!("failed to read skills dir {}: {e:#}", dir.display());
                } else {
                    tracing::debug!("failed to read skills dir {}: {e:#}", dir.display());
                }
                continue;
            }
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = match path.file_name().and_then(|f| f.to_str()) {
                Some(name) => name,
                None => continue,
            };

            if file_name.starts_with('.') {
                continue;
            }

            if path.is_dir() {
                queue.push_back(path.clone());

                if root.is_tool_root
                    && let Ok(Some(tool_meta)) = try_load_tool_from_dir(&path, root.scope)
                {
                    outcome.skills.push(tool_meta);
                }

                if root.is_plugin_root
                    && let Ok(Some(plugin_meta)) = try_load_plugin_from_dir(&path, root.scope)
                {
                    outcome.skills.push(plugin_meta);
                    continue;
                }

                if try_ingest_plugin_skills(&path, root, outcome) {
                    continue;
                }
            }

            if file_name == "SKILL.md" {
                handle_skill_md(path.clone(), root, outcome, mode);
            } else if matches!(mode, WalkMode::Full) && root.is_tool_root && is_executable_file(&path) {
                // Standalone executable tools are recognized in the full walk
                // but ignored in the lightweight metadata walk.
            }
        }
    }
}

fn handle_skill_md(path: PathBuf, root: &SkillRoot, outcome: &mut SkillLoadOutcome, mode: WalkMode) {
    let skill_dir = match path.parent() {
        Some(dir) => dir,
        None => return,
    };

    match mode {
        WalkMode::Full => match crate::skills::manifest::parse_skill_file(skill_dir) {
            Ok((manifest, _)) => {
                outcome.skills.push(SkillMetadata {
                    name: manifest.name.clone(),
                    description: manifest.description.clone(),
                    short_description: None,
                    path,
                    scope: root.scope,
                    manifest: Some(manifest.into()),
                });
            }
            Err(err) => {
                if root.scope != SkillScope::System {
                    outcome.errors.push(SkillErrorInfo { path, message: err.to_string() });
                }
            }
        },
        WalkMode::Metadata => match fs::read_to_string(&path).with_context(|| format!("reading {}", path.display())) {
            Ok(contents) => match crate::skills::manifest::parse_skill_content(&contents) {
                Ok((manifest, _)) => {
                    outcome.skills.push(SkillMetadata {
                        name: manifest.name.clone(),
                        description: manifest.description.clone(),
                        short_description: None,
                        path,
                        scope: root.scope,
                        manifest: Some(manifest.into()),
                    });
                }
                Err(err) => {
                    if root.scope != SkillScope::System {
                        outcome.errors.push(SkillErrorInfo { path, message: err.to_string() });
                    }
                }
            },
            Err(err) => {
                if root.scope != SkillScope::System {
                    outcome.errors.push(SkillErrorInfo { path, message: err.to_string() });
                }
            }
        },
    }
}

fn try_load_tool_from_dir(path: &Path, scope: SkillScope) -> Result<Option<SkillMetadata>> {
    // Check if it's a CLI tool directory (has tool.json or is executable inside)
    // Simplified: check for tool.json
    let tool_bridge = if path.join("tool.json").exists() {
        CliToolBridge::from_directory(path)?
    } else {
        // Heuristic: check for executable with same name as dir?
        // This is complex to reproduce exactly "discovery.rs" logic without code dupe.
        // I'll be conservative and require tool.json OR evident executable.
        match CliToolBridge::from_directory(path) {
            Ok(b) => b,
            Err(_) => return Ok(None),
        }
    };

    tool_config_to_metadata(&tool_bridge.config, scope).map(Some)
}

/// Try to load a portable Agent Plugin from `path`. Returns `true` if a valid
/// plugin was loaded and its skills were ingested into `outcome`.
fn try_ingest_plugin_skills(path: &Path, root: &SkillRoot, outcome: &mut SkillLoadOutcome) -> bool {
    if !root.is_plugin_root {
        return false;
    }
    let Ok(loaded) = LoadedPlugin::load_from_dir(path) else {
        return false;
    };
    for skill in &loaded.skills {
        outcome.skills.push(SkillMetadata {
            name: skill.name.clone(),
            description: skill.manifest.description.clone(),
            short_description: None,
            path: skill.skill_md_path.clone(),
            scope: root.scope,
            manifest: Some(Box::new(skill.manifest.clone())),
        });
    }
    true
}

fn tool_config_to_metadata(config: &CliToolConfig, scope: SkillScope) -> Result<SkillMetadata> {
    Ok(SkillMetadata {
        name: config.name.clone(),
        description: config.description.clone(),
        short_description: None,
        path: config.executable_path.clone(), // Path to executable is the "path" of the skill?
        // Or path to directory? Reference uses SKILL.md path.
        // Here we use executable path or tool directory.
        scope,
        manifest: None, // CLI tools don't have a manifest in the same sense, or we could synthesize one
    })
}

fn try_load_plugin_from_dir(path: &Path, scope: SkillScope) -> Result<Option<SkillMetadata>> {
    // Check if it's a native plugin directory (has plugin.json)
    let plugin_json_path = path.join("plugin.json");
    if !plugin_json_path.exists() {
        return Ok(None);
    }

    // Read and parse plugin metadata
    let plugin_json_content = fs::read_to_string(&plugin_json_path).context("Failed to read plugin.json")?;

    let plugin_metadata: crate::skills::native_plugin::PluginMetadata =
        serde_json::from_str(&plugin_json_content).context("Invalid plugin.json format")?;

    // Validate that the plugin has a corresponding dynamic library
    let lib_name = crate::skills::native_plugin::PluginLoader::new().library_filename(&plugin_metadata.name);

    if !path.join(&lib_name).exists() {
        // Try alternative library names
        let alternatives = [
            format!("lib{}.dylib", plugin_metadata.name),
            format!("{}.dylib", plugin_metadata.name),
            format!("lib{}.so", plugin_metadata.name),
            format!("{}.so", plugin_metadata.name),
            format!("{}.dll", plugin_metadata.name),
        ];

        let has_lib = alternatives.iter().any(|alt| path.join(alt).exists());
        if !has_lib {
            return Ok(None); // No library found, skip this plugin
        }
    }

    Ok(Some(SkillMetadata {
        name: plugin_metadata.name.clone(),
        description: plugin_metadata.description.clone(),
        short_description: None,
        path: path.to_path_buf(),
        scope,
        manifest: None, // Native plugins don't have SKILL.md manifest
    }))
}

pub fn load_skill_resources(skill_path: &Path) -> Result<Vec<crate::skills::types::SkillResource>> {
    let mut resources = Vec::new();
    let resource_dir = skill_path.join("scripts");

    if resource_dir.exists() {
        for entry in fs::read_dir(&resource_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_file() {
                let rel_path = path
                    .strip_prefix(skill_path)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                let resource_type = match path.extension().and_then(|e| e.to_str()) {
                    Some("py") | Some("sh") | Some("bash") => crate::skills::types::ResourceType::Script,
                    Some("md") => crate::skills::types::ResourceType::Markdown,
                    Some("json") | Some("yaml") | Some("yml") => crate::skills::types::ResourceType::Reference,
                    _ => crate::skills::types::ResourceType::Other(format!("{:?}", path.extension())),
                };

                resources.push(crate::skills::types::SkillResource { path: rel_path, resource_type, content: None });
            }
        }
    }

    // Check for references/ directory
    let references_dir = skill_path.join("references");
    if references_dir.exists() {
        for entry in fs::read_dir(&references_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_file() {
                let rel_path = path
                    .strip_prefix(skill_path)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                let resource_type = match path.extension().and_then(|e| e.to_str()) {
                    Some("md") => crate::skills::types::ResourceType::Reference,
                    Some("json") | Some("yaml") | Some("yml") | Some("txt") | Some("csv") => {
                        crate::skills::types::ResourceType::Reference
                    }
                    _ => crate::skills::types::ResourceType::Other(format!("{:?}", path.extension())),
                };

                resources.push(crate::skills::types::SkillResource { path: rel_path, resource_type, content: None });
            }
        }
    }

    // Check for assets/ directory
    let assets_dir = skill_path.join("assets");
    if assets_dir.exists() {
        for entry in fs::read_dir(&assets_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_file() {
                let rel_path = path
                    .strip_prefix(skill_path)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                let resource_type = match path.extension().and_then(|e| e.to_str()) {
                    Some("png") | Some("jpg") | Some("jpeg") | Some("gif") | Some("svg") => {
                        crate::skills::types::ResourceType::Asset
                    }
                    Some("json") | Some("yaml") | Some("yml") | Some("txt") | Some("csv") => {
                        crate::skills::types::ResourceType::Asset
                    }
                    _ => crate::skills::types::ResourceType::Asset,
                };

                resources.push(crate::skills::types::SkillResource { path: rel_path, resource_type, content: None });
            }
        }
    }

    Ok(resources)
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = path.metadata() {
            return meta.permissions().mode() & 0o111 != 0;
        }
    }
    #[cfg(windows)]
    {
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            return matches!(ext.to_lowercase().as_str(), "exe" | "bat" | "cmd");
        }
    }
    false
}

/// Enhanced skill variant for unified handling
pub enum EnhancedSkill {
    /// Traditional instruction-based skill
    Traditional(Box<Skill>),
    /// CLI-based tool skill
    CliTool(Box<CliToolBridge>),
    /// Native code plugin skill reserved for explicitly gated integrations
    NativePlugin(Box<dyn crate::skills::native_plugin::NativePluginTrait>),
}

impl std::fmt::Debug for EnhancedSkill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Traditional(skill) => f.debug_tuple("Traditional").field(skill).finish(),
            Self::CliTool(tool) => f.debug_tuple("CliTool").field(tool).finish(),
            Self::NativePlugin(plugin) => f.debug_tuple("NativePlugin").field(plugin).finish(),
        }
    }
}

/// High-level loader that provides discovery and validation features
pub struct EnhancedSkillLoader {
    workspace_root: PathBuf,
    codex_home: PathBuf,
    discovery: SkillDiscovery,
}

fn default_codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

fn discovery_config_for_codex_home(workspace_root: &Path, codex_home: &Path) -> DiscoveryConfig {
    let home_dir = dirs::home_dir();
    let loader_config = SkillLoaderConfig {
        codex_home: codex_home.to_path_buf(),
        cwd: workspace_root.to_path_buf(),
        project_root: find_git_root(workspace_root),
        include_bundled_system_skills: true,
    };
    let roots = skill_roots_with_home_dir(&loader_config, home_dir.as_deref());

    DiscoveryConfig {
        skill_paths: roots
            .iter()
            .filter(|root| !root.is_tool_root && !root.is_plugin_root)
            .map(|root| root.path.clone())
            .collect(),
        tool_paths: roots
            .iter()
            .filter(|root| root.is_tool_root)
            .map(|root| root.path.clone())
            .collect(),
        ..Default::default()
    }
}

/// Resolve a traditional skill context by name or command-skill alias.
///
/// Each candidate is classified with [`infer_scope_from_skill_path`] so the
/// shared [`select_by_name_or_alias`] rank applies to both spellings of the
/// analyse command skill. There is no separate fallback: every path the loader
/// discovers classifies into a scope, so a bundled system skill still matches,
/// merely ranked last.
fn traditional_skill_context_by_name<'a>(
    skills: &'a [SkillContext],
    name: &str,
    workspace_root: &Path,
    codex_home: &Path,
) -> Option<&'a SkillContext> {
    select_by_name_or_alias(
        skills,
        name,
        |skill| skill.manifest().name.as_str(),
        |skill| infer_scope_from_skill_path(skill.path(), workspace_root, codex_home),
    )
}

impl EnhancedSkillLoader {
    /// Create a new enhanced loader for workspace
    pub fn new(workspace_root: PathBuf) -> Self {
        let codex_home = default_codex_home();
        let discovery = SkillDiscovery::with_config(discovery_config_for_codex_home(&workspace_root, &codex_home));
        Self { workspace_root, codex_home, discovery }
    }

    /// Create a loader pinned to a specific Diapason home directory.
    pub fn with_codex_home(workspace_root: PathBuf, codex_home: PathBuf) -> Self {
        let discovery = SkillDiscovery::with_config(discovery_config_for_codex_home(&workspace_root, &codex_home));
        Self { workspace_root, codex_home, discovery }
    }

    fn ensure_system_skills_installed(&self) {
        if let Err(err) = install_system_skills(&self.codex_home) {
            tracing::warn!("enhanced skill loader failed to install bundled system skills: {err}");
        }
    }

    /// Discover all available skills and tools
    pub async fn discover_all_skills(&mut self) -> Result<DiscoveryResult> {
        self.ensure_system_skills_installed();
        let mut result = self.discovery.discover_all(&self.workspace_root).await?;
        // One entry per name; the sort is stable, so the first discovered wins.
        result
            .skills
            .sort_by(|left, right| left.manifest().name.cmp(&right.manifest().name));
        result
            .skills
            .dedup_by(|left, right| left.manifest().name == right.manifest().name);
        filter_disabled_skill_contexts_from_codex_home(&mut result.skills, &self.codex_home);
        Ok(result)
    }

    /// Get a specific skill by name
    pub async fn get_skill(&mut self, name: &str) -> Result<EnhancedSkill> {
        self.ensure_system_skills_installed();
        let mut result = self.discovery.discover_all(&self.workspace_root).await?;
        filter_disabled_skill_contexts_from_codex_home(&mut result.skills, &self.codex_home);

        if let Some(skill_ctx) =
            traditional_skill_context_by_name(&result.skills, name, &self.workspace_root, &self.codex_home)
        {
            let path = skill_ctx.path();
            let (manifest, instructions) = crate::skills::manifest::parse_skill_file(path)?;
            let skill = Skill::with_scope(
                manifest,
                path.clone(),
                infer_scope_from_skill_path(path, &self.workspace_root, &self.codex_home),
                instructions,
            )?;
            return Ok(EnhancedSkill::Traditional(Box::new(skill)));
        }

        // Try CLI tools
        for tool_config in &result.tools {
            if tool_config.name == name {
                let bridge = CliToolBridge::new(tool_config.clone())?;
                return Ok(EnhancedSkill::CliTool(Box::new(bridge)));
            }
        }

        // Native plugins are intentionally not loaded by the generic skill
        // lookup. Opening a dynamic library executes arbitrary native code
        // before this loader can inspect its metadata, so native loading must
        // remain an explicit, separately-gated operation.
        Err(skill_ops::skill_not_found_error(name))
    }

    /// Generate a comprehensive container validation report
    pub async fn generate_validation_report(&mut self) -> Result<ContainerValidationReport> {
        let result = self.discovery.discover_all(&self.workspace_root).await?;
        let mut report = ContainerValidationReport::new();
        let validator = ContainerSkillsValidator::new();

        for skill_ctx in &result.skills {
            match self.load_full_skill_from_ctx(skill_ctx) {
                Ok(skill) => {
                    let analysis = validator.analyse_skill(&skill);
                    report.add_skill_analysis(skill.name().to_string(), analysis);
                }
                Err(e) => {
                    report.add_incompatible_skill(
                        skill_ctx.manifest().name.clone(),
                        skill_ctx.manifest().description.clone(),
                        format!("Load error: {e}"),
                    );
                }
            }
        }

        report.finalize();
        Ok(report)
    }

    /// Check container requirements for a skill
    pub fn check_container_requirements(&self, skill: &Skill) -> ContainerValidationResult {
        let validator = ContainerSkillsValidator::new();
        validator.analyse_skill(skill)
    }

    fn load_full_skill_from_ctx(&self, ctx: &SkillContext) -> Result<Skill> {
        let path = ctx.path();
        let (manifest, instructions) = crate::skills::manifest::parse_skill_file(path)?;
        Skill::with_scope(
            manifest,
            path.clone(),
            infer_scope_from_skill_path(path, &self.workspace_root, &self.codex_home),
            instructions,
        )
    }
}

/// Classify a discovered skill path into its [`SkillScope`].
///
/// `codex_home` is the loader's configured Diapason home, so the bundled
/// system root is `<codex_home>/skills/.system` rather than whatever
/// `CODEX_HOME` or the real home directory currently resolve to.
fn infer_scope_from_skill_path(path: &Path, workspace_root: &Path, codex_home: &Path) -> SkillScope {
    if path.starts_with(Path::new("/etc/codex/skills")) {
        return SkillScope::Admin;
    }
    if path.starts_with(system_cache_root_dir(codex_home)) {
        return SkillScope::System;
    }
    if let Some(home) = dirs::home_dir()
        && path.starts_with(home.join(".agents/skills"))
    {
        return SkillScope::User;
    }
    if path.starts_with(workspace_root) {
        return SkillScope::Repo;
    }

    // Fallback for non-canonicalized paths: walk the components looking for a
    // `.agents/skills` ancestor. Uses proper component matching rather than
    // string-contains so a directory named `skills-backup` cannot trigger a
    // false positive.
    if has_agents_skills_ancestor(path) {
        return SkillScope::Repo;
    }

    SkillScope::User
}

fn has_agents_skills_ancestor(path: &Path) -> bool {
    let mut ancestors = path.parent().map(Path::new).into_iter().peekable();
    while let Some(current) = ancestors.next() {
        let is_skills = current.file_name().and_then(|f| f.to_str()) == Some("skills");
        let parent_is_agents = ancestors.peek().and_then(|p| p.file_name().and_then(|f| f.to_str())) == Some(".agents");
        if is_skills && parent_is_agents {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
pub struct SkillMentionDetectionOptions {
    pub enable_auto_trigger: bool,
    pub enable_description_matching: bool,
    pub min_keyword_matches: usize,
}

impl Default for SkillMentionDetectionOptions {
    fn default() -> Self {
        Self {
            enable_auto_trigger: true,
            enable_description_matching: true,
            min_keyword_matches: 2,
        }
    }
}

/// Detect skill mentions using default routing options.
pub fn detect_skill_mentions(user_input: &str, available_skills: &[SkillManifest]) -> Vec<String> {
    detect_skill_mentions_with_options(user_input, available_skills, &SkillMentionDetectionOptions::default())
}

/// Detect skill mentions using explicit routing options.
///
/// Routing policy:
/// - Explicit `$skill-name` mentions always win.
/// - Description and manifest metadata keywords provide the only implicit signals.
pub fn detect_skill_mentions_with_options(
    user_input: &str,
    available_skills: &[SkillManifest],
    options: &SkillMentionDetectionOptions,
) -> Vec<String> {
    if !options.enable_auto_trigger {
        return Vec::new();
    }

    let mut mentions = Vec::new();
    let input_lower = user_input.to_lowercase();
    let input_keywords = extract_keywords(user_input);
    let min_matches = options.min_keyword_matches.max(1);

    for skill in available_skills {
        let skill_name_lower = skill.name.to_lowercase();
        let explicit_trigger = format!("${skill_name_lower}");
        if input_lower.contains(&explicit_trigger) {
            mentions.push(skill.name.clone());
            continue;
        }

        if !options.enable_description_matching {
            continue;
        }

        let skill_keywords = skill_routing_keywords(skill);
        let keyword_matches = overlap_count(&input_keywords, &skill_keywords);
        if keyword_matches >= min_matches {
            mentions.push(skill.name.clone());
        }
    }

    mentions.sort();
    mentions.dedup();
    mentions
}

fn overlap_count(input_keywords: &HashSet<String>, skill_keywords: &HashSet<String>) -> usize {
    input_keywords.intersection(skill_keywords).count()
}

fn skill_routing_keywords(skill: &SkillManifest) -> HashSet<String> {
    let mut keywords = extract_keywords(&skill.description);

    let Some(metadata) = &skill.metadata else {
        return keywords;
    };
    for metadata_keywords in [metadata.get("keywords"), metadata.get("tags")].into_iter().flatten() {
        match metadata_keywords {
            serde_json::Value::Array(values) => {
                for value in values {
                    if let Some(keyword) = value.as_str() {
                        keywords.extend(extract_keywords(keyword));
                    }
                }
            }
            serde_json::Value::String(value) => {
                keywords.extend(extract_keywords(value));
            }
            _ => {}
        }
    }

    keywords
}

fn extract_keywords(text: &str) -> HashSet<String> {
    const STOPWORDS: &[&str] = &[
        "the", "and", "with", "from", "that", "this", "when", "where", "what", "your", "for", "into", "onto", "than",
        "then", "also", "only", "should", "would", "could", "have", "has", "had", "use", "using", "task", "tasks",
        "help", "need", "want",
    ];

    text.split(|c: char| !c.is_alphanumeric())
        .map(|part| part.trim().to_lowercase())
        .filter(|part| part.len() > 2)
        .filter(|part| !STOPWORDS.contains(&part.as_str()))
        .collect()
}

/// Test helper for hermetic skill loading that does not pick up user skills.
/// Use this in tests to avoid failures when ~/.agents/skills contains skills.
#[cfg(test)]
pub fn load_skills_hermetic(config: &SkillLoaderConfig) -> SkillLoadOutcome {
    load_skills_with_home_dir(config, None)
}

/// Test helper for hermetic lightweight skill discovery.
#[cfg(test)]
pub fn discover_skill_metadata_lightweight_hermetic(config: &SkillLoaderConfig) -> SkillLoadOutcome {
    discover_skill_metadata_lightweight_with_home_dir(config, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::command_skills::{command_skill_specs, skill_scope_rank};
    use crate::skills::system::{install_system_skills, system_cache_root_dir};
    use proptest::prelude::*;
    use serial_test::serial;
    use std::fs;
    use tempfile::TempDir;
    use tempfile::tempdir;

    fn manifest(name: &str, description: &str) -> SkillManifest {
        SkillManifest {
            name: name.to_string(),
            description: description.to_string(),
            ..Default::default()
        }
    }

    fn skill_context(name: &str, path: &Path) -> SkillContext {
        SkillContext::MetadataOnly(manifest(name, "command skill test fixture"), path.to_path_buf())
    }

    fn skill_metadata(name: &str, path: &Path) -> SkillMetadata {
        SkillMetadata {
            name: name.to_string(),
            description: "disabled selector test fixture".to_string(),
            short_description: None,
            path: path.to_path_buf(),
            scope: SkillScope::Repo,
            manifest: None,
        }
    }

    #[test]
    fn command_skill_id_alias_preserves_legacy_user_override_for_both_ids() {
        let workspace_root = Path::new("/hermetic/workspace");
        let codex_home = Path::new("/hermetic/codex");
        let legacy_override = Path::new("/hermetic/workspace/.agents/skills/cmd-analyze");
        let bundled_canonical = system_cache_root_dir(codex_home).join("cmd-analyse");
        let skills = vec![
            skill_context("cmd-analyze", legacy_override),
            skill_context("cmd-analyse", &bundled_canonical),
        ];

        for requested_name in ["cmd-analyse", "cmd-analyze"] {
            let selected = traditional_skill_context_by_name(&skills, requested_name, workspace_root, codex_home)
                .expect("known command skill ID should resolve");
            assert_eq!(selected.manifest().name, "cmd-analyze");
            assert_eq!(selected.path(), legacy_override);
        }
    }

    #[test]
    fn command_skill_id_alias_uses_first_discovered_user_override() {
        let workspace_root = Path::new("/hermetic/workspace");
        let codex_home = Path::new("/hermetic/codex");
        let legacy_override = Path::new("/hermetic/workspace/.agents/skills/cmd-analyze");
        let canonical_override = Path::new("/hermetic/workspace/.agents/skills/cmd-analyse");
        let skills = vec![
            skill_context("cmd-analyse", canonical_override),
            skill_context("cmd-analyze", legacy_override),
        ];

        let selected = traditional_skill_context_by_name(&skills, "cmd-analyse", workspace_root, codex_home)
            .expect("canonical command skill ID should resolve");
        assert_eq!(selected.manifest().name, "cmd-analyse");
        assert_eq!(selected.path(), canonical_override);
    }

    #[test]
    fn command_skill_id_alias_preserves_discovery_precedence_across_spellings() {
        let workspace_root = Path::new("/hermetic/workspace");
        let codex_home = Path::new("/hermetic/codex");
        let higher_priority_legacy = Path::new("/hermetic/workspace/.agents/skills/cmd-analyze");
        let lower_priority_canonical = Path::new("/etc/codex/skills/cmd-analyse");
        let skills = vec![
            skill_context("cmd-analyze", higher_priority_legacy),
            skill_context("cmd-analyse", lower_priority_canonical),
        ];

        let selected = traditional_skill_context_by_name(&skills, "cmd-analyse", workspace_root, codex_home)
            .expect("canonical command skill ID should resolve");
        assert_eq!(selected.path(), higher_priority_legacy);
    }

    #[test]
    fn dedup_and_sort_keeps_discovery_order_within_the_analyse_alias_family() {
        let project_root = tempdir().expect("project root");
        let nested = project_root.path().join("nested");
        let canonical_dir = project_root.path().join(".agents/skills/cmd-analyse");
        let legacy_dir = nested.join(".agents/skills/cmd-analyze");
        write_skill(&canonical_dir, "cmd-analyse", "lower precedence canonical fixture");
        write_skill(&legacy_dir, "cmd-analyze", "higher precedence legacy fixture");

        let config = SkillLoaderConfig {
            codex_home: project_root.path().join("codex-home"),
            cwd: nested.clone(),
            project_root: Some(project_root.path().to_path_buf()),
            include_bundled_system_skills: false,
        };

        let outcome = load_skills_hermetic(&config);

        let family: Vec<_> = outcome
            .skills
            .iter()
            .filter(|skill| command_skill_id_alias(&skill.name).is_some())
            .collect();
        assert_eq!(family.len(), 2, "expected exactly the two alias-family fixtures");
        assert_eq!(family[0].name, "cmd-analyze");
        assert_eq!(
            family[0].path,
            dunce::canonicalize(legacy_dir.join("SKILL.md")).expect("canonicalize legacy skill"),
            "the nested working directory is discovered first and must keep precedence",
        );
        assert_eq!(family[1].name, "cmd-analyse");
        assert_eq!(
            family[1].path,
            dunce::canonicalize(canonical_dir.join("SKILL.md")).expect("canonicalize canonical skill"),
        );
        assert!(
            outcome
                .skills
                .windows(2)
                .all(|pair| skill_sort_key(&pair[0].name) <= skill_sort_key(&pair[1].name)),
            "the skills vector must remain sorted by the alias-normalized key",
        );
    }

    #[test]
    fn traditional_skill_lookup_keeps_exact_matching_for_unaliased_skills() {
        let workspace_root = Path::new("/hermetic/workspace");
        let codex_home = Path::new("/hermetic/codex");
        let skill_path = Path::new("/hermetic/workspace/.agents/skills/release-helper");
        let skills = vec![skill_context("release-helper", skill_path)];

        let selected = traditional_skill_context_by_name(&skills, "release-helper", workspace_root, codex_home)
            .expect("ordinary traditional skill should resolve");
        assert_eq!(selected.path(), skill_path);
    }

    #[test]
    fn traditional_skill_lookup_returns_none_when_nothing_matches() {
        let skills = vec![skill_context(
            "review",
            Path::new("/hermetic/workspace/.agents/skills/review"),
        )];

        let selected = traditional_skill_context_by_name(
            &skills,
            "cmd-analyse",
            Path::new("/hermetic/workspace"),
            Path::new("/hermetic/codex"),
        );

        assert!(selected.is_none(), "an unmatched alias family must not resolve");
    }

    #[test]
    fn traditional_skill_lookup_keeps_a_bundled_system_skill_when_it_is_the_only_match() {
        // The former path-prefix branch needed an `or_else` fallback to reach a
        // system skill; ranking makes the fallback unreachable because a
        // system skill always matches, merely ranked last.
        let workspace_root = Path::new("/hermetic/workspace");
        let codex_home = Path::new("/hermetic/codex");
        let bundled = system_cache_root_dir(codex_home).join("cmd-analyse");
        let skills = vec![
            skill_context("cmd-analyse", &bundled),
            skill_context("cmd-status", Path::new("/hermetic/workspace/.agents/skills/cmd-status")),
        ];

        for requested in ["cmd-analyse", "cmd-analyze"] {
            let selected = traditional_skill_context_by_name(&skills, requested, workspace_root, codex_home)
                .expect("bundled system skill should resolve");
            assert_eq!(selected.path(), &bundled, "{requested} must resolve to the bundled skill");
        }
    }

    #[test]
    fn infer_scope_uses_the_configured_codex_home() {
        let workspace = tempdir().expect("workspace");
        let configured_home = tempdir().expect("configured codex home");
        let default_home = default_codex_home();

        let configured_system_skill = system_cache_root_dir(configured_home.path()).join("cmd-analyse");
        assert_eq!(
            infer_scope_from_skill_path(&configured_system_skill, workspace.path(), configured_home.path()),
            SkillScope::System,
            "the configured codex home must define the system root",
        );

        let default_system_skill = system_cache_root_dir(&default_home).join("cmd-analyse");
        assert_ne!(
            infer_scope_from_skill_path(&default_system_skill, workspace.path(), configured_home.path()),
            SkillScope::System,
            "a path under the default home must not be classified by the configured home",
        );
    }

    fn arbitrary_analyse_or_ordinary_name() -> impl Strategy<Value = String> {
        prop_oneof![
            Just("cmd-analyse".to_string()),
            Just("cmd-analyze".to_string()),
            Just("review".to_string()),
            Just("status".to_string()),
        ]
    }

    fn arbitrary_scope() -> impl Strategy<Value = SkillScope> {
        prop_oneof![
            Just(SkillScope::Repo),
            Just(SkillScope::User),
            Just(SkillScope::Admin),
            Just(SkillScope::System),
        ]
    }

    fn scope_fixture_path(scope: SkillScope, index: usize, name: &str) -> PathBuf {
        match scope {
            SkillScope::Repo => Path::new("/hermetic/workspace/.agents/skills").join(format!("{index}-{name}")),
            // The user fixture deliberately avoids a `.agents/skills` ancestor:
            // that shape is classified as repository scope by the non-canonical
            // path fallback.
            SkillScope::User => Path::new("/hermetic/user").join(format!("{index}-{name}")),
            SkillScope::Admin => Path::new("/etc/codex/skills").join(format!("{index}-{name}")),
            SkillScope::System => Path::new("/hermetic/codex/skills/.system").join(format!("{index}-{name}")),
        }
    }

    /// Build a context list plus the scope each fixture path is meant to
    /// represent. The label is checked against the classifier so the property
    /// cannot silently degrade into asking the selector to re-derive its own
    /// expectation.
    fn classify_fixture_scopes(
        entries: &[(String, SkillScope)],
        workspace_root: &Path,
        codex_home: &Path,
    ) -> (Vec<SkillContext>, Vec<SkillScope>) {
        let skills: Vec<SkillContext> = entries
            .iter()
            .enumerate()
            .map(|(index, (name, scope))| skill_context(name, &scope_fixture_path(*scope, index, name)))
            .collect();
        let scopes: Vec<SkillScope> = skills
            .iter()
            .map(|skill| infer_scope_from_skill_path(skill.path(), workspace_root, codex_home))
            .collect();
        (skills, scopes)
    }

    fn matching_analyse_indices(skills: &[SkillContext], requested: &str) -> Vec<usize> {
        let alias = command_skill_id_alias(requested);
        skills
            .iter()
            .enumerate()
            .filter(|(_, skill)| {
                let skill_name = skill.manifest().name.as_str();
                skill_name == requested || alias.is_some_and(|alias| skill_name == alias)
            })
            .map(|(index, _)| index)
            .collect()
    }

    proptest! {
        #[test]
        fn traditional_skill_lookup_returns_the_first_entry_of_the_minimum_rank(
            entries in prop::collection::vec((arbitrary_analyse_or_ordinary_name(), arbitrary_scope()), 0..=6),
        ) {
            let workspace_root = Path::new("/hermetic/workspace");
            let codex_home = Path::new("/hermetic/codex");
            let (skills, fixture_scopes) = classify_fixture_scopes(&entries, workspace_root, codex_home);
            for (index, (_, intended_scope)) in entries.iter().enumerate() {
                prop_assert_eq!(
                    fixture_scopes[index],
                    *intended_scope,
                    "fixture {} must classify as its labelled scope",
                    index,
                );
            }

            for requested in ["cmd-analyse", "cmd-analyze", "review", "status"] {
                let matching = matching_analyse_indices(&skills, requested);
                let selected = traditional_skill_context_by_name(&skills, requested, workspace_root, codex_home);
                if matching.is_empty() {
                    prop_assert!(selected.is_none(), "no matching context may resolve for {requested}");
                    continue;
                }

                let minimum_rank = matching
                    .iter()
                    .map(|index| skill_scope_rank(fixture_scopes[*index]))
                    .min()
                    .expect("non-empty match set");
                let expected_index = *matching
                    .iter()
                    .find(|index| skill_scope_rank(fixture_scopes[**index]) == minimum_rank)
                    .expect("minimum rank context");
                let selected = selected.expect("matching contexts must resolve");

                prop_assert_eq!(
                    selected.path(),
                    skills[expected_index].path(),
                    "{} must return the first-discovered minimum-rank entry",
                    requested,
                );
                prop_assert_eq!(skill_scope_rank(fixture_scopes[expected_index]), minimum_rank);
            }
        }

        #[test]
        fn traditional_skill_lookup_selects_the_same_entry_under_permutation(
            entries in prop::collection::vec((arbitrary_analyse_or_ordinary_name(), arbitrary_scope()), 1..=6),
        ) {
            let workspace_root = Path::new("/hermetic/workspace");
            let codex_home = Path::new("/hermetic/codex");
            let (skills, fixture_scopes) = classify_fixture_scopes(&entries, workspace_root, codex_home);

            let requested = "cmd-analyse";
            let matching = matching_analyse_indices(&skills, requested);
            if matching.is_empty() {
                return Ok(());
            }

            let minimum_rank = matching
                .iter()
                .map(|index| skill_scope_rank(fixture_scopes[*index]))
                .min()
                .expect("non-empty match set");
            let minima: Vec<usize> = matching
                .into_iter()
                .filter(|index| skill_scope_rank(fixture_scopes[*index]) == minimum_rank)
                .collect();
            if minima.len() != 1 {
                // With a tied minimum, reordering may legitimately change which
                // tie-break winner is selected; only a unique minimum pins the
                // result for every permutation.
                return Ok(());
            }
            let unique_path = skills[minima[0]].path().clone();

            for rotation in 0..skills.len() {
                let mut rotated = Vec::with_capacity(skills.len());
                rotated.extend_from_slice(&skills[rotation..]);
                rotated.extend_from_slice(&skills[..rotation]);

                let selected = traditional_skill_context_by_name(&rotated, requested, workspace_root, codex_home)
                    .expect("matching contexts must resolve after rotation");
                prop_assert_eq!(
                    selected.path(),
                    &unique_path,
                    "rotation {} must not change a unique minimum-rank result",
                    rotation,
                );
            }
        }
    }

    #[test]
    fn detects_explicit_skill_mentions() {
        let skills = vec![manifest("pdf-analyser", "Analyse PDF files and extract tables")];
        let mentions = detect_skill_mentions("Use $pdf-analyser for this file", &skills);
        assert_eq!(mentions, vec!["pdf-analyser".to_string()]);
    }

    #[test]
    fn description_keywords_drive_implicit_matches() {
        let skills = vec![manifest(
            "api-fetcher",
            "Fetch data from API endpoints and summarize responses",
        )];

        let mentions = detect_skill_mentions("Fetch and summarize API responses for these endpoints", &skills);
        assert_eq!(mentions, vec!["api-fetcher".to_string()]);
    }

    #[test]
    fn metadata_keywords_drive_implicit_matches() {
        let mut ast_grep = manifest("ast-grep", "Structural search workflows");
        ast_grep.metadata = Some(HashMap::from([
            ("keywords".to_string(), serde_json::json!(["tree-sitter parser"])),
            ("tags".to_string(), serde_json::json!(["optional chaining"])),
        ]));

        let mentions = detect_skill_mentions("Debug an optional chaining rewrite", &[ast_grep]);
        assert_eq!(mentions, vec!["ast-grep".to_string()]);
    }

    #[test]
    fn unrelated_input_does_not_match_description() {
        let skills = vec![manifest(
            "api-fetcher",
            "Fetch data from API endpoints and summarize responses",
        )];

        let mentions = detect_skill_mentions("Please update this local markdown file and fix headings", &skills);
        assert!(mentions.is_empty());
    }

    #[test]
    fn auto_trigger_can_be_disabled() {
        let skills = vec![manifest("sql-checker", "Validate SQL migration scripts for safety")];
        let options = SkillMentionDetectionOptions { enable_auto_trigger: false, ..Default::default() };
        let mentions = detect_skill_mentions_with_options("Use $sql-checker", &skills, &options);
        assert!(mentions.is_empty());
    }

    #[test]
    #[serial]
    fn lightweight_metadata_discovery_reuses_process_wide_cache() {
        clear_lightweight_skill_metadata_cache();

        let codex_home = tempdir().expect("codex home");
        let workspace = tempdir().expect("workspace");
        let skill_dir = workspace.path().join(".agents/skills/process-wide-cache-skill");
        fs::create_dir_all(&skill_dir).expect("create skill dir");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: process-wide-cache-skill\ndescription: process-wide cache test\n---\n# Body\n",
        )
        .expect("write skill");

        let config = SkillLoaderConfig {
            codex_home: codex_home.path().to_path_buf(),
            cwd: workspace.path().to_path_buf(),
            project_root: Some(workspace.path().to_path_buf()),
            include_bundled_system_skills: false,
        };

        let first = discover_skill_metadata_lightweight_hermetic(&config);
        assert!(
            first.skills.iter().any(|skill| skill.name == "process-wide-cache-skill"),
            "expected first discovery to find test skill",
        );

        fs::remove_dir_all(&skill_dir).expect("remove cached skill dir");

        let second = discover_skill_metadata_lightweight_hermetic(&config);
        assert!(
            second.skills.iter().any(|skill| skill.name == "process-wide-cache-skill"),
            "expected cached discovery to preserve removed skill until cache is cleared",
        );

        clear_lightweight_skill_metadata_cache();

        let third = discover_skill_metadata_lightweight_hermetic(&config);
        assert!(
            !third.skills.iter().any(|skill| skill.name == "process-wide-cache-skill"),
            "expected cleared cache to force rediscovery",
        );
    }

    #[tokio::test]
    async fn a_removed_command_skill_name_is_not_found() {
        let workspace = TempDir::new().expect("workspace");
        let codex_home = TempDir::new().expect("codex home");
        let mut loader =
            EnhancedSkillLoader::with_codex_home(workspace.path().to_path_buf(), codex_home.path().to_path_buf());

        let discovery = loader.discover_all_skills().await.expect("discover skills");
        assert!(!discovery.skills.iter().any(|skill| skill.manifest().name == "cmd-status"));

        let error = loader.get_skill("cmd-status").await.expect_err("cmd-status was removed");
        assert_eq!(error.to_string(), skill_ops::skill_not_found_error("cmd-status").to_string());
    }

    #[tokio::test]
    async fn a_user_skill_may_use_a_removed_command_skill_name() {
        let workspace = TempDir::new().expect("workspace");
        let codex_home = TempDir::new().expect("codex home");
        write_skill(&workspace.path().join(".agents/skills/cmd-status"), "cmd-status", "My own status skill");
        let mut loader =
            EnhancedSkillLoader::with_codex_home(workspace.path().to_path_buf(), codex_home.path().to_path_buf());

        let discovery = loader.discover_all_skills().await.expect("discover skills");
        let listed: Vec<&str> = discovery
            .skills
            .iter()
            .filter(|skill| skill.manifest().name == "cmd-status")
            .map(|skill| skill.manifest().description.as_str())
            .collect();
        assert_eq!(listed, ["My own status skill"]);

        let skill = loader.get_skill("cmd-status").await.expect("load the user skill");
        assert!(matches!(skill, EnhancedSkill::Traditional(_)));
    }

    #[tokio::test]
    async fn enhanced_loader_discovers_and_loads_bundled_command_skills() {
        let workspace = TempDir::new().expect("workspace");
        let codex_home = TempDir::new().expect("codex home");
        install_system_skills(codex_home.path()).expect("install bundled system skills");
        let cmd_review_dir = system_cache_root_dir(codex_home.path()).join("cmd-review");
        assert!(
            cmd_review_dir.join("SKILL.md").exists(),
            "expected bundled cmd-review at {}",
            cmd_review_dir.display()
        );
        let (manifest, _) = crate::skills::manifest::parse_skill_file(&cmd_review_dir).expect("parse cmd-review");
        assert_eq!(manifest.name, "cmd-review");
        let config = discovery_config_for_codex_home(workspace.path(), codex_home.path());
        assert!(
            config
                .skill_paths
                .iter()
                .any(|path| path == &system_cache_root_dir(codex_home.path()))
        );
        let mut loader =
            EnhancedSkillLoader::with_codex_home(workspace.path().to_path_buf(), codex_home.path().to_path_buf());

        let discovery = loader.discover_all_skills().await.expect("discover skills");
        assert!(
            discovery
                .skills
                .iter()
                .any(|skill_ctx| skill_ctx.manifest().name == "cmd-review")
        );

        let skill = loader.get_skill("cmd-review").await.expect("load cmd-review");
        assert!(matches!(skill, EnhancedSkill::Traditional(_)));
    }

    fn run_loader_lookup(workspace_root: PathBuf, codex_home: PathBuf, requested: &str) -> EnhancedSkill {
        let mut loader = EnhancedSkillLoader::with_codex_home(workspace_root, codex_home);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(loader.get_skill(requested))
            .unwrap_or_else(|error| panic!("failed to load {requested}: {error}"))
    }

    #[test]
    #[serial]
    fn enhanced_loader_get_skill_prefers_user_override_across_analyse_aliases() {
        let workspace = TempDir::new().expect("workspace");
        let home = TempDir::new().expect("home");
        let codex_home = TempDir::new().expect("codex home");
        install_system_skills(codex_home.path()).expect("install bundled system skills");

        let override_dir = home.path().join(".agents/skills/cmd-analyze");
        write_skill(&override_dir, "cmd-analyze", "user analyse override");
        let override_dir = dunce::canonicalize(&override_dir).expect("canonicalize override");

        temp_env::with_vars([("HOME", Some(home.path()))], || {
            for requested in ["cmd-analyse", "cmd-analyze"] {
                let skill =
                    run_loader_lookup(workspace.path().to_path_buf(), codex_home.path().to_path_buf(), requested);

                match skill {
                    EnhancedSkill::Traditional(skill) => {
                        assert_eq!(skill.path, override_dir, "{requested} must load the user override");
                        assert_eq!(skill.scope, SkillScope::User);
                    }
                    other => panic!("expected a traditional skill for {requested}, got {other:?}"),
                }
            }
        });
    }

    #[test]
    #[serial]
    fn enhanced_loader_get_skill_keeps_a_bundled_system_skill_when_it_is_the_only_match() {
        // Covers the former `or_else` fallback: with ranked scopes a bundled
        // system skill is selected directly, just ranked last.
        let workspace = TempDir::new().expect("workspace");
        let home = TempDir::new().expect("home");
        let codex_home = TempDir::new().expect("codex home");
        install_system_skills(codex_home.path()).expect("install bundled system skills");
        let system_dir = system_cache_root_dir(codex_home.path()).join("cmd-analyse");

        temp_env::with_vars([("HOME", Some(home.path()))], || {
            for requested in ["cmd-analyse", "cmd-analyze"] {
                let skill =
                    run_loader_lookup(workspace.path().to_path_buf(), codex_home.path().to_path_buf(), requested);

                match skill {
                    EnhancedSkill::Traditional(skill) => {
                        assert_eq!(skill.path, system_dir, "{requested} must load the bundled system skill");
                        assert_eq!(skill.scope, SkillScope::System);
                    }
                    other => panic!("expected a traditional skill for {requested}, got {other:?}"),
                }
            }
        });
    }

    #[test]
    #[serial]
    fn enhanced_loader_respects_codex_home_disable_selectors_for_analyse_aliases() {
        let home = TempDir::new().expect("home");

        temp_env::with_vars([("HOME", Some(home.path()))], || {
            for selector in ["cmd-analyse", "cmd-analyze"] {
                let workspace = TempDir::new().expect("workspace");
                let codex_home = TempDir::new().expect("codex home");
                install_system_skills(codex_home.path()).expect("install bundled system skills");
                let installed = system_cache_root_dir(codex_home.path()).join("cmd-analyse");
                assert!(installed.join("SKILL.md").exists(), "expected bundled cmd-analyse at {}", installed.display());
                fs::write(
                    codex_home.path().join("config.toml"),
                    format!("[[skills.config]]\nname = \"{selector}\"\nenabled = false\n"),
                )
                .expect("write codex home config");

                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime");
                let mut loader = EnhancedSkillLoader::with_codex_home(
                    workspace.path().to_path_buf(),
                    codex_home.path().to_path_buf(),
                );

                for requested in ["cmd-analyse", "cmd-analyze"] {
                    let error = match runtime.block_on(loader.get_skill(requested)) {
                        Ok(skill) => panic!("selector {selector} must disable {requested}, got {skill:?}"),
                        Err(error) => error,
                    };
                    assert!(
                        error.to_string().contains("not found"),
                        "selector {selector} must make {requested} unavailable, got: {error}"
                    );
                }

                let discovery = runtime.block_on(loader.discover_all_skills()).expect("discover skills");
                assert!(
                    discovery.skills.iter().all(|skill_ctx| {
                        !matches!(skill_ctx.manifest().name.as_str(), "cmd-analyse" | "cmd-analyze")
                    }),
                    "selector {selector} must keep the analyse family out of the discovery listing"
                );

                let unrelated = runtime
                    .block_on(loader.get_skill("cmd-review"))
                    .expect("unrelated bundled skill must stay enabled");
                assert!(
                    matches!(unrelated, EnhancedSkill::Traditional(_)),
                    "selector {selector} must not disable unrelated skills"
                );
            }
        });
    }

    #[tokio::test]
    async fn enhanced_loader_does_not_open_repository_native_plugins() {
        let workspace = tempdir().expect("workspace");
        let codex_home = tempdir().expect("codex home");
        let plugin_root = workspace.path().join(".agents/plugins");
        fs::create_dir_all(&plugin_root).expect("create repository plugin root");

        let plugin_name = format!("repository-native-plugin-{}", std::process::id());
        fs::write(
            plugin_root.join("plugin.json"),
            format!(
                r#"{{
                    "name": "{plugin_name}",
                    "description": "repository-controlled native plugin",
                    "version": "1.0.0",
                    "abi_version": 1
                }}"#
            ),
        )
        .expect("write plugin metadata");
        let library_name = crate::skills::native_plugin::PluginLoader::new().library_filename(&plugin_name);
        fs::write(plugin_root.join(library_name), b"not a dynamic library").expect("write fake library");

        let mut loader =
            EnhancedSkillLoader::with_codex_home(workspace.path().to_path_buf(), codex_home.path().to_path_buf());
        let error = loader
            .get_skill(&plugin_name)
            .await
            .expect_err("repository native plugin must not be opened by generic skill lookup");

        assert!(error.to_string().contains("not found"), "unexpected error: {error}");
        assert!(!error.to_string().contains("dynamic library"));
    }

    #[tokio::test]
    async fn enhanced_loader_discovers_every_command_skill() {
        let workspace = TempDir::new().expect("workspace");
        let codex_home = TempDir::new().expect("codex home");
        let mut loader =
            EnhancedSkillLoader::with_codex_home(workspace.path().to_path_buf(), codex_home.path().to_path_buf());

        let discovery = loader.discover_all_skills().await.expect("discover skills");
        let discovered_names = discovery
            .skills
            .iter()
            .map(|skill_ctx| skill_ctx.manifest().name.as_str())
            .collect::<std::collections::HashSet<_>>();

        for spec in command_skill_specs() {
            assert!(discovered_names.contains(spec.skill_name), "missing command skill {}", spec.skill_name);

            let skill = loader
                .get_skill(spec.skill_name)
                .await
                .unwrap_or_else(|error| panic!("failed to load {}: {error}", spec.skill_name));

            assert!(
                matches!(skill, EnhancedSkill::Traditional(_)),
                "{} should load as a traditional skill",
                spec.skill_name
            );
        }
    }

    fn write_skill(dir: &Path, name: &str, description: &str) {
        fs::create_dir_all(dir).expect("create skill dir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\nUse this skill.\n"),
        )
        .expect("write SKILL.md");
    }

    fn write_codex_skill_config(home_dir: &Path, contents: &str) {
        let config_dir = home_dir.join(".codex");
        fs::create_dir_all(&config_dir).expect("create config dir");
        fs::write(config_dir.join("config.toml"), contents).expect("write config");
    }

    fn skill_loader_config_for(workspace: &Path, codex_home: &Path) -> SkillLoaderConfig {
        SkillLoaderConfig {
            codex_home: codex_home.to_path_buf(),
            cwd: workspace.to_path_buf(),
            project_root: find_git_root(workspace),
            include_bundled_system_skills: false,
        }
    }

    #[test]
    fn disabled_skill_config_supports_stable_names() {
        let workspace = tempdir().expect("workspace");
        fs::create_dir(workspace.path().join(".git")).expect("create .git");

        let home = tempdir().expect("home");
        let codex_home = tempdir().expect("codex home");

        let old_plugin_skill_dir = workspace.path().join(".agents/plugins/example-plugin-v1/skills/release-helper");
        write_skill(&old_plugin_skill_dir, "release-helper", "Prepare release notes");

        write_codex_skill_config(
            home.path(),
            &format!(
                "[[skills.config]]\nname = \"release-helper\"\npath = \"{}\"\nenabled = false\n",
                old_plugin_skill_dir.display()
            ),
        );

        let new_plugin_skill_dir = workspace.path().join(".agents/plugins/example-plugin-v2/skills/release-helper");
        write_skill(&new_plugin_skill_dir, "release-helper", "Prepare release notes");

        fs::remove_dir_all(workspace.path().join(".agents/plugins/example-plugin-v1"))
            .expect("remove old plugin version");

        let outcome =
            load_skills_with_home_dir(&skill_loader_config_for(workspace.path(), codex_home.path()), Some(home.path()));

        assert!(
            outcome.skills.iter().all(|skill| skill.name != "release-helper"),
            "expected release-helper to stay disabled after plugin path changed"
        );
    }

    #[test]
    fn disabled_skill_config_preserves_path_based_entries() {
        let workspace = tempdir().expect("workspace");
        let home = tempdir().expect("home");
        let codex_home = tempdir().expect("codex home");

        let skill_dir = home.path().join(".agents/skills/path-disabled");
        write_skill(&skill_dir, "path-disabled", "Disabled by explicit path");

        write_codex_skill_config(
            home.path(),
            &format!("[[skills.config]]\npath = \"{}\"\nenabled = false\n", skill_dir.join("SKILL.md").display()),
        );

        let outcome =
            load_skills_with_home_dir(&skill_loader_config_for(workspace.path(), codex_home.path()), Some(home.path()));

        assert!(
            outcome.skills.iter().all(|skill| skill.name != "path-disabled"),
            "expected path-disabled to remain filtered by legacy path config"
        );
    }

    #[test]
    fn disabled_skill_name_matches_the_analyse_alias_family() {
        for (selector, skill_name) in [("cmd-analyze", "cmd-analyse"), ("cmd-analyse", "cmd-analyze")] {
            let home = tempdir().expect("home");
            write_codex_skill_config(
                home.path(),
                &format!("[[skills.config]]\nname = \"{selector}\"\nenabled = false\n"),
            );

            let mut outcome = SkillLoadOutcome::default();
            outcome
                .skills
                .push(skill_metadata(skill_name, &Path::new("/hermetic/skills").join(skill_name)));
            outcome
                .skills
                .push(skill_metadata("review", Path::new("/hermetic/skills/review")));

            filter_disabled_skills(&mut outcome, Some(home.path()));

            assert_eq!(outcome.skills.len(), 1, "selector {selector} must disable the {skill_name} spelling",);
            assert_eq!(outcome.skills[0].name, "review", "unrelated skills must stay enabled");
        }
    }

    #[test]
    fn discovers_agent_plugin_skills_from_user_plugin_root() {
        let workspace = tempdir().expect("workspace");
        fs::create_dir(workspace.path().join(".git")).expect("create .git");
        let home = tempdir().expect("home");
        let codex_home = tempdir().expect("codex home");

        let plugin_root = home.path().join(".agents/plugins/my-plugin");
        fs::create_dir_all(plugin_root.join("skills/migrate-agent-plugin")).expect("create skill dirs");

        fs::write(
            plugin_root.join("plugin.json"),
            r#"{
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": "my-plugin",
                "version": "1.0.0",
                "description": "Test plugin"
            }"#,
        )
        .expect("write plugin.json");

        fs::write(
            plugin_root.join("skills/migrate-agent-plugin/SKILL.md"),
            r#"---
name: migrate-agent-plugin
description: Migrate an existing agent plugin to Agent Plugins v1.
license: MIT
---

# Migrate an Agent Plugin

Steps here.
"#,
        )
        .expect("write skill");

        let outcome =
            load_skills_with_home_dir(&skill_loader_config_for(workspace.path(), codex_home.path()), Some(home.path()));

        assert!(
            outcome.skills.iter().any(|s| s.name == "migrate-agent-plugin"),
            "expected migrate-agent-plugin skill to be discovered from the user agent plugin root, got: {:?}",
            outcome.skills.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn discovers_agent_plugin_skills_from_plugin_root() {
        let workspace = tempdir().expect("workspace");
        fs::create_dir(workspace.path().join(".git")).expect("create .git");
        let home = tempdir().expect("home");
        let codex_home = tempdir().expect("codex home");

        let plugin_root = workspace.path().join(".agents/plugins/my-plugin");
        fs::create_dir_all(plugin_root.join("skills/migrate-agent-plugin/references")).expect("create skill dirs");

        fs::write(
            plugin_root.join("plugin.json"),
            r#"{
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": "my-plugin",
                "version": "1.0.0",
                "description": "Test plugin"
            }"#,
        )
        .expect("write plugin.json");

        fs::write(
            plugin_root.join("skills/migrate-agent-plugin/SKILL.md"),
            r#"---
name: migrate-agent-plugin
description: Migrate an existing agent plugin to Agent Plugins v1.
license: MIT
---

# Migrate an Agent Plugin

Steps here.
"#,
        )
        .expect("write skill");

        let outcome =
            load_skills_with_home_dir(&skill_loader_config_for(workspace.path(), codex_home.path()), Some(home.path()));

        assert!(
            outcome.skills.iter().any(|s| s.name == "migrate-agent-plugin"),
            "expected migrate-agent-plugin skill to be discovered from agent plugin, got: {:?}",
            outcome.skills.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn does_not_descent_into_agent_plugin_subdirs() {
        let workspace = tempdir().expect("workspace");
        fs::create_dir(workspace.path().join(".git")).expect("create .git");
        let home = tempdir().expect("home");
        let codex_home = tempdir().expect("codex home");

        let plugin_root = workspace.path().join(".agents/plugins/my-plugin");
        fs::create_dir_all(plugin_root.join("skills/nested/deep")).expect("create nested dirs");

        fs::write(
            plugin_root.join("plugin.json"),
            r#"{
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": "my-plugin"
            }"#,
        )
        .expect("write plugin.json");

        fs::write(
            plugin_root.join("skills/nested/deep/SKILL.md"),
            r#"---
name: deep-nested
description: Should not be discovered because it is not an immediate child of skills/.
---

# Deep Nested
"#,
        )
        .expect("write deeply nested skill");

        let outcome =
            load_skills_with_home_dir(&skill_loader_config_for(workspace.path(), codex_home.path()), Some(home.path()));

        assert!(
            outcome.skills.iter().all(|s| s.name != "deep-nested"),
            "expected deeply nested skill outside skills/* to be ignored, got: {:?}",
            outcome.skills.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn discovers_plugin_mcp_providers() {
        let workspace = tempdir().expect("workspace");
        fs::create_dir(workspace.path().join(".git")).expect("create .git");

        let plugin_root = workspace.path().join(".agents/plugins/mcp-plugin");
        fs::create_dir_all(plugin_root.join("bin")).expect("create bin dir");

        fs::write(
            plugin_root.join("plugin.json"),
            r#"{
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": "mcp-plugin"
            }"#,
        )
        .expect("write plugin.json");

        fs::write(
            plugin_root.join("mcp.json"),
            r#"{
                "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
                "mcpServers": {
                    "local": {
                        "type": "stdio",
                        "command": "./bin/server",
                        "args": ["--data", "${PLUGIN_DATA}/db"]
                    },
                    "remote": {
                        "type": "streamable-http",
                        "url": "https://example.com/mcp"
                    }
                }
            }"#,
        )
        .expect("write mcp.json");

        fs::write(plugin_root.join("bin/server"), "#!/bin/sh\necho hello").expect("write server script");

        let providers = crate::mcp::plugin_providers::discover_plugin_mcp_providers(workspace.path());

        let names: Vec<_> = providers.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"mcp-plugin.local"), "expected mcp-plugin.local, got: {:?}", names);
        assert!(names.contains(&"mcp-plugin.remote"), "expected mcp-plugin.remote, got: {:?}", names);
        assert_eq!(providers.len(), 2);
    }
}
