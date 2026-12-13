#![allow(
    missing_docs,
    clippy::expect_used,
    reason = "Intentional compatibility, platform, test, or API-shape suppression."
)]
use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

fn isolated_diapason_command() -> (TempDir, Command) {
    let home = tempfile::tempdir().expect("create temp home");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("diapason");
    let _configured_command = cmd
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("XDG_STATE_HOME", home.path().join(".state"))
        .env("XDG_DATA_HOME", home.path().join(".data"))
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .env_remove("DIAPASON_CONFIG_PATH")
        .current_dir(home.path())
        .env("NO_COLOR", "1");
    (home, cmd)
}

#[test]
fn diapason_help_command_succeeds() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _argument = cmd.arg("--help");
    let _assertion = cmd.assert().success();
}

#[test]
fn diapason_tool_policy_status_succeeds() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _argument = cmd.arg("tool-policy").arg("status");
    let _assertion = cmd.assert().success();
}

#[test]
fn diapason_tool_policy_help_succeeds() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _argument = cmd.arg("tool-policy").arg("--help");
    let _assertion = cmd.assert().success();
}

#[test]
fn diapason_positional_workspace_with_tool_policy_status_succeeds() {
    let (home, mut cmd) = isolated_diapason_command();
    let workspace = home.path().join("workspace");
    std::fs::create_dir(&workspace).expect("create workspace");

    let _argument = cmd.arg("workspace").arg("tool-policy").arg("status");
    let _assertion = cmd.assert().success();
}

#[test]
fn diapason_invalid_option_shows_usage_help() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _argument = cmd.arg("--definitely-invalid-option");
    let _assertion = cmd.assert().failure().stderr(contains("Usage: diapason"));
}

#[test]
fn diapason_binary_accepts_both_no_colour_spellings() {
    for flag in ["--no-colour", "--no-color"] {
        let (_home, mut cmd) = isolated_diapason_command();
        let _argument = cmd.arg(flag).arg("--help");
        let _assertion = cmd.assert().success().stdout(contains("--no-colour"));
    }
}

#[cfg(not(feature = "webmcp"))]
#[rstest::rstest]
#[case("serve")]
#[case("status")]
fn webmcp_rejects_explicit_activation_before_runtime(#[case] subcommand: &str) {
    let (_home, mut cmd) = isolated_diapason_command();
    // Invalid host configuration would fail runtime construction if reached.
    let _configured = cmd
        .env("TOKIO_WORKER_THREADS", "0")
        .args(["webmcp", subcommand])
        .timeout(std::time::Duration::from_secs(10));
    let _assertion = cmd.assert().failure().stdout("").stderr(contains("--features webmcp"));
}

#[cfg(feature = "webmcp")]
#[test]
fn webmcp_exposes_supported_commands() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _configured = cmd.args(["webmcp", "--help"]);
    let _assertion = cmd.assert().success().stdout(contains("serve")).stdout(contains("pair"));
}

#[rstest::rstest]
#[case("standard")]
#[case("zed")]
fn acp_exits_on_clean_input_eof(#[case] adapter: &str) {
    let (_home, mut cmd) = isolated_diapason_command();
    let _configured = cmd
        .env("OPENAI_API_KEY", "offline-fixture")
        .env("OPENAI_BASE_URL", "http://127.0.0.1:1/v1")
        .env("TOKIO_WORKER_THREADS", "1")
        .args([
            "--provider", "openai", "--model", "gpt-4",
            "-c", "acp.enabled=true", "-c", "acp.zed.enabled=true",
            "acp", adapter,
        ])
        .write_stdin(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{}}}\n".as_slice())
        .timeout(std::time::Duration::from_secs(10));
    let _assertion = cmd.assert().success();
}

#[rstest::rstest]
#[case(&[])]
#[case(&["--quiet"])]
#[case(&["--provider", "openai"])]
fn no_command_prints_usage_offline(#[case] options: &[&str]) {
    let (home, mut cmd) = isolated_diapason_command();
    let _configured = cmd
        .env_clear()
        .env("USER", "fixture")
        .env("HOME", home.path())
        .env("NO_COLOR", "1")
        .args(options)
        .timeout(std::time::Duration::from_secs(5));
    let _assertion = cmd.assert().success().stdout(contains("Usage: diapason [OPTIONS]")).stderr("");
    assert!(!home.path().join(".diapason").exists());
}

#[rstest::rstest]
#[case(&["telemetry", "status", "--json"], "status")]
#[case(&["telemetry", "doctor"], "doctor")]
fn telemetry_is_offline_and_redacted(#[case] options: &[&str], #[case] operation: &str) -> anyhow::Result<()> {
    let (home, mut cmd) = isolated_diapason_command();
    std::fs::write(
        home.path().join("trusted.toml"),
        r#"
        [telemetry.otel]
        enabled = true
        [telemetry.otel.traces]
        exporter = "otlp"
        endpoint = "https://collector.example/CANARY"
    "#,
    )?;
    let _configured = cmd
        .env_clear()
        .env("HOME", home.path())
        .env("USER", "fixture")
        .env("OTEL_EXPORTER_OTLP_HEADERS", "key=CANARY")
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "https://env.example/CANARY")
        .args(["-c", "trusted.toml"])
        .args(["-c", "telemetry.otel.metrics.endpoint=https://cli.example/CANARY"])
        .args(options)
        .timeout(std::time::Duration::from_secs(5));
    let output = cmd.output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("CANARY"));
    }
    let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(status["operation"], operation);
    assert_eq!(status["signals"]["traces"]["origin"], "https://collector.example");
    assert_eq!(status["sources"]["traces.endpoint"], "explicit_file");
    assert_eq!(status["signals"]["metrics"]["origin"], "https://cli.example");
    assert_eq!(status["sources"]["metrics.endpoint"], "cli");
    assert_eq!(status["signals"]["logs"]["origin"], "https://env.example");
    assert_eq!(status["sources"]["logs.endpoint"], "environment");
    assert_eq!(status["signals"]["traces"]["selected"], true);
    assert_eq!(status["export_started"], false);
    Ok(())
}

#[rstest::rstest]
fn telemetry_is_offline_when_invalid() -> anyhow::Result<()> {
    let (home, mut cmd) = isolated_diapason_command();
    std::fs::write(home.path().join("invalid.toml"), "[telemetry.otel]\nunknown = 'CANARY'")?;
    let _configured = cmd
        .env_clear()
        .env("HOME", home.path())
        .env("USER", "fixture")
        .args(["-c", "invalid.toml", "telemetry", "doctor"])
        .timeout(std::time::Duration::from_secs(5));
    let output = cmd.output()?;
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("CANARY"));
    let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(status, serde_json::json!({"valid":false,"export_started":false}));
    Ok(())
}

#[rstest::rstest]
#[case(&["--no-otel", "telemetry", "status", "--json"], "false")]
#[case(&["telemetry", "status", "--json"], "true")]
fn telemetry_is_offline_with_veto(#[case] options: &[&str], #[case] disabled: &str) -> anyhow::Result<()> {
    let (home, mut cmd) = isolated_diapason_command();
    std::fs::write(home.path().join("trusted.toml"), "[telemetry.otel]\nenabled = true")?;
    let _configured = cmd
        .env_clear()
        .env("HOME", home.path())
        .env("USER", "fixture")
        .env("OTEL_SDK_DISABLED", disabled)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "https://env.example/CANARY")
        .args(["-c", "trusted.toml"])
        .args(options)
        .timeout(std::time::Duration::from_secs(5));
    let output = cmd.output()?;
    assert!(output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(status["enabled"], false);
    for signal in ["traces", "metrics", "logs"] {
        assert!(status["signals"][signal]["origin"].is_null());
        assert!(status["sources"].get(format!("{signal}.endpoint")).is_none());
    }
    Ok(())
}

#[rstest::rstest]
#[case(&["--no-otel", "telemetry", "doctor", "--send-test"], "false")]
#[case(&["telemetry", "doctor", "--send-test"], "true")]
fn telemetry_is_offline_when_probe_vetoed(#[case] options: &[&str], #[case] disabled: &str) -> anyhow::Result<()> {
    let (home, mut cmd) = isolated_diapason_command();
    std::fs::write(
        home.path().join("trusted.toml"),
        r#"
        [telemetry.otel]
        enabled = true
        [telemetry.otel.traces]
        exporter = "otlp"
        endpoint = "http://127.0.0.1:1/v1/traces"
    "#,
    )?;
    let output = cmd
        .env_clear()
        .env("HOME", home.path())
        .env("USER", "fixture")
        .env("OTEL_SDK_DISABLED", disabled)
        .args(["-c", "trusted.toml"])
        .args(options)
        .timeout(std::time::Duration::from_secs(5))
        .output()?;
    assert!(!output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(status["export_started"], false);
    Ok(())
}

#[rstest::rstest]
fn webmcp_exec_help_matches_feature() -> anyhow::Result<()> {
    let (_home, mut cmd) = isolated_diapason_command();
    let output = cmd.args(["exec", "--help"]).output()?;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).contains("--webmcp-origin"), cfg!(feature = "webmcp"));
    Ok(())
}

#[cfg(not(feature = "webmcp"))]
#[rstest::rstest]
fn webmcp_exec_refuses_before_runtime() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _assertion = cmd
        .env("TOKIO_WORKER_THREADS", "0")
        .args(["exec", "--webmcp-origin", "http://localhost:5173"])
        .timeout(std::time::Duration::from_secs(5))
        .assert()
        .failure()
        .stdout("")
        .stderr(contains("--features webmcp"));
}

#[rstest::rstest]
#[case(&["--theme", "ciapre-dark"])]
#[case(&["--tick-rate", "250"])]
#[case(&["-t", "1"])]
#[case(&["--frame-rate=60"])]
#[case(&["-f", "30"])]
#[case(&["exec", "--show-file-diffs", "hello"])]
#[case(&["acp", "standard", "--theme", "dark"])]
fn retired_presentation_flags_fail_before_startup(#[case] args: &[&str]) {
    let (home, mut cmd) = isolated_diapason_command();
    std::fs::write(home.path().join("config.toml"), "invalid = [").expect("malformed workspace fixture");
    let _assertion = cmd
        .args(args)
        .assert()
        .failure()
        .stdout("")
        .stderr(contains("terminal UI option and has been removed"));
    assert!(!home.path().join(".state").exists());
}

#[rstest::rstest]
fn usage_omits_retired_presentation_options() {
    let (_home, mut cmd) = isolated_diapason_command();
    let output = cmd.arg("--help").output().expect("render help");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("UTF-8 help");
    for option in ["--theme", "--frame-rate", "--tick-rate", "--show-file-diffs"] {
        assert!(!text.contains(option), "obsolete option {option} in help");
    }
    assert!(text.contains("--no-colour"));
}

#[rstest::rstest]
#[case("init")]
#[case("init-project")]
fn project_initialization_is_offline(#[case] command: &str) {
    use predicates::prelude::PredicateBooleanExt;
    let (home, mut cmd) = isolated_diapason_command();
    let _assertion = cmd
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .args(["--provider", "openai", command])
        .assert()
        .success()
        .stdout(contains("\x1b").not())
        .stderr(contains("API key").not());
    if command == "init" {
        assert!(home.path().join("AGENTS.md").is_file());
        assert!(home.path().join("sgconfig.yml").is_file());
    }
}

#[rstest::rstest]
#[case(None)]
#[case(Some("--no-colour"))]
#[case(Some("--no-color"))]
fn update_configuration_respects_plain_output(#[case] flag: Option<&str>) {
    let (_home, mut cmd) = isolated_diapason_command();
    if let Some(flag) = flag {
        let _configured = cmd.env_remove("NO_COLOR").arg(flag);
    }
    let result = cmd
        .args(["update", "--show-config"])
        .assert()
        .success()
        .stdout(contains("Update Configuration"));
    assert!(!result.get_output().stdout.contains(&0x1b));
}

#[rstest::rstest]
fn empty_secret_pipe_fails_before_storage() {
    let (_home, mut cmd) = isolated_diapason_command();
    let _assertion = cmd
        .args(["secret", "add", "anthropic"])
        .write_stdin("\n")
        .assert()
        .failure()
        .stderr(contains("API key cannot be empty"));
}

#[rstest::rstest]
#[case(&["chat"])]
#[case(&["chat-verbose"])]
#[case(&["continue"])]
#[case(&["--continue"])]
#[case(&["--continue-session"])]
#[case(&["--resume"])]
#[case(&["-r", "old"])]
#[case(&["--fork-session","old"])]
#[case(&["--session-id","suffix"])]
#[case(&["--summarize"])]
fn retired_sessions_fail_before_runtime(#[case] args: &[&str]) {
    let (_home, mut cmd) = isolated_diapason_command();
    let _result = cmd
        .env("TOKIO_WORKER_THREADS", "0")
        .args(args)
        .assert()
        .failure()
        .stdout("")
        .stderr(contains("has been removed"))
        .stderr(contains("diapason exec"));
}
