//! Resolves runner continuation, verification and tracker ownership after a turn.
//! Task setup configures this controller; orchestration supplies planner artefacts.
use super::workspace_detection::infer_default_verify_commands;
use anyhow::{Context, Result};
use diapason_config::core::agent::{ContextResetMode, ContinuationPolicy};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;

use crate::core::agent::progress_monitor::{ProgressMonitor, milestone_status_from_str};
use crate::core::agent::session::AgentSessionState;
use crate::core::agent::task::Task;
use crate::tools::Tool;
use crate::tools::handlers::TaskTrackerTool;
use crate::tools::handlers::planning_workflow::PlanningWorkflowState;
use diapason_memory::Milestone;

const INTERNAL_SCAFFOLD_MARKER: &str = "<!-- diapason:internal_scaffold -->";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CompletionAssessment {
    Accept,
    SkipAccept { reason: String },
    Continue { reason: String, prompt: String },
    Verify { commands: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VerificationResult {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TrackerListResponse {
    status: String,
    #[serde(default)]
    checklist: Option<TrackerChecklist>,
}

#[derive(Debug, Clone, Deserialize)]
struct TrackerChecklist {
    #[serde(default)]
    title: String,
    #[serde(default)]
    items: Vec<TrackerItem>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TrackerItem {
    #[serde(default)]
    index: Option<usize>,
    description: String,
    status: String,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    verify: Vec<String>,
}

pub(super) struct ContinuationController {
    tracker_tool: TaskTrackerTool,
    continuation_policy: ContinuationPolicy,
    full_auto_active: bool,
    planning_active: bool,
    review_like: bool,
    inferred_verify_commands: Vec<String>,
    manages_internal_scaffold: bool,
    allow_internal_scaffold: bool,
    // The workspace tracker has no owner ID. Ignore the inherited plan even
    // when the parent updates step progress while a delegated child runs.
    inherited_tracker: Option<TrackerChecklist>,
    /// The required planner seeded this child's tracker before prepare().
    planner_tracker_owned: bool,
    /// Optional durable progress ledger mirroring the task tracker, persisted
    /// across turns/compaction so long-horizon work can be resumed and stalled
    /// runs detected. `None` when progress tracking is disabled for the session.
    progress: Option<ProgressMonitor>,
    /// Workspace root for writing context reset manifests.
    workspace_root: PathBuf,
    /// Context reset mode from harness config.
    context_reset_mode: ContextResetMode,
    /// Stall threshold for context reset.
    context_reset_stall_threshold: u32,
}

impl ContinuationController {
    pub(super) fn new(
        workspace_root: PathBuf,
        planning_workflow_state: PlanningWorkflowState,
        continuation_policy: ContinuationPolicy,
        full_auto_active: bool,
        planning_active: bool,
        review_like: bool,
        context_reset_mode: ContextResetMode,
        context_reset_stall_threshold: u32,
    ) -> Self {
        let inferred_verify_commands = infer_default_verify_commands(workspace_root.as_path());
        Self {
            tracker_tool: TaskTrackerTool::new(workspace_root.clone(), planning_workflow_state),
            continuation_policy,
            full_auto_active,
            planning_active,
            review_like,
            inferred_verify_commands,
            manages_internal_scaffold: false,
            allow_internal_scaffold: true,
            inherited_tracker: None,
            planner_tracker_owned: false,
            progress: None,
            workspace_root,
            context_reset_mode,
            context_reset_stall_threshold,
        }
    }

    /// Disable automatic tracker creation for a delegated child while still
    /// honouring a tracker that the child explicitly creates.
    pub(super) fn without_internal_scaffold(mut self) -> Self {
        self.allow_internal_scaffold = false;
        self
    }

    pub(super) fn with_planner_tracker(mut self) -> Self {
        self.planner_tracker_owned = true;
        self
    }

    /// Attach a durable progress monitor. Once set, the controller keeps the
    /// monitor's ledger in sync with the task tracker and records advance/stall
    /// signals on each assessment.
    pub(super) fn with_progress_monitor(mut self, monitor: ProgressMonitor) -> Self {
        self.progress = Some(monitor);
        self
    }

    /// Borrow the progress monitor, if one is attached.
    #[must_use]
    #[allow(dead_code, reason = "Intentional compatibility, platform, or test-only suppression.")] // surfaced to the runloop via the persisted ledger; kept for diagnostics
    pub(super) fn progress_monitor(&self) -> Option<&ProgressMonitor> {
        self.progress.as_ref()
    }

    pub(super) async fn prepare(&mut self, task: &Task) -> Result<()> {
        if !self.continuation_enabled() {
            return Ok(());
        }

        if !self.allow_internal_scaffold {
            if !self.planner_tracker_owned {
                self.inherited_tracker = self.load_tracker().await?;
            }
            return Ok(());
        }

        if let Some(checklist) = self.load_tracker().await? {
            self.manages_internal_scaffold = is_internal_scaffold(&checklist);
            return Ok(());
        }

        self.create_internal_scaffold(task).await?;
        self.manages_internal_scaffold = true;
        Ok(())
    }

    pub(super) async fn assess_completion(
        &mut self,
        task: &Task,
        session_state: &AgentSessionState,
    ) -> Result<CompletionAssessment> {
        if !self.continuation_enabled() {
            return Ok(CompletionAssessment::SkipAccept {
                reason: continuation_skip_reason(
                    &self.continuation_policy,
                    self.full_auto_active,
                    self.planning_active,
                    self.review_like,
                ),
            });
        }

        let mut checklist = if let Some(checklist) = self.load_tracker().await? {
            checklist
        } else if !self.allow_internal_scaffold {
            return Ok(CompletionAssessment::SkipAccept {
                reason: "Delegated child has no explicit task tracker.".to_string(),
            });
        } else {
            self.create_internal_scaffold(task).await?;
            self.manages_internal_scaffold = true;
            if let Some(reloaded) = self.load_tracker().await? {
                reloaded
            } else {
                self.note_progress_stall().await;
                return Ok(CompletionAssessment::Continue {
                    reason: "Task tracker could not be loaded.".to_string(),
                    prompt: "Continue working. The harness task tracker is missing, so do not stop yet.".to_string(),
                });
            }
        };

        if self.manages_internal_scaffold && is_internal_scaffold(&checklist) {
            self.sync_internal_scaffold_before_completion(session_state, &checklist).await?;
            checklist = self
                .load_tracker()
                .await?
                .context("Internal scaffold should exist after sync")?;
        } else {
            self.manages_internal_scaffold = false;
        }

        self.sync_progress_milestones(&checklist);
        self.checkpoint_progress();

        let incomplete_items = checklist
            .items
            .iter()
            .filter(|item| item.status != "completed")
            .map(|item| {
                let index = item.index.unwrap_or(0);
                if index > 0 {
                    format!("#{} {} ({})", index, item.description, item.status)
                } else {
                    format!("{} ({})", item.description, item.status)
                }
            })
            .collect::<Vec<_>>();

        if !incomplete_items.is_empty() {
            let joined = incomplete_items.join(", ");
            self.note_progress_advance();
            return Ok(CompletionAssessment::Continue {
                reason: format!("Task tracker is incomplete: {joined}."),
                prompt: format!(
                    "Continue working. Do not stop yet. The task tracker still has incomplete steps: {joined}. Complete the remaining steps before finishing."
                ),
            });
        }

        let commands = collect_verify_commands(&checklist);
        if commands.is_empty() {
            if self.manages_internal_scaffold {
                self.update_internal_step(
                    3,
                    "completed",
                    None,
                    Some("No verification commands were configured.".to_string()),
                    None,
                )
                .await?;
            }
            self.note_progress_advance();
            return Ok(CompletionAssessment::Accept);
        }

        if self.manages_internal_scaffold {
            self.update_internal_step(3, "in_progress", None, None, Some(commands.clone()))
                .await?;
        }

        self.note_progress_advance();
        Ok(CompletionAssessment::Verify { commands })
    }

    pub(super) async fn after_verification(&mut self, results: &[VerificationResult]) -> Result<CompletionAssessment> {
        let first_failure = results.iter().find(|result| !result.success);
        if let Some(failure) = first_failure {
            let summary = build_verification_failure_summary(failure);
            if self.manages_internal_scaffold {
                self.update_internal_step(2, "in_progress", None, None, None).await?;
                self.update_internal_step(
                    3,
                    "blocked",
                    None,
                    Some(summary.clone()),
                    Some(vec![failure.command.clone()]),
                )
                .await?;
            }

            self.note_progress_stall().await;
            return Ok(CompletionAssessment::Continue {
                reason: summary,
                prompt: build_verification_failure_prompt(failure),
            });
        }

        if self.manages_internal_scaffold {
            let summary = if results.is_empty() {
                "Verification passed.".to_string()
            } else {
                format!("Verification passed: {}", format_command_list(results))
            };
            self.update_internal_step(3, "completed", None, Some(summary), None).await?;
        }

        self.note_progress_advance();
        Ok(CompletionAssessment::Accept)
    }

    fn continuation_enabled(&self) -> bool {
        if self.planning_active || self.review_like {
            return false;
        }

        match self.continuation_policy {
            ContinuationPolicy::Off => false,
            ContinuationPolicy::ExecOnly => self.full_auto_active,
            ContinuationPolicy::All => true,
        }
    }

    /// Mirror the live task tracker into the durable progress ledger so
    /// completion ratio, milestone status, and resume state stay accurate.
    /// Pure state sync — persistence side effects are delegated to the monitor's
    /// injected sink; the human-readable memory checkpoint is a separate,
    /// explicit step ([`Self::checkpoint_progress`]).
    fn sync_progress_milestones(&mut self, checklist: &TrackerChecklist) {
        if let Some(monitor) = &mut self.progress {
            let milestones = checklist
                .items
                .iter()
                .map(|item| Milestone {
                    id: item.index.map(|i| i.to_string()).unwrap_or_else(|| item.description.clone()),
                    description: item.description.clone(),
                    status: milestone_status_from_str(&item.status),
                })
                .collect();
            monitor.set_milestones(milestones);
        }
    }

    /// Proactively ground progress into durable memory (via the monitor's sink)
    /// so a resumed/forked session can re-ground without waiting for compaction.
    fn checkpoint_progress(&self) {
        if let Some(monitor) = &self.progress {
            monitor.checkpoint();
        }
    }

    /// Record forward progress (no-op without an attached monitor).
    fn note_progress_advance(&mut self) {
        if let Some(monitor) = &mut self.progress {
            monitor.record_advance();
        }
    }

    /// Record a setback/stall (no-op without an attached monitor).
    /// After recording, checks whether a context reset should be triggered
    /// based on the configured stall threshold and context reset mode.
    async fn note_progress_stall(&mut self) {
        let stall_count = {
            let Some(monitor) = &mut self.progress else {
                return;
            };
            monitor.record_stall();
            monitor.consecutive_stalls()
        };
        let workspace_root = self.workspace_root.clone();
        let reset_mode = self.context_reset_mode.as_str().to_owned();
        let threshold = self.context_reset_stall_threshold;

        // Check if the consecutive stall count has crossed the context reset
        // threshold. If so, write a reset manifest without blocking the
        // executor so the next session starts from a clean context.
        if let Err(error) = crate::core::agent::context_reset::maybe_write_reset_on_stall_async(
            &workspace_root,
            stall_count,
            &reset_mode,
            threshold,
        )
        .await
        {
            tracing::warn!(error = %error, "Failed to write context reset manifest after stall");
        }
    }

    async fn load_tracker(&self) -> Result<Option<TrackerChecklist>> {
        let payload = self
            .tracker_tool
            .execute(json!({ "action": "list" }))
            .await
            .context("load task tracker")?;
        let response: TrackerListResponse = serde_json::from_value(payload).context("decode task tracker response")?;
        if response.status == "empty" {
            return Ok(None);
        }
        Ok(response.checklist.filter(|current| {
            !self.inherited_tracker.as_ref().is_some_and(|prior| {
                prior.title == current.title
                    && prior
                        .items
                        .iter()
                        .map(|item| &item.description)
                        .eq(current.items.iter().map(|item| &item.description))
            })
        }))
    }

    async fn create_internal_scaffold(&self, task: &Task) -> Result<()> {
        let verify = if self.inferred_verify_commands.is_empty() {
            None
        } else {
            Some(self.inferred_verify_commands.clone())
        };
        self.tracker_tool
            .execute(json!({
                "action": "create",
                "title": task.title,
                "items": [
                    {
                        "description": "analyse",
                        "status": "in_progress",
                        "outcome": "Capture the current state and constraints."
                    },
                    {
                        "description": "change",
                        "status": "pending"
                    },
                    {
                        "description": "verify",
                        "status": "pending",
                        "verify": verify
                    }
                ],
                "notes": INTERNAL_SCAFFOLD_MARKER
            }))
            .await
            .context("create internal scaffold")?;
        Ok(())
    }

    async fn sync_internal_scaffold_before_completion(
        &self,
        session_state: &AgentSessionState,
        checklist: &TrackerChecklist,
    ) -> Result<()> {
        if let Some(step) = checklist.items.first()
            && step.status != "completed"
        {
            self.update_internal_step(
                1,
                "completed",
                None,
                Some("Analysis captured in the autonomous run.".to_string()),
                None,
            )
            .await?;
        }

        if let Some(change_step) = checklist.items.get(1) {
            if !session_state.modified_files.is_empty() {
                let change_outcome = change_step
                    .outcome
                    .clone()
                    .or_else(|| Some("Applied workspace changes.".to_string()));
                self.update_internal_step(
                    2,
                    "completed",
                    Some(session_state.modified_files.clone()),
                    change_outcome,
                    None,
                )
                .await?;
            } else if change_step.status != "completed" {
                self.update_internal_step(
                    2,
                    "completed",
                    None,
                    Some("No workspace changes were required.".to_string()),
                    None,
                )
                .await?;
            }
        }

        Ok(())
    }

    async fn update_internal_step(
        &self,
        index: usize,
        status: &str,
        files: Option<Vec<String>>,
        outcome: Option<String>,
        verify: Option<Vec<String>>,
    ) -> Result<()> {
        self.tracker_tool
            .execute(json!({
                "action": "update",
                "index": index,
                "status": status,
                "files": files,
                "outcome": outcome,
                "verify": verify
            }))
            .await
            .with_context(|| format!("update internal scaffold step {index}"))?;
        Ok(())
    }
}

fn continuation_skip_reason(
    policy: &ContinuationPolicy,
    full_auto_active: bool,
    planning_active: bool,
    review_like: bool,
) -> String {
    if planning_active {
        return "Continuation disabled in Planning workflow.".to_string();
    }
    if review_like {
        return "Continuation disabled for read-only review runs.".to_string();
    }
    match policy {
        ContinuationPolicy::Off => "Continuation policy is off.".to_string(),
        ContinuationPolicy::ExecOnly if !full_auto_active => {
            "Continuation policy only applies to exec/full-auto runs.".to_string()
        }
        // Dead arm: `continuation_enabled()` returns true for these
        // policies, so this function is never called with them.
        ContinuationPolicy::ExecOnly | ContinuationPolicy::All => "Continuation disabled.".to_string(),
    }
}

fn is_internal_scaffold(checklist: &TrackerChecklist) -> bool {
    checklist
        .notes
        .as_deref()
        .is_some_and(|notes| notes.contains(INTERNAL_SCAFFOLD_MARKER))
        && checklist.items.len() == 3
        && matches!(checklist.items[0].description.as_str(), "analyse" | "analyze")
        && checklist.items[1].description == "change"
        && checklist.items[2].description == "verify"
}

fn collect_verify_commands(checklist: &TrackerChecklist) -> Vec<String> {
    checklist.items.iter().flat_map(|item| item.verify.iter().cloned()).collect()
}

fn format_command_list(results: &[VerificationResult]) -> String {
    results
        .iter()
        .map(|result| result.command.clone())
        .collect::<Vec<_>>()
        .join(", ")
}

fn build_verification_failure_summary(failure: &VerificationResult) -> String {
    match failure.exit_code {
        Some(code) => format!("Verification failed: {} (exit code {}).", failure.command, code),
        None => format!("Verification failed: {}.", failure.command),
    }
}

/// Compose the harness event payload for a failed verification command.
///
/// Reuses [`build_verification_failure_summary`] for the headline and appends the
/// trimmed command output when present, matching the layout expected by the
/// `VerificationFailed` event.
pub(super) fn build_verification_failure_payload(failure: &VerificationResult) -> String {
    let mut payload = build_verification_failure_summary(failure);
    if !failure.output.trim().is_empty() {
        payload.push('\n');
        payload.push_str(failure.output.trim());
    }
    payload
}

fn build_verification_failure_prompt(failure: &VerificationResult) -> String {
    let mut prompt = build_verification_failure_summary(failure);
    if !failure.output.trim().is_empty() {
        prompt.push_str(" Fix the failure and run verification again. Command output:\n");
        prompt.push_str(failure.output.trim());
    } else {
        prompt.push_str(" Fix the failure and run verification again.");
    }
    prompt
}

pub(super) fn is_review_like_task(task: &Task) -> bool {
    if task.id == "review-task" {
        return true;
    }

    task.instructions.as_deref().is_some_and(|instructions| {
        let lower = instructions.to_ascii_lowercase();
        lower.contains("review command") && lower.contains("read-only")
    })
}

#[cfg(test)]
mod tests {
    //! Regression coverage for persisted continuation scaffold recognition.

    use super::*;
    use tempfile::TempDir;

    fn make_controller(
        temp: &TempDir,
        continuation_policy: ContinuationPolicy,
        review_like: bool,
    ) -> ContinuationController {
        make_controller_with_flags(temp, continuation_policy, true, false, review_like)
    }

    fn make_controller_with_flags(
        temp: &TempDir,
        continuation_policy: ContinuationPolicy,
        full_auto_enabled: bool,
        planning_active: bool,
        review_like: bool,
    ) -> ContinuationController {
        ContinuationController::new(
            temp.path().to_path_buf(),
            PlanningWorkflowState::new(temp.path().to_path_buf()),
            continuation_policy,
            full_auto_enabled,
            planning_active,
            review_like,
            ContextResetMode::default(),
            2,
        )
    }

    fn sample_task() -> Task {
        Task {
            id: "exec-task".to_string(),
            title: "Exec Task".to_string(),
            description: "Implement the change".to_string(),
            instructions: None,
        }
    }

    #[tokio::test]
    async fn prepare_creates_internal_scaffold_when_missing() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::ExecOnly, false);

        controller.prepare(&sample_task()).await.expect("prepare");

        let checklist = controller.load_tracker().await.expect("load").expect("checklist");
        assert!(is_internal_scaffold(&checklist));
    }

    #[test]
    fn persisted_internal_scaffold_accepts_canonical_and_legacy_spellings() {
        for first_step_description in ["analyse", "analyze"] {
            let checklist: TrackerChecklist = serde_json::from_value(serde_json::json!({
                "notes": INTERNAL_SCAFFOLD_MARKER,
                "items": [
                    {
                        "index": 1,
                        "description": first_step_description,
                        "status": "in_progress"
                    },
                    {
                        "index": 2,
                        "description": "change",
                        "status": "pending"
                    },
                    {
                        "index": 3,
                        "description": "verify",
                        "status": "pending"
                    }
                ]
            }))
            .expect("persisted scaffold fixture");

            assert!(is_internal_scaffold(&checklist), "expected {first_step_description} scaffold to be recognized");
        }
    }

    #[tokio::test]
    async fn delegated_child_without_tracker_skips_internal_scaffold_and_accepts_completion() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::ExecOnly, false).without_internal_scaffold();

        controller.prepare(&sample_task()).await.expect("prepare");
        assert!(controller.load_tracker().await.expect("load").is_none());

        let session_state = AgentSessionState::new("child-session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");
        assert!(matches!(assessment, CompletionAssessment::SkipAccept { .. }));
    }

    #[tokio::test]
    async fn delegated_child_does_not_continue_a_parent_tracker() {
        let temp = TempDir::new().expect("tempdir");
        let mut parent = make_controller(&temp, ContinuationPolicy::ExecOnly, false);
        parent.prepare(&sample_task()).await.expect("prepare parent");
        let mut child = make_controller(&temp, ContinuationPolicy::ExecOnly, false).without_internal_scaffold();
        child.prepare(&sample_task()).await.expect("prepare child");
        let state = AgentSessionState::new("child".to_string(), 5, 5, 10_000);
        let assessment = child.assess_completion(&sample_task(), &state).await.expect("assess child");
        assert!(matches!(assessment, CompletionAssessment::SkipAccept { .. }));
        assert!(parent.load_tracker().await.expect("load parent").is_some());
    }

    #[tokio::test]
    async fn required_planner_tracker_remains_child_owned_through_completion() {
        let temp = TempDir::new().expect("tempdir");
        let mut child = make_controller(&temp, ContinuationPolicy::ExecOnly, false)
            .without_internal_scaffold()
            .with_planner_tracker();
        child.tracker_tool
            .execute(serde_json::json!({
                "action": "create",
                "title": "Planner-owned tracker",
                "items": [{"description": "Implement child task", "status": "pending", "verify": ["cargo check --locked"]}],
            }))
            .await
            .expect("planner creates tracker before continuation prepares");
        child.prepare(&sample_task()).await.expect("prepare child");
        let state = AgentSessionState::new("child".to_string(), 5, 5, 10_000);
        let incomplete = child
            .assess_completion(&sample_task(), &state)
            .await
            .expect("assess incomplete child");
        assert!(matches!(incomplete, CompletionAssessment::Continue { .. }));

        child
            .tracker_tool
            .execute(serde_json::json!({"action": "update", "index": 1, "status": "completed"}))
            .await
            .expect("complete planner step");
        let completed = child
            .assess_completion(&sample_task(), &state)
            .await
            .expect("assess completed child");
        assert!(matches!(completed, CompletionAssessment::Verify { commands } if commands == ["cargo check --locked"]));
    }

    #[tokio::test]
    async fn delegated_child_still_honours_explicit_tracker() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::ExecOnly, false).without_internal_scaffold();
        controller.prepare(&sample_task()).await.expect("prepare");
        controller
            .tracker_tool
            .execute(serde_json::json!({
                "action": "create",
                "title": "Child-owned tracker",
                "items": ["Explicit child step"],
            }))
            .await
            .expect("create explicit tracker");

        let session_state = AgentSessionState::new("child-session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");
        assert!(matches!(assessment, CompletionAssessment::Continue { .. }));
    }

    #[tokio::test]
    async fn assess_completion_requests_continuation_when_tracker_incomplete() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::ExecOnly, false);
        controller.prepare(&sample_task()).await.expect("prepare");

        let session_state = AgentSessionState::new("session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");

        assert!(matches!(assessment, CompletionAssessment::Continue { .. }));
    }

    #[tokio::test]
    async fn verification_failure_requests_continuation() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::ExecOnly, false);
        controller.prepare(&sample_task()).await.expect("prepare");

        let assessment = controller
            .after_verification(&[VerificationResult {
                command: "cargo check".to_string(),
                success: false,
                exit_code: Some(101),
                output: "error: failed".to_string(),
            }])
            .await
            .expect("verification");

        assert!(matches!(assessment, CompletionAssessment::Continue { .. }));
    }

    #[tokio::test]
    async fn review_like_task_skips_continuation() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::All, true);
        controller.prepare(&sample_task()).await.expect("prepare");

        let session_state = AgentSessionState::new("session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");

        assert!(matches!(assessment, CompletionAssessment::SkipAccept { .. }));
    }

    #[tokio::test]
    async fn off_policy_skips_continuation() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller(&temp, ContinuationPolicy::Off, false);
        controller.prepare(&sample_task()).await.expect("prepare");

        let session_state = AgentSessionState::new("session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");

        assert!(matches!(assessment, CompletionAssessment::SkipAccept { .. }));
    }

    #[tokio::test]
    async fn exec_only_policy_skips_non_full_auto_sessions() {
        let temp = TempDir::new().expect("tempdir");
        let mut controller = make_controller_with_flags(&temp, ContinuationPolicy::ExecOnly, false, false, false);
        controller.prepare(&sample_task()).await.expect("prepare");

        let session_state = AgentSessionState::new("session".to_string(), 5, 5, 10_000);
        let assessment = controller
            .assess_completion(&sample_task(), &session_state)
            .await
            .expect("assessment");

        assert!(matches!(assessment, CompletionAssessment::SkipAccept { .. }));
    }
}
