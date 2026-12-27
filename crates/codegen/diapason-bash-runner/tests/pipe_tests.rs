#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
//! Integration tests for pipe-based process spawning.
//!
//! These tests verify the async pipe spawning functionality works correctly
//! across different platforms.

use hashbrown::HashMap;
use std::path::Path;
use std::time::Duration;

use diapason_bash_runner::{
    PipeSpawnOptions, PipeStdinMode, collect_output_until_exit, spawn_pipe_process, spawn_pipe_process_no_stdin,
    spawn_pipe_process_with_options,
};

/// Only catches a hang: each wait it bounds is for something that must happen.
const TEST_HANG_LIMIT: Duration = Duration::from_secs(60);

fn find_python() -> Option<String> {
    for candidate in ["python3", "python"] {
        if let Ok(output) = std::process::Command::new(candidate).arg("--version").output()
            && output.status.success()
        {
            return Some(candidate.to_string());
        }
    }
    None
}

fn shell_command(script: &str) -> (String, Vec<String>) {
    if cfg!(windows) {
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        (cmd, vec!["/C".to_string(), script.to_string()])
    } else {
        ("/bin/sh".to_string(), vec!["-c".to_string(), script.to_string()])
    }
}

#[tokio::test]
async fn test_pipe_process_echo() -> anyhow::Result<()> {
    let (program, args) = shell_command("echo hello");
    let env: HashMap<String, String> = std::env::vars().collect();

    let spawned = spawn_pipe_process(&program, &args, Path::new("."), &env, &None).await?;

    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 5_000).await;
    let text = String::from_utf8_lossy(&output);

    assert!(text.contains("hello"), "expected 'hello' in output: {text:?}");
    assert_eq!(code, 0, "expected exit code 0");

    Ok(())
}

#[tokio::test]
async fn test_pipe_process_round_trips_stdin() -> anyhow::Result<()> {
    let Some(python) = find_python() else {
        eprintln!("python not found; skipping test_pipe_process_round_trips_stdin");
        return Ok(());
    };

    let args = vec![
        "-u".to_string(),
        "-c".to_string(),
        "import sys; print(sys.stdin.readline().strip())".to_string(),
    ];
    let env: HashMap<String, String> = std::env::vars().collect();

    let spawned = spawn_pipe_process(&python, &args, Path::new("."), &env, &None).await?;
    let writer = spawned.session.writer_sender();
    writer.send(b"roundtrip\n".to_vec()).await?;

    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 5_000).await;
    let text = String::from_utf8_lossy(&output);

    assert!(text.contains("roundtrip"), "expected pipe process to echo stdin: {text:?}");
    assert_eq!(code, 0, "expected python to exit cleanly");

    Ok(())
}

#[tokio::test]
async fn test_pipe_process_no_stdin() -> anyhow::Result<()> {
    // Test that spawn_process_no_stdin properly closes stdin
    let (program, args) = shell_command("echo no_stdin_test");
    let env: HashMap<String, String> = std::env::vars().collect();

    let spawned = spawn_pipe_process_no_stdin(&program, &args, Path::new("."), &env, &None).await?;

    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 5_000).await;
    let text = String::from_utf8_lossy(&output);

    assert!(text.contains("no_stdin_test"), "expected output: {text:?}");
    assert_eq!(code, 0);

    Ok(())
}

#[tokio::test]
async fn test_pipe_spawn_options() -> anyhow::Result<()> {
    let (program, args) = shell_command("echo options_test");

    let opts = PipeSpawnOptions::new(program, ".")
        .args(args)
        .stdin_mode(PipeStdinMode::Null)
        .lossless_output(true);

    let spawned = spawn_pipe_process_with_options(opts).await?;

    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 5_000).await;
    let text = String::from_utf8_lossy(&output);

    assert!(text.contains("options_test"), "expected output: {text:?}");
    assert_eq!(code, 0);

    Ok(())
}

#[tokio::test]
async fn test_process_handle_terminate() -> anyhow::Result<()> {
    // Spawn a long-running process and terminate it
    let (program, args) = if cfg!(windows) {
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        (cmd, vec!["/C".to_string(), "ping -n 100 127.0.0.1".to_string()])
    } else {
        ("/bin/sh".to_string(), vec!["-c".to_string(), "sleep 100".to_string()])
    };

    let env: HashMap<String, String> = std::env::vars().collect();
    let spawned = spawn_pipe_process(&program, &args, Path::new("."), &env, &None).await?;

    // Terminate
    spawned.session.terminate();

    // Process should be terminated
    let terminated = || spawned.session.has_exited() || spawned.session.is_writer_closed();
    let _expired = tokio::time::timeout(TEST_HANG_LIMIT, async {
        while !terminated() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(terminated(), "the terminated process must be reported as exited");

    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn test_pipe_process_detaches_from_parent_session() -> anyhow::Result<()> {
    let parent_sid = nix::unistd::getsid(None)?.as_raw();
    let parent_pgid = nix::unistd::getpgrp().as_raw();

    let env: HashMap<String, String> = std::env::vars().collect();
    let (program, args) = shell_command("echo $$; sleep 0.2");
    let spawned = spawn_pipe_process(&program, &args, Path::new("."), &env, &None).await?;

    let mut output_rx = spawned.output_rx;
    let pid_bytes = tokio::time::timeout(TEST_HANG_LIMIT, output_rx.recv()).await??;
    let pid_text = String::from_utf8_lossy(&pid_bytes);
    let child_pid: i32 = pid_text
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing child pid output: {pid_text:?}"))?
        .parse()?;

    let child_sid = match nix::unistd::getsid(Some(nix::unistd::Pid::from_raw(child_pid))) {
        Ok(pid) => pid.as_raw(),
        Err(_) => {
            // Process may have already exited, which is fine
            return Ok(());
        }
    };

    let child_pgid = match nix::unistd::getpgid(Some(nix::unistd::Pid::from_raw(child_pid))) {
        Ok(pid) => pid.as_raw(),
        Err(_) => {
            // Process may have already exited, which is fine
            return Ok(());
        }
    };

    // Child should be detached via session or process group.
    assert!(
        child_sid != parent_sid || child_pgid != parent_pgid,
        "expected child to be detached (parent sid={parent_sid}, child sid={child_sid}, parent pgid={parent_pgid}, child pgid={child_pgid})"
    );

    let exit_code = spawned.exit_rx.await.unwrap_or(-1);
    assert_eq!(exit_code, 0, "expected process to exit cleanly");

    Ok(())
}

#[tokio::test]
async fn test_pipe_drains_stderr() -> anyhow::Result<()> {
    let Some(python) = find_python() else {
        eprintln!("python not found; skipping test_pipe_drains_stderr");
        return Ok(());
    };

    // Write to stderr only
    let script = "import sys; sys.stderr.write('stderr_output\\n'); sys.stderr.flush()";
    let args = vec!["-c".to_string(), script.to_string()];
    let env: HashMap<String, String> = std::env::vars().collect();

    let spawned = spawn_pipe_process(&python, &args, Path::new("."), &env, &None).await?;

    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 5_000).await;
    let text = String::from_utf8_lossy(&output);

    assert!(text.contains("stderr_output"), "expected stderr to be captured: {text:?}");
    assert_eq!(code, 0);

    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn test_pipe_reliable_output_preserves_high_volume_stream() -> anyhow::Result<()> {
    let script = "i=0; while [ $i -lt 20000 ]; do printf 'line-%05d\\n' \"$i\"; i=$((i+1)); done";
    let (program, args) = shell_command(script);
    let env: HashMap<String, String> = std::env::vars().collect();
    let spawned =
        spawn_pipe_process_with_options(PipeSpawnOptions::new(program, ".").args(args).env(env).lossless_output(true))
            .await?;

    let (output, code) = spawned.wait_with_output(10_000).await;
    let text = String::from_utf8_lossy(&output);

    assert_eq!(code, 0, "high-volume process should exit cleanly");
    let first_output = text.chars().take(80).collect::<String>();
    assert!(text.starts_with("line-00000\n"), "first output chunk was lost: {first_output:?}");
    assert!(text.contains("line-19999\n"), "last output chunk was lost");
    assert_eq!(text.lines().count(), 20_000);

    Ok(())
}

/// Kills the process whose ID a fixture wrote to a file, however the test ends.
#[cfg(unix)]
struct KillOnDrop(std::path::PathBuf);

#[cfg(unix)]
impl KillOnDrop {
    fn pid(&self) -> anyhow::Result<nix::unistd::Pid> {
        Ok(nix::unistd::Pid::from_raw(std::fs::read_to_string(&self.0)?.trim().parse()?))
    }
}

#[cfg(unix)]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Ok(pid) = self.pid() {
            let _result = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_reliable_wait_bounds_inherited_pipe_drain_after_child_exit() -> anyhow::Result<()> {
    // The background process inherits the output pipes and outlives the shell.
    // It leaves the process group, which is killed when the wait drops the
    // session, and the shell exits only once it has done so.
    let script = r#"perl -MPOSIX -e 'POSIX::setsid(); open my $f, ">", $ARGV[0] or die; print $f "$$\n"; close $f; exec "sleep", "300"' "$PID_FILE" &
while [ ! -s "$PID_FILE" ]; do sleep 0.01; done"#;
    let temp = assert_fs::TempDir::new()?;
    let background = KillOnDrop(temp.path().join("background.pid"));
    let (program, args) = shell_command(script);
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let _previous = env.insert("PID_FILE".to_owned(), background.0.display().to_string());
    let spawned = spawn_pipe_process_with_options(
        PipeSpawnOptions::new(program, ".")
            .args(args)
            .env(env)
            .stdin_mode(PipeStdinMode::Null)
            .lossless_output(true),
    )
    .await?;

    let timeout_ms = u64::try_from(TEST_HANG_LIMIT.as_millis())?;
    let (_, code) = tokio::time::timeout(TEST_HANG_LIMIT, spawned.wait_with_output(timeout_ms)).await?;
    assert_eq!(code, 0, "the direct shell process should exit successfully");
    assert!(
        nix::sys::signal::kill(background.pid()?, None).is_ok(),
        "the wait must return while the process holding the pipes is still running"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn test_pipe_legacy_output_receiver_does_not_wait_for_reliable_consumer() -> anyhow::Result<()> {
    let script = "i=0; while [ $i -lt 20000 ]; do printf 'line-%05d\\n' \"$i\"; i=$((i+1)); done";
    let (program, args) = shell_command(script);
    let env: HashMap<String, String> = std::env::vars().collect();
    let spawned = spawn_pipe_process(&program, &args, Path::new("."), &env, &None).await?;

    // This intentionally leaves `reliable_output_rx` untouched. Public legacy
    // callers must still drain the child through `output_rx` and receive its
    // exit notification without being blocked by the opt-in lossless stream.
    let (output, code) = collect_output_until_exit(spawned.output_rx, spawned.exit_rx, 10_000).await;
    let text = String::from_utf8_lossy(&output);

    assert_eq!(code, 0);
    assert!(text.starts_with("line-00000\n"));
    assert!(text.contains("line-19999\n"));

    Ok(())
}
