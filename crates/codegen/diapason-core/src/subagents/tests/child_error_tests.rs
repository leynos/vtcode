//! Checks safe child terminal errors, classification and canonical-store warnings.
//! Included by the subagent test module to cover controller status projections.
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
    assert_eq!(record.terminal_classification, Some(ChildTerminalClassification::Unknown));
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
    assert_eq!(record.terminal_classification, Some(ChildTerminalClassification::PlanningProviderTransport));
    let entry = record.build_status_entry();
    assert_eq!(entry.terminal_classification, record.terminal_classification);
    let serialized_status = serde_json::to_value(&entry).expect("serialize terminal status");
    assert_eq!(serialized_status["terminal_classification"], "planning_provider_transport");
    assert!(!serialized_status.to_string().contains("planner request failed"));
    let restored: SubagentStatusEntry = serde_json::from_value(serialized_status).expect("restore terminal status");
    assert_eq!(restored.terminal_classification, record.terminal_classification);
    record.status = SubagentStatus::Queued;
    assert_eq!(record.build_status_entry().terminal_classification, None);
}

#[test]
fn typed_direct_provider_failure_keeps_only_a_safe_class() {
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "worker")
        .expect("worker");
    let mut record =
        test_child_record("provider-error", "provider-session", "parent", &spec, SubagentStatus::Running, 0, None);
    let error = anyhow::Error::new(crate::llm::provider::LLMError::Provider {
        message: "PRIVATE_BODY secret-value".to_string(),
        metadata: None,
    })
    .context("wrapped child failure");
    assert!(!record.apply_result(Err(error)));
    assert_eq!(record.terminal_classification, Some(ChildTerminalClassification::ProviderTransport));
    assert_eq!(record.error.as_deref(), Some("child execution failed: provider transport"));
    assert!(
        !serde_json::to_string(&record.build_status_entry())
            .expect("status record")
            .contains("PRIVATE_BODY")
    );
}

#[test]
fn canonical_store_close_failure_keeps_a_safe_warning_in_child_status() {
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "worker")
        .expect("worker");
    let mut record = test_child_record(
        "planner-store-error",
        "planner-store-session",
        "parent",
        &spec,
        SubagentStatus::Running,
        0,
        None,
    );
    let error = anyhow::Error::new(crate::core::agent::runner::PlanningDiagnostic::provider(
        "PRIVATE_BODY api_key=secret-value",
    ));
    let error = crate::core::agent::runner::finish_failed_setup_result(
        error,
        "planner-store-session",
        Err(anyhow!("injected store failure: PRIVATE_BODY")),
    );
    assert!(!record.apply_result(Err(error)));
    assert_eq!(record.terminal_classification, Some(ChildTerminalClassification::PlanningProviderTransport));
    let entry = record.build_status_entry();
    let message = entry.error.as_deref().expect("terminal error");
    assert_eq!(
        message,
        "child planning failed: provider transport; terminal setup events may be missing from canonical history: session persistence failed"
    );
    let serialized = serde_json::to_string(&entry).expect("serialize child status");
    assert!(serialized.contains("session persistence failed"));
    assert!(!serialized.contains("PRIVATE_BODY"));
    assert!(!serialized.contains("secret-value"));
    record.status = SubagentStatus::Queued;
    assert_eq!(record.build_status_entry().error, None);
}

#[test]
fn nested_provider_and_store_failure_share_one_terminal_classification() {
    let spec = diapason_config::builtin_subagents()
        .into_iter()
        .find(|spec| spec.name == "worker")
        .expect("worker");
    let mut record = test_child_record(
        "nested-provider-error",
        "nested-provider-session",
        "parent",
        &spec,
        SubagentStatus::Running,
        0,
        None,
    );
    let provider_error = anyhow::Error::new(crate::llm::provider::LLMError::Network {
        message: "PRIVATE_BODY api_key=secret-value".to_string(),
        metadata: None,
    })
    .context("wrapped provider failure");
    let error = crate::core::agent::runner::finish_failed_setup_result(
        provider_error,
        "nested-provider-session",
        Err(anyhow!("PRIVATE_BODY store failure")),
    );
    let expected = ChildTerminalClassification::from_failure(&error);
    assert!(!record.apply_result(Err(error)));
    assert_eq!(expected, ChildTerminalClassification::ProviderTransport);
    assert_eq!(record.terminal_classification, Some(expected));
    assert_eq!(
        record.build_status_entry().error.as_deref(),
        Some(
            "child execution failed: provider transport; terminal setup events may be missing from canonical history: session persistence failed"
        )
    );
    let serialized = serde_json::to_string(&record.build_status_entry()).expect("serialize child status");
    assert!(!serialized.contains("PRIVATE_BODY"));
    assert!(!serialized.contains("secret-value"));
}
