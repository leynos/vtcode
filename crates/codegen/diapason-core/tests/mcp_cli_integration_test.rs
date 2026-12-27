#![allow(
    missing_docs,
    clippy::expect_used,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
use assert_fs::TempDir;
use diapason_commons::StaticWorkspacePaths;
use diapason_config::defaults::WorkspacePathsDefaults;
use diapason_core::mcp::cli::{
    AddArgs, AddMcpStdioArgs, AddMcpTransportArgs, LoginArgs, LogoutArgs, McpCommands, handle_mcp_command,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Builds a defaults provider whose user and system layers live under `root`.
///
/// The provider reads no environment variables and never touches the real user
/// directories, so the commands under test stay hermetic.
fn defaults_under(root: &Path) -> WorkspacePathsDefaults<StaticWorkspacePaths> {
    let paths = StaticWorkspacePaths::new(root, root.join("workspace"));
    WorkspacePathsDefaults::new(Arc::new(paths))
        .with_home_paths(vec![user_config_path(root)])
        .with_system_config_paths(vec![system_config_path(root)])
}

fn user_config_path(root: &Path) -> PathBuf {
    root.join("user").join("config.toml")
}

fn system_config_path(root: &Path) -> PathBuf {
    root.join("system").join("config.toml")
}

fn write_config(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().expect("config path has a parent")).expect("create config dir");
    fs::write(path, contents).expect("write config");
}

fn stdio_provider_toml(name: &str, command: &str) -> String {
    format!("[[mcp.providers]]\nname = \"{name}\"\ncommand = \"{command}\"\nargs = []\nenabled = true\n")
}

#[tokio::test]
async fn mcp_login_reports_missing_provider() {
    let temp_dir = TempDir::new().expect("temp dir");
    write_config(&user_config_path(temp_dir.path()), "");
    let defaults = defaults_under(temp_dir.path());

    let err = handle_mcp_command(McpCommands::Login(LoginArgs { name: "mock".to_string() }), &defaults)
        .await
        .expect_err("login should require a configured provider");

    assert!(err.to_string().contains("No MCP provider named 'mock' found."));
}

#[tokio::test]
async fn mcp_logout_reports_missing_provider() {
    let temp_dir = TempDir::new().expect("temp dir");
    write_config(&user_config_path(temp_dir.path()), "");
    let defaults = defaults_under(temp_dir.path());

    let err = handle_mcp_command(McpCommands::Logout(LogoutArgs { name: "mock".to_string() }), &defaults)
        .await
        .expect_err("logout should require a configured provider");

    assert!(err.to_string().contains("No MCP provider named 'mock' found."));
}

#[tokio::test]
async fn mcp_add_reads_and_writes_the_supplied_user_config() {
    let temp_dir = TempDir::new().expect("temp dir");
    let user_config = user_config_path(temp_dir.path());
    write_config(&user_config, &stdio_provider_toml("distinctive-provider", "npx"));
    let defaults = defaults_under(temp_dir.path());

    let add = AddArgs {
        name: "added-provider".to_string(),
        transport_args: AddMcpTransportArgs {
            stdio: Some(AddMcpStdioArgs {
                command: vec!["uvx".to_string(), "mcp-server-time".to_string()],
                env: Vec::new(),
                working_directory: None,
            }),
            streamable_http: None,
        },
        max_concurrent_requests: None,
        disabled: false,
    };
    handle_mcp_command(McpCommands::Add(add), &defaults)
        .await
        .expect("add should succeed");

    let contents = fs::read_to_string(&user_config).expect("read user config");
    assert!(contents.contains("name = \"distinctive-provider\""), "existing provider was lost: {contents}");
    assert!(contents.contains("name = \"added-provider\""), "new provider was not written: {contents}");
}

#[tokio::test]
async fn mcp_login_honours_providers_from_the_system_layer() {
    let temp_dir = TempDir::new().expect("temp dir");
    write_config(&system_config_path(temp_dir.path()), &stdio_provider_toml("system-provider", "npx"));
    write_config(&user_config_path(temp_dir.path()), "");
    let defaults = defaults_under(temp_dir.path());

    let err = handle_mcp_command(McpCommands::Login(LoginArgs { name: "system-provider".to_string() }), &defaults)
        .await
        .expect_err("login should reject a stdio provider before any OAuth work");

    assert!(err.to_string().contains("uses stdio transport"), "unexpected error: {err}");
}
