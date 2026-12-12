use super::*;

#[test]
fn failed_child_error_is_terminal_and_does_not_expose_provider_text() {
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "worker")
        .expect("worker");
    let mut record =
        test_child_record("bounded-error", "bounded-error-session", "parent", &spec, SubagentStatus::Running, 0, None);
    let error = anyhow!("provider failed: api_key=secret-value {}\u{0000}", "x".repeat(4_096));

    assert!(!record.apply_result(Err(error)));

    assert_eq!(record.status, SubagentStatus::Failed);
    assert!(record.completed_at.is_some());
    let stored = record.error.as_deref().expect("terminal error");
    assert_eq!(stored, "child execution failed");
    assert!(!stored.contains("secret-value"));
}

#[test]
fn typed_planning_failure_keeps_a_safe_terminal_classification() {
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "worker")
        .expect("worker");
    let mut record = test_child_record(
        "typed-planner-error",
        "typed-planner-session",
        "parent",
        &spec,
        SubagentStatus::Running,
        0,
        None,
    );
    let error = anyhow::Error::new(crate::core::agent::runner::PlanningDiagnostic::provider("planner request failed"));
    assert!(!record.apply_result(Err(error)));
    assert_eq!(record.status, SubagentStatus::Failed);
    assert_eq!(record.error.as_deref(), Some("child planning failed: provider transport"));
}
