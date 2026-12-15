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
    usage: Option<&serde_json::Value>,
    usage_error: Option<&str>,
) -> Result<()> {
    let case_dir = directory.join(case.label());
    std::fs::write(case_dir.join("outcome.json"), serde_json::to_vec_pretty(outcome)?)
        .context("write probe outcome")?;
    std::fs::write(
        case_dir.join("response-meta.json"),
        serde_json::to_vec_pretty(&json!({
            "status": response.status,
            "safe_headers": &response.safe_headers,
            "usage": usage,
            "usage_error": usage_error,
            "capture_truncated": response.capture_truncated,
            "transport_error": &response.transport_error,
        }))?,
    )
    .context("write probe response metadata")?;
    Ok(())
}

fn report_captured_case(
    directory: &Path,
    case: ProbeCase,
    response: &CapturedResponse,
    elapsed: Duration,
) -> Result<ProbeOutcome> {
    let outcome = classify(case, response);
    let (usage, usage_error) = match reported_usage(response) {
        Ok(usage) => (usage, None),
        Err(error) => (None, Some(error.to_string())),
    };
    println!(
        "{}",
        json!({
            "probe": case.label(),
            "elapsed_ms": elapsed.as_millis(),
            "status": response.status,
            "usage": &usage,
            "usage_error": &usage_error,
            "outcome": &outcome,
        })
    );
    write_capture(directory, case, response, &outcome, usage.as_ref(), usage_error.as_deref())?;
    Ok(outcome)
}

async fn run_selected_cases<F, Fut>(cases: &[ProbeCase], mut run: F) -> Vec<String>
where
    F: FnMut(ProbeCase) -> Fut,
    Fut: Future<Output = Result<ProbeOutcome>>,
{
    let mut failed_cases = Vec::new();
    for &case in cases {
        match run(case).await {
            Ok(outcome) => failed_cases.extend(compatibility_failure(case, &outcome)),
            Err(error) => {
                let detail = format!("{error:#}");
                eprintln!(
                    "{}",
                    json!({"probe": case.label(), "outcome": {"kind": "case_io_failure", "error": detail}})
                );
                failed_cases.push(format!("{}: case I/O failure: {detail}", case.label()));
            }
        }
    }
    failed_cases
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
        report_captured_case(capture_dir, case, &response, started.elapsed())
    })
    .await;
    ensure!(failed_cases.is_empty(), "probe case failures: {}", failed_cases.join("; "));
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
    .await;
    assert_eq!(*visited.lock().expect("visited cases lock"), selected);
    assert_eq!(failures.len(), 1);
    assert!(failures[0].starts_with("custom-required:"));
    Ok(())
}

#[tokio::test]
async fn metadata_io_failure_preserves_outcome_and_runs_later_cases() -> Result<()> {
    let capture = tempfile::tempdir()?;
    let capture_dir = capture.path();
    let selected = [ProbeCase::BufferedText, ProbeCase::StreamedText];
    for case in selected {
        std::fs::create_dir(capture_dir.join(case.label()))?;
    }
    std::fs::create_dir(capture_dir.join("buffered-text/response-meta.json"))?;

    let failures = run_selected_cases(&selected, |case| async move {
        let response = CapturedResponse {
            status: Some(200),
            safe_headers: Default::default(),
            body: br#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"OK"}]}]}"#.to_vec(),
            capture_truncated: false,
            transport_error: None,
        };
        report_captured_case(capture_dir, case, &response, Duration::ZERO)
    })
    .await;

    assert_eq!(failures.len(), 1);
    assert!(failures[0].starts_with("buffered-text: case I/O failure: write probe response metadata"));
    for case in selected {
        let outcome: serde_json::Value =
            serde_json::from_slice(&std::fs::read(capture_dir.join(case.label()).join("outcome.json"))?)?;
        assert_eq!(outcome["kind"], "text_success");
    }
    assert!(capture_dir.join("streamed-text/response-meta.json").is_file());
    Ok(())
}
