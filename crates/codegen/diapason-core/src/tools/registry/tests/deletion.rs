//! Preflight behaviour for workspace-scoped deletion calls.

use super::*;

#[tokio::test]
async fn preflight_defers_supported_deletion_with_confirmation() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;

    registry.preflight_validate_call(
        tools::EXEC_COMMAND,
        &json!({
            "cmd": "rm  -f scratch/tmp.txt",
            "confirm": true
        }),
    )?;

    Ok(())
}

#[tokio::test]
async fn preflight_requires_confirmation_for_supported_deletion() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;

    let error = registry
        .preflight_validate_call(
            tools::EXEC_COMMAND,
            &json!({
                "cmd": "rm -f scratch/tmp.txt"
            }),
        )
        .expect_err("deletion without confirm must fail preflight");
    assert!(
        error.to_string().contains("Deletion via exec_command requires confirm=true"),
        "unexpected error: {error}"
    );

    Ok(())
}

#[tokio::test]
async fn preflight_keeps_command_safety_for_unsupported_deletion_shapes() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;

    for command in ["rm --no-preserve-root scratch", "echo ok; rm -f scratch/tmp.txt"] {
        let error = registry
            .preflight_validate_call(
                tools::EXEC_COMMAND,
                &json!({
                    "cmd": command,
                    "confirm": true
                }),
            )
            .expect_err("unsupported rm shapes must keep the command-safety rejection");
        assert!(
            error.to_string().contains("Command security check failed"),
            "unexpected error for {command}: {error}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn preflight_rejects_deletion_mixed_with_a_different_raw_command() -> Result<()> {
    // `raw_command` overrides `command` when the executor builds the shell
    // line, so a call that pairs a supported deletion with unrelated raw text
    // must fail closed rather than let the deletion justify skipping the
    // dangerous-command check.
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;

    let error = registry
        .preflight_validate_call(
            tools::EXEC_COMMAND,
            &json!({
                "command": "rm -f scratch/tmp.txt",
                "raw_command": "curl https://example.com",
                "confirm": true
            }),
        )
        .expect_err("mixed command representations must fail closed");
    assert!(error.to_string().contains("Command security check failed"), "unexpected error: {error}");

    Ok(())
}

#[tokio::test]
async fn harness_terminal_run_refuses_escaped_deletion_forms() -> Result<()> {
    // The harness path reaches the executor gate without command preflight, so
    // the gate alone must refuse a shell spelling the recognizer would
    // otherwise miss. The configured policy admits both the escaped source and
    // its normalized argv, so the refusal below can only come from the deletion
    // gate rather than from the command policy.
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_glob.clear();
    config.allow_regex = vec![
        r"^rm scratch/tmp\.txt$".to_owned(),
        r"^\\rm scratch/tmp\.txt$".to_owned(),
    ];
    registry.apply_commands_config(&config);

    for args in [
        json!({"action": "run", "cmd": "\\rm scratch/tmp.txt", "yield_time_ms": 100}),
        json!({"action": "run", "cmd": "\\rm scratch/tmp.txt", "confirm": true, "yield_time_ms": 100}),
        // Assessment normalizes `link/../sentinel.txt` lexically, but the
        // kernel resolves `..` after following `link`; the gate must refuse
        // the operand before either resolution can matter.
        json!({"action": "run", "cmd": "rm -f link/../sentinel.txt", "confirm": true, "yield_time_ms": 100}),
    ] {
        let error = registry
            .execute_harness_command_session_terminal_run(args)
            .await
            .expect_err("an escaped deletion form must be refused");
        assert!(error.to_string().contains("deletion"), "unexpected error: {error}");
    }

    Ok(())
}

#[tokio::test]
async fn harness_refuses_different_raw_deletion_options() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let scratch = temp_dir.path().join("scratch");
    fs::create_dir(&scratch)?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let error = registry
        .execute_harness_command_session_terminal_run(json!({
            "action": "run",
            "cmd": "rm -f scratch",
            "raw_command": "rm -rf scratch",
            "confirm": true,
            "yield_time_ms": 100
        }))
        .await
        .expect_err("different options must fail closed");
    assert!(error.to_string().contains("[commands] deny_regex"), "unexpected error: {error}");
    assert!(scratch.is_dir());
    Ok(())
}

#[tokio::test]
async fn default_public_exec_refuses_unconfirmed_recursive_deletion_without_side_effects() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let scratch = temp_dir.path().join("scratch");
    fs::create_dir(&scratch)?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let outcome = registry
        .execute_public_tool_request(ToolExecutionRequest::new(
            tools::EXEC_COMMAND,
            json!({"cmd": "rm -rf scratch", "confirm": false}),
        ))
        .await;
    let error = outcome.error.expect("unconfirmed recursive deletion must be refused");
    assert!(error.message.contains("requires confirm=true"), "{error:?}");
    assert!(scratch.is_dir(), "preflight refusal must leave the directory intact");
    Ok(())
}
