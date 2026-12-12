//! Runs structured planner and evaluator requests and classifies their responses.
//! Task setup enters this phase; continuation consumes the resulting plan and tracker.
use super::AgentRunner;
use super::continuation::VerificationResult;
use super::evaluator_types::{EvaluatorResponse, GeneralizationNote, ScepticPanelAggregate, ScepticPanelEntry};
use super::planner_types::{PlannerResponse, ReplanResponse};
use crate::core::agent::events::ExecEventRecorder;
use crate::core::agent::harness_artefacts;
use crate::core::agent::session::AgentSessionState;
use crate::core::agent::task::Task;
use crate::exec::events::HarnessEventKind;
use crate::llm::provider::{FinishReason, LLMError, LLMRequest, Message, ToolDefinition};
use crate::tools::handlers::TaskTrackerTool;
use crate::tools::traits::Tool;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::fmt::Write;

/// Typed, content-free failure category for a structured harness request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanningFailureKind {
    Empty,
    Truncated,
    MalformedJson,
    SchemaMismatch,
    ProviderTransport,
    Io,
}

impl PlanningFailureKind {
    fn code(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Truncated => "truncated",
            Self::MalformedJson => "syntax",
            Self::SchemaMismatch => "schema",
            Self::ProviderTransport => "provider_transport",
            Self::Io => "io",
        }
    }
}

/// Safe metadata only. Neither the provider body nor the model response is retained.
#[derive(Debug, Clone)]
pub(crate) struct PlanningDiagnostic {
    pub(crate) kind: PlanningFailureKind,
    phase: &'static str,
    finish_reason: Option<&'static str>,
    content_bytes: Option<usize>,
    request_id: Option<String>,
    provider_kind: Option<&'static str>,
    http_status: Option<u16>,
    provider_code: Option<String>,
    provider_name: Option<String>,
    line: Option<usize>,
    column: Option<usize>,
    reason: Option<&'static str>,
    shape_excerpt: Option<String>,
}

impl PlanningDiagnostic {
    fn parse(kind: PlanningFailureKind, line: Option<usize>, column: Option<usize>) -> Self {
        Self {
            kind,
            phase: "structured_response",
            finish_reason: None,
            content_bytes: None,
            request_id: None,
            provider_kind: None,
            http_status: None,
            provider_code: None,
            provider_name: None,
            line,
            column,
            reason: None,
            shape_excerpt: None,
        }
    }

    pub(crate) fn provider(phase: &'static str) -> Self {
        Self::parse(PlanningFailureKind::ProviderTransport, None, None).with_phase(phase)
    }

    fn from_provider_error(phase: &'static str, error: &LLMError) -> Self {
        let (kind, metadata) = match error {
            LLMError::Authentication { metadata, .. } => ("authentication", metadata.as_deref()),
            LLMError::RateLimit { metadata } => ("rate_limit", metadata.as_deref()),
            LLMError::InvalidRequest { metadata, .. } => ("invalid_request", metadata.as_deref()),
            LLMError::Network { metadata, .. } => ("network", metadata.as_deref()),
            LLMError::Provider { metadata, .. } => ("provider", metadata.as_deref()),
        };
        let mut diagnostic = Self::provider(phase);
        diagnostic.provider_kind = Some(kind);
        if let Some(metadata) = metadata {
            diagnostic.http_status = metadata.status;
            diagnostic.provider_code = safe_request_id(metadata.code.as_deref());
            // The metadata type keeps these identifiers private. Its serializer
            // exposes them without requiring us to include its diagnostic body.
            if let Ok(value) = serde_json::to_value(metadata) {
                diagnostic.request_id = value
                    .get("request_id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| safe_request_id(Some(id)));
                diagnostic.provider_name = value
                    .get("provider")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|name| safe_request_id(Some(name)));
            }
        }
        diagnostic
    }

    fn with_phase(mut self, phase: &'static str) -> Self {
        self.phase = phase;
        self
    }

    fn with_response(mut self, finish_reason: &'static str, content: &str, request_id: Option<&str>) -> Self {
        self.finish_reason = Some(finish_reason);
        self.content_bytes = Some(content.len());
        self.request_id = request_id.map(str::to_string);
        self.shape_excerpt = safe_response_shape_excerpt(content);
        self
    }

    pub(crate) fn status_label(&self) -> &'static str {
        match self.kind {
            PlanningFailureKind::Empty => "child planning failed: empty response",
            PlanningFailureKind::Truncated => "child planning failed: truncated response",
            PlanningFailureKind::MalformedJson => "child planning failed: malformed JSON",
            PlanningFailureKind::SchemaMismatch => "child planning failed: schema mismatch",
            PlanningFailureKind::ProviderTransport => "child planning failed: provider transport",
            PlanningFailureKind::Io => "child planning failed: parser IO",
        }
    }
}

impl std::fmt::Display for PlanningDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "phase={} parse_class={}", self.phase, self.kind.code())?;
        if let Some(reason) = self.finish_reason {
            write!(formatter, " finish_reason={reason}")?;
        }
        if let Some(bytes) = self.content_bytes {
            write!(formatter, " content_bytes={bytes}")?;
        }
        if let Some(id) = &self.request_id {
            write!(formatter, " request_id={id}")?;
        }
        if let Some(kind) = self.provider_kind {
            write!(formatter, " provider_kind={kind}")?;
        }
        if let Some(status) = self.http_status {
            write!(formatter, " http_status={status}")?;
        }
        if let Some(code) = &self.provider_code {
            write!(formatter, " provider_code={code}")?;
        }
        if let Some(provider) = &self.provider_name {
            write!(formatter, " provider={provider}")?;
        }
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(formatter, " line={line} column={column}")?;
        }
        if let Some(reason) = self.reason {
            write!(formatter, " reason={reason}")?;
        }
        if let Some(excerpt) = &self.shape_excerpt {
            write!(formatter, " shape_excerpt={excerpt}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PlanningDiagnostic {}

const EVIDENCE_BOUNDED_GUIDANCE: &str = "Evidence-bounded reasoning follows Bennett, *The Optimal Choice of Hypothesis Is the Weakest, Not the Shortest* (arXiv:2301.12987): choose the weakest sufficient hypothesis, keep every claim within its explicit scope, cite concrete evidence, and state a falsifier. These observations are task-scoped and must not become global beliefs or persistent memory automatically.";

#[derive(Debug, Clone)]
pub(super) struct PlannerArtefacts {
    pub spec_path: std::path::PathBuf,
    pub contract_path: std::path::PathBuf,
    pub tracker_path: std::path::PathBuf,
    pub feature_list_path: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub(super) struct EvaluationArtefacts {
    pub(super) generalization_notes: Vec<GeneralizationNote>,
    pub evaluation_path: std::path::PathBuf,
    pub passed: bool,
    pub summary: String,
    /// Tracker updates the evaluator requires (parsed from the LLM response
    /// but previously dropped). Applied during replanning.
    pub required_tracker_updates: Vec<String>,
    /// Contract items the evaluator found unmet.
    pub unmet_contract_items: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) enum EvaluatorGateOutcome {
    Accept,
    Continue { prompt: String },
    Exhausted { reason: String },
}

impl AgentRunner {
    pub(super) fn harness_plan_build_evaluate_enabled(&self, full_auto_active: bool, review_like: bool) -> bool {
        full_auto_active
            && !review_like
            && !self.tool_registry.is_planning_active()
            && matches!(
                self.config().agent.harness.orchestration_mode,
                diapason_config::core::agent::HarnessOrchestrationMode::PlanBuildEvaluate
            )
    }

    pub(super) async fn run_planner_phase(
        &mut self,
        task: &Task,
        event_recorder: &mut ExecEventRecorder,
    ) -> Result<PlannerArtefacts> {
        event_recorder.harness_event(
            HarnessEventKind::PlanningStarted,
            Some("Generating execution spec, contract, and task tracker.".to_string()),
            None,
            None,
            None,
            None,
            None,
        );

        let planner_response = self.request_planner_response(task).await?;
        let spec_markdown = planner_response
            .spec_markdown
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| self.fallback_spec_markdown(task));
        let spec_path = harness_artefacts::write_spec(&self._workspace, &spec_markdown).await?;

        let tracker_items = self.build_planner_tracker_items(task, planner_response.items);
        let contract_markdown = planner_response
            .contract_markdown
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| self.render_contract_markdown(task, &tracker_items));
        let contract_path = harness_artefacts::write_contract(&self._workspace, &contract_markdown).await?;
        let tracker_title = planner_response
            .task_title
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| task.title.clone());
        let tracker_tool = TaskTrackerTool::new(self._workspace.clone(), self.tool_registry.planning_workflow_state());
        tracker_tool
            .execute(json!({
                "action": "create",
                "title": tracker_title,
                "items": tracker_items,
            }))
            .await
            .context("seed planner task tracker")?;

        let tracker_path = harness_artefacts::current_task_path(&self._workspace);

        // Build and write the feature list artefact. The planner may provide
        // it directly; otherwise we derive a fallback from the tracker items.
        let feature_list_markdown = planner_response
            .feature_list_markdown
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| self.fallback_feature_list_markdown(&tracker_items));
        let feature_list_path = harness_artefacts::write_feature_list(&self._workspace, &feature_list_markdown).await?;

        event_recorder.harness_event(
            HarnessEventKind::PlanningCompleted,
            Some(format!(
                "Planner wrote {}, {}, {}, and seeded {}.",
                spec_path.display(),
                contract_path.display(),
                feature_list_path.display(),
                tracker_path.display()
            )),
            None,
            Some(spec_path.display().to_string()),
            None,
            None,
            None,
        );

        Ok(PlannerArtefacts {
            spec_path,
            contract_path,
            tracker_path,
            feature_list_path,
        })
    }

    /// Re-plan from the current state after an evaluator rejection.
    ///
    /// Appends evaluator feedback to the existing spec and contract files so the
    /// generator can see what went wrong. Uses an LLM-based replanner when
    /// available to produce a revised feature list, contract addendum, and new
    /// tracker items. Falls back to annotation-only if the replanner fails.
    async fn run_evaluator_phase(
        &mut self,
        task: &Task,
        session_state: &AgentSessionState,
        event_recorder: &mut ExecEventRecorder,
        verification_results: &[VerificationResult],
    ) -> Result<EvaluationArtefacts> {
        event_recorder.harness_event(
            HarnessEventKind::EvaluationStarted,
            Some("Running sceptical evaluator pass.".to_string()),
            None,
            None,
            None,
            None,
            None,
        );

        let evaluator = if self.config().agent.harness.sceptic_panel.enabled
            && !self.config().agent.harness.sceptic_panel.models.is_empty()
        {
            let aggregate = self.run_sceptic_panel(task, session_state, verification_results).await?;
            EvaluatorResponse {
                verdict: aggregate.verdict,
                summary: aggregate.summary,
                high_severity_findings: aggregate.high_severity_findings,
                scorecard: Some(aggregate.scorecard),
                findings: Vec::new(),
                unmet_contract_items: Vec::new(),
                residual_risks: Vec::new(),
                required_tracker_updates: Vec::new(),
                generalization_notes: aggregate.generalization_notes,
            }
        } else {
            self.request_evaluator_response(task, session_state, verification_results)
                .await?
        };
        let summary = evaluator.effective_summary();
        let passed = evaluator.passed();
        let generalization_notes = evaluator
            .validated_generalization_notes()
            .map_err(|error| anyhow::anyhow!(error))
            .context("validate evaluator generalization notes")?;
        let evaluation_path = harness_artefacts::write_evaluation(
            &self._workspace,
            &self.render_evaluation(&evaluator, &generalization_notes),
        )
        .await?;

        Ok(EvaluationArtefacts {
            evaluation_path,
            passed,
            summary,
            required_tracker_updates: evaluator.required_tracker_updates,
            unmet_contract_items: evaluator.unmet_contract_items,
            generalization_notes,
        })
    }

    fn evaluation_retry_prompt(&self, evaluation: &EvaluationArtefacts, revision_round: usize) -> String {
        let tracker_path = harness_artefacts::current_task_path(&self._workspace);
        format!(
            "Evaluator rejected the candidate implementation in round {}. Fix the reported issues, update `{}`, and try again.\n\nLatest evaluation summary:\n{}\n\nEvaluation artefact: {}",
            revision_round,
            tracker_path.display(),
            evaluation.summary,
            evaluation.evaluation_path.display()
        )
    }

    pub(super) async fn apply_evaluator_gate(
        &mut self,
        task: &Task,
        session_state: &AgentSessionState,
        event_recorder: &mut ExecEventRecorder,
        verification_results: &[VerificationResult],
        revision_rounds_used: &mut usize,
        max_revision_rounds: usize,
    ) -> Result<EvaluatorGateOutcome> {
        let evaluation = self
            .run_evaluator_phase(task, session_state, event_recorder, verification_results)
            .await?;
        if evaluation.passed {
            event_recorder.harness_event(
                HarnessEventKind::EvaluationPassed,
                Some(evaluation.summary.clone()),
                None,
                Some(evaluation.evaluation_path.display().to_string()),
                Some(0),
                None,
                None,
            );
            return Ok(EvaluatorGateOutcome::Accept);
        }

        event_recorder.harness_event(
            HarnessEventKind::EvaluationFailed,
            Some(evaluation.summary.clone()),
            None,
            Some(evaluation.evaluation_path.display().to_string()),
            None,
            None,
            None,
        );

        if *revision_rounds_used >= max_revision_rounds {
            return Ok(EvaluatorGateOutcome::Exhausted {
                reason: format!(
                    "Evaluator rejected the run after {} revision rounds: {}",
                    max_revision_rounds, evaluation.summary
                ),
            });
        }

        *revision_rounds_used += 1;
        event_recorder.harness_event(
            HarnessEventKind::RevisionStarted,
            Some(format!("Starting revision round {} after evaluator rejection.", *revision_rounds_used)),
            None,
            Some(evaluation.evaluation_path.display().to_string()),
            None,
            None,
            None,
        );

        // Re-plan from the current state using evaluator feedback.
        // Best-effort: if re-planning fails (e.g. mock provider in tests),
        // fall back to the original retry prompt without updated artefacts.
        let revised_artefacts = self.replan_from_failure(task, &evaluation, *revision_rounds_used).await;

        if let Some(ref artefacts) = revised_artefacts {
            let prompt = format!(
                "Evaluator rejected the candidate implementation in round {}.\n\n\
                 The plan has been revised based on evaluator feedback.\n\
                 Updated spec: {}\n\
                 Updated contract: {}\n\
                 Updated feature list: {}\n\
                 Updated tracker: {}\n\n\
                 Latest evaluation summary:\n{}\n\n\
                 Evaluation artefact: {}\n\n\
                 Work through the updated tracker items.",
                *revision_rounds_used,
                artefacts.spec_path.display(),
                artefacts.contract_path.display(),
                artefacts.feature_list_path.display(),
                artefacts.tracker_path.display(),
                evaluation.summary,
                evaluation.evaluation_path.display(),
            );

            Ok(EvaluatorGateOutcome::Continue { prompt })
        } else {
            Ok(EvaluatorGateOutcome::Continue {
                prompt: self.evaluation_retry_prompt(&evaluation, *revision_rounds_used),
            })
        }
    }

    /// Issue a tool-less, single-turn JSON-only request against the active
    /// provider and decode the response into `T`. Used by harness sub-roles
    /// (planner, evaluator) that need structured output with no tool calls.
    async fn request_json_only<T>(
        &mut self,
        system_prompt: &str,
        user_prompt: String,
        temperature: f32,
        max_tokens: u32,
        request_label: &'static str,
        parse_label: &'static str,
    ) -> Result<T>
    where
        T: for<'de> Deserialize<'de>,
    {
        let model = self.get_selected_model();
        let response = self
            .provider_client
            .generate(LLMRequest {
                messages: std::sync::Arc::new(vec![Message::user(user_prompt)]),
                system_prompt: Some(std::sync::Arc::from(system_prompt)),
                tools: Some(std::sync::Arc::new(Vec::<ToolDefinition>::new())),
                model,
                stream: false,
                temperature: Some(temperature),
                max_tokens: Some(max_tokens),
                ..Default::default()
            })
            .await
            .map_err(|provider_error| PlanningDiagnostic::from_provider_error(request_label, &provider_error))?;
        let finish_reason = safe_finish_reason(&response.finish_reason);
        let request_id = safe_request_id(response.request_id.as_deref());
        let content = response.content.unwrap_or_default();
        if matches!(&response.finish_reason, FinishReason::Error(_)) {
            return Err(PlanningDiagnostic::provider(request_label)
                .with_response(finish_reason, &content, request_id.as_deref())
                .into());
        }
        if matches!(&response.finish_reason, FinishReason::Length) {
            return Err(PlanningDiagnostic::parse(PlanningFailureKind::Truncated, None, None)
                .with_phase(parse_label)
                .with_response(finish_reason, &content, request_id.as_deref())
                .into());
        }
        parse_json_response::<T>(content.as_str()).map_err(|error| {
            structured_response_parse_error(parse_label, finish_reason, content.len(), request_id.as_deref(), &error)
        })
    }

    async fn request_planner_response(&mut self, task: &Task) -> Result<PlannerResponse> {
        const SYSTEM_PROMPT: &str = "You are the Diapason exec harness planner. Expand the task into a concise execution spec, a concrete execution contract, a feature list, and a tracker. Return strict JSON only with keys: spec_markdown, contract_markdown, feature_list_markdown, task_title, items. Keep spec_markdown high-level and implementation-agnostic. Use contract_markdown and items to define observable done conditions and verification. feature_list_markdown should enumerate the project's features with acceptance criteria as a markdown checklist. Each item must include description, outcome, and verify; files is optional. Keep scope tight to the user request and do not invent speculative work.";
        let system_prompt = format!("{SYSTEM_PROMPT}\n{EVIDENCE_BOUNDED_GUIDANCE}");
        let user_prompt = format!(
            "Plan this task.\n\nTitle: {}\nDescription: {}\nInstructions: {}\n\nProduce:\n- a concise execution spec\n- a concrete execution contract with observable done signals\n- a feature list with acceptance criteria as a markdown checklist\n- tracker items with explicit verification commands\n\nReturn JSON only.",
            task.title,
            task.description,
            task.instructions.as_deref().unwrap_or("(none)")
        );
        self.request_json_only(
            &system_prompt,
            user_prompt,
            0.2,
            4096,
            "planner request failed",
            "parse planner response",
        )
        .await
    }

    /// Build a fallback feature list from tracker items when the planner LLM
    /// doesn't provide one directly.
    fn fallback_feature_list_markdown(&self, tracker_items: &[serde_json::Value]) -> String {
        let mut md = String::from("# Feature List\n\n");
        for item in tracker_items {
            if let Some(desc) = item.get("description").and_then(|v| v.as_str()) {
                let outcome = item.get("outcome").and_then(|v| v.as_str()).unwrap_or("(unspecified)");
                md.push_str(&format!("- [ ] {desc} — acceptance: {outcome}\n"));
            }
        }
        if md.lines().count() <= 1 {
            md.push_str("(No features derived from tracker.)\n");
        }
        md
    }

    /// Request a structured replan from the LLM after an evaluator rejection.
    ///
    /// This addresses the long-running harness pattern: "the evaluator takes on
    /// part of the local planner role for feedback-driven replanning." The
    /// replanner receives the current artefacts and evaluator feedback, then
    /// produces a revised feature list, contract addendum, and new tracker
    /// items. Falls back to `None` on any error (caller uses annotation-only).
    pub(super) async fn request_replan_response(
        &mut self,
        task: &Task,
        evaluation: &EvaluationArtefacts,
        revision_round: usize,
    ) -> Option<ReplanResponse> {
        let (spec_content, contract_content, _tracker_content, feature_list_content) =
            read_harness_artefacts(&self._workspace).await;

        const SYSTEM_PROMPT: &str = "You are the Diapason exec harness replanner. The evaluator rejected the current implementation. Revise the plan based on evaluator feedback. Return strict JSON only with keys: revised_feature_list, contract_addendum, new_tracker_items, preserved_scopes, rationale. revised_feature_list should be the complete updated feature list markdown (replacing the old one). contract_addendum should be a short markdown section appended to the contract. new_tracker_items should be an array of {description, outcome, verify} objects for newly discovered acceptance criteria. preserved_scopes must repeat every supplied generalization-note scope verbatim. Every supplied falsifier must become a verification step in the revised tracker. rationale should explain your changes.";
        let system_prompt = format!("{SYSTEM_PROMPT}\n{EVIDENCE_BOUNDED_GUIDANCE}");

        let user_prompt = format!(
            "Replan after evaluator rejection (round {}).\n\nTask: {}\n{}\n\nCurrent spec:\n{}\n\nCurrent contract:\n{}\n\nCurrent feature list:\n{}\n\nEvaluator feedback:\n{}\n\nUnmet contract items:\n{}\n\nRequired tracker updates:\n{}\n\nGeneralization notes (preserve every scope and falsify each note in the tracker):\n{}\n\nProduce a revised plan. Return JSON only.",
            revision_round,
            task.title,
            task.description,
            spec_content,
            contract_content,
            feature_list_content,
            evaluation.summary,
            evaluation.unmet_contract_items.join("; "),
            evaluation.required_tracker_updates.join("; "),
            format_generalization_notes(&evaluation.generalization_notes),
        );

        self.request_json_only(&system_prompt, user_prompt, 0.2, 4096, "replan request failed", "parse replan response")
            .await
            .ok()
    }

    async fn request_evaluator_response(
        &mut self,
        task: &Task,
        session_state: &AgentSessionState,
        verification_results: &[VerificationResult],
    ) -> Result<EvaluatorResponse> {
        let (spec_content, contract_content, tracker_content, feature_list_content) =
            read_harness_artefacts(&self._workspace).await;
        let changed_files = load_changed_file_snapshots(&self._workspace, &session_state.modified_files).await;
        let verification_summary = format_verification_results(verification_results);
        const SYSTEM_PROMPT: &str = "You are the Diapason exec harness evaluator. You are not the builder. Judge the candidate sceptically and prefer failing borderline cases. Return strict JSON only with keys verdict, summary, high_severity_findings, scorecard, findings, unmet_contract_items, residual_risks, required_tracker_updates, generalization_notes. generalization_notes must be an array of objects with non-empty claim, scope, evidence, and falsifier strings, with at most 8 notes. The scorecard must contain 1-5 scores for contract_fidelity, functionality, code_quality, and verification_integrity. Use verdict=pass only when every provided score is at least 4, the tracker/spec/contract all agree, verification evidence is credible, and there are no high-severity issues. If you discover new acceptance criteria through testing, add them to required_tracker_updates so the replanner can update the feature list.";
        let system_prompt = format!("{SYSTEM_PROMPT}\n{EVIDENCE_BOUNDED_GUIDANCE}");
        let user_prompt = format!(
            "Evaluate this run against the current execution contract.\n\nTask title: {}\nTask description: {}\n\nCurrent spec:\n{}\n\nCurrent contract:\n{}\n\nCurrent feature list:\n{}\n\nCurrent tracker:\n{}\n\nVerification results:\n{}\n\nModified files:\n{}\n\nWarnings:\n{}\n\nScoring guidance:\n- contract_fidelity: Did the implementation satisfy the spec and contract rather than a looser interpretation?\n- functionality: Do the implemented paths actually work beyond stubs and happy-path claims?\n- code_quality: Are the changes coherent, scoped, and consistent with local patterns?\n- verification_integrity: Do the tracker state and verification evidence really justify completion?\n\nIf you find new acceptance criteria that should be tracked, list them in required_tracker_updates. If a local observation might help the next round, add a bounded generalization note with its claim, scope, evidence, and falsifier.\n\nReturn JSON only.",
            task.title,
            task.description,
            spec_content,
            contract_content,
            feature_list_content,
            tracker_content,
            verification_summary,
            changed_files,
            format_string_list(&session_state.warnings)
        );
        self.request_json_only(
            &system_prompt,
            user_prompt,
            0.1,
            1800,
            "evaluator request failed",
            "parse evaluator response",
        )
        .await
    }

    /// Run the adversarial sceptic panel: query every configured sceptic model
    /// in parallel and aggregate the strictest verdict/scorecard.
    async fn run_sceptic_panel(
        &mut self,
        task: &Task,
        session_state: &AgentSessionState,
        verification_results: &[VerificationResult],
    ) -> Result<ScepticPanelAggregate> {
        let models: Vec<String> = self
            .config()
            .agent
            .harness
            .sceptic_panel
            .models
            .clone()
            .into_iter()
            .filter(|m| !m.is_empty())
            .collect();
        if models.is_empty() {
            return self
                .request_evaluator_response(task, session_state, verification_results)
                .await
                .map(|r| ScepticPanelAggregate::from_entries(vec![ScepticPanelEntry { response: r }]));
        }

        let (spec_content, contract_content, tracker_content, feature_list_content) =
            read_harness_artefacts(&self._workspace).await;
        let changed_files = load_changed_file_snapshots(&self._workspace, &session_state.modified_files).await;
        let verification_summary = format_verification_results(verification_results);
        const SYSTEM_PROMPT: &str = "You are the Diapason exec harness evaluator. You are not the builder. Judge the candidate sceptically and prefer failing borderline cases. Return strict JSON only with keys verdict, summary, high_severity_findings, scorecard, findings, unmet_contract_items, residual_risks, required_tracker_updates, generalization_notes. generalization_notes must be an array of objects with non-empty claim, scope, evidence, and falsifier strings, with at most 8 notes. The scorecard must contain 1-5 scores for contract_fidelity, functionality, code_quality, and verification_integrity. Use verdict=pass only when every provided score is at least 4, the tracker/spec/contract all agree, verification evidence is credible, and there are no high-severity issues. If you discover new acceptance criteria through testing, add them to required_tracker_updates so the replanner can update the feature list.";
        let system_prompt = format!("{SYSTEM_PROMPT}\n{EVIDENCE_BOUNDED_GUIDANCE}");
        let user_prompt = format!(
            "Evaluate this run against the current execution contract.\n\nTask title: {}\nTask description: {}\n\nCurrent spec:\n{}\n\nCurrent contract:\n{}\n\nCurrent feature list:\n{}\n\nCurrent tracker:\n{}\n\nVerification results:\n{}\n\nModified files:\n{}\n\nWarnings:\n{}\n\nScoring guidance:\n- contract_fidelity: Did the implementation satisfy the spec and contract rather than a looser interpretation?\n- functionality: Do the implemented paths actually work beyond stubs and happy-path claims?\n- code_quality: Are the changes coherent, scoped, and consistent with local patterns?\n- verification_integrity: Do the tracker state and verification evidence really justify completion?\n\nIf you find new acceptance criteria that should be tracked, list them in required_tracker_updates. If a local observation might help the next round, add a bounded generalization note with its claim, scope, evidence, and falsifier.\n\nReturn JSON only.",
            task.title,
            task.description,
            spec_content,
            contract_content,
            feature_list_content,
            tracker_content,
            verification_summary,
            changed_files,
            format_string_list(&session_state.warnings)
        );

        let base_request = LLMRequest {
            messages: std::sync::Arc::new(vec![Message::user(user_prompt)]),
            system_prompt: Some(std::sync::Arc::from(system_prompt)),
            tools: Some(std::sync::Arc::new(Vec::<ToolDefinition>::new())),
            model: String::new(),
            stream: false,
            temperature: Some(0.1),
            max_tokens: Some(1800),
            ..Default::default()
        };

        let mut handles = Vec::with_capacity(models.len());
        for model in models {
            let req = LLMRequest { model: model.clone(), ..base_request.clone() };
            let provider = self.provider_client.as_ref();
            handles.push(async move {
                let response = provider
                    .generate(req)
                    .await
                    .context(format!("sceptic evaluator request failed for model {model}"));
                (model, response)
            });
        }

        let mut entries = Vec::with_capacity(handles.len());
        for (model, response) in futures::future::join_all(handles).await {
            let response = response?;
            let content = response.content.unwrap_or_default();
            let parsed: Result<EvaluatorResponse> = parse_json_response(content.as_str())
                .context(format!("parse sceptic evaluator response for model {model}"));
            match parsed {
                Ok(evaluator) => {
                    entries.push(ScepticPanelEntry { response: evaluator });
                }
                Err(err) => {
                    tracing::warn!(model = %model, error = %err, "sceptic evaluator parse failed");
                }
            }
        }

        if entries.is_empty() {
            anyhow::bail!("sceptic panel produced no valid responses");
        }

        Ok(ScepticPanelAggregate::from_entries(entries))
    }
}

pub(super) fn render_markdown_list(markdown: &mut String, header: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(markdown, "\n## {header}");
    for item in items {
        let _ = writeln!(markdown, "- {}", item.trim());
    }
}

pub(super) fn json_string_list(item: &serde_json::Value, key: &str) -> Vec<String> {
    item.get(key)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
        .collect()
}

async fn read_harness_artefacts(workspace: &std::path::Path) -> (String, String, String, String) {
    let spec = tokio::fs::read_to_string(harness_artefacts::current_spec_path(workspace));
    let contract = tokio::fs::read_to_string(harness_artefacts::current_contract_path(workspace));
    let tracker = tokio::fs::read_to_string(harness_artefacts::current_task_path(workspace));
    let feature_list = tokio::fs::read_to_string(harness_artefacts::current_feature_list_path(workspace));
    let (spec, contract, tracker, feature_list) = tokio::join!(spec, contract, tracker, feature_list);
    (
        spec.unwrap_or_default(),
        contract.unwrap_or_default(),
        tracker.unwrap_or_default(),
        feature_list.unwrap_or_default(),
    )
}

fn format_generalization_notes(notes: &[GeneralizationNote]) -> String {
    if notes.is_empty() {
        return "(none)".to_string();
    }

    notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            format!(
                "{}. Claim: {}\n   Scope: {}\n   Evidence: {}\n   Falsifier: {}",
                index + 1,
                note.claim,
                note.scope,
                note.evidence,
                note.falsifier
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_json_response<T>(text: &str) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
{
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(PlanningDiagnostic::parse(PlanningFailureKind::Empty, None, None).into());
    }

    if let Ok(parsed) = serde_json::from_str::<T>(trimmed) {
        return Ok(parsed);
    }

    let trimmed = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix("```").map(str::trim).unwrap_or(trimmed);
    serde_json::from_str::<T>(trimmed).map_err(|error| safe_json_parse_error(error, trimmed))
}

fn safe_json_parse_error(error: serde_json::Error, content: &str) -> anyhow::Error {
    use serde_json::error::Category;

    let kind = match error.classify() {
        Category::Io => PlanningFailureKind::Io,
        Category::Syntax => PlanningFailureKind::MalformedJson,
        Category::Data => PlanningFailureKind::SchemaMismatch,
        Category::Eof => PlanningFailureKind::Truncated,
    };
    let reason = safe_json_reason(&error);
    PlanningDiagnostic {
        reason: Some(reason),
        shape_excerpt: safe_response_shape_excerpt(content),
        ..PlanningDiagnostic::parse(kind, Some(error.line()), Some(error.column()))
    }
    .into()
}

/// Whitelist parser reasons; serde's free-form message can quote model data.
fn safe_json_reason(error: &serde_json::Error) -> &'static str {
    let message = error.to_string();
    if message.starts_with("missing field") {
        "missing_field"
    } else if message.starts_with("invalid type") {
        "invalid_type"
    } else if message.starts_with("invalid value") {
        "invalid_value"
    } else if message.starts_with("unknown variant") {
        "unknown_variant"
    } else if message.starts_with("trailing characters") {
        "trailing_characters"
    } else if message.starts_with("expected value") {
        "expected_value"
    } else if message.starts_with("EOF while parsing") {
        "unexpected_eof"
    } else {
        "other_parse_error"
    }
}

/// Preserve only JSON punctuation and line structure, never model words or values.
fn safe_response_shape_excerpt(content: &str) -> Option<String> {
    if content.is_empty() {
        return None;
    }
    let mut shape = String::new();
    let mut in_redacted_run = false;
    for character in content.chars().take(192) {
        let next = if matches!(character, '{' | '}' | '[' | ']' | ':' | ',' | '"') {
            in_redacted_run = false;
            character.to_string()
        } else if character == '\n' {
            in_redacted_run = false;
            "\\n".to_string()
        } else if character.is_whitespace() {
            in_redacted_run = false;
            " ".to_string()
        } else if !in_redacted_run {
            in_redacted_run = true;
            "*".to_string()
        } else {
            continue;
        };
        if shape.len() + next.len() > 96 {
            break;
        }
        shape.push_str(&next);
    }
    Some(shape)
}

fn safe_finish_reason(reason: &FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Pause => "pause",
        FinishReason::Refusal => "refusal",
        FinishReason::Error(_) => "provider_error",
    }
}

fn structured_response_parse_error(
    phase: &'static str,
    finish_reason: &'static str,
    content_bytes: usize,
    request_id: Option<&str>,
    parse_error: &anyhow::Error,
) -> anyhow::Error {
    let parsed = parse_error
        .downcast_ref::<PlanningDiagnostic>()
        .cloned()
        .unwrap_or_else(|| PlanningDiagnostic::parse(PlanningFailureKind::SchemaMismatch, None, None));
    let mut diagnostic = parsed.with_phase(phase);
    diagnostic.finish_reason = Some(finish_reason);
    diagnostic.content_bytes = Some(content_bytes);
    diagnostic.request_id = request_id.map(str::to_string);
    diagnostic.into()
}

fn safe_request_id(request_id: Option<&str>) -> Option<String> {
    let request_id = request_id?.trim();
    if request_id.is_empty() {
        return None;
    }
    let sanitized = diapason_commons::sanitizer::sanitize_provider_diagnostic(request_id.as_bytes());
    let normalized = sanitized
        .chars()
        .take(128)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':') {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    (!normalized.is_empty()).then_some(normalized)
}
async fn load_changed_file_snapshots(workspace_root: &std::path::Path, files: &[String]) -> String {
    const MAX_FILES: usize = 8;
    const MAX_TOTAL_CHARS: usize = 40_000;

    if files.is_empty() {
        return "(no modified files recorded)".to_string();
    }

    let mut output = String::new();
    let mut remaining = MAX_TOTAL_CHARS;
    for file in files.iter().take(MAX_FILES) {
        let path = workspace_root.join(file);
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            continue;
        }
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let slice = truncate_chars(&content, remaining.saturating_sub(file.len() + 32));
        if slice.is_empty() {
            break;
        }
        output.push_str("### ");
        output.push_str(file);
        output.push('\n');
        output.push_str(&slice);
        output.push_str("\n\n");
        remaining = remaining.saturating_sub(slice.len() + file.len() + 8);
        if remaining == 0 {
            break;
        }
    }

    if output.trim().is_empty() {
        "(no readable modified file snapshots)".to_string()
    } else {
        output
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    diapason_commons::formatting::truncate_within(text, limit, "...")
}

fn format_string_list(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".to_string()
    } else {
        format!("- {}", items.join("\n- "))
    }
}

fn format_verification_results(results: &[VerificationResult]) -> String {
    if results.is_empty() {
        return "(no verification commands ran in the final acceptance pass)".to_string();
    }

    results
        .iter()
        .map(|result| {
            let status = if result.success { "PASS" } else { "FAIL" };
            let exit_code = result.exit_code.map(|code| code.to_string()).unwrap_or_else(|| "?".to_string());
            if result.output.trim().is_empty() {
                format!("- [{status}] {} (exit {exit_code})", result.command)
            } else {
                format!(
                    "- [{status}] {} (exit {exit_code})\n  {}",
                    result.command,
                    result.output.trim().replace('\n', "\n  ")
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod planner_parse_diagnostic_tests {
    use super::{
        FinishReason, PlannerResponse, parse_json_response, safe_finish_reason, safe_request_id,
        structured_response_parse_error,
    };

    fn planner_parse_error(payload: &str) -> String {
        parse_json_response::<PlannerResponse>(payload)
            .expect_err("fixture must be rejected")
            .to_string()
    }

    #[test]
    fn planner_parser_partitions_empty_prose_malformed_schema_and_truncated_payloads() {
        let cases = [
            ("empty", "", "parse_class=empty", false),
            ("prose", "not json PRIVATE_PROSE", "parse_class=syntax", true),
            ("malformed", r#"{"items":] PRIVATE_MALFORMED"#, "parse_class=syntax", true),
            ("schema", r#"{"items":"PRIVATE_SCHEMA"}"#, "parse_class=schema", true),
            ("truncated", r#"{"items":[{"description":"unfinished"#, "parse_class=truncated", true),
        ];

        for (name, payload, expected_class, expects_location) in cases {
            let error = planner_parse_error(payload);
            assert!(error.contains(expected_class), "{name}: {error}");
            assert_eq!(error.contains("line="), expects_location, "{name}: {error}");
            assert_eq!(error.contains("column="), expects_location, "{name}: {error}");
            assert!(!error.contains("PRIVATE_"), "{name} diagnostic leaked model content: {error}");
        }
    }

    #[test]
    fn planner_failure_kinds_are_typed_and_content_free() {
        use super::{PlanningDiagnostic, PlanningFailureKind};

        let cases = [
            ("", PlanningFailureKind::Empty),
            (r#"{"items":[{"description":"unfinished"#, PlanningFailureKind::Truncated),
            (r#"{"items":] PRIVATE_TEXT"#, PlanningFailureKind::MalformedJson),
            (r#"{"items":"PRIVATE_TEXT"}"#, PlanningFailureKind::SchemaMismatch),
        ];
        for (content, expected) in cases {
            let error = parse_json_response::<PlannerResponse>(content).expect_err("invalid planning response");
            let diagnostic = error.downcast_ref::<PlanningDiagnostic>().expect("typed planning diagnostic");
            assert_eq!(diagnostic.kind, expected);
            assert!(!diagnostic.to_string().contains("PRIVATE_TEXT"));
        }
        let provider = PlanningDiagnostic::provider("planner request failed");
        assert_eq!(PlanningDiagnostic::parse(PlanningFailureKind::Io, None, None).kind, PlanningFailureKind::Io);
        assert_eq!(provider.kind, PlanningFailureKind::ProviderTransport);
        assert_eq!(provider.status_label(), "child planning failed: provider transport");
    }

    #[test]
    fn provider_failure_retains_safe_error_metadata_without_body() {
        use super::PlanningDiagnostic;
        use crate::llm::provider::{LLMError, LLMErrorMetadata};

        let error = LLMError::Provider {
            message: "PRIVATE_PROVIDER_BODY token=secret".to_string(),
            metadata: Some(LLMErrorMetadata::new(
                "friendli-glm",
                Some(429),
                Some("quota_exceeded".to_string()),
                Some("req-42\napi_key=PRIVATE_SECRET".to_string()),
                None,
                None,
                Some("PRIVATE_METADATA_BODY".to_string()),
            )),
        };
        let diagnostic = PlanningDiagnostic::from_provider_error("planner request failed", &error);
        let rendered = diagnostic.to_string();
        assert!(rendered.contains("parse_class=provider_transport"));
        assert!(rendered.contains("provider_kind=provider"));
        assert!(rendered.contains("http_status=429"));
        assert!(rendered.contains("provider_code=quota_exceeded"));
        assert!(rendered.contains("provider=friendli-glm"));
        assert!(rendered.contains("request_id=req-42"));
        assert!(!rendered.contains("PRIVATE_"));
        assert!(!rendered.contains('\n'));
    }

    #[test]
    fn planner_parser_accepts_valid_payload_and_fenced_json() {
        let valid = r#"{"spec_markdown":"spec","contract_markdown":"contract","feature_list_markdown":"features","task_title":"task","items":[]}"#;
        assert!(parse_json_response::<PlannerResponse>(valid).is_ok());
        assert!(parse_json_response::<PlannerResponse>(&format!("```json\n{valid}\n```")).is_ok());
    }

    #[test]
    fn planner_parse_context_distinguishes_phase_finish_reason_and_payload_size_safely() {
        let parse_error = parse_json_response::<PlannerResponse>("not json").expect_err("invalid response");
        let rendered = structured_response_parse_error(
            "planner",
            safe_finish_reason(&FinishReason::Error("PRIVATE_PROVIDER_DETAIL".to_string())),
            17,
            safe_request_id(Some("req-123")).as_deref(),
            &parse_error,
        )
        .to_string();

        assert!(rendered.contains("phase=planner"));
        assert!(rendered.contains("finish_reason=provider_error"));
        assert!(rendered.contains("content_bytes=17"));
        assert!(rendered.contains("request_id=req-123"));
        assert!(rendered.contains("parse_class=syntax"));
        assert!(!rendered.contains("PRIVATE_PROVIDER_DETAIL"));
        assert_eq!(safe_finish_reason(&FinishReason::Stop), "stop");
    }

    #[test]
    fn request_id_metadata_is_bounded_ascii_and_secret_redacted() {
        let request_id = format!("req\napi_key=secret-value-{}", "x".repeat(256));
        let sanitized = safe_request_id(Some(&request_id)).expect("nonempty request id");

        assert!(sanitized.is_ascii());
        assert!(sanitized.len() <= 128);
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains("secret-value"));
    }

    #[test]
    fn terminal_finish_diagnostics_retain_safe_metadata_and_shape() {
        use super::{PlanningDiagnostic, PlanningFailureKind};

        for (kind, finish) in [
            (PlanningFailureKind::Truncated, "length"),
            (PlanningFailureKind::ProviderTransport, "provider_error"),
        ] {
            let diagnostic = PlanningDiagnostic::parse(kind, None, None).with_phase("planner").with_response(
                finish,
                "{\"PRIVATE_SECRET\":\"token-abc\"}",
                Some("req-42"),
            );
            let rendered = diagnostic.to_string();
            assert!(rendered.contains("phase=planner"));
            assert!(rendered.contains(&format!("finish_reason={finish}")));
            assert!(rendered.contains("content_bytes=30"));
            assert!(rendered.contains("request_id=req-42"));
            assert!(rendered.contains("shape_excerpt="));
            assert!(!rendered.contains("PRIVATE_SECRET"));
            assert!(!rendered.contains("token-abc"));
        }
    }

    #[test]
    fn parse_diagnostic_retains_bounded_safe_reason_and_redacted_shape() {
        let error = planner_parse_error("{\"PRIVATE_SECRET\":\"token-abc\"}");
        assert!(error.contains("reason=missing_field"), "{error}");
        assert!(error.contains("shape_excerpt="));
        assert!(!error.contains("PRIVATE_SECRET"));
        assert!(!error.contains("token-abc"));
    }

    proptest::proptest! {
        #[test]
        fn request_id_sanitization_is_bounded_for_arbitrary_input(arbitrary in proptest::prelude::any::<String>()) {
            if let Some(id) = safe_request_id(Some(&arbitrary)) {
                proptest::prop_assert!(!id.is_empty());
                proptest::prop_assert!(id.is_ascii());
                proptest::prop_assert!(id.len() <= 128);
                proptest::prop_assert!(!id.contains('\n'));
            }
            if !arbitrary.contains("PRIVATE_SECRET") {
                let with_secret = format!("req\napi_key=PRIVATE_SECRET\n{arbitrary}");
                let redacted = safe_request_id(Some(&with_secret)).expect("nonempty request ID");
                proptest::prop_assert!(!redacted.contains("PRIVATE_SECRET"));
            }
        }

        #[test]
        fn response_shape_redacts_arbitrary_content(arbitrary in proptest::prelude::any::<String>()) {
            let excerpt = super::safe_response_shape_excerpt(&arbitrary);
            if arbitrary.is_empty() {
                proptest::prop_assert!(excerpt.is_none());
            } else {
                let shape = excerpt.expect("nonempty content has a shape");
                proptest::prop_assert!(shape.len() <= 96);
                let without_newlines = shape.replace("\\n", "");
                proptest::prop_assert!(without_newlines.chars().all(|ch| {
                    matches!(ch, '{' | '}' | '[' | ']' | ':' | ',' | '"' | ' ' | '*')
                }), "unexpected character in diagnostic shape");
                proptest::prop_assert!(!without_newlines.chars().any(char::is_alphanumeric));
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn planner_parser_diagnostic_is_bounded_classified_and_does_not_echo_arbitrary_unicode(
            arbitrary in ".{0,4096}"
        ) {
            let payload = serde_json::json!({
                "spec_markdown": "spec",
                "items": format!("PRIVATE_MARKER:{arbitrary}"),
            })
            .to_string();
            let error = planner_parse_error(&payload);
            proptest::prop_assert!(error.len() <= 256, "unbounded diagnostic: {error}");
            proptest::prop_assert!(error.contains("parse_class=schema"), "{error}");
            proptest::prop_assert!(error.contains("line=1"), "{error}");
            proptest::prop_assert!(!error.contains("PRIVATE_MARKER"), "diagnostic echoed model content: {error}");
        }
    }
}
