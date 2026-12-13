//! Offline validation for bounded Friendli Responses probe capture and classification.

mod support;

use std::collections::BTreeMap;

use anyhow::Context;
use diapason_commons::sanitizer::PROVIDER_DIAGNOSTIC_MAX_BYTES;
use diapason_llm::providers::common::PROVIDER_ERROR_BODY_MAX_BYTES;
use proptest::prelude::*;
use serde_json::Value;
use support::friendli_probe::{
    CapturedResponse, MAX_CAPTURE_BYTES, OUTPUT_CAP, ProbeCase, ProbeOutcome, build_probe_client, capture_case_to,
    classify, compatibility_failure, parse_selected_cases, reported_usage,
};

const FIXTURES: &str = "../../../tests/fixtures/friendli/issue36";

fn captured_response(stem: &str, status: u16, extension: &str) -> anyhow::Result<CapturedResponse> {
    let path = format!("{}/{FIXTURES}/{stem}-response.{extension}", env!("CARGO_MANIFEST_DIR"));
    Ok(CapturedResponse {
        status: Some(status),
        safe_headers: BTreeMap::new(),
        body: std::fs::read(&path).with_context(|| format!("read sanitized Friendli response fixture {path}"))?,
        capture_truncated: false,
        transport_error: None,
    })
}

fn completed_response(output: Value) -> CapturedResponse {
    response_with_status("completed", output)
}

fn response_with_status(status: &str, output: Value) -> CapturedResponse {
    CapturedResponse {
        status: Some(200),
        safe_headers: BTreeMap::new(),
        body: format!(
            "data: {}\n\n",
            serde_json::json!({"type":"response.completed","response":{"status":status,"output":output}})
        )
        .into_bytes(),
        capture_truncated: false,
        transport_error: None,
    }
}

#[test]
fn captured_function_response_has_strict_input_and_retains_final_identity() -> anyhow::Result<()> {
    let response = captured_response("function", 200, "sse")?;
    let ProbeOutcome::ToolCallSuccess { name, call_id, input, .. } = classify(ProbeCase::Function, &response) else {
        panic!("captured function response must classify as one valid call");
    };
    assert_eq!(name, "fixture_echo");
    assert_eq!(call_id, "chatcmpl-tool-aec11d97912311ee");
    assert_eq!(input, serde_json::json!({"text":"OK"}));
    let usage = reported_usage(&response)?.context("captured function response omitted usage")?;
    assert_eq!(usage["total_tokens"], 224);
    Ok(())
}

#[test]
fn changed_function_identity_or_input_is_rejected() {
    for call in [
        serde_json::json!({"type":"function_call","name":"changed","call_id":"final-call","arguments":"{\"text\":\"OK\"}"}),
        serde_json::json!({"type":"function_call","name":"fixture_echo","call_id":"final-call","arguments":"{text:OK}"}),
        serde_json::json!({"type":"function_call","name":"fixture_echo","call_id":"","arguments":"{\"text\":\"OK\"}"}),
    ] {
        let response = CapturedResponse {
            status: Some(200),
            safe_headers: BTreeMap::new(),
            body: format!(
                "data: {}\n\n",
                serde_json::json!({"type":"response.completed","response":{"status":"completed","output":[call]}})
            )
            .into_bytes(),
            capture_truncated: false,
            transport_error: None,
        };
        assert!(matches!(classify(ProbeCase::Function, &response), ProbeOutcome::DecodeFailure { .. }));
    }
}

#[rstest::rstest]
#[case::consistent("K", "call-1", "item-1", "fixture_raw", true)]
#[case::input_mismatch("X", "call-1", "item-1", "fixture_raw", false)]
#[case::call_id_mismatch("K", "other-call", "item-1", "fixture_raw", false)]
#[case::item_id_mismatch("K", "call-1", "other-item", "fixture_raw", false)]
#[case::name_mismatch("K", "call-1", "item-1", "other-tool", false)]
fn streamed_custom_call_must_match_terminal(
    #[case] suffix: &str,
    #[case] call_id: &str,
    #[case] item_id: &str,
    #[case] name: &str,
    #[case] success: bool,
) {
    use serde_json::json;
    let mut response = completed_response(json!([
        {"type":"reasoning","id":"reasoning-1","summary":[],"content":null},
        {"type":"custom_tool_call","id":"item-1","call_id":"call-1","name":"fixture_raw","input":"OK"}
    ]));
    // Match the item/index and event: + data: envelopes of the recorded SSE.
    // A custom input delta may identify the call using only item_id.
    let mut frames = Vec::new();
    for event in [
        json!({"type":"response.output_item.added","sequence_number":1,"output_index":1,
            "item":{"type":"custom_tool_call","id":item_id,"call_id":call_id,"name":name,"input":""}}),
        json!({"type":"response.custom_tool_call_input.delta","sequence_number":2,
            "output_index":1,"item_id":item_id,"delta":"O"}),
        json!({"type":"response.custom_tool_call_input.delta","sequence_number":3,
            "output_index":1,"item_id":item_id,"delta":suffix}),
        json!({"type":"response.custom_tool_call_input.done","sequence_number":4,
            "output_index":1,"item_id":item_id,"input":format!("O{suffix}")}),
        json!({"type":"response.output_item.done","sequence_number":5,"output_index":1,
            "item":{"type":"custom_tool_call","id":item_id,"call_id":call_id,"name":name,"input":format!("O{suffix}")}}),
    ] {
        let kind = event["type"].as_str().expect("test event type");
        frames.extend_from_slice(format!("event: {kind}\ndata: {event}\n\n").as_bytes());
    }
    frames.extend_from_slice(&response.body);
    response.body = frames;
    let outcome = classify(ProbeCase::CustomNamed, &response);
    if success {
        assert!(matches!(
            outcome,
            ProbeOutcome::ToolCallSuccess { call_id, input, .. } if call_id == "call-1" && input == "OK"
        ));
    } else {
        assert!(matches!(outcome, ProbeOutcome::DecodeFailure { .. }));
    }
}

#[rstest::rstest]
#[case::matching_partial("O", true)]
#[case::divergent_partial("X", false)]
fn custom_delta_without_done_still_checks_the_terminal_input(#[case] delta: &str, #[case] success: bool) {
    let mut response = completed_response(serde_json::json!([
        {"type":"custom_tool_call","call_id":"call-1","name":"fixture_raw","input":"OK"}
    ]));
    let event = serde_json::json!({
        "type":"response.custom_tool_call_input.delta","call_id":"call-1","delta":delta
    });
    let mut frames = format!("data: {event}\n\n").into_bytes();
    frames.extend_from_slice(&response.body);
    response.body = frames;
    let outcome = classify(ProbeCase::CustomNamed, &response);
    if success {
        assert!(matches!(outcome, ProbeOutcome::ToolCallSuccess { .. }));
    } else {
        assert!(matches!(outcome, ProbeOutcome::DecodeFailure { .. }));
    }
}

#[test]
fn recorded_no_call_response_cannot_hide_streamed_custom_input() -> anyhow::Result<()> {
    let mut response = captured_response("custom-named", 200, "sse")?;
    let usage = reported_usage(&response)?.context("recorded usage")?;
    let body = std::str::from_utf8(&response.body)?;
    let (prefix, terminal) = body
        .split_once("event: response.completed\n")
        .context("recorded terminal event")?;
    let event = serde_json::json!({
        "type":"response.custom_tool_call_input.delta","call_id":"unaccounted-call","delta":"OK"
    });
    response.body = format!(
        "{prefix}event: response.custom_tool_call_input.delta\ndata: {event}\n\nevent: response.completed\n{terminal}"
    )
    .into_bytes();
    assert!(matches!(classify(ProbeCase::CustomNamed, &response), ProbeOutcome::DecodeFailure { .. }));
    assert_eq!(reported_usage(&response)?, Some(usage));
    Ok(())
}

#[test]
fn multiple_tool_calls_are_not_misreported_as_no_call() {
    let response = completed_response(serde_json::json!([
        {"type":"custom_tool_call","name":"fixture_raw","call_id":"one","input":"OK"},
        {"type":"custom_tool_call","name":"fixture_raw","call_id":"two","input":"OK"}
    ]));

    assert!(matches!(classify(ProbeCase::CustomNamed, &response), ProbeOutcome::DecodeFailure { .. }));
}

#[test]
fn text_probe_requires_exact_trimmed_ok() {
    let accepted =
        completed_response(serde_json::json!([{"type":"message","content":[{"type":"output_text","text":"  OK\n"}]}]));
    let rejected =
        completed_response(serde_json::json!([{"type":"message","content":[{"type":"output_text","text":"NOT OK"}]}]));

    assert!(compatibility_failure(ProbeCase::StreamedText, &classify(ProbeCase::StreamedText, &accepted)).is_none());
    assert!(matches!(classify(ProbeCase::StreamedText, &rejected), ProbeOutcome::DecodeFailure { .. }));
}

#[test]
fn malformed_completed_output_is_not_a_no_call() {
    use serde_json::json;
    for output in [
        None,
        Some(json!({"unexpected": "object"})),
        Some(json!([null])),
        Some(json!(["message"])),
        Some(json!([{}])),
        Some(json!([{"type":3}])),
        Some(json!([{"type":""}])),
        Some(json!([{"type":"not_a_real_type"}])),
        Some(json!([{"type":"message","content":[null]}])),
        Some(json!([{"type":"message","content":[{"type":"output_text","text":42}]}])),
    ] {
        let mut terminal_response = serde_json::json!({"status": "completed"});
        if let Some(output) = output {
            terminal_response["output"] = output;
        }
        let response = CapturedResponse {
            status: Some(200),
            safe_headers: BTreeMap::new(),
            body: format!(
                "data: {}\n\n",
                serde_json::json!({"type": "response.completed", "response": terminal_response})
            )
            .into_bytes(),
            capture_truncated: false,
            transport_error: None,
        };

        assert!(matches!(classify(ProbeCase::CustomNamed, &response), ProbeOutcome::DecodeFailure { .. }));
    }
}

proptest! {
    #[test]
    fn arbitrary_unicode_prose_never_becomes_a_custom_call(prose in any::<String>()) {
        let tool_looking_prose = format!("fixture_raw custom_tool_call call_id OK {prose}");
        let response = completed_response(
            serde_json::json!([{"type":"message","content":[{"type":"output_text","text":tool_looking_prose}]}]),
        );

        let outcome = classify(ProbeCase::CustomNamed, &response);
        prop_assert!(
            matches!(&outcome, ProbeOutcome::NoCall { .. }),
            "tool-looking prose classified as an executable outcome: {:?}",
            outcome
        );
    }

    #[test]
    fn incomplete_terminal_status_never_succeeds(status_suffix in any::<String>()) {
        let response = response_with_status(
            &format!("incomplete-{status_suffix}"),
            serde_json::json!([{"type":"function_call","name":"fixture_echo","call_id":"final-call","arguments":"{\"text\":\"OK\"}"}]),
        );

        let outcome = classify(ProbeCase::Function, &response);
        prop_assert!(
            !outcome.is_success(),
            "incomplete terminal status classified as success: {:?}",
            outcome
        );
    }

    #[test]
    fn custom_input_and_final_id_are_exact_or_rejected(call_id in "[^\\p{C}]{1,64}", suffix in any::<String>()) {
        let accepted = completed_response(
            serde_json::json!([{"type":"custom_tool_call","name":"fixture_raw","call_id":call_id.clone(),"input":"OK"}]),
        );
        let accepted_outcome = classify(ProbeCase::CustomNamed, &accepted);
        prop_assert!(
            matches!(
            &accepted_outcome,
            ProbeOutcome::ToolCallSuccess { call_id: actual_call_id, input, .. }
                if actual_call_id == &call_id
                    && input.as_str().is_some_and(|raw| raw.as_bytes() == b"OK")
            ),
            "exact custom payload or final ID was not preserved: {:?}",
            accepted_outcome
        );

        let altered_input = format!("not-OK-{suffix}");
        let altered = completed_response(
            serde_json::json!([{"type":"custom_tool_call","name":"fixture_raw","call_id":call_id,"input":altered_input}]),
        );
        let altered_outcome = classify(ProbeCase::CustomNamed, &altered);
        prop_assert!(
            matches!(&altered_outcome, ProbeOutcome::DecodeFailure { .. }),
            "altered custom payload was not rejected: {:?}",
            altered_outcome
        );
    }
}

#[test]
fn captured_custom_failures_and_no_call_completions_stay_distinct() -> anyhow::Result<()> {
    for stem in ["custom", "custom-format-required"] {
        let response = captured_response(stem, 500, "sse")?;
        assert!(matches!(
            classify(ProbeCase::CustomRequired, &response),
            ProbeOutcome::HttpFailure { status: 500, body } if body.contains("Max retries reached")
        ));
    }
    for (stem, case) in [
        ("custom-named", ProbeCase::CustomNamed),
        ("custom-text-format", ProbeCase::CustomNamedTextFormat),
    ] {
        let response = captured_response(stem, 200, "sse")?;
        assert!(matches!(classify(case, &response), ProbeOutcome::NoCall { .. }));
        assert!(reported_usage(&response)?.is_some(), "{stem} should retain reported usage");
    }
    Ok(())
}

#[test]
fn all_sanitized_requests_are_synthetic_and_headers_exclude_credentials() {
    for stem in [
        "function",
        "custom",
        "custom-format-required",
        "custom-named",
        "custom-text-format",
        "planner",
    ] {
        let base = format!("{}/{FIXTURES}/{stem}", env!("CARGO_MANIFEST_DIR"));
        let request: Value = serde_json::from_slice(
            &std::fs::read(format!("{base}-request.json")).expect("read sanitized request fixture"),
        )
        .expect("sanitized request fixture is JSON");
        let serialized = request.to_string();
        assert!(serialized.contains("GLM-5.3-Flash"));
        assert!(!serialized.to_ascii_lowercase().contains("authorization"));
        let headers = std::fs::read_to_string(format!("{base}-headers.txt")).expect("read sanitized response headers");
        let normalized = headers.to_ascii_lowercase();
        assert!(!normalized.contains("authorization"));
        assert!(!normalized.contains("api-key"));
    }
}

#[test]
fn paid_case_selection_enforces_unique_bounded_explicit_cases() {
    assert_eq!(
        parse_selected_cases("buffered-text,function,custom-named").expect("valid paid case selection"),
        [ProbeCase::BufferedText, ProbeCase::Function, ProbeCase::CustomNamed]
    );
    for invalid in [
        "",
        "unknown",
        "function,function",
        "buffered-text,streamed-text,function,custom-required,custom-named",
    ] {
        assert!(parse_selected_cases(invalid).is_err(), "selection {invalid:?} must be rejected");
    }
}

#[test]
fn every_case_respects_the_per_request_cap_and_only_buffered_text_disables_streaming() {
    for case in [
        ProbeCase::BufferedText,
        ProbeCase::StreamedText,
        ProbeCase::Function,
        ProbeCase::CustomRequired,
        ProbeCase::CustomRequiredTextFormat,
        ProbeCase::CustomNamed,
        ProbeCase::CustomNamedTextFormat,
    ] {
        let request = case.request();
        assert_eq!(request["max_output_tokens"], OUTPUT_CAP);
        assert_eq!(request["stream"], case != ProbeCase::BufferedText);
    }
}

#[rstest::rstest]
#[case::compact("data:", "\n\n")]
#[case::crlf("data: ", "\r\n\r\n")]
#[case::cr("data:", "\r\r")]
fn complete_sse_event_joins_data_fields(#[case] prefix: &str, #[case] terminator: &str) {
    let mut response = completed_response(serde_json::json!([]));
    response.body = format!(
        r#"{prefix}{{"type":"response.completed",
{prefix}"response":{{"status":"completed","output":[],"usage":{{"input_tokens":1}}}}}}{terminator}"#
    )
    .into_bytes();
    assert_eq!(
        reported_usage(&response).expect("valid terminal usage"),
        Some(serde_json::json!({"input_tokens":1}))
    );
}

#[rstest::rstest]
#[case::missing_boundary("", "")]
#[case::conflict("data:{\"type\":\"response.incomplete\"}\n\n", "\n\n")]
#[case::failed("data:{\"type\":\"response.failed\"}\n\n", "\n\n")]
#[case::duplicate("data:{\"type\":\"response.completed\"}\n\n", "\n\n")]
fn invalid_stream_never_reports_completion(#[case] before: &str, #[case] end: &str) {
    let mut response = completed_response(serde_json::json!([]));
    let event = std::str::from_utf8(&response.body).expect("synthetic UTF-8").trim_end();
    response.body = format!("{before}{event}{end}").into_bytes();
    assert!(matches!(classify(ProbeCase::Function, &response), ProbeOutcome::DecodeFailure { .. }));
    assert!(reported_usage(&response).is_err());
}

#[test]
fn malformed_success_body_has_a_usage_error_not_unknown_usage() {
    let response = CapturedResponse {
        status: Some(200),
        safe_headers: BTreeMap::new(),
        body: b"data: not-json\n\n".to_vec(),
        capture_truncated: false,
        transport_error: None,
    };
    assert!(reported_usage(&response).is_err());
    assert!(matches!(classify(ProbeCase::Function, &response), ProbeOutcome::DecodeFailure { .. }));
}

#[rstest::fixture]
fn capture() -> anyhow::Result<tempfile::TempDir> {
    tempfile::tempdir().context("probe capture directory")
}

async fn capture_wire_response(capture: &std::path::Path, bytes: Vec<u8>) -> anyhow::Result<CapturedResponse> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("bind probe fixture")?;
    let address = listener.local_addr().context("probe address")?;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.context("accept probe request")?;
        let mut request = vec![0_u8; 8_192];
        let _bytes_read = socket.read(&mut request).await.context("read probe request")?;
        socket.write_all(&bytes).await.context("write probe response")?;
        anyhow::Ok(())
    });
    let client = build_probe_client(std::time::Duration::from_secs(5)).context("probe client")?;
    let response = capture_case_to(
        &client,
        "synthetic-key",
        ProbeCase::StreamedText,
        capture,
        &format!("http://{address}/responses"),
    )
    .await
    .context("capture wire response")?;
    server.await.context("probe server")??;
    Ok(response)
}

#[rstest::rstest]
#[case::named("custom-named", ProbeCase::CustomNamed, 481, 509)]
#[case::text_format("custom-text-format", ProbeCase::CustomNamedTextFormat, 343, 371)]
#[tokio::test]
async fn recorded_no_call_fixtures_retain_usage_through_bounded_capture(
    capture: anyhow::Result<tempfile::TempDir>,
    #[case] stem: &str,
    #[case] case: ProbeCase,
    #[case] output_tokens: u32,
    #[case] total_tokens: u32,
) -> anyhow::Result<()> {
    let capture = capture?;
    let fixture = captured_response(stem, 200, "sse")?;
    assert!(fixture.body.len() > 16 * 1024, "exercise a response above the former limit");
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/responses"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(fixture.body.clone(), "text/event-stream"))
        .expect(1)
        .mount(&server)
        .await;

    let client = build_probe_client(std::time::Duration::from_secs(5))?;
    let response =
        capture_case_to(&client, "synthetic-key", case, capture.path(), &format!("{}/responses", server.uri())).await?;
    assert!(!response.capture_truncated);
    assert!(matches!(classify(case, &response), ProbeOutcome::NoCall { .. }));
    let usage = reported_usage(&response)?.context("capture must include terminal usage")?;
    assert_eq!(usage["input_tokens"], 28);
    assert_eq!(usage["output_tokens"], output_tokens);
    assert_eq!(usage["total_tokens"], total_tokens);
    assert_eq!(response.body, fixture.body);
    assert_eq!(std::fs::read(capture.path().join(case.label()).join("response.body"))?, fixture.body);
    Ok(())
}

#[rstest::rstest]
#[tokio::test]
async fn partial_response_is_captured_before_read_failure_is_reported(capture: anyhow::Result<tempfile::TempDir>) {
    let capture = capture.expect("capture fixture");
    let response = capture_wire_response(capture.path(), b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 999\r\nX-Ratelimit-Limit-Requests: 100\r\nAuthorization: Bearer must-not-be-captured\r\nX-Unrelated: must-not-be-captured\r\n\r\ndata: partial".to_vec()).await.expect("capture response");
    assert_eq!(response.body, b"data: partial");
    assert_eq!(response.safe_headers.get("content-type").map(String::as_str), Some("text/event-stream"));
    assert_eq!(response.safe_headers.get("content-length").map(String::as_str), Some("999"));
    assert_eq!(response.safe_headers.get("x-ratelimit-limit-requests").map(String::as_str), Some("100"));
    assert!(!response.safe_headers.contains_key("authorization"));
    assert!(!response.safe_headers.contains_key("x-unrelated"));
    assert!(matches!(classify(ProbeCase::StreamedText, &response), ProbeOutcome::TransportFailure { .. }));
    assert_eq!(
        std::fs::read(capture.path().join("streamed-text/response.body")).expect("read partial raw capture"),
        b"data: partial"
    );
}

#[rstest::rstest]
#[tokio::test]
async fn oversized_response_is_captured_as_a_bounded_prefix_and_rejected(capture: anyhow::Result<tempfile::TempDir>) {
    let capture = capture.expect("capture fixture");
    let len = MAX_CAPTURE_BYTES + 1;
    let mut bytes =
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {len}\r\n\r\n").into_bytes();
    bytes.resize(bytes.len() + len, b'x');
    let response = capture_wire_response(capture.path(), bytes).await.expect("capture response");
    assert!(response.capture_truncated);
    assert_eq!(response.body.len(), MAX_CAPTURE_BYTES);
    assert!(matches!(classify(ProbeCase::StreamedText, &response), ProbeOutcome::DecodeFailure { .. }));
    assert_eq!(
        std::fs::read(capture.path().join("streamed-text/response.body"))
            .expect("read bounded raw capture")
            .len(),
        MAX_CAPTURE_BYTES
    );
}

#[rstest::rstest]
#[tokio::test]
async fn oversized_http_failure_is_bounded_and_diagnostics_are_redacted(
    capture: anyhow::Result<tempfile::TempDir>,
) -> anyhow::Result<()> {
    let capture = capture?;
    let mut body = captured_response("custom", 500, "sse")?.body;
    let secret = "synthetic-sensitive-marker";
    body.extend_from_slice(format!("\nAuthorization: Bearer {secret}\n").as_bytes());
    body.resize(PROVIDER_ERROR_BODY_MAX_BYTES + 64, b'x');
    let mut bytes =
        format!("HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(&body);
    let response = capture_wire_response(capture.path(), bytes).await?;
    assert!(response.capture_truncated);
    assert_eq!(response.body.len(), 16 * 1024);
    assert_eq!(std::fs::read(capture.path().join("streamed-text/response.body"))?, response.body);
    let outcome = classify(ProbeCase::StreamedText, &response);
    let ProbeOutcome::HttpFailure { status: 500, body } = &outcome else {
        panic!("bounded provider error must retain its HTTP classification");
    };
    assert!(body.contains("Max retries reached"));
    assert!(body.contains("[REDACTED_SECRET]"));
    assert!(body.len() <= PROVIDER_DIAGNOSTIC_MAX_BYTES);
    assert!(!serde_json::to_string(&outcome)?.contains(secret));
    assert!(
        !compatibility_failure(ProbeCase::StreamedText, &outcome)
            .context("failed probe")?
            .contains(secret)
    );
    Ok(())
}

#[rstest::rstest]
#[tokio::test]
async fn live_client_does_not_retry_a_broken_response(
    capture: anyhow::Result<tempfile::TempDir>,
) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let capture = capture?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut request = [0_u8; 8_192];
        let _ = socket.read(&mut request).await?;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\npartial")
            .await?;
        drop(socket);
        let second = tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
        anyhow::Ok(second.is_ok())
    });
    let client = build_probe_client(std::time::Duration::from_secs(5))?;
    let response = capture_case_to(
        &client,
        "synthetic-key",
        ProbeCase::StreamedText,
        capture.path(),
        &format!("http://{address}/responses"),
    )
    .await?;
    assert!(matches!(classify(ProbeCase::StreamedText, &response), ProbeOutcome::TransportFailure { .. }));
    assert!(!server.await??, "the live client retried the failed response");
    Ok(())
}
