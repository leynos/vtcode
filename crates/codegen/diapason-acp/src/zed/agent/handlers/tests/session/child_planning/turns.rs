//! Scripted ACP child turns. Each mock expires after exactly one request.
use super::ChildCase;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CHECK: &str = "grep -Fx '## Usage' README.md";

fn stream(delta: Value, reason: &str) -> ResponseTemplate {
    let chunk = json!({
        "id": "child-turn", "object": "chat.completion.chunk", "created": 1788606498,
        "model": "wire-model", "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]
    });
    ResponseTemplate::new(200)
        .insert_header("Content-Type", "text/event-stream")
        .set_body_string(format!("data: {chunk}\n\ndata: [DONE]\n\n"))
}

fn text(content: &str) -> ResponseTemplate {
    stream(json!({"role": "assistant", "content": content}), "stop")
}

fn completion(content: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "child-turn", "object": "chat.completion", "created": 1788606498,
        "model": "wire-model", "choices": [{"index": 0, "message": {"role": "assistant",
            "content": content.to_string()}, "finish_reason": "stop"}]
    }))
}

fn planned_turns() -> Vec<ResponseTemplate> {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/vidaimock/planner-response-sanitized.json"
    )))
    .expect("planner envelope");
    let mut plan: Value =
        serde_json::from_str(fixture["choices"][0]["message"]["content"].as_str().expect("planner content"))
            .expect("valid plan");
    plan["items"][0]["verify"] = json!([CHECK]);
    let tracker = json!({"role": "assistant", "tool_calls": [{
        "index": 0, "id": "call-tracker", "type": "function", "function": {
            "name": "task_tracker",
            "arguments": json!({"action":"update","index":1,"status":"completed"}).to_string()
        }
    }]});
    let evaluation = json!({
        "verdict":"pass", "summary":"Verified the heading.", "high_severity_findings":0,
        "scorecard":{"contract_fidelity":5,"functionality":5,"code_quality":5,"verification_integrity":5},
        "findings":[],"unmet_contract_items":[],"residual_risks":[],"required_tracker_updates":[],"generalization_notes":[]
    });
    vec![
        completion(plan),
        stream(tracker, "tool_calls"),
        text("The task is complete. Yes, README.md contains a Usage heading."),
        completion(evaluation),
    ]
}

pub(super) async fn mount(server: &MockServer, case: ChildCase) -> usize {
    let pending = "Inspection is still pending.";
    let responses = match case {
        ChildCase::TurnLimit => vec![text(pending), text("Verification is still pending.")],
        ChildCase::Loop => vec![text(pending), text(pending)],
        ChildCase::Verified => planned_turns(),
        _ => panic!("single-response cases use their original fixtures"),
    };
    let count = responses.len();
    for response in responses {
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(response)
            .up_to_n_times(1)
            .expect(1)
            .mount(server)
            .await;
    }
    count
}

pub(super) async fn assert_verification(server: &MockServer) {
    let requests = server.received_requests().await.expect("recorded requests");
    assert_eq!(requests.len(), 4);
    let messages = |index: usize| requests[index].body_json::<Value>().expect("chat request")["messages"].clone();
    assert!(
        messages(2)
            .as_array()
            .expect("builder messages")
            .iter()
            .any(|m| m["role"] == "tool" && m["tool_call_id"] == "call-tracker")
    );
    assert!(
        messages(3)
            .as_array()
            .expect("evaluation messages")
            .iter()
            .filter_map(|m| m["content"].as_str())
            .any(|s| s.contains(&format!("[PASS] {CHECK} (exit 0)")) && s.contains("## Usage"))
    );
}

/// Accept either an initial terminal snapshot or a subsequent status change.
pub(super) fn terminal_task(notification: super::acp::AgentNotification) -> Option<Value> {
    use super::acp::{AgentNotification, SessionUpdate};
    let AgentNotification::SessionNotification(event) = notification else {
        return None;
    };
    let meta = match event.update {
        SessionUpdate::ToolCall(call) => call.meta?,
        SessionUpdate::ToolCallUpdate(update) => update.meta?,
        _ => return None,
    };
    let task = meta.get("lody")?.get("task")?;
    matches!(task.get("status")?.as_str()?, "failed" | "completed").then(|| task.clone())
}
