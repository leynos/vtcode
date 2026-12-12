//! Shared fixtures and protocol harness for ACP prompt, provider, session, and tool tests.
use super::super::ZedAgentSetup;
use super::prompt::*;
use super::provider::*;
use super::*;

mod active_prompt_tests;
mod archive_test_support;
mod client;
mod lody_background_fixtures;
mod lody_delegation_fixtures;
mod lody_management;
mod lody_management_assertions;
mod lody_management_errors;
mod lody_management_projection;
mod lody_management_reads;
mod lody_nested_management;
mod lody_prompt_delegation;
mod lody_prompt_delegation_rewrite;
mod lody_prompt_delegation_shared_controller;
mod lody_prompt_delegation_support;
mod lody_support;
mod prompt;
mod provider;
mod provider_transport;
mod session;
mod tools;

use agent_client_protocol::{Channel, on_receive_notification};
use assert_fs::TempDir;
use async_trait::async_trait;
use diapason_config::SubagentDiscoveryInput;
use diapason_config::auth::AuthCredentialsStoreMode;
use diapason_config::core::{CustomProviderConfig, CustomProviderRequestPolicyConfig};
use diapason_core::config::core::PromptCachingConfig;
use diapason_core::config::types::{
    AgentConfig as CoreAgentConfig, ModelSelectionSource, ReasoningEffortLevel, UiSurfacePreference,
};
use diapason_core::config::{AgentClientProtocolZedConfig, CommandsConfig, DiapasonConfig, ToolsConfig};
use diapason_core::core::agent::snapshots::{DEFAULT_CHECKPOINTS_ENABLED, DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_SNAPSHOTS};
use diapason_core::core::threads::{ThreadBootstrap, ThreadManager};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

mod prompt_fixtures;
pub(super) mod provider_runtime_fixtures;

use archive_test_support::{EnvGuard, SESSION_DIR_ENV, lock_history_test_guard};
use prompt_fixtures::*;
use provider_runtime_fixtures::*;

pub(super) use prompt_fixtures::{
    PROMPT_PROVIDER_TEST_LOCK, PromptProviderFactoryGuard, build_wire_test_agent_with_providers,
    build_wire_test_agent_with_providers_and_permission_mode,
};
