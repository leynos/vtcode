//! Linux feasibility probe for RFC 0001. No result authorizes execution.
#[cfg(target_os = "linux")]
mod fixtures;
mod graph;
mod legacy;
mod worker;

#[cfg(target_os = "linux")]
use monotony::{MonotonicClock, StdMonotonicClock};
use std::process::ExitCode;
#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
fn wait_worker(child: &mut Child, remaining: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};

    // Poll only this worker. A process-wide SIGCHLD handler can fail in a sandbox.
    if let Some(status) = child.try_wait()? {
        return Ok(Some(status));
    }
    let fd = pidfd_open(Pid::from_child(child), PidfdFlags::empty())?;
    let mut events = [PollFd::new(&fd, PollFlags::IN)];
    let timeout = remaining.try_into().map_err(|_error| std::io::ErrorKind::InvalidInput)?;
    if poll(&mut events, Some(&timeout))? == 0 {
        return Ok(None);
    }
    child
        .try_wait()?
        .map(Some)
        .ok_or_else(|| std::io::Error::other("worker status unavailable"))
}

#[cfg(target_os = "linux")]
fn collect(
    child: &mut Child,
    started: Instant,
    budget: Duration,
    clock: &dyn MonotonicClock,
) -> Result<i32, &'static str> {
    collect_with(child, started, budget, clock, wait_worker)
}

#[cfg(target_os = "linux")]
fn collect_with(
    child: &mut Child,
    started: Instant,
    budget: Duration,
    clock: &dyn MonotonicClock,
    wait: impl FnOnce(&mut Child, Duration) -> std::io::Result<Option<std::process::ExitStatus>>,
) -> Result<i32, &'static str> {
    let elapsed = || clock.now().saturating_duration_since(started);
    let result = match budget.checked_sub(elapsed()) {
        Some(remaining) => wait(child, remaining),
        None => Ok(None),
    };
    match result {
        Ok(Some(status)) if elapsed() <= budget => status.code().ok_or("fault:worker"),
        Ok(Some(_)) => Err("fault:timeout"),
        pending => {
            // A racing exit can make kill fail. Reap in either case.
            let _kill = child.kill();
            let _status = child.wait().map_err(|_error| "fault:worker")?;
            Err(if pending.is_err() {
                "fault:worker"
            } else {
                "fault:timeout"
            })
        }
    }
}

#[cfg(target_os = "linux")]
fn supervise(mode: &str, input: Stdio, output: Stdio, millis: u64) -> Result<u8, &'static str> {
    let clock = StdMonotonicClock;
    let started = clock.now();
    let mut child = Command::new("/proc/self/exe")
        .arg(mode)
        .env_clear()
        .stdin(input)
        .stdout(output)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_error| "fault:worker")?;
    let code = collect(&mut child, started, Duration::from_millis(millis), &clock)?;
    u8::try_from(code).map_err(|_error| "fault:worker")
}

#[cfg(not(target_os = "linux"))]
fn probe() -> Result<&'static str, &'static str> {
    Err("fault:unsupported")
}

#[cfg(target_os = "linux")]
fn sealed_output(mode: &str, expected: u8, deadline: u64) -> Result<std::fs::File, &'static str> {
    let graph = evidence_file()?;
    let output = graph.try_clone().map_err(|_error| "fault:worker")?;
    match supervise(mode, Stdio::inherit(), output.into(), deadline)? {
        code if code == expected => (),
        worker::SOURCE => return Err("fault:source"),
        worker::PARSE => return Err("fault:parse"),
        _ => return Err("fault:worker"),
    }
    seal(graph)
}

#[cfg(target_os = "linux")]
fn evidence_file() -> Result<std::fs::File, &'static str> {
    use rustix::fs::{MemfdFlags, memfd_create};
    memfd_create("evidence", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)
        .map(std::fs::File::from)
        .map_err(|_error| "fault:worker")
}

#[cfg(target_os = "linux")]
fn seal(mut graph: std::fs::File) -> Result<std::fs::File, &'static str> {
    use rustix::fs::{SealFlags, fcntl_add_seals};
    use std::io::Seek;
    let seals = SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL;
    fcntl_add_seals(&graph, seals).map_err(|_error| "fault:worker")?;
    graph.rewind().map_err(|_error| "fault:worker")?;
    Ok(graph)
}

#[cfg(target_os = "linux")]
fn compare_legacy() -> Result<String, &'static str> {
    use std::io::Read;
    let file = sealed_output("--legacy-worker", worker::REPORT, 100)?;
    let mut bytes = Vec::new();
    if file.take(65537).read_to_end(&mut bytes).map_err(|_error| "fault:report")? > 65536 {
        return Err("fault:report");
    }
    let report: legacy::Report = serde_json::from_slice(&bytes).map_err(|_error| "fault:report")?;
    serde_json::to_string(&report).map_err(|_error| "fault:report")
}

#[cfg(target_os = "linux")]
fn probe() -> Result<&'static str, &'static str> {
    let graph = sealed_output("--parse", worker::PARSED, 250)?;
    match supervise("--evaluate", graph.into(), Stdio::null(), 100)? {
        worker::REVIEW => Ok("review"),
        _ => Err("fault:policy"),
    }
}

fn main() -> ExitCode {
    if let Some(mode) = std::env::args_os().nth(1) {
        #[cfg(target_os = "linux")]
        if mode == "--check-unit" || mode == "--check-root" {
            let result = std::env::args_os()
                .nth(2)
                .as_deref()
                .ok_or("fault:source")
                .and_then(|path| fixtures::check(path, mode == "--check-root"));
            println!("{}", result.unwrap_or_else(|fault| fault));
            return ExitCode::from(if result.is_ok() { 2 } else { 1 });
        }
        #[cfg(target_os = "linux")]
        if mode == "--check-manifest" {
            let result = supervise("--manifest-worker", Stdio::inherit(), Stdio::null(), 100);
            let message = match result {
                Ok(worker::DECLARED) => "declarations_valid",
                Ok(worker::INVALID) => "fault:manifest",
                Ok(worker::SOURCE) => "fault:source",
                Ok(_) => "fault:worker",
                Err(reason) => reason,
            };
            println!("{message}");
            return ExitCode::from(if result == Ok(worker::DECLARED) { 2 } else { 1 });
        }
        #[cfg(target_os = "linux")]
        if mode == "--compare-legacy" {
            let result = compare_legacy();
            println!("{}", result.as_deref().unwrap_or_else(|fault| *fault));
            return ExitCode::from(if result.is_ok() { 2 } else { 1 });
        }
        return ExitCode::from(worker::run(mode.to_str().unwrap_or_default()));
    }
    let result = probe();
    println!("{}", result.unwrap_or_else(|fault| fault));
    ExitCode::from(if result.is_ok() { 2 } else { 1 })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[rstest::rstest]
    fn exited_worker_returns_cached_status() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        let status = child.wait().unwrap();
        assert_eq!(wait_worker(&mut child, Duration::ZERO).unwrap(), Some(status));
    }

    #[rstest::rstest]
    fn unavailable_wait_kills_and_reaps_worker() {
        let mut child = Command::new("/usr/bin/sleep").arg("30").spawn().unwrap();
        let clock = StdMonotonicClock;
        let result = collect_with(&mut child, clock.now(), Duration::from_secs(5), &clock, |_, _| {
            Err(std::io::ErrorKind::Unsupported.into())
        });
        assert_eq!(result, Err("fault:worker"));
        assert!(!child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn a_fixture_worker_is_stopped_at_the_production_budget() {
        assert_eq!(fixtures::BUDGET_MS, 500);
        let mut child = Command::new("/usr/bin/sleep").arg("600").spawn().unwrap();
        let clock = StdMonotonicClock;
        let budget = Duration::from_millis(fixtures::BUDGET_MS);
        let result = collect(&mut child, clock.now(), budget, &clock);
        assert_eq!(result, Err("fault:timeout"));
        assert!(!child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn timeout_kills_and_reaps_waiting_worker() {
        let mut child = Command::new("/usr/bin/sleep").arg("30").spawn().unwrap();
        let clock = StdMonotonicClock;
        let result = collect(&mut child, clock.now(), Duration::from_millis(5), &clock);
        assert_eq!(result, Err("fault:timeout"));
        assert!(!child.try_wait().unwrap().unwrap().success());
    }
}
