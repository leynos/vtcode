//! Tests subagent configuration, execution, lifecycle, and background task behaviour.
use super::*;
use crate::config::constants::models;
use crate::config::constants::tools;
use crate::config::models::{ModelId, Provider};
use crate::llm::provider::ToolDefinition;
use crate::llm::provider::{Message, MessageContent, MessageRole};
use crate::tools::exec_session::ExecSessionManager;
use crate::tools::registry::PtySessionManager;
use anyhow::{Result, anyhow};
use diapason_config::core::permissions::{AgentPermissionsConfig, PermissionDefault};
use diapason_config::{
    HookCommandConfig, HookGroupConfig, HooksConfig, IsolationMode, SubagentMcpServer, SubagentMemoryScope,
    SubagentSource, SubagentSpec,
};
use rstest::fixture;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::Notify;

fn readonly_agent_permissions() -> AgentPermissionsConfig {
    let mut permissions = AgentPermissionsConfig::new(PermissionDefault::Deny);
    permissions.allow = vec![tools::READ_FILE.to_string()];
    permissions
}

fn test_controller_config(workspace_root: PathBuf, vt_cfg: DiapasonConfig) -> SubagentControllerConfig {
    let pty_sessions = PtySessionManager::new(workspace_root.clone(), vt_cfg.pty.clone());
    let exec_sessions = ExecSessionManager::new(workspace_root.clone(), pty_sessions.clone());
    SubagentControllerConfig {
        workspace_root,
        parent_session_id: "parent-session".to_string(),
        parent_model: models::openai::GPT_5_6_SOL.to_string(),
        parent_provider: "openai".to_string(),
        parent_reasoning_effort: ReasoningEffortLevel::Medium,
        api_key: "test-key".to_string(),
        vt_cfg,
        openai_chatgpt_auth: None,
        depth: 0,
        workspace_gated: false,
        exec_sessions,
        output_reader: None,
        pty_manager: pty_sessions.manager().clone(),
        managed_background_runtime: false,
        lock_scope: None,
    }
}

pub(super) fn persisted_background_record_for_owner(
    id: &str,
    owner_session_id: Option<&str>,
) -> PersistedBackgroundRecord {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "agent_name": "worker",
        "display_label": "worker",
        "description": "worker",
        "source": "builtin",
        "color": null,
        "owner_session_id": owner_session_id,
        "session_id": format!("session-{id}"),
        "exec_session_id": format!("exec-session-{id}-1-1"),
        "desired_enabled": false,
        "status": "stopped",
        "created_at": "2026-08-28T00:00:00Z",
        "updated_at": "2026-08-28T00:00:00Z",
        "started_at": null,
        "ended_at": "2026-08-28T00:00:00Z",
        "pid": null,
        "prompt": "work",
        "summary": null,
        "error": null,
        "archive_path": null,
        "transcript_path": null,
        "max_turns": null,
        "model_override": null,
        "reasoning_override": null,
        "restart_attempts": 0
    }))
    .expect("persisted background record")
}

fn test_child_record(
    id: &str,
    session_id: &str,
    parent_thread_id: &str,
    spec: &SubagentSpec,
    status: SubagentStatus,
    depth: usize,
    child_controller: Option<Arc<SubagentController>>,
) -> ChildRecord {
    ChildRecord {
        id: id.to_string(),
        session_id: session_id.to_string(),
        parent_thread_id: parent_thread_id.to_string(),
        spec: spec.clone(),
        display_label: subagent_display_label(spec),
        status,
        background: false,
        depth,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        completed_at: status.is_terminal().then_some(Utc::now()),
        summary: None,
        error: None,
        terminal_classification: None,
        archive_metadata: None,
        archive_path: None,
        transcript_path: None,
        effective_config: Some(DiapasonConfig::default()),
        stored_messages: Vec::new(),
        last_prompt: Some(format!("prompt-{id}")),
        queued_prompts: VecDeque::new(),
        max_turns: None,
        model_override: None,
        reasoning_override: None,
        thread_handle: None,
        handle: None,
        notify: Arc::new(Notify::new()),
        worktree_path: None,
        worktree_claim: 0,
        child_controller,
        closed: false,
    }
}

mod background_command_tests {
    //! Background record ids and the managed-subagent launch command.
    use super::*;

    #[test]
    fn background_record_ids_are_stable_and_sanitized() {
        assert_eq!(background_record_id("Rust Engineer"), "background-Rust-Engineer");
        assert_eq!(background_record_id("plugin:reviewer/default"), "background-plugin-reviewer-default");
    }

    #[test]
    fn background_subagent_command_includes_expected_flags() {
        let workspace = std::env::current_dir().expect("workspace");
        let command = build_background_subagent_command(
            &workspace,
            "rust-engineer",
            "session-parent",
            "session-child",
            "Inspect the repo",
            Some(7),
            Some("gpt-5.6-luna"),
            Some("high"),
        )
        .expect("background command");

        assert!(command.len() >= 15);
        assert_eq!(command[1], "background-subagent");
        assert!(command.windows(2).any(|pair| pair == ["--agent-name", "rust-engineer"]));
        assert!(command.windows(2).any(|pair| pair == ["--parent-session-id", "session-parent"]));
        assert!(command.windows(2).any(|pair| pair == ["--session-id", "session-child"]));
        assert!(command.windows(2).any(|pair| pair == ["--prompt", "Inspect the repo"]));
        assert!(command.windows(2).any(|pair| pair == ["--max-turns", "7"]));
        assert!(command.windows(2).any(|pair| pair == ["--model-override", "gpt-5.6-luna"]));
        assert!(command.windows(2).any(|pair| pair == ["--reasoning-override", "high"]));
    }
}
mod background_ledger_lock_tests;
mod background_liveness_fault_tests;
mod background_liveness_launch_tests;
mod background_liveness_projection_tests;
mod background_liveness_support;
mod background_output_query_tests;
mod child_config_tests;
mod child_error_tests;
mod child_lifecycle_tests;
mod child_tool_filter_tests;
mod close_semantics_tests;
mod delegation_selection_tests;
mod grandchild_close_tests;
mod grandchild_resume_tests;
mod invocation_context_tests;
mod lifecycle_gate_tests;
mod lock_scope_tests;
mod memory_appendix_tests;
mod model_resolution_tests;
mod owner_scope_tests {
    //! Owner-scoped background records: persisted round-trips, per-owner
    //! isolation of the shared ledger, and owner-qualified record ids.
    //!
    //! The cases split by concern: `ledger` covers persistence and the shared
    //! workspace ledger, `refresh_launch` covers refresh adoption and managed
    //! process launch, and `support` holds the fixtures both share.
    use super::*;

    mod ledger;
    mod refresh_launch;
    mod support;
}
mod ownership_tests;
mod progress_observer_tests;
mod runtime_override_tests;
mod spawn_background_process_tests;
mod spawn_custom_policy_tests;
mod spawn_custom_tests;
mod spawn_limits_tests;
mod spawn_selection_tests;
mod tree_routing_tests;
mod wait_tests;

fn write_test_background_subagent(workspace_root: &std::path::Path) {
    let agent_dir = workspace_root.join(diapason_commons::workspace_dir_name()).join("agents");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::write(
        agent_dir.join("background-demo.md"),
        r#"---
name: background-demo
description: Minimal demo agent for the managed background subprocess flow.
tools:
  - command_session
background: true
maxTurns: 2
initialPrompt: Report readiness once.
---

Run the managed background demo.
"#,
    )
    .expect("write background agent");

    let scripts_dir = workspace_root.join("scripts");
    std::fs::create_dir_all(&scripts_dir).expect("scripts dir");
    let script_path = scripts_dir.join("demo-background-subagent.sh");
    std::fs::write(&script_path, "#!/bin/sh\nexit 0\n").expect("write background script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&script_path)
            .expect("background script metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script_path, permissions).expect("background script permissions");
    }
}

fn write_test_primary_agent(workspace_root: &std::path::Path) {
    let agent_dir = workspace_root.join(diapason_commons::workspace_dir_name()).join("agents");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::write(
        agent_dir.join("duck.md"),
        r#"---
name: duck
description: Discussion controller.
mode: primary
permissions:
  default: ask
---

Discuss before implementation.
"#,
    )
    .expect("write primary agent");
}

fn write_test_read_only_subagent(workspace_root: &std::path::Path) {
    let agent_dir = workspace_root.join(diapason_commons::workspace_dir_name()).join("agents");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::write(
        agent_dir.join("readonly-demo.md"),
        r#"---
name: readonly-demo
description: Read-only test child agent.
tools:
  - code_search
permissions:
  default: ask
---

Inspect the repository.
"#,
    )
    .expect("write read-only agent");
}

async fn wait_for_effective_model(controller: &SubagentController, target: &str) -> Result<String> {
    for _ in 0..50 {
        if let Ok(snapshot) = controller.snapshot_for_thread(TaskOwner::Workspace, target).await {
            return Ok(snapshot.effective_config.agent.default_model);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    Err(anyhow!("Subagent {target} did not capture an effective runtime configuration in time"))
}

/// Two sibling children, each owning a child-scoped controller with a running
/// grandchild, registered on one parent controller.
///
/// Shared by the sibling-isolation cases so the close and resume paths cannot
/// arrange the tree differently and prove different things.
struct SiblingControllers {
    _temp: TempDir,
    parent: SubagentController,
    controller_a: Arc<SubagentController>,
    controller_b: Arc<SubagentController>,
}

/// Builds a child-scoped controller holding one running grandchild.
async fn sibling_grandchild_controller(
    workspace: &std::path::Path,
    spec: &SubagentSpec,
    sibling: &str,
) -> SubagentController {
    let controller =
        SubagentController::new(test_controller_config(workspace.to_path_buf(), DiapasonConfig::default()))
            .await
            .expect("child controller");
    let session_id = format!("session-{sibling}");
    let grandchild_id = format!("{sibling}-grandchild");
    let grandchild_session_id = format!("session-{sibling}-grandchild");
    controller.state.write().await.children.insert(
        grandchild_id.clone(),
        test_child_record(&grandchild_id, &grandchild_session_id, &session_id, spec, SubagentStatus::Running, 2, None),
    );
    controller
}

/// A parent controller with two sibling children, each holding a grandchild.
#[fixture]
async fn sibling_controllers() -> SiblingControllers {
    let temp = TempDir::new().expect("tempdir");
    let parent = SubagentController::new(test_controller_config(temp.path().to_path_buf(), DiapasonConfig::default()))
        .await
        .expect("parent controller");
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "explorer")
        .expect("explorer");

    let controller_a = Arc::new(sibling_grandchild_controller(temp.path(), &spec, "a").await);
    let controller_b = Arc::new(sibling_grandchild_controller(temp.path(), &spec, "b").await);
    {
        let mut state = parent.state.write().await;
        state.children.insert(
            "a".to_string(),
            test_child_record(
                "a",
                "session-a",
                "parent-session",
                &spec,
                SubagentStatus::Running,
                1,
                Some(controller_a.clone()),
            ),
        );
        state.children.insert(
            "b".to_string(),
            test_child_record(
                "b",
                "session-b",
                "parent-session",
                &spec,
                SubagentStatus::Running,
                1,
                Some(controller_b.clone()),
            ),
        );
    }

    SiblingControllers { _temp: temp, parent, controller_a, controller_b }
}

fn read_only_test_spec(name: &str) -> SubagentSpec {
    SubagentSpec {
        name: name.to_string(),
        description: "test".to_string(),
        prompt: String::new(),
        tools: Some(vec![tools::READ_FILE.to_string()]),
        disallowed_tools: Vec::new(),
        model: None,
        colour: None,
        reasoning_effort: None,
        permissions: readonly_agent_permissions(),
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        hooks: None,
        background: false,
        mode: diapason_config::AgentMode::Subagent,
        max_turns: None,
        nickname_candidates: Vec::new(),
        initial_prompt: None,
        memory: None,
        isolation: None,
        aliases: Vec::new(),
        source: SubagentSource::Builtin,
        file_path: None,
        warnings: Vec::new(),
        tool_policy_overrides: BTreeMap::new(),
    }
}
