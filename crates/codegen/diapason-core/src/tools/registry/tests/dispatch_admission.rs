//! Regression coverage for final admission, revalidation and single-use approvals.
use super::*;

#[cfg(unix)]
#[tokio::test]
async fn rewritten_prepared_payload_requires_fresh_preflight() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    registry.allow_all_tools().await?;
    let mut prepared = registry.admit_public_tool_call(tools::EXEC_COMMAND, &json!({"cmd":"printf safe"}))?;
    prepared.replace_effective_args(json!({"cmd":17}));
    let outcome = registry
        .execute_prepared_public_tool_request(&prepared, ExecutionPolicySnapshot::default())
        .await;
    assert!(outcome.result.is_err(), "malformed rewrite must be rejected");
    Ok(())
}

#[tokio::test]
async fn reprepare_revalidates_before_replacing_the_prepared_value() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let mut prepared = registry.admit_public_tool_call_with_id(
        tools::EXEC_COMMAND,
        &json!({"cmd":"printf first"}),
        Some("rewrite-call"),
    )?;
    registry.reprepare_public_tool_call(&mut prepared, json!({"cmd":"printf second"}))?;
    assert_eq!(prepared.effective_args()["command"], "printf second");
    assert_eq!(prepared.effective_args()["action"], "run");
    assert!(registry.reprepare_public_tool_call(&mut prepared, json!({"cmd":17})).is_err());
    assert_eq!(prepared.effective_args()["command"], "printf second");
    registry.policy_gateway.set_enforce_safe_mode_prompts(true);
    assert!(
        registry
            .reprepare_public_tool_call(&mut prepared, json!({"cmd":"printf third"}))
            .is_err()
    );
    assert_eq!(prepared.effective_args()["command"], "printf second");
    Ok(())
}

#[tokio::test]
async fn prepared_dispatch_rejects_a_different_invocation_id() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    registry.allow_all_tools().await?;
    let prepared = registry.admit_public_tool_call_with_id(
        tools::EXEC_COMMAND,
        &json!({"cmd":"printf original"}),
        Some("original-call"),
    )?;
    let outcome = registry
        .execute_prepared_public_tool_request(
            &prepared,
            ExecutionPolicySnapshot::default().with_invocation_id(Some("other-call".into())),
        )
        .await;
    let error = outcome.result.expect_err("mismatched call ID must fail");
    assert!(error.message.contains("prepared invocation ID differs"), "{error:?}");
    assert_eq!(registry.safety_gateway().get_stats().turn_count, 0);
    Ok(())
}

#[tokio::test]
async fn one_shot_approval_binds_invocation_and_consumes_once() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let args = json!({"query":"needle"});
    registry
        .mark_tool_preapproved_for(tools::CODE_SEARCH, &args, "call-one")
        .await?;
    let expected = registry.approval_binding(tools::CODE_SEARCH, &args, "call-one")?;
    let other_id = registry.approval_binding(tools::CODE_SEARCH, &args, "call-two")?;
    assert!(!registry.policy_gateway.take_preapproved(&other_id).await);
    assert!(registry.policy_gateway.take_preapproved(&expected).await);
    assert!(!registry.policy_gateway.take_preapproved(&expected).await);

    registry
        .mark_tool_preapproved_for(tools::CODE_SEARCH, &args, "call-three")
        .await?;
    let mut changed = registry.approval_binding(tools::CODE_SEARCH, &args, "call-three")?;
    changed.args = json!({"query":"other"});
    assert!(!registry.policy_gateway.take_preapproved(&changed).await);
    let original = registry.approval_binding(tools::CODE_SEARCH, &args, "call-three")?;
    assert!(!registry.policy_gateway.take_preapproved(&original).await);

    let mutators: [fn(&mut admission::ApprovalBinding); 4] = [
        |binding| binding.session = "other-session".into(),
        |binding| binding.workspace = "/other-workspace".into(),
        |binding| binding.policy_generation = binding.policy_generation.map(|generation| generation + 1),
        |binding| binding.sandbox_profile = json!({"changed":true}),
    ];
    for mutate in mutators {
        registry
            .mark_tool_preapproved_for(tools::CODE_SEARCH, &args, "call-state")
            .await?;
        let mut changed = registry.approval_binding(tools::CODE_SEARCH, &args, "call-state")?;
        mutate(&mut changed);
        assert!(!registry.policy_gateway.take_preapproved(&changed).await);
        let original = registry.approval_binding(tools::CODE_SEARCH, &args, "call-state")?;
        assert!(!registry.policy_gateway.take_preapproved(&original).await);
    }
    Ok(())
}

#[tokio::test]
async fn policy_denial_cannot_be_discharged_by_prior_approval() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let args = json!({"query":"needle"});
    registry
        .mark_tool_preapproved_for(tools::CODE_SEARCH, &args, "denied-call")
        .await?;
    registry.set_tool_policy(tools::CODE_SEARCH, ToolPolicy::Deny).await?;
    let outcome = registry
        .execute_harness_tool_request(
            ToolExecutionRequest::new(tools::CODE_SEARCH, args)
                .with_policy(ExecutionPolicySnapshot::default().with_invocation_id(Some("denied-call".into()))),
        )
        .await;
    assert!(outcome.result.is_err(), "explicit denial must survive approval");
    Ok(())
}

#[tokio::test]
async fn injected_policy_faults_block_public_execution() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    registry.allow_all_tools().await?;
    for fault in [
        admission::PolicyFault::Load,
        admission::PolicyFault::Evaluation,
        admission::PolicyFault::Schema,
        admission::PolicyFault::Timeout,
    ] {
        registry.policy_gateway.inject_admission_fault(Some(fault));
        let outcome = registry
            .execute_public_tool_request(ToolExecutionRequest::new(tools::EXEC_COMMAND, json!({"cmd":"printf denied"})))
            .await;
        let error = outcome.result.expect_err("policy fault must block dispatch");
        assert!(error.message.contains(&format!("{fault:?}")), "{error:?}");
    }
    registry.policy_gateway.inject_admission_fault(None);
    Ok(())
}

#[tokio::test]
async fn request_dispatch_keeps_model_and_harness_surfaces_separate() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    registry.allow_all_tools().await?;
    let file = temp_dir.path().join("visible.txt");
    fs::write(&file, "visible")?;
    let args = json!({"path": file});
    let model = registry
        .execute_public_tool_request(ToolExecutionRequest::new(tools::READ_FILE, args.clone()))
        .await;
    assert!(model.result.is_err(), "model request must reject hidden file helper");
    let harness = registry
        .execute_harness_tool_request(ToolExecutionRequest::new(tools::READ_FILE, args))
        .await;
    assert!(harness.is_success(), "harness request may use the allowlisted helper: {harness:?}");
    Ok(())
}

#[tokio::test]
async fn prepared_dispatch_keeps_model_and_harness_surfaces_separate() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    registry.allow_all_tools().await?;
    let file = temp_dir.path().join("visible.txt");
    fs::write(&file, "visible")?;
    let args = json!({"path": file});

    assert!(
        registry.admit_public_tool_call(tools::READ_FILE, &args).is_err(),
        "model preparation must reject the hidden file helper"
    );
    let harness_preflight = registry.preflight_validate_harness_call(tools::READ_FILE, &args)?;
    let mut prepared = crate::core::agent::harness_kernel::PreparedToolCall::new(
        harness_preflight.normalized_tool_name,
        harness_preflight.readonly_classification,
        harness_preflight.parallel_safe_after_preflight,
        harness_preflight.effective_args,
    );
    prepared.canonical_builtin = harness_preflight.canonical_builtin.map(Box::new);
    let model = registry
        .execute_prepared_public_tool_request(&prepared, ExecutionPolicySnapshot::default())
        .await;
    assert!(model.result.is_err(), "public execution must reject a harness-prepared hidden helper");
    let model_ref = registry
        .execute_prepared_public_tool_ref_with_mode(&prepared, ExecSettlementMode::Manual)
        .await;
    assert!(model_ref.is_err(), "public reference execution must reject a harness-prepared hidden helper");
    let model_entrypoint = registry.execute_public_tool_ref(tools::READ_FILE, &args).await;
    assert!(model_entrypoint.is_err(), "model entrypoint must reject the hidden file helper");
    Ok(())
}

#[rstest::rstest]
#[case::unchanged("needle", false, true)]
#[case::rewritten("other", false, false)]
#[case::changed_policy("needle", true, false)]
#[tokio::test]
async fn dispatch_rechecks_consumed_approval(
    #[case] query: &str,
    #[case] policy_changed: bool,
    #[case] accepted: bool,
) -> Result<()> {
    let temp_dir = TempDir::new()?;
    let registry = ToolRegistry::new(temp_dir.path().to_path_buf()).await;
    let args = json!({"query":"needle"});
    let name = tools::CODE_SEARCH;
    let id = "check-before-middleware";
    registry.mark_tool_preapproved_for(name, &args, id).await?;
    let permission = registry.check_invocation_permission(name, &args, Some(id)).await?;
    assert!(permission.decision.is_allowed());
    if policy_changed {
        registry.set_tool_policy(name, ToolPolicy::Deny).await?;
    }
    let result = registry.admit_final_invocation(name, &json!({"query":query}), permission).await;
    assert_eq!(result.is_ok(), accepted, "{result:?}");
    Ok(())
}
