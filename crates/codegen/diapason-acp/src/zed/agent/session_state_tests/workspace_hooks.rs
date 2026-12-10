//! Workspace lifecycle-hook approval and provenance tests.
use super::*;
use assert_fs::TempDir;
use diapason_config::{HookCommandConfig, HookGroupConfig, WorkspaceHookCommand, WorkspaceLifecycleHooks};
use diapason_core::config::DiapasonConfig;
use std::ffi::OsString;

/// Points the user data roots at `root` for the life of the guard.
///
/// The dot-config manager resolves its roots once per process and caches the
/// manager, so the environment has to be redirected *before* the first lookup.
/// `DIAPASON_CONFIG` is not one of those roots: the path resolver ignores the
/// former application-specific overrides, so setting it would leave both the
/// approval write and the session lookup reading the developer's real
/// `config.toml`.
struct IsolatedUserDataDirs {
    previous: Vec<(&'static str, Option<OsString>)>,
    environment_lock: diapason_commons::env_lock::EnvGuard,
}

impl IsolatedUserDataDirs {
    /// Redirect every canonical XDG root under `root` while holding the
    /// process-wide environment lock, remembering the values to restore.
    fn set(root: &Path) -> Self {
        let environment_lock = diapason_commons::env_lock::lock();
        let mut previous = Vec::with_capacity(4);
        for (variable, directory) in [
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ] {
            previous.push((variable, std::env::var_os(variable)));
            environment_lock.set_var(variable, root.join(directory));
        }
        Self { previous, environment_lock }
    }
}

impl Drop for IsolatedUserDataDirs {
    fn drop(&mut self) {
        for (variable, previous) in &self.previous {
            self.environment_lock.restore_var(variable, previous.as_ref());
        }
    }
}

/// Fail closed unless a dot-config write target lives under `expected_root`.
fn assert_config_path_under(config_path: &Path, expected_root: &Path) {
    assert!(
        config_path.starts_with(expected_root),
        "the cached dot-config manager must write under the temporary user data root, got {}",
        config_path.display()
    );
}

#[test]
#[should_panic(expected = "the cached dot-config manager must write under the temporary user data root")]
fn already_initialized_manager_outside_the_temporary_root_is_rejected() {
    // A manager first used before the roots were redirected keeps its original
    // configuration file; the guard must reject that path rather than let the
    // approval be written elsewhere.
    assert_config_path_under(Path::new("/var/lib/diapason/config.toml"), Path::new("/tmp/diapason-temporary-root"));
}

#[tokio::test]
async fn new_session_restores_matching_workspace_hook_approval_before_session_start() {
    let workspace = TempDir::new().expect("temporary ACP hook workspace");
    let user_data = TempDir::new().expect("temporary user data directory");
    let marker = workspace.path().join("approved-session-start");
    let command = format!("touch {}", marker.display());
    // Redirect the user data roots before the first manager lookup: the
    // approval below is written through the process-wide dot-config manager,
    // so without this the test would persist it into the developer's own
    // `config.toml` and the session would read it back from there.
    let _user_data_guard = IsolatedUserDataDirs::set(user_data.path());
    diapason_core::utils::dot_config::initialize_dot_folder()
        .await
        .expect("initialize the dot-config folder for the hook approval");
    // The approval below is written through the process-wide manager. Prove
    // the resolved file lives under the redirected roots first, so a failed
    // redirection can never persist the approval into the developer's own
    // `config.toml`.
    let config_path = diapason_commons::diapason_paths::DiapasonPaths::resolve()
        .expect("resolve the redirected user data roots")
        .config_path("config.toml")
        .expect("resolve the dot-config file");
    assert!(
        config_path.starts_with(user_data.path()),
        "the dot-config file must live under the temporary user data root, got {}",
        config_path.display()
    );
    // Re-resolving the roots does not prove where the write lands: the manager
    // caches its roots on first use, so it may have been initialized from a
    // different root earlier in the process. Check the cached manager's own
    // write target and fail closed unless it is the redirected file.
    let cached_config_path = {
        let manager =
            diapason_core::utils::dot_config::get_dot_manager().expect("look up the process-wide dot-config manager");
        let guard = manager.lock().expect("lock the process-wide dot-config manager");
        guard.config_path().to_path_buf()
    };
    assert_config_path_under(&cached_config_path, user_data.path());
    assert_eq!(
        cached_config_path, config_path,
        "the cached dot-config manager must target the redirected configuration file"
    );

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
    diapason_core::utils::dot_config::update_lifecycle_hook_approval(
        workspace.path(),
        preview.command_digest().to_string(),
    )
    .await
    .expect("persist the hook approval for the workspace");

    let agent = build_agent_with_vt_config(workspace.path(), "duck", Some(&vt_config)).await;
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
