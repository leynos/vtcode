//! The burst control must complete without a sampler-imposed idle period.
#[path = "support/hang_limit.rs"]
mod hang_limit;

use hang_limit::TEST_HANG_LIMIT;
use rstest::rstest;

#[rstest]
fn burst_completion_stops_sampling() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let mut command = assert_cmd::cargo::cargo_bin_cmd!("diapason");
    let _configured = command
        .env_clear()
        .env("HOME", home.path())
        .env("NO_COLOR", "1")
        .env("TOKIO_WORKER_THREADS", "1")
        .current_dir(home.path())
        .args([
            "bench-allocator",
            "--bursts",
            "1",
            "--concurrency",
            "1",
            "--tokens-per-task",
            "1",
            "--idle-seconds",
            "0",
        ])
        .timeout(TEST_HANG_LIMIT);
    let output = command.output()?;
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{diagnostics}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("post_burst_mb"));
    assert!(!diagnostics.contains("VERDICT"));
    let expected = if cfg!(feature = "profiling") {
        "profiling"
    } else if cfg!(all(feature = "allocator-jemalloc", unix)) {
        "jemalloc"
    } else if cfg!(feature = "allocator-jemalloc") {
        "system"
    } else {
        "mimalloc"
    };
    assert!(diagnostics.contains(&format!("allocator: {expected}")), "{diagnostics}");
    Ok(())
}
