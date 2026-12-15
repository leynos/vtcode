//! OpenAI provider unit tests split by provider behaviour.

use super::super::CustomProviderAuthHandle;
use super::super::backend_setup::{
    CHATGPT_CODEX_BASE, ChatGptSubscriptionAuthSource, OpenAIBackendKind, OpenAIBackendRefreshBehaviour,
    OpenAIBackendSetup,
};
use super::super::tool_serialization;
use super::*;
use crate::provider::{LLMProvider, NormalizedStreamEvent, ParallelToolConfig};
use diapason_config::TimeoutsConfig;
use diapason_config::auth::{AuthCredentialsStoreMode, OpenAIChatGptAuthHandle, OpenAIChatGptSession};
use diapason_config::constants::urls;
use diapason_config::core::CustomProviderCommandAuthConfig;
use diapason_config::core::{
    CustomProviderApiFormat, CustomProviderConfig, CustomProviderProfileConfig, ModelConfig, OpenAIHostedShellConfig,
    OpenAIHostedShellDomainSecret, OpenAIHostedShellEnvironment, OpenAIHostedShellNetworkPolicy,
    OpenAIHostedShellNetworkPolicyType, OpenAIHostedSkill, OpenAIHostedSkillVersion, OpenAIServiceTier,
    PromptCacheRetention,
};
use diapason_config::{OpenAIAuthConfig, auth::OpenAIChatGptSessionRefresher};
use futures::StreamExt;
use reqwest::StatusCode;
use rig::providers::chatgpt::ChatGPTAuth as RigChatGptAuth;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ─── Test Fixtures ───────────────────────────────────────────────────────────

mod support;

use support::*;
pub(super) use support::{start_mock_server_or_skip, test_provider};

mod backend_auth;
mod cache_config;
mod chat_payloads;
mod chatgpt_history;
mod format_routing;
mod provider_capabilities;
mod request_execution;
mod responses_core;
mod responses_tools;
mod stream_requests;
mod tool_payloads;
