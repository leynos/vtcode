//! Linux feasibility probe for RFC 0001. No result authorizes execution.
mod worker;

use monotony::{MonotonicClock, StdMonotonicClock};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

fn collect(
    child: &mut Child,
    started: Instant,
    budget: Duration,
    clock: &dyn MonotonicClock,
) -> Result<i32, &'static str> {
    let elapsed = || clock.now().saturating_duration_since(started);
    let result = match budget.checked_sub(elapsed()) {
        Some(remaining) => child.wait_timeout(remaining),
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

fn supervise(mode: &str, input: Stdio, millis: u64) -> Result<u8, &'static str> {
    let clock = StdMonotonicClock;
    let started = clock.now();
    let mut child = Command::new("/proc/self/exe")
        .arg(mode)
        .env_clear()
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_error| "fault:worker")?;
    let code = collect(&mut child, started, Duration::from_millis(millis), &clock)?;
    u8::try_from(code).map_err(|_error| "fault:worker")
}

fn probe() -> Result<&'static str, &'static str> {
    if !cfg!(target_os = "linux") {
        return Err("fault:unsupported");
    }
    match supervise("--parse", Stdio::inherit(), 250)? {
        worker::PARSED => (),
        worker::SOURCE => return Err("fault:source"),
        worker::PARSE => return Err("fault:parse"),
        _ => return Err("fault:worker"),
    }
    match supervise("--evaluate", Stdio::null(), 100)? {
        worker::REVIEW => Ok("review"),
        _ => Err("fault:policy"),
    }
}

fn main() -> ExitCode {
    if let Some(mode) = std::env::args_os().nth(1) {
        return ExitCode::from(worker::run(mode.to_str().unwrap_or_default()));
    }
    let result = probe();
    println!("{}", result.unwrap_or_else(|fault| fault));
    ExitCode::from(if result.is_ok() { 2 } else { 1 })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn timeout_kills_and_reaps_waiting_worker() {
        let mut child = Command::new("/usr/bin/sleep").arg("30").spawn().unwrap();
        let clock = StdMonotonicClock;
        let result = collect(&mut child, clock.now(), Duration::from_millis(5), &clock);
        assert_eq!(result, Err("fault:timeout"));
        assert!(!child.try_wait().unwrap().unwrap().success());
    }
}
