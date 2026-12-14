//! Exercises ANSI-containing file-tool results through the binary harness.

#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, test, or API-shape suppression."
)]
use anyhow::Result;
use assert_fs::TempDir;
use diapason_core::utils::ansi::{AnsiRenderer, MessageStyle};
use serde_json::json;
#[path = "support/private_tool.rs"]
mod private_tool;

#[tokio::test]
#[expect(clippy::panic_in_result_fn, reason = "test function, assertions are expected")]
async fn test_write_and_edit_rendered() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = private_tool::registry(temp_dir.path().to_path_buf()).await;
    let mut renderer = AnsiRenderer::stdout();
    if let Err(err) = registry.allow_all_tools().await {
        eprintln!("Skipping policy configuration in test: {err}");
    }

    let write_args = json!({
        "path": "file.txt",
        "content": "hello",
        "mode": "overwrite"
    });
    let write_res = private_tool::execute(&registry, "write_file", write_args).await?;
    assert!(write_res["success"].as_bool().unwrap_or(false));
    renderer.line(MessageStyle::Info, "write ok")?;

    let edit_args = json!({
        "path": "file.txt",
        "old_str": "hello",
        "new_str": "world"
    });
    let edit_res = private_tool::execute(&registry, "edit_file", edit_args).await?;
    assert!(edit_res["success"].as_bool().unwrap_or(false));
    renderer.line(MessageStyle::Info, "edit ok")?;

    let read_args = json!({ "path": "file.txt" });
    let read_res = private_tool::execute(&registry, "read_file", read_args).await?;
    assert_eq!(read_res["content"], "world");

    Ok(())
}
