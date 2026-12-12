//! Opt-in, bounded Friendli Responses probes. Returned tools are never executed.

mod support;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::json;
use support::friendli_probe::{
    CapturedResponse, ProbeCase, ProbeOutcome, build_probe_client, capture_case_to, classify, compatibility_failure,
    parse_selected_cases, reported_usage,
};

fn selected_cases() -> Result<Vec<ProbeCase>> {
    let raw = std::env::var("VTCODE_FRIENDLI_PROBE_CASES")
        .context("set VTCODE_FRIENDLI_PROBE_CASES; implicit paid cases are forbidden")?;
    parse_selected_cases(&raw)
}

fn private_capture_dir() -> Result<PathBuf> {
    let path = PathBuf::from(
        std::env::var_os("VTCODE_FRIENDLI_CAPTURE_DIR")
            .context("set VTCODE_FRIENDLI_CAPTURE_DIR to an explicit private output directory")?,
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .with_context(|| format!("atomically create private capture directory {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(&path)
            .with_context(|| format!("atomically create private capture directory {}", path.display()))?;
    }
    Ok(path)
}

fn write_capture(
    directory: &Path,
    case: ProbeCase,
    response: &CapturedResponse,
    outcome: &ProbeOutcome,
) -> Result<(Option<serde_json::Value>, Option<String>)> {
    let case_dir = directory.join(case.label());
    let (usage, usage_error) = match reported_usage(response) {
        Ok(usage) => (usage, None),
        Err(error) => (None, Some(error.to_string())),
    };
    std::fs::write(
        case_dir.join("response-meta.json"),
        serde_json::to_vec_pretty(&json!({
            "status": response.status,
            "safe_headers": &response.safe_headers,
            "usage": &usage,
            "usage_error": &usage_error,
            "capture_truncated": response.capture_truncated,
            "transport_error": &response.transport_error,
        }))?,
    )?;
    std::fs::write(case_dir.join("outcome.json"), serde_json::to_vec_pretty(outcome)?)?;
    Ok((usage, usage_error))
}

async fn run_selected_cases<F, Fut>(cases: &[ProbeCase], mut run: F) -> Result<Vec<String>>
where
    F: FnMut(ProbeCase) -> Fut,
    Fut: Future<Output = Result<ProbeOutcome>>,
{
    let mut failed_cases = Vec::new();
    for &case in cases {
        let outcome = run(case).await?;
        if let Some(failure) = compatibility_failure(case, &outcome) {
            failed_cases.push(failure);
        }
    }
    Ok(failed_cases)
}

#[tokio::test]
#[ignore = "paid Friendli API; explicit case/key/capture-directory opt-in required"]
async fn friendli_responses_selected_compatibility_probes() -> Result<()> {
    ensure!(std::env::var("VTCODE_FRIENDLI_LIVE").as_deref() == Ok("1"), "explicit live opt-in is required");
    let key_path = PathBuf::from(std::env::var_os("VTCODE_FRIENDLI_LIVE_KEY_FILE").context("set key-file path")?);
    let key = std::fs::read_to_string(key_path).context("read Friendli key file")?;
    ensure!(!key.trim().is_empty(), "Friendli key file is empty");
    let cases = selected_cases()?;
    let capture_dir = private_capture_dir()?;
    let client = build_probe_client(Duration::from_secs(180))?;
    let key = key.trim();
    let client = &client;
    let capture_dir = &capture_dir;
    let failed_cases = run_selected_cases(&cases, |case| async move {
        let started = Instant::now();
        let response =
            capture_case_to(client, key, case, capture_dir, "https://api.friendli.ai/serverless/v1/responses").await?;
        let outcome = classify(case, &response);
        let (usage, usage_error) = write_capture(capture_dir, case, &response, &outcome)?;
        println!(
            "{}",
            json!({
                "probe": case.label(),
                "elapsed_ms": started.elapsed().as_millis(),
                "status": response.status,
                "usage": usage,
                "usage_error": usage_error,
                "outcome": outcome,
            })
        );
        Ok(outcome)
    })
    .await?;
    ensure!(failed_cases.is_empty(), "compatibility failures: {}", failed_cases.join("; "));
    Ok(())
}

#[tokio::test]
async fn failed_first_case_still_runs_later_cases_offline() -> Result<()> {
    use std::sync::{Arc, Mutex};
    let visited = Arc::new(Mutex::new(Vec::new()));
    let selected = [ProbeCase::CustomRequired, ProbeCase::Function];
    let failures = run_selected_cases(&selected, |case| {
        let visited = Arc::clone(&visited);
        async move {
            visited.lock().expect("visited cases lock").push(case);
            Ok(if case == ProbeCase::CustomRequired {
                ProbeOutcome::HttpFailure { status: 500, body: "synthetic failure".into() }
            } else {
                ProbeOutcome::ToolCallSuccess {
                    tool_type: "function_call".into(),
                    name: "fixture_echo".into(),
                    call_id: "final-call".into(),
                    input: json!({"text":"OK"}),
                }
            })
        }
    })
    .await?;
    assert_eq!(*visited.lock().expect("visited cases lock"), selected);
    assert_eq!(failures.len(), 1);
    assert!(failures[0].starts_with("custom-required:"));
    Ok(())
}
