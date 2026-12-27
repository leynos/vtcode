//! Workspace lifecycle-hook approval and provenance tests.
use super::*;
use assert_fs::TempDir;
use diapason_commons::env_lock::EnvGuard;
use diapason_config::{HookCommandConfig, HookGroupConfig, WorkspaceHookCommand, WorkspaceLifecycleHooks};
use diapason_core::config::DiapasonConfig;
use diapason_core::utils::dot_config::DotManager;
use std::ffi::OsString;

/// Environment variables that locate user data, with the directory each uses.
const USER_DIRECTORIES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
];

/// Redirects the user directories that are read from the environment to a
/// temporary root until dropped, including on panic. The caller's environment
/// lock must outlive it.
///
/// This is not for the configuration store, which every test injects. It covers
/// what still resolves those directories itself: loading the configuration
/// layers and the user instruction and agent files (issue #413), and auth
/// storage (issue #414). Remove it once those take injected paths.
struct RedirectedEnvUserDirs<'a> {
    environment: &'a EnvGuard,
    previous: [(&'static str, Option<OsString>); 4],
}

impl<'a> RedirectedEnvUserDirs<'a> {
    fn new(environment: &'a EnvGuard, root: &Path) -> Self {
        let previous = USER_DIRECTORIES.map(|(variable, directory)| {
            let previous = std::env::var_os(variable);
            environment.set_var(variable, root.join(directory));
            (variable, previous)
        });
        Self { environment, previous }
    }
}

impl Drop for RedirectedEnvUserDirs<'_> {
    fn drop(&mut self) {
        for (variable, previous) in &self.previous {
            self.environment.restore_var(variable, previous.as_ref());
        }
    }
}

/// A user configuration store whose directories all sit under `root`.
async fn initialized_user_store(root: &Path) -> DotManager {
    let directory = |name: &str| root.join(name).to_string_lossy().into_owned();
    let home = directory("home");
    let [config, data, state, cache] = USER_DIRECTORIES.map(|(_, name)| directory(name));
    let paths = diapason_commons::DiapasonPaths::from_environment(&[
        ("HOME", &home),
        ("XDG_CONFIG_HOME", &config),
        ("XDG_DATA_HOME", &data),
        ("XDG_STATE_HOME", &state),
        ("XDG_CACHE_HOME", &cache),
    ])
    .expect("resolve temporary user directories");
    let store = DotManager::from_paths(&paths).expect("create a temporary user store");
    store.initialize().await.expect("initialize the temporary user store");
    store
}

#[tokio::test]
async fn real_launch_options_save_workspace_trust_in_the_user_configuration() {
    let _history_test_guard = HISTORY_TEST_LOCK.lock().await;
    let environment = diapason_commons::env_lock::lock();
    let workspace = TempDir::new().expect("temporary launch workspace");
    let user_data = TempDir::new().expect("temporary user data directory");
    // A real launch loads the user instruction and agent files.
    let _redirect = RedirectedEnvUserDirs::new(&environment, user_data.path());
    let store = initialized_user_store(user_data.path()).await;
    let vt_config = DiapasonConfig::default();
    let options = crate::zed::session::AcpLaunchOptions::recording_user_trust(store.clone(), None, true);

    let _startup =
        crate::zed::session::prepare_acp_agent_startup(&test_core_config(workspace.path()), &vt_config, options)
            .await
            .expect("prepare a real ACP launch");

    let saved = store
        .workspace_trust_level(workspace.path())
        .await
        .expect("read the saved workspace trust");
    assert_eq!(saved, Some(vt_config.acp.zed.workspace_trust.to_workspace_trust_level()));
}

#[tokio::test]
async fn synchronizing_trust_never_downgrades_a_fully_trusted_workspace() {
    use crate::workspace::{DefaultWorkspaceTrustSynchronizer, WorkspaceTrustSyncOutcome, WorkspaceTrustSynchronizer};
    use diapason_core::config::WorkspaceTrustLevel::{FullAuto, ToolsPolicy};
    let workspace = TempDir::new().expect("temporary trusted workspace");
    let user_data = TempDir::new().expect("temporary user data directory");
    let store = initialized_user_store(user_data.path()).await;
    let synchronizer = DefaultWorkspaceTrustSynchronizer::new(store.clone());

    for (requested, expected) in [
        (ToolsPolicy, WorkspaceTrustSyncOutcome::Upgraded { previous: None, new: ToolsPolicy }),
        (ToolsPolicy, WorkspaceTrustSyncOutcome::AlreadyMatches(ToolsPolicy)),
        (FullAuto, WorkspaceTrustSyncOutcome::Upgraded { previous: Some(ToolsPolicy), new: FullAuto }),
        (ToolsPolicy, WorkspaceTrustSyncOutcome::SkippedDowngrade(FullAuto)),
    ] {
        let outcome = synchronizer
            .synchronize(workspace.path(), requested)
            .await
            .expect("synchronize workspace trust");
        assert_eq!(outcome, expected);
    }

    let saved = store
        .workspace_trust_level(workspace.path())
        .await
        .expect("read the saved workspace trust");
    assert_eq!(saved, Some(FullAuto));
}

#[tokio::test]
async fn synchronizing_trust_writes_only_to_the_supplied_store() {
    use crate::workspace::{DefaultWorkspaceTrustSynchronizer, WorkspaceTrustSynchronizer};
    use diapason_core::config::WorkspaceTrustLevel::FullAuto;
    let workspace = TempDir::new().expect("temporary trusted workspace");
    let supplied_root = TempDir::new().expect("supplied user data directory");
    let other_root = TempDir::new().expect("other user data directory");
    let supplied = initialized_user_store(supplied_root.path()).await;
    let other = initialized_user_store(other_root.path()).await;

    let _outcome = DefaultWorkspaceTrustSynchronizer::new(supplied.clone())
        .synchronize(workspace.path(), FullAuto)
        .await
        .expect("synchronize workspace trust");

    let in_supplied = supplied
        .workspace_trust_level(workspace.path())
        .await
        .expect("read the supplied store");
    let in_other = other
        .workspace_trust_level(workspace.path())
        .await
        .expect("read the other store");
    assert_eq!(in_supplied, Some(FullAuto));
    assert_eq!(in_other, None);
}

#[tokio::test]
async fn new_session_restores_matching_workspace_hook_approval_before_session_start() {
    let environment = diapason_commons::env_lock::lock();
    let workspace = TempDir::new().expect("temporary ACP hook workspace");
    let user_data = TempDir::new().expect("temporary user data directory");
    let marker = workspace.path().join("approved-session-start");
    let command = format!("touch {}", marker.display());
    let store = initialized_user_store(user_data.path()).await;
    // A real session reads the user instruction and agent files.
    let _redirect = RedirectedEnvUserDirs::new(&environment, user_data.path());

    let mut vt_config = DiapasonConfig::default();
    vt_config.hooks.lifecycle.session_start.push(HookGroupConfig {
        matcher: None,
        hooks: vec![HookCommandConfig {
            kind: Default::default(),
            command: command.clone(),
            timeout_seconds: None,
        }],
    });
    vt_config.workspace_lifecycle_hooks = Some(WorkspaceLifecycleHooks {
        commands: vec![WorkspaceHookCommand {
            event: "session_start".to_string(),
            matcher: None,
            command: command.clone(),
            timeout_seconds: None,
        }],
    });
    let preview = LifecycleHookEngine::new_with_session_gated(
        workspace.path().to_path_buf(),
        &vt_config.hooks,
        SessionStartTrigger::NewSession,
        "approval-preview",
        true,
    )
    .expect("build the session-gated lifecycle hook engine")
    .expect("the workspace-controlled hook must produce a preview");
    store
        .update_lifecycle_hook_approval(workspace.path(), preview.command_digest().to_string())
        .await
        .expect("persist the hook approval for the workspace");

    let agent = build_agent_with_user_store(workspace.path(), "duck", Some(&vt_config), Some(store)).await;
    let result = agent.new_session(acp::NewSessionRequest::new(workspace.path())).await;
    let marker_was_created = marker.exists();

    assert!(result.is_ok(), "session should start after restoring its matching hook approval");
    assert!(marker_was_created, "matching persisted approval must be restored before SessionStart runs");
}

#[tokio::test]
async fn new_session_preserves_workspace_hook_provenance_gate() {
    for (workspace_controlled, expected_gated) in [(true, true), (false, false)] {
        let workspace = TempDir::new().expect("temporary ACP hook workspace");
        let command = ":".to_string();
        let mut config = DiapasonConfig::default();
        config.hooks.lifecycle.session_start = vec![HookGroupConfig {
            matcher: None,
            hooks: vec![HookCommandConfig {
                command: command.clone(),
                ..HookCommandConfig::default()
            }],
        }];
        config.workspace_lifecycle_hooks = Some(if workspace_controlled {
            WorkspaceLifecycleHooks {
                commands: vec![WorkspaceHookCommand {
                    event: "session_start".to_string(),
                    matcher: None,
                    command,
                    timeout_seconds: None,
                }],
            }
        } else {
            WorkspaceLifecycleHooks::default()
        });

        let agent = build_agent_with_vt_config(workspace.path(), "duck", Some(&config)).await;
        let session_id = agent
            .new_session(acp::NewSessionRequest::new(workspace.path()))
            .await
            .expect("construct ACP session with lifecycle hooks")
            .session_id;
        let hooks = agent
            .session_handle(&session_id)
            .expect("ACP session lookup")
            .expect("registered ACP session")
            .lifecycle_hooks()
            .expect("lifecycle hook lookup")
            .expect("configured lifecycle hook engine");

        assert_eq!(
            hooks.workspace_gated(),
            expected_gated,
            "ACP session must preserve whether the loader attributed hooks to the workspace"
        );
    }
}
